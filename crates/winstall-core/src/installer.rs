//! 高速安装流水线（单 APK + 分包 Session API + Root 强制安装 + 实时字节进度）。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. `package_name` 在 `launch` / `launch_after_install` / `obb_dir` / `force_uninstall` 全部经过严格白名单校验，杜绝 shell 注入。
//! 2. `as_root` 正确转义单引号（`'` → `'\''`）。
//! 3. `root_force_uninstall` 仅在 `options.root_install && options.root_force_uninstall` 同时为 true 时生效，关闭 root 后绝不误删用户数据。
//! 4. 分包安装遇到签名冲突/降级需要 `root_force_uninstall` 时，卸载旧版后**重建新的安装会话**（`install-create` → `install-write` → `install-commit`），修复旧版复用已失效 session ID 必然失败的问题。
//! 5. 分包安装 `install-create` 尊重 `options.replace`，并采用落盘后的真实文件体积作为 `-S` 参数。
//! 6. 分包推送每个分包时同样开启实时远端大小轮询，大体积 `base.apk` 推送过程不再卡在 0%。
//! 7. 尊重 `options.auto_cleanup`，且推送失败/取消时也清理远端残余文件。
//! 8. 防止 `total_bytes == 0` 除零；灵活解析 `ls -l`（兼容 2 列日期与 3 列日期格式）；取消/失败时主动 `pm install-abandon`。

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::adb::{raw_lines, AdbManager};
use crate::apk::unique_temp_dir;
use crate::bundle::BundleExtractor;
use crate::compat::selection_for;
use crate::types::{
    ApkInfo, DeviceInfo, InstallOptions, InstallProgress, InstallResult, InstallStage, SplitApk,
    SplitKind,
};

static TASK_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn sanitize_package_name(pkg: &str) -> Option<String> {
    let s = pkg.trim();
    if s.is_empty() || s.len() > 255 {
        return None;
    }
    let valid = s.split('.').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    valid.then(|| s.to_string())
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn as_root(cmd: &str) -> String {
    format!("su -c {}", shell_single_quote(cmd))
}

fn safe_remote_name(local_path: &Path) -> String {
    let stem = local_path
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_else(|| "package".into());
    let mut safe: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if safe.is_empty() {
        safe = "package".into();
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = TASK_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(".apki_{ts:x}_{seq}_{safe}.apk")
}

/* ------------------------------ 错误翻译 ------------------------------ */

pub fn translate_install_error(raw: &str) -> (String, String) {
    let text = raw.trim();
    if text.is_empty() {
        return ("安装失败".into(), "系统未返回具体原因，请重试。".into());
    }

    let known: &[(&str, &str, &str)] = &[
        (
            "INSTALL_FAILED_ALREADY_EXISTS",
            "应用已存在",
            "设备上已经安装了该应用。请开启「覆盖安装」后重试。",
        ),
        (
            "INSTALL_FAILED_VERSION_DOWNGRADE",
            "版本降级被拒绝",
            "设备上已安装的版本号更高。如需强制安装旧版本，请在设置中开启「允许版本降级」。",
        ),
        (
            "INSTALL_FAILED_OLDER_SDK",
            "系统版本过低",
            "该应用要求更高的 Android 版本，当前设备系统过旧。",
        ),
        (
            "INSTALL_FAILED_NEWER_SDK",
            "系统版本过高",
            "该应用声明不支持当前设备的 Android 版本。",
        ),
        (
            "INSTALL_FAILED_CPU_ABI_INCOMPATIBLE",
            "CPU 架构不兼容",
            "安装包内的 native 库与设备 CPU 架构不匹配。",
        ),
        (
            "INSTALL_FAILED_NO_MATCHING_ABIS",
            "缺少匹配的 CPU 架构",
            "安装包没有提供当前设备 CPU 架构所需的 native 库。",
        ),
        (
            "INSTALL_FAILED_INSUFFICIENT_STORAGE",
            "存储空间不足",
            "设备剩余空间不足，请清理后重试。",
        ),
        (
            "INSTALL_FAILED_UPDATE_INCOMPATIBLE",
            "签名不一致",
            "设备上已安装的应用与本安装包签名不同，无法覆盖。请先卸载旧版本再安装。",
        ),
        (
            "INSTALL_FAILED_DEXOPT",
            "应用优化失败",
            "系统在 dexopt 阶段失败，通常与安装包损坏或空间不足有关。",
        ),
        (
            "INSTALL_FAILED_INVALID_APK",
            "安装包无效",
            "APK 文件损坏或结构不完整，请重新下载。",
        ),
        (
            "INSTALL_FAILED_INVALID_URI",
            "路径无效",
            "安装文件路径无法访问，请重试。",
        ),
        (
            "INSTALL_FAILED_USER_RESTRICTED",
            "系统限制了安装",
            "设备系统禁止了本次安装。请到「开发者选项」中开启「通过 USB 安装应用」（小米/华为/OPPO 等机型通常需要）。",
        ),
        (
            "INSTALL_FAILED_VERIFICATION_FAILURE",
            "被安装校验拦截",
            "系统的应用校验未通过，可尝试关闭「通过 USB 验证应用」后重试。",
        ),
        (
            "INSTALL_PARSE_FAILED_NO_CERTIFICATES",
            "安装包未签名",
            "该 APK 没有签名，Android 拒绝安装。",
        ),
        (
            "INSTALL_PARSE_FAILED_INCONSISTENT_CERTIFICATES",
            "签名冲突",
            "安装包内不同文件的签名不一致，文件可能已被修改。",
        ),
        (
            "INSTALL_FAILED_TEST_ONLY",
            "这是测试版安装包",
            "该包标记为 testOnly，请在设置中开启「允许测试包」后重试。",
        ),
        (
            "INSTALL_FAILED_CONTAINER_ERROR",
            "存储卡不可用",
            "无法写入安装位置，可能是 SD 卡或存储加密问题。",
        ),
        (
            "INSTALL_FAILED_MEDIA_UNAVAILABLE",
            "存储不可用",
            "设备存储当前不可访问。",
        ),
        (
            "INSTALL_FAILED_ABORTED",
            "安装被中断",
            "安装过程被系统或其他应用中断。",
        ),
        (
            "INSTALL_FAILED_SESSION_INVALID",
            "安装会话失效",
            "安装会话已失效，请重试。",
        ),
        (
            "INSTALL_FAILED_INTERNAL_ERROR",
            "系统内部错误",
            "系统安装服务返回内部错误，建议重启设备后重试。",
        ),
        (
            "INSTALL_FAILED_MISSING_SHARED_LIBRARY",
            "缺少共享库",
            "该应用依赖设备上不存在的共享库（常见于厂商定制应用）。",
        ),
        (
            "INSTALL_FAILED_DUPLICATE_PERMISSION",
            "权限重复定义",
            "该应用定义的权限与设备上已有应用冲突，需先卸载冲突的应用。",
        ),
        (
            "INSTALL_FAILED_CONFLICTING_PROVIDER",
            "ContentProvider 冲突",
            "该应用提供的 Provider 与已安装应用冲突，需先卸载冲突应用。",
        ),
        (
            "INSTALL_FAILED_SHARED_USER_INCOMPATIBLE",
            "共享 UID 不兼容",
            "该应用声明的共享用户 ID 与设备上已有应用不匹配。",
        ),
        (
            "INSTALL_FAILED_REPLACE_COULDNT_DELETE",
            "无法替换旧版本",
            "系统无法删除旧版本应用，请手动卸载后重试。",
        ),
        (
            "INSTALL_FAILED_UID_CHANGED",
            "应用 UID 已变更",
            "新旧版本 UID 不一致，请先完全卸载旧版本。",
        ),
        (
            "INSTALL_PARSE_FAILED_MANIFEST_MALFORMED",
            "清单文件格式错误",
            "AndroidManifest.xml 解析失败，安装包可能已损坏。",
        ),
        (
            "INSTALL_PARSE_FAILED_UNEXPECTED_EXCEPTION",
            "解析安装包出错",
            "系统在解析安装包时发生异常。",
        ),
    ];

    for &(code, title, detail) in known {
        if text.contains(code) {
            return (title.into(), detail.into());
        }
    }

    if let Some(pos) = text
        .find("INSTALL_FAILED_")
        .or_else(|| text.find("INSTALL_PARSE_FAILED_"))
    {
        let code: String = text[pos..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect();
        let rest = text[pos + code.len()..].trim().trim_start_matches([':', ' ']);
        let detail = if rest.is_empty() {
            format!("系统返回：{code}")
        } else {
            format!("系统返回：{code}（{rest}）")
        };
        return ("安装被系统拒绝".into(), detail);
    }

    let lower = text.to_ascii_lowercase();
    if lower.contains("no space left") || lower.contains("not enough space") {
        return ("存储空间不足".into(), "设备剩余空间不足，请清理后重试。".into());
    }
    if lower.contains("device offline") {
        return ("设备已离线".into(), "设备连接中断，请重新插拔 USB 后重试。".into());
    }
    if lower.contains("device unauthorized") {
        return ("设备未授权".into(), "请在设备上允许 USB 调试。".into());
    }
    if lower.contains("closed") || lower.contains("broken pipe") || lower.contains("eof") {
        return ("连接中断".into(), "与设备的连接在安装过程中断开。".into());
    }
    if lower.contains("permission denied") {
        return ("权限不足".into(), "系统拒绝写入安装文件，请重试或重启设备。".into());
    }

    let first = raw_lines(text).into_iter().next().unwrap_or_else(|| text.to_string());
    ("安装失败".into(), first)
}

/// 灵活解析 `ls -l` 文件大小，兼容 `YYYY-MM-DD HH:MM`（倒数第 4 列）与 `Mon DD HH:MM`（倒数第 5 列）
pub fn parse_ls_l_size(output: &str) -> Option<u64> {
    for line in raw_lines(output) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 {
            continue;
        }
        // 标准 toybox / Android 5.x: `... SIZE YYYY-MM-DD HH:MM name` -> f[len - 4]
        if let Some(cell) = f.get(f.len() - 4) {
            if cell.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = cell.parse::<u64>() {
                    return Some(n);
                }
            }
        }
        // BSD/GNU 3 字段日期: `... SIZE Mon DD HH:MM name` -> f[len - 5]
        if f.len() >= 6 {
            if let Some(cell) = f.get(f.len() - 5) {
                if cell.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(n) = cell.parse::<u64>() {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

fn has_success_word(stdout: &str) -> bool {
    stdout
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("Success"))
}

fn is_signature_or_downgrade_conflict(out: &str) -> bool {
    let upper = out.to_ascii_uppercase();
    upper.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE")
        || upper.contains("INSTALL_FAILED_SHARED_USER_INCOMPATIBLE")
        || upper.contains("INSTALL_FAILED_DUPLICATE_PERMISSION")
        || upper.contains("INSTALL_FAILED_VERSION_DOWNGRADE")
}

fn extract_session_id(out: &str) -> Option<String> {
    let start = out.find('[')? + 1;
    let end = out[start..].find(']')? + start;
    let sid = out[start..end].trim();
    if !sid.is_empty() && sid.bytes().all(|b| b.is_ascii_digit()) {
        Some(sid.to_string())
    } else {
        None
    }
}

/* ------------------------------ Installer ------------------------------ */

pub struct Installer {
    adb: Arc<AdbManager>,
}

impl Installer {
    pub fn new(adb: Arc<AdbManager>) -> Self {
        Self { adb }
    }

    pub fn build_install_args(
        device: &DeviceInfo,
        options: &InstallOptions,
        remote: &str,
    ) -> Vec<String> {
        let mut args = vec!["pm".into(), "install".into()];
        if options.replace {
            args.push("-r".into());
        }
        if options.allow_downgrade {
            args.push("-d".into());
        }
        if options.allow_test {
            args.push("-t".into());
        }
        if options.grant_all && device.sdk_int.is_some_and(|sdk| sdk >= 23) {
            args.push("-g".into());
        }
        args.push(remote.to_string());
        args
    }

    fn remote_size(
        &self,
        device: &DeviceInfo,
        remote: &str,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Option<u64> {
        let r = self
            .adb
            .shell_on(device, &format!("ls -l {}", shell_single_quote(remote)), 8_000, cancel);
        if r.code != Some(0) {
            return None;
        }
        parse_ls_l_size(&r.stdout)
    }

    fn cleanup_file(&self, device: &DeviceInfo, remote: &str) {
        let _ = self
            .adb
            .shell_on(device, &format!("rm -f {}", shell_single_quote(remote)), 10_000, None);
    }

    fn cleanup_dir(&self, device: &DeviceInfo, remote_dir: &str) {
        let _ = self.adb.shell_on(
            device,
            &format!("rm -rf {}", shell_single_quote(remote_dir)),
            15_000,
            None,
        );
    }

    fn resolve_root(&self, device: &DeviceInfo, options: &InstallOptions) -> bool {
        if !options.root_install {
            return false;
        }
        match device.has_root {
            Some(v) => v,
            None => self.adb.check_root(device),
        }
    }

    fn run_pm(
        &self,
        device: &DeviceInfo,
        use_root: bool,
        cmd: &str,
        timeout_ms: u64,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> crate::adb::RunResult {
        let actual = if use_root { as_root(cmd) } else { cmd.to_string() };
        self.adb.shell_on(device, &actual, timeout_ms, cancel)
    }

    fn force_uninstall(&self, device: &DeviceInfo, package_name: &str) -> (bool, String) {
        let Some(safe) = sanitize_package_name(package_name) else {
            return (false, "包名不合法".into());
        };
        let r = self
            .adb
            .shell_on(device, &as_root(&format!("pm uninstall {safe}")), 90_000, None);
        let out = format!("{}\n{}", r.stdout, r.stderr).trim().to_string();
        (has_success_word(&r.stdout), out)
    }

    pub fn launch(&self, device: &DeviceInfo, package_name: &str) -> bool {
        let Some(safe) = sanitize_package_name(package_name) else {
            return false;
        };
        let r = self.adb.shell_on(
            device,
            &format!("monkey -p {safe} -c android.intent.category.LAUNCHER 1"),
            15_000,
            None,
        );
        let combined = format!("{}\n{}", r.stdout, r.stderr).to_ascii_lowercase();
        r.code == Some(0)
            && !combined.contains("no activities found")
            && !combined.contains("aborted")
    }

    /// 同步执行安装（在后台线程中调用），通过 `on_progress` 推送实时进度，支持 `cancel` 标志随时取消。
    pub fn install(
        &self,
        device: &DeviceInfo,
        apk: &ApkInfo,
        options: &InstallOptions,
        cancel: Arc<AtomicBool>,
        on_progress: impl Fn(InstallProgress) + Send + Sync + 'static,
    ) -> InstallResult {
        let seq = TASK_SEQ.fetch_add(1, Ordering::Relaxed);
        let task_id = format!("task-{seq}");
        let started = Instant::now();
        let on_progress = Arc::new(on_progress);

        let emit = |stage: InstallStage,
                    percent: u8,
                    indeterminate: bool,
                    message: String,
                    raw: Option<String>,
                    bytes_sent: Option<u64>,
                    bytes_total: Option<u64>| {
            on_progress(InstallProgress {
                task_id: task_id.clone(),
                stage,
                percent,
                indeterminate,
                message,
                raw,
                bytes_sent,
                bytes_total,
            });
        };

        let fail = |title: &str, detail: String, raw_output: Option<String>| -> InstallResult {
            emit(
                InstallStage::Failed,
                100,
                false,
                title.to_string(),
                None,
                None,
                None,
            );
            InstallResult {
                task_id: task_id.clone(),
                ok: false,
                stage: InstallStage::Failed,
                error_title: Some(title.to_string()),
                error_detail: Some(detail),
                raw_output,
                package_name: apk.package_name.clone(),
                duration_ms: started.elapsed().as_millis() as u64,
            }
        };

        emit(
            InstallStage::Preparing,
            0,
            true,
            "正在准备安装环境…".into(),
            None,
            None,
            None,
        );

        // 分包容器走 Session API
        if apk.bundle.as_ref().is_some_and(|b| !b.splits.is_empty()) {
            return self.install_bundle(
                device,
                apk,
                options,
                &task_id,
                started,
                cancel,
                on_progress,
            );
        }

        // 1) 连通性探测
        let check = self.adb.shell_on(device, "echo ready", 10_000, Some(&cancel));
        if cancel.load(Ordering::Relaxed) {
            return fail("已取消", "安装已被用户取消。".into(), None);
        }
        if check.code != Some(0) || !check.stdout.contains("ready") {
            let detail = if !check.stderr.trim().is_empty() {
                check.stderr.trim().to_string()
            } else {
                "无法与设备建立 shell 连接，请重新插拔 USB 或点击「修复连接」。".into()
            };
            return fail("设备无响应", detail, None);
        }

        // 2) 推送单 APK + 实时远端大小轮询
        let remote = format!("/data/local/tmp/{}", safe_remote_name(&apk.file_path));
        let total = fs::metadata(&apk.file_path)
            .map(|m| m.len())
            .unwrap_or(apk.file_size);

        emit(
            InstallStage::Pushing,
            0,
            total == 0,
            "正在推送安装包到设备…".into(),
            None,
            Some(0),
            Some(total),
        );

        let polling = Arc::new(AtomicBool::new(true));
        let poll_handle = {
            let adb = Arc::clone(&self.adb);
            let dev_clone = device.clone();
            let remote_clone = remote.clone();
            let polling_clone = Arc::clone(&polling);
            let cancel_clone = Arc::clone(&cancel);
            let cb = Arc::clone(&on_progress);
            let tid = task_id.clone();
            std::thread::spawn(move || {
                let mut last_pct = 0u8;
                while polling_clone.load(Ordering::Relaxed) && !cancel_clone.load(Ordering::Relaxed)
                {
                    std::thread::sleep(Duration::from_millis(240));
                    if !polling_clone.load(Ordering::Relaxed)
                        || cancel_clone.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    let r = adb.shell_on(
                        &dev_clone,
                        &format!("ls -l {}", shell_single_quote(&remote_clone)),
                        8_000,
                        Some(&cancel_clone),
                    );
                    if r.code == Some(0) && total > 0 {
                        if let Some(sz) = parse_ls_l_size(&r.stdout) {
                            let pct = ((sz.saturating_mul(100)) / total).min(99) as u8;
                            if pct > last_pct {
                                last_pct = pct;
                                cb(InstallProgress {
                                    task_id: tid.clone(),
                                    stage: InstallStage::Pushing,
                                    percent: pct,
                                    indeterminate: false,
                                    message: "正在推送安装包到设备…".into(),
                                    raw: None,
                                    bytes_sent: Some(sz),
                                    bytes_total: Some(total),
                                });
                            }
                        }
                    }
                }
            })
        };

        let push_timeout = 120_000u64.max((total / (512 * 1024) + 1) * 1000);
        let push = self.adb.exec_on(
            device,
            &[
                "push".into(),
                apk.file_path.to_string_lossy().into_owned(),
                remote.clone(),
            ],
            push_timeout,
            Some(&cancel),
        );
        polling.store(false, Ordering::Relaxed);
        let _ = poll_handle.join();

        if cancel.load(Ordering::Relaxed) {
            self.cleanup_file(device, &remote);
            return fail("已取消", "安装已被用户取消。".into(), None);
        }
        if push.spawn_error.is_some() || push.code != Some(0) {
            // 修复：推送中途失败也要清理远端半残文件
            self.cleanup_file(device, &remote);
            let detail = [push.stderr.trim(), push.stdout.trim()]
                .into_iter()
                .find(|s| !s.is_empty())
                .map(str::to_string)
                .or(push.spawn_error)
                .unwrap_or_else(|| "未知错误".into());
            return fail("推送安装包失败", detail, None);
        }

        if total > 0 {
            if let Some(remote_final) = self.remote_size(device, &remote, Some(&cancel)) {
                if remote_final != total {
                    self.cleanup_file(device, &remote);
                    return fail(
                        "推送数据不完整",
                        format!(
                            "本地 {total} 字节，设备端 {remote_final} 字节。可能是数据线接触不良或存储空间不足，请重试。"
                        ),
                        None,
                    );
                }
            }
        }

        emit(
            InstallStage::Pushing,
            100,
            false,
            "安装包已就绪".into(),
            None,
            Some(total),
            Some(total),
        );

        // 3) 执行 pm install
        let args = Self::build_install_args(device, options, &remote);
        let use_root = self.resolve_root(device, options);
        let pm_cmd = args.join(" ");

        emit(
            InstallStage::Installing,
            100,
            true,
            if use_root {
                "正在以 root 身份安装…".into()
            } else {
                "正在安装，请稍候…".into()
            },
            Some(format!("$ {}", if use_root { as_root(&pm_cmd) } else { pm_cmd.clone() })),
            None,
            None,
        );

        let mut install_res = self.run_pm(device, use_root, &pm_cmd, 300_000, Some(&cancel));
        let mut out = format!("{}\n{}", install_res.stdout, install_res.stderr)
            .trim()
            .to_string();

        if cancel.load(Ordering::Relaxed) {
            self.cleanup_file(device, &remote);
            return fail("已取消", "安装已被用户取消。".into(), Some(out));
        }

        let mut succeeded = has_success_word(&install_res.stdout);
        let mut forced_uninstall = false;

        // 修复：仅当 root_install 和 root_force_uninstall 同时启用且具备 root 时才强制卸载
        if !succeeded
            && options.root_install
            && options.root_force_uninstall
            && use_root
            && is_signature_or_downgrade_conflict(&out)
        {
            if let Some(pkg) = apk.package_name.as_deref() {
                emit(
                    InstallStage::Installing,
                    100,
                    true,
                    "签名冲突，正在卸载旧版本…".into(),
                    None,
                    None,
                    None,
                );
                let (un_ok, un_out) = self.force_uninstall(device, pkg);
                if un_ok {
                    forced_uninstall = true;
                    emit(
                        InstallStage::Installing,
                        100,
                        true,
                        "旧版本已卸载，正在重新安装…".into(),
                        None,
                        None,
                        None,
                    );
                    install_res = self.run_pm(device, true, &pm_cmd, 300_000, Some(&cancel));
                    out = format!("{}\n{}", install_res.stdout, install_res.stderr)
                        .trim()
                        .to_string();
                    succeeded = has_success_word(&install_res.stdout);
                } else {
                    out = format!("{out}\n[卸载失败] {un_out}");
                }
            }
        }

        if !succeeded {
            self.cleanup_file(device, &remote);
            let (title, detail) = translate_install_error(&out);
            return fail(&title, detail, Some(out));
        }

        if forced_uninstall {
            out = format!("已强制卸载旧版本并重新安装（旧版本的应用数据已被清除）\n{out}");
        }

        // 4) 清理临时文件（尊重 options.auto_cleanup）
        if options.auto_cleanup {
            emit(
                InstallStage::Cleaning,
                100,
                true,
                "正在清理临时文件…".into(),
                None,
                None,
                None,
            );
            self.cleanup_file(device, &remote);
        }

        // 5) 可选启动
        if options.launch_after_install {
            if let Some(pkg) = apk.package_name.as_deref() {
                let _ = self.launch(device, pkg);
            }
        }

        emit(
            InstallStage::Success,
            100,
            false,
            "安装成功".into(),
            None,
            None,
            None,
        );
        InstallResult {
            task_id,
            ok: true,
            stage: InstallStage::Success,
            error_title: None,
            error_detail: None,
            raw_output: Some(out),
            package_name: apk.package_name.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn install_bundle(
        &self,
        device: &DeviceInfo,
        apk: &ApkInfo,
        options: &InstallOptions,
        task_id: &str,
        started: Instant,
        cancel: Arc<AtomicBool>,
        on_progress: Arc<dyn Fn(InstallProgress) + Send + Sync>,
    ) -> InstallResult {
        let emit = |stage: InstallStage,
                    percent: u8,
                    indeterminate: bool,
                    message: String,
                    raw: Option<String>,
                    bytes_sent: Option<u64>,
                    bytes_total: Option<u64>| {
            on_progress(InstallProgress {
                task_id: task_id.to_string(),
                stage,
                percent,
                indeterminate,
                message,
                raw,
                bytes_sent,
                bytes_total,
            });
        };

        let fail = |title: &str, detail: String, raw_output: Option<String>| -> InstallResult {
            emit(
                InstallStage::Failed,
                100,
                false,
                title.to_string(),
                None,
                None,
                None,
            );
            InstallResult {
                task_id: task_id.to_string(),
                ok: false,
                stage: InstallStage::Failed,
                error_title: Some(title.to_string()),
                error_detail: Some(detail),
                raw_output,
                package_name: apk.package_name.clone(),
                duration_ms: started.elapsed().as_millis() as u64,
            }
        };

        let Some(bundle) = apk.bundle.as_ref() else {
            return fail("分包信息缺失", "无法读取分包列表".into(), None);
        };
        let sel = match selection_for(apk, Some(device)) {
            Some(s) if s.error.is_none() => s,
            Some(s) => {
                return fail(
                    "分包与设备不匹配",
                    s.error.unwrap_or_else(|| "无法确定要安装哪些分包".into()),
                    None,
                )
            }
            None => return fail("分包与设备不匹配", "无法确定要安装哪些分包".into(), None),
        };

        let picked: Vec<SplitApk> = sel.splits.into_iter().filter(|s| s.selected).collect();
        if !picked.iter().any(|s| s.kind == SplitKind::Base) {
            return fail("缺少主体分包", "这个分包容器里没有 base 分包，无法安装".into(), None);
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let remote_dir = format!("/data/local/tmp/winstall_{ts:x}_{task_id}");
        let tmp_dir = unique_temp_dir("winstall-install");
        let use_root = self.resolve_root(device, options);

        // 1) 流式解压选中的分包，并获取每个分包落盘后的真实字节数
        emit(
            InstallStage::Preparing,
            0,
            true,
            format!("正在解压 {} 个分包…", picked.len()),
            None,
            None,
            None,
        );

        struct ExtractedSplit {
            local_path: std::path::PathBuf,
            name: String,
            actual_size: u64,
        }

        let extracted: Result<Vec<ExtractedSplit>, String> = (|| {
            let mut ex = BundleExtractor::open(&apk.file_path, &tmp_dir)
                .map_err(|e| format!("打开分包容器失败：{e}"))?;
            let mut items = Vec::with_capacity(picked.len());
            for (seq, s) in picked.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("__CANCELLED__".into());
                }
                let raw = s.entry_name.rsplit('/').next().unwrap_or("split.apk");
                let safe: String = raw
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let name = format!("{seq:02}_{safe}");
                let local_path = ex
                    .extract(&s.entry_name, Some(&name))
                    .map_err(|e| format!("解压分包 {} 失败：{e}", s.entry_name))?;
                let actual_size = fs::metadata(&local_path)
                    .map(|m| m.len())
                    .unwrap_or(s.raw_size);
                items.push(ExtractedSplit {
                    local_path,
                    name,
                    actual_size,
                });
            }
            Ok(items)
        })();

        let items = match extracted {
            Ok(it) => it,
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp_dir);
                if e == "__CANCELLED__" {
                    return fail("已取消", "安装已被用户取消。".into(), None);
                }
                return fail("解压分包失败", e, None);
            }
        };

        let total_bytes: u64 = items.iter().map(|i| i.actual_size).sum();

        // 2) 创建远端临时目录并逐个推送（带实时字节轮询）
        let mk = self.adb.shell_on(
            device,
            &format!("mkdir -p {}", shell_single_quote(&remote_dir)),
            15_000,
            Some(&cancel),
        );
        if mk.code != Some(0) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return fail(
                "创建远端临时目录失败",
                mk.stderr.trim().to_string(),
                None,
            );
        }

        let mut sent_before: u64 = 0;
        for (idx, it) in items.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                self.cleanup_dir(device, &remote_dir);
                let _ = fs::remove_dir_all(&tmp_dir);
                return fail("已取消", "安装已被用户取消。".into(), None);
            }
            let remote = format!("{remote_dir}/{}", it.name);
            let msg = format!("正在推送分包 {} / {}…", idx + 1, items.len());
            let pct0 = if total_bytes > 0 {
                ((sent_before.saturating_mul(100)) / total_bytes).min(99) as u8
            } else {
                0
            };
            emit(
                InstallStage::Pushing,
                pct0,
                total_bytes == 0,
                msg.clone(),
                None,
                Some(sent_before),
                Some(total_bytes),
            );

            // 修复：大体积分包推送过程中也实时轮询远端字节进度
            let polling = Arc::new(AtomicBool::new(true));
            let poll_handle = {
                let adb = Arc::clone(&self.adb);
                let dev_clone = device.clone();
                let remote_clone = remote.clone();
                let polling_clone = Arc::clone(&polling);
                let cancel_clone = Arc::clone(&cancel);
                let cb = Arc::clone(&on_progress);
                let tid = task_id.to_string();
                let msg_clone = msg.clone();
                let item_cap = it.actual_size;
                std::thread::spawn(move || {
                    let mut last_pct = pct0;
                    while polling_clone.load(Ordering::Relaxed)
                        && !cancel_clone.load(Ordering::Relaxed)
                    {
                        std::thread::sleep(Duration::from_millis(260));
                        if !polling_clone.load(Ordering::Relaxed)
                            || cancel_clone.load(Ordering::Relaxed)
                        {
                            break;
                        }
                        if total_bytes == 0 {
                            continue;
                        }
                        let r = adb.shell_on(
                            &dev_clone,
                            &format!("ls -l {}", shell_single_quote(&remote_clone)),
                            8_000,
                            Some(&cancel_clone),
                        );
                        if r.code == Some(0) {
                            if let Some(sz) = parse_ls_l_size(&r.stdout) {
                                let cur = sent_before.saturating_add(sz.min(item_cap));
                                let pct = ((cur.saturating_mul(100)) / total_bytes).min(99) as u8;
                                if pct > last_pct {
                                    last_pct = pct;
                                    cb(InstallProgress {
                                        task_id: tid.clone(),
                                        stage: InstallStage::Pushing,
                                        percent: pct,
                                        indeterminate: false,
                                        message: msg_clone.clone(),
                                        raw: None,
                                        bytes_sent: Some(cur),
                                        bytes_total: Some(total_bytes),
                                    });
                                }
                            }
                        }
                    }
                })
            };

            let push_timeout = 180_000u64.max((it.actual_size / (512 * 1024) + 1) * 1000);
            let push = self.adb.exec_on(
                device,
                &[
                    "push".into(),
                    it.local_path.to_string_lossy().into_owned(),
                    remote,
                ],
                push_timeout,
                Some(&cancel),
            );
            polling.store(false, Ordering::Relaxed);
            let _ = poll_handle.join();

            if cancel.load(Ordering::Relaxed) {
                self.cleanup_dir(device, &remote_dir);
                let _ = fs::remove_dir_all(&tmp_dir);
                return fail("已取消", "安装已被用户取消。".into(), None);
            }
            if push.spawn_error.is_some() || push.code != Some(0) {
                self.cleanup_dir(device, &remote_dir);
                let _ = fs::remove_dir_all(&tmp_dir);
                let detail = [push.stderr.trim(), push.stdout.trim()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .map(str::to_string)
                    .or(push.spawn_error)
                    .unwrap_or_else(|| format!("退出码 {:?}", push.code));
                return fail("推送分包失败", detail, None);
            }
            sent_before = sent_before.saturating_add(it.actual_size);
        }

        emit(
            InstallStage::Pushing,
            100,
            false,
            "分包已全部就绪".into(),
            None,
            Some(total_bytes),
            Some(total_bytes),
        );

        // 3) 封装「创建会话 -> 写入分包 -> 提交」，便于签名冲突强卸后**完整重建会话**重试
        let run_session = |root_mode: bool| -> Result<String, (String, String, Option<String>)> {
            emit(
                InstallStage::Installing,
                100,
                true,
                if root_mode {
                    "正在以 root 身份创建安装会话…".into()
                } else {
                    "正在创建安装会话…".into()
                },
                None,
                None,
                None,
            );

            let mut create_flags = vec!["pm".to_string(), "install-create".into()];
            if options.replace {
                create_flags.push("-r".into());
            }
            create_flags.push("-S".into());
            create_flags.push(total_bytes.to_string());
            if options.allow_downgrade {
                create_flags.push("-d".into());
            }
            if options.allow_test {
                create_flags.push("-t".into());
            }
            if options.grant_all && device.sdk_int.is_some_and(|sdk| sdk >= 23) {
                create_flags.push("-g".into());
            }

            let create = self.run_pm(
                device,
                root_mode,
                &create_flags.join(" "),
                60_000,
                Some(&cancel),
            );
            let create_out = format!("{}\n{}", create.stdout, create.stderr)
                .trim()
                .to_string();
            if cancel.load(Ordering::Relaxed) {
                return Err(("已取消".into(), "安装已被用户取消。".into(), Some(create_out)));
            }
            let Some(sid) = extract_session_id(&create_out) else {
                return Err((
                    "创建安装会话失败".into(),
                    if create_out.is_empty() {
                        "设备没有返回会话 ID".into()
                    } else {
                        create_out.clone()
                    },
                    Some(create_out),
                ));
            };

            for (i, it) in items.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = self.run_pm(
                        device,
                        root_mode,
                        &format!("pm install-abandon {sid}"),
                        30_000,
                        None,
                    );
                    return Err(("已取消".into(), "安装已被用户取消。".into(), None));
                }
                emit(
                    InstallStage::Installing,
                    100,
                    true,
                    format!("正在写入分包 {} / {}…", i + 1, items.len()),
                    Some(format!("pm install-write -S {} {sid} {}", it.actual_size, it.name)),
                    None,
                    None,
                );
                let w = self.run_pm(
                    device,
                    root_mode,
                    &format!(
                        "pm install-write -S {} {sid} {} {remote_dir}/{}",
                        it.actual_size, it.name, it.name
                    ),
                    180_000,
                    Some(&cancel),
                );
                let w_out = format!("{}\n{}", w.stdout, w.stderr).trim().to_string();
                if cancel.load(Ordering::Relaxed) || !has_success_word(&w.stdout) {
                    let _ = self.run_pm(
                        device,
                        root_mode,
                        &format!("pm install-abandon {sid}"),
                        30_000,
                        None,
                    );
                    if cancel.load(Ordering::Relaxed) {
                        return Err(("已取消".into(), "安装已被用户取消。".into(), Some(w_out)));
                    }
                    let (t, d) = translate_install_error(&w_out);
                    return Err((t, d, Some(w_out)));
                }
            }

            emit(
                InstallStage::Installing,
                100,
                true,
                "正在提交安装…".into(),
                None,
                None,
                None,
            );
            let commit = self.run_pm(
                device,
                root_mode,
                &format!("pm install-commit {sid}"),
                300_000,
                Some(&cancel),
            );
            let commit_out = format!("{}\n{}", commit.stdout, commit.stderr)
                .trim()
                .to_string();

            if cancel.load(Ordering::Relaxed) {
                let _ = self.run_pm(
                    device,
                    root_mode,
                    &format!("pm install-abandon {sid}"),
                    30_000,
                    None,
                );
                return Err(("已取消".into(), "安装已被用户取消。".into(), Some(commit_out)));
            }
            if has_success_word(&commit.stdout) {
                Ok(commit_out)
            } else {
                let _ = self.run_pm(
                    device,
                    root_mode,
                    &format!("pm install-abandon {sid}"),
                    30_000,
                    None,
                );
                let (t, d) = translate_install_error(&commit_out);
                Err((t, d, Some(commit_out)))
            }
        };

        let mut forced_uninstall = false;
        let commit_out = match run_session(use_root) {
            Ok(out) => out,
            Err((t, d, raw)) => {
                let raw_text = raw.as_deref().unwrap_or("");
                if !cancel.load(Ordering::Relaxed)
                    && options.root_install
                    && options.root_force_uninstall
                    && use_root
                    && is_signature_or_downgrade_conflict(raw_text)
                {
                    if let Some(pkg) = apk.package_name.as_deref() {
                        emit(
                            InstallStage::Installing,
                            100,
                            true,
                            "签名冲突，正在卸载旧版本…".into(),
                            None,
                            None,
                            None,
                        );
                        let (un_ok, un_out) = self.force_uninstall(device, pkg);
                        if un_ok {
                            forced_uninstall = true;
                            match run_session(true) {
                                Ok(out2) => out2,
                                Err((t2, d2, raw2)) => {
                                    self.cleanup_dir(device, &remote_dir);
                                    let _ = fs::remove_dir_all(&tmp_dir);
                                    return fail(&t2, d2, raw2);
                                }
                            }
                        } else {
                            self.cleanup_dir(device, &remote_dir);
                            let _ = fs::remove_dir_all(&tmp_dir);
                            return fail(&t, d, Some(format!("{raw_text}\n[卸载失败] {un_out}")));
                        }
                    } else {
                        self.cleanup_dir(device, &remote_dir);
                        let _ = fs::remove_dir_all(&tmp_dir);
                        return fail(&t, d, raw);
                    }
                } else {
                    self.cleanup_dir(device, &remote_dir);
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return fail(&t, d, raw);
                }
            }
        };

        let final_out = if forced_uninstall {
            format!("已强制卸载旧版本并重新安装（旧版本的应用数据已被清除）\n{commit_out}")
        } else {
            commit_out
        };

        // 4) 推送 OBB 数据（带安全包名校验、取消与错误检查）
        if !bundle.obb_files.is_empty() {
            if let Some(safe_pkg) = apk.package_name.as_deref().and_then(sanitize_package_name) {
                emit(
                    InstallStage::Cleaning,
                    100,
                    true,
                    format!("正在推送 {} 个 OBB 数据文件…", bundle.obb_files.len()),
                    None,
                    None,
                    None,
                );
                let obb_dir = format!("/sdcard/Android/obb/{safe_pkg}");
                let _ = self.adb.shell_on(
                    device,
                    &format!("mkdir -p {}", shell_single_quote(&obb_dir)),
                    15_000,
                    Some(&cancel),
                );
                if let Ok(mut ex) = BundleExtractor::open(&apk.file_path, &tmp_dir) {
                    for obb in &bundle.obb_files {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let fname: String = obb
                            .entry_name
                            .rsplit('/')
                            .next()
                            .unwrap_or("data.obb")
                            .chars()
                            .map(|c| {
                                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        if let Ok(local) = ex.extract(&obb.entry_name, Some(&format!("obb_{fname}")))
                        {
                            let r = self.adb.exec_on(
                                device,
                                &[
                                    "push".into(),
                                    local.to_string_lossy().into_owned(),
                                    format!("{obb_dir}/{fname}"),
                                ],
                                600_000,
                                Some(&cancel),
                            );
                            if r.code != Some(0) && !cancel.load(Ordering::Relaxed) {
                                self.cleanup_dir(device, &remote_dir);
                                let _ = fs::remove_dir_all(&tmp_dir);
                                return fail(
                                    "推送 OBB 数据失败",
                                    r.stderr.trim().to_string(),
                                    Some(final_out),
                                );
                            }
                        }
                    }
                }
            }
        }

        // 5) 清理远端与本地临时文件
        if options.auto_cleanup {
            emit(
                InstallStage::Cleaning,
                100,
                true,
                "正在清理临时文件…".into(),
                None,
                None,
                None,
            );
            self.cleanup_dir(device, &remote_dir);
        }
        let _ = fs::remove_dir_all(&tmp_dir);

        if options.launch_after_install {
            if let Some(pkg) = apk.package_name.as_deref() {
                let _ = self.launch(device, pkg);
            }
        }

        emit(
            InstallStage::Success,
            100,
            false,
            "安装成功".into(),
            None,
            None,
            None,
        );
        InstallResult {
            task_id: task_id.to_string(),
            ok: true,
            stage: InstallStage::Success,
            error_title: None,
            error_detail: None,
            raw_output: Some(final_out),
            package_name: apk.package_name.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
        }
    }
}
