//! Winstall CLI — 纯 Rust 极速 Android 应用安装与诊断命令行工具。

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use winstall_core::{
    evaluate_compat, format_bytes, format_duration_ms, parse_apk, AdbManager, AppAction,
    AppManager, CompatLevel, InstallOptions, Installer,
};

fn print_usage() {
    println!(
        "Winstall v{} — 纯 Rust 极速 Android 应用安装器\n\n\
         用法:\n  \
           winstall-cli devices [--json]                 列出并识别所有已连接设备\n  \
           winstall-cli inspect <文件> [--json]          解析 .apk/.apks/.xapk/.apkm 元信息\n  \
           winstall-cli compat <文件> [-d <设备ID>]      对安装包与目标设备执行兼容性预检\n  \
           winstall-cli install <文件> [选项]            安装安装包到设备\n  \
           winstall-cli apps [-d <设备ID>] [--user]      列出设备上已安装的应用\n  \
           winstall-cli app <动作> <包名> [-d <设备ID>]  执行 launch/stop/disable/enable/clear/uninstall\n  \
           winstall-cli repair                           自动重置并修复 ADB 服务\n\n\
         安装选项:\n  \
           -d <设备ID>       指定目标设备（默认取第一台已连接设备）\n  \
           --no-replace      关闭覆盖安装 (-r)\n  \
           --no-grant        关闭自动授予权限 (-g)\n  \
           --downgrade       允许版本降级 (-d)\n  \
           --test            允许测试包 (-t)\n  \
           --launch          安装后自动启动\n  \
           --keep-tmp        保留设备端临时文件\n  \
           --root            通过 su 以 root 身份安装\n  \
           --force-uninstall 签名冲突时通过 root 卸载旧版后重装（需配合 --root）",
        env!("CARGO_PKG_VERSION")
    );
}

fn init_adb() -> Result<Arc<AdbManager>, String> {
    let adb = Arc::new(AdbManager::new());
    if !adb.ensure_server() {
        let st = adb.get_status();
        return Err(st
            .last_error
            .unwrap_or_else(|| "无法启动 ADB 服务".to_string()));
    }
    Ok(adb)
}

fn pick_device(adb: &Arc<AdbManager>, wanted: Option<&str>) -> Result<winstall_core::DeviceInfo, String> {
    let devs = adb.refresh_devices();
    for d in &devs {
        adb.enrich_device(&d.id);
    }
    let enriched = adb.get_devices();
    if enriched.is_empty() {
        return Err("未检测到任何 Android 设备".into());
    }
    if let Some(id) = wanted {
        enriched
            .into_iter()
            .find(|d| d.id == id || d.serial == id)
            .ok_or_else(|| format!("找不到设备：{id}"))
    } else {
        Ok(enriched.into_iter().next().unwrap())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::SUCCESS;
    };

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "inspect" => {
            let Some(path) = args.get(1) else {
                eprintln!("错误：请提供安装包路径");
                return ExitCode::FAILURE;
            };
            let json_mode = args.iter().any(|a| a == "--json");
            let info = parse_apk(PathBuf::from(path));
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&info).unwrap());
                return if info.is_usable() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            println!("文件:   {} ({})", info.file_name, format_bytes(info.file_size));
            println!("类型:   {}", info.bundle_kind.label());
            println!("应用名: {}", info.app_label.as_deref().unwrap_or("—"));
            println!("包名:   {}", info.package_name.as_deref().unwrap_or("—"));
            println!(
                "版本:   {} ({})",
                info.version_name.as_deref().unwrap_or("—"),
                info.version_code
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into())
            );
            println!(
                "SDK:    min={} / target={} / compile={}",
                info.min_sdk.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                info.target_sdk.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                info.compile_sdk.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
            );
            println!(
                "ABI:    {}",
                if info.native_abis.is_empty() {
                    "纯 Java/Kotlin（无 native 库）".into()
                } else {
                    info.native_abis.join(", ")
                }
            );
            if let Some(b) = &info.bundle {
                println!("分包:   共 {} 个，OBB {} 个", b.splits.len(), b.obb_files.len());
                for s in &b.splits {
                    println!(
                        "  - {:<36} {:>8}  {:?}{}",
                        s.entry_name,
                        format_bytes(s.raw_size),
                        s.kind,
                        s.abi.as_deref().map(|a| format!(" ({a})")).unwrap_or_default()
                    );
                }
            }
            if let Some(err) = &info.parse_error {
                eprintln!("解析错误: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        "devices" => {
            let json_mode = args.iter().any(|a| a == "--json");
            let adb = match init_adb() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ADB 初始化失败：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let devs = adb.refresh_devices();
            for d in &devs {
                adb.enrich_device(&d.id);
            }
            let enriched = adb.get_devices();
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&enriched).unwrap());
                return ExitCode::SUCCESS;
            }
            if enriched.is_empty() {
                println!("未检测到任何 Android 设备。");
                return ExitCode::SUCCESS;
            }
            for d in enriched {
                println!(
                    "[{}] {}  状态={}  Android {} (API {})  {}  ABI=[{}]  剩余={}",
                    d.id,
                    d.display_name(),
                    d.state.label(),
                    d.android_release.as_deref().unwrap_or("?"),
                    d.sdk_int.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
                    d.bitness.label(),
                    d.abi_list.join(","),
                    d.storage_free_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "—".into())
                );
            }
            ExitCode::SUCCESS
        }
        "compat" => {
            let Some(path) = args.get(1) else {
                eprintln!("错误：请提供安装包路径");
                return ExitCode::FAILURE;
            };
            let wanted = flag_value(&args, "-d");
            let adb = match init_adb() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ADB 初始化失败：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let dev = match pick_device(&adb, wanted.as_deref()) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let apk = parse_apk(PathBuf::from(path));
            let report = evaluate_compat(Some(&apk), Some(&dev));
            println!("结论: {} (可安装={})", report.headline, report.installable);
            for i in &report.issues {
                let tag = match i.level {
                    CompatLevel::Error => "ERR ",
                    CompatLevel::Warning => "WARN",
                    CompatLevel::Ok => "OK  ",
                    CompatLevel::Info => "INFO",
                };
                println!("  [{tag}] {} — {}", i.title, i.detail);
            }
            if report.installable {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "install" => {
            let Some(path) = args.get(1) else {
                eprintln!("错误：请提供安装包路径");
                return ExitCode::FAILURE;
            };
            let wanted = flag_value(&args, "-d");
            let adb = match init_adb() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ADB 初始化失败：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let dev = match pick_device(&adb, wanted.as_deref()) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let apk = parse_apk(PathBuf::from(path));
            let report = evaluate_compat(Some(&apk), Some(&dev));
            if !report.installable {
                eprintln!("兼容性检查未通过：{}", report.headline);
                for i in report.issues.iter().filter(|i| i.level == CompatLevel::Error) {
                    eprintln!("  - {}：{}", i.title, i.detail);
                }
                return ExitCode::FAILURE;
            }
            let root = args.iter().any(|a| a == "--root");
            let opts = InstallOptions {
                replace: !args.iter().any(|a| a == "--no-replace"),
                grant_all: !args.iter().any(|a| a == "--no-grant"),
                allow_downgrade: args.iter().any(|a| a == "--downgrade"),
                allow_test: args.iter().any(|a| a == "--test"),
                launch_after_install: args.iter().any(|a| a == "--launch"),
                auto_cleanup: !args.iter().any(|a| a == "--keep-tmp"),
                root_install: root,
                root_force_uninstall: root && args.iter().any(|a| a == "--force-uninstall"),
            };
            let installer = Installer::new(Arc::clone(&adb));
            let cancel = Arc::new(AtomicBool::new(false));
            let res = installer.install(&dev, &apk, &opts, cancel, |p| {
                if p.indeterminate {
                    println!("  [{:?}] {}", p.stage, p.message);
                } else {
                    println!("  [{:?}] {:>3}%  {}", p.stage, p.percent, p.message);
                }
            });
            if res.ok {
                println!("安装成功，耗时 {}", format_duration_ms(res.duration_ms));
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "安装失败：{} — {}",
                    res.error_title.as_deref().unwrap_or("未知错误"),
                    res.error_detail.as_deref().unwrap_or("")
                );
                ExitCode::FAILURE
            }
        }
        "apps" => {
            let wanted = flag_value(&args, "-d");
            let user_only = args.iter().any(|a| a == "--user");
            let adb = match init_adb() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ADB 初始化失败：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let dev = match pick_device(&adb, wanted.as_deref()) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let apps = AppManager::new(adb).list(&dev);
            for a in apps.into_iter().filter(|a| !user_only || !a.is_system) {
                println!(
                    "{} {:<44} v{}{}",
                    if a.is_system { "[系统]" } else { "[用户]" },
                    a.package_name,
                    a.version_code
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".into()),
                    if a.is_disabled { " (已停用)" } else { "" }
                );
            }
            ExitCode::SUCCESS
        }
        "app" => {
            let (Some(act_str), Some(pkg)) = (args.get(1), args.get(2)) else {
                eprintln!("用法：winstall-cli app <launch|stop|disable|enable|clear|uninstall> <包名>");
                return ExitCode::FAILURE;
            };
            let action = match act_str.as_str() {
                "launch" => AppAction::Launch,
                "stop" => AppAction::ForceStop,
                "disable" => AppAction::Disable,
                "enable" => AppAction::Enable,
                "clear" => AppAction::ClearData,
                "uninstall" => AppAction::Uninstall,
                _ => {
                    eprintln!("不支持的操作：{act_str}");
                    return ExitCode::FAILURE;
                }
            };
            let wanted = flag_value(&args, "-d");
            let adb = match init_adb() {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("ADB 初始化失败：{e}");
                    return ExitCode::FAILURE;
                }
            };
            let dev = match pick_device(&adb, wanted.as_deref()) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let res = AppManager::new(adb).run(&dev, pkg, action);
            println!("{} ({}): {}", res.package_name, if res.ok { "成功" } else { "失败" }, res.message);
            if res.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "repair" => {
            let adb = Arc::new(AdbManager::new());
            let ok = adb.repair();
            let st = adb.get_status();
            for log in &st.logs {
                println!("  [{:?}] {} {}", log.level, log.title, log.detail.as_deref().unwrap_or(""));
            }
            if ok {
                println!("ADB 服务已就绪（端口 {}）", st.server_port);
                ExitCode::SUCCESS
            } else {
                eprintln!("修复失败：{}", st.last_error.as_deref().unwrap_or("未知错误"));
                ExitCode::FAILURE
            }
        }
        other => {
            eprintln!("未知子命令：{other}");
            print_usage();
            ExitCode::FAILURE
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}
