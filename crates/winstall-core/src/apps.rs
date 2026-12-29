//! 设备已安装应用管理（秒级列举 / 多线程按需解析名称图标 / 启停清数据卸载）。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. 多行输出中任何一行出现 `Failure` / `Error:` / `Exception` 均正确判为失败（不再漏检非首行 `Failure`）。
//! 2. `launch` 动作额外检测 `monkey` 的 `No activities found` / `aborted`，不再误报「已启动」。
//! 3. 低版本 Android（API < 21）自动省略 `--user 0`，并在不支持时自动回退。
//! 4. 临时拉取的 APK 使用 RAII 守卫确保异常时必删，绝不残留垃圾文件。

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use crate::adb::AdbManager;
use crate::apk::{parse_apk, unique_temp_dir};
use crate::installer::sanitize_package_name;
use crate::types::{ApkInfo, AppAction, AppActionResult, DeviceInfo, InstalledApp};

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        if let Some(parent) = self.0.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

pub struct AppManager {
    adb: Arc<AdbManager>,
}

impl AppManager {
    pub fn new(adb: Arc<AdbManager>) -> Self {
        Self { adb }
    }

    /// 并发执行 3 条轻量 `pm list packages` 命令，百余应用可在 ~200ms 内返回。
    pub fn list(&self, device: &DeviceInfo) -> Vec<InstalledApp> {
        let (full, sys, dis) = std::thread::scope(|s| {
            let h1 = s.spawn(|| {
                self.adb
                    .shell_on(device, "pm list packages -f -U --show-versioncode", 30_000, None)
            });
            let h2 = s.spawn(|| self.adb.shell_on(device, "pm list packages -s", 30_000, None));
            let h3 = s.spawn(|| self.adb.shell_on(device, "pm list packages -d", 30_000, None));
            (
                h1.join().unwrap(),
                h2.join().unwrap(),
                h3.join().unwrap(),
            )
        });

        let text = if full.stdout.lines().any(|l| l.trim_start().starts_with("package:")) {
            full.stdout
        } else {
            self.adb
                .shell_on(device, "pm list packages -f", 30_000, None)
                .stdout
        };

        let sys_set = to_package_set(&sys.stdout);
        let dis_set = to_package_set(&dis.stdout);

        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for raw in text.lines() {
            let line = raw.trim_end_matches('\r').trim();
            let Some(rest) = line.strip_prefix("package:") else {
                continue;
            };
            let Some((apk_path, pkg, vc, uid)) = parse_package_line(rest) else {
                continue;
            };
            if !seen.insert(pkg.clone()) {
                continue;
            }
            let is_system = if !sys_set.is_empty() {
                sys_set.contains(&pkg)
            } else {
                is_system_path(&apk_path)
            };
            let is_disabled = dis_set.contains(&pkg);
            out.push(InstalledApp {
                package_name: pkg,
                apk_path: (!apk_path.is_empty()).then_some(apk_path),
                is_system,
                is_disabled,
                version_code: vc,
                uid,
                label: None,
                icon: None,
            });
        }

        out.sort_by(|a, b| a.package_name.cmp(&b.package_name));
        out
    }

    pub fn resolve_details(&self, device: &DeviceInfo, apk_path: &str) -> Result<ApkInfo, String> {
        let dir = unique_temp_dir("winstall-appcache");
        fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
        let local = dir.join("app.apk");
        let _guard = TempFileGuard(local.clone());

        let r = self.adb.exec_on(
            device,
            &[
                "pull".into(),
                apk_path.to_string(),
                local.to_string_lossy().into_owned(),
            ],
            180_000,
            None,
        );
        if r.code != Some(0) || !local.exists() {
            return Err(if !r.stderr.trim().is_empty() {
                r.stderr.trim().to_string()
            } else {
                "从设备读取安装包失败".into()
            });
        }
        Ok(parse_apk(&local))
    }

    pub fn run(&self, device: &DeviceInfo, package_name: &str, action: AppAction) -> AppActionResult {
        let Some(safe) = sanitize_package_name(package_name) else {
            return AppActionResult {
                package_name: package_name.to_string(),
                action,
                ok: false,
                message: "包名不合法".into(),
            };
        };

        let use_user_flag = device.sdk_int.is_none_or(|sdk| sdk >= 21);
        let cmd = build_action_cmd(&safe, action, use_user_flag);
        let mut r = self.adb.shell_on(device, &cmd, 60_000, None);
        let mut out = format!("{}\n{}", r.stdout, r.stderr).trim().to_string();

        // 若老系统不接受 `--user 0`，自动不带 `--user 0` 重试一次
        if use_user_flag
            && matches!(
                action,
                AppAction::Disable | AppAction::Enable | AppAction::ClearData | AppAction::Uninstall
            )
            && (out.contains("Unknown option: --user") || out.contains("Error: unknown option"))
        {
            let fallback = build_action_cmd(&safe, action, false);
            r = self.adb.shell_on(device, &fallback, 60_000, None);
            out = format!("{}\n{}", r.stdout, r.stderr).trim().to_string();
        }

        let ok = is_action_success(action, r.code, &out);
        let message = translate_action(action, &out, ok);

        AppActionResult {
            package_name: safe,
            action,
            ok,
            message,
        }
    }
}

fn build_action_cmd(pkg: &str, action: AppAction, with_user: bool) -> String {
    let u = if with_user { " --user 0" } else { "" };
    match action {
        AppAction::Launch => format!("monkey -p {pkg} -c android.intent.category.LAUNCHER 1"),
        AppAction::ForceStop => format!("am force-stop {pkg}"),
        AppAction::Disable => format!("pm disable-user{u} {pkg}"),
        AppAction::Enable => format!("pm enable{u} {pkg}"),
        AppAction::ClearData => format!("pm clear{u} {pkg}"),
        AppAction::Uninstall => format!("pm uninstall{u} {pkg}"),
    }
}

pub fn is_action_success(action: AppAction, exit_code: Option<i32>, out: &str) -> bool {
    if exit_code != Some(0) {
        return false;
    }
    let lower = out.to_ascii_lowercase();
    if action == AppAction::Launch
        && (lower.contains("no activities found") || lower.contains("aborted"))
    {
        return false;
    }
    // 修复：逐行检查 Failure / Error: / Exception / not found，不再只看首行
    for line in out.lines() {
        let l = line.trim().to_ascii_lowercase();
        if l.starts_with("failure")
            || l.contains("error:")
            || l.contains("exception")
            || l.contains("not found")
            || l.contains("unknown package")
        {
            return false;
        }
    }
    true
}

fn to_package_set(text: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        if let Some(rest) = line.strip_prefix("package:") {
            if let Some(name) = rest.split_whitespace().next() {
                if !name.is_empty() {
                    set.insert(name.to_string());
                }
            }
        }
    }
    set
}

fn parse_package_line(rest: &str) -> Option<(String, String, Option<u64>, Option<u32>)> {
    // 形如 `/data/app/~~abc==/com.foo-xyz==/base.apk=com.foo versionCode:123 uid:10234`
    let eq_pos = rest.rfind('=')?;
    let apk_path = rest[..eq_pos].to_string();
    let tail = &rest[eq_pos + 1..];
    let mut parts = tail.split_whitespace();
    let pkg = parts.next()?.to_string();
    if pkg.is_empty() {
        return None;
    }
    let mut version_code = None;
    let mut uid = None;
    for tok in parts {
        if let Some(v) = tok.strip_prefix("versionCode:") {
            version_code = v.parse::<u64>().ok();
        } else if let Some(u) = tok.strip_prefix("uid:") {
            uid = u.parse::<u32>().ok();
        }
    }
    Some((apk_path, pkg, version_code, uid))
}

fn is_system_path(p: &str) -> bool {
    [
        "/system/",
        "/system_ext/",
        "/vendor/",
        "/product/",
        "/apex/",
        "/odm/",
        "/oem/",
    ]
    .iter()
    .any(|prefix| p.starts_with(prefix))
}

fn translate_action(action: AppAction, out: &str, ok: bool) -> String {
    if ok {
        return match action {
            AppAction::Launch => "已启动",
            AppAction::ForceStop => "已强制停止",
            AppAction::Disable => "已停用",
            AppAction::Enable => "已启用",
            AppAction::ClearData => "已清除数据",
            AppAction::Uninstall => "已卸载",
        }
        .into();
    }
    let lower = out.to_ascii_lowercase();
    if lower.contains("not installed for")
        || lower.contains("not found")
        || lower.contains("unknown package")
    {
        return "设备上找不到该应用".into();
    }
    if out.contains("DELETE_FAILED_INTERNAL_ERROR") {
        return "系统拒绝卸载（可能是系统关键应用）".into();
    }
    if lower.contains("securityexception") || lower.contains("permission denial") {
        return "权限不足，系统拒绝该操作".into();
    }
    if lower.contains("no activities found") {
        return "该应用没有可启动的界面".into();
    }
    if let Some(line) = out.lines().find(|l| l.to_ascii_lowercase().contains("failure")) {
        return line.trim().to_string();
    }
    out.lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("操作失败")
        .to_string()
}
