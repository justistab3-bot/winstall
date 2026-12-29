//! 安装前兼容性预检引擎。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. 设备处于 `Connecting` 状态时 `installable = false`，不再矛盾地报告「可以安装」。
//! 2. 设备刚连接尚未完成 `enriched` 时跳过 ABI / SDK / 存储报错，不再闪现误导性的红色「CPU 架构不匹配」。
//! 3. 存储空间预估包含 XAPK 的 OBB 数据体积。
//! 4. 补全 Android API 6 (2.0.1) 与 API 12 (3.1) 版本表。

use std::collections::HashSet;

use crate::bundle::{select_splits, SplitSelectContext, SplitSelection};
use crate::types::{
    format_bytes, ApkInfo, ArchBitness, CompatIssue, CompatLevel, CompatReport, DeviceInfo,
    DeviceState, SplitKind,
};

pub fn android_version_str(sdk: u32) -> Option<&'static str> {
    Some(match sdk {
        1 => "1.0",
        2 => "1.1",
        3 => "1.5",
        4 => "1.6",
        5 => "2.0",
        6 => "2.0.1",
        7 => "2.1",
        8 => "2.2",
        9 => "2.3",
        10 => "2.3.3",
        11 => "3.0",
        12 => "3.1",
        13 => "3.2",
        14 => "4.0",
        15 => "4.0.3",
        16 => "4.1",
        17 => "4.2",
        18 => "4.3",
        19 => "4.4",
        20 => "4.4W",
        21 => "5.0",
        22 => "5.1",
        23 => "6.0",
        24 => "7.0",
        25 => "7.1",
        26 => "8.0",
        27 => "8.1",
        28 => "9",
        29 => "10",
        30 => "11",
        31 => "12",
        32 => "12L",
        33 => "13",
        34 => "14",
        35 => "15",
        36 => "16",
        _ => return None,
    })
}

pub fn describe_sdk(sdk: Option<u32>, release: Option<&str>) -> String {
    match sdk {
        None => match release.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => format!("Android {r}"),
            None => "未知系统".into(),
        },
        Some(n) => {
            let v = release
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| android_version_str(n));
            match v {
                Some(ver) => format!("Android {ver} (API {n})"),
                None => format!("API {n}"),
            }
        }
    }
}

pub fn abi_label(abi: &str) -> &str {
    match abi {
        "arm64-v8a" => "ARM 64 位",
        "armeabi-v7a" => "ARM 32 位",
        "armeabi" => "ARM 32 位 (旧)",
        "x86_64" => "x86 64 位",
        "x86" => "x86 32 位",
        "mips64" => "MIPS 64 位",
        "mips" => "MIPS 32 位",
        "riscv64" => "RISC-V 64 位",
        other => other,
    }
}

pub fn is_64bit_abi(abi: &str) -> bool {
    let lower = abi.to_ascii_lowercase();
    lower.contains("arm64")
        || lower.contains("x86_64")
        || lower.contains("mips64")
        || lower.contains("riscv64")
        || lower.ends_with("64")
}

const ABI_RANK: &[&str] = &[
    "arm64-v8a",
    "armeabi-v7a",
    "armeabi",
    "x86_64",
    "x86",
    "mips64",
    "mips",
    "riscv64",
];

fn abi_rank(abi: &str) -> usize {
    ABI_RANK
        .iter()
        .position(|&a| a.eq_ignore_ascii_case(abi))
        .unwrap_or(99)
}

fn abi_fallbacks(abi: &str) -> &'static [&'static str] {
    match abi.to_ascii_lowercase().as_str() {
        "armeabi" => &["armeabi-v7a", "arm64-v8a"],
        "x86" => &["x86_64"],
        "mips" => &["mips64"],
        _ => &[],
    }
}

/// 在设备支持的 ABI 中为 APK 挑一个最合适的（64 位优先，支持历史回退）
pub fn pick_matched_abi(apk_abis: &[String], device_abis: &[String]) -> Option<String> {
    if apk_abis.is_empty() || device_abis.is_empty() {
        return None;
    }
    let dev: HashSet<String> = device_abis.iter().map(|s| s.to_ascii_lowercase()).collect();

    let mut direct: Vec<&String> = apk_abis
        .iter()
        .filter(|a| dev.contains(&a.to_ascii_lowercase()))
        .collect();
    if !direct.is_empty() {
        direct.sort_by_key(|a| abi_rank(a));
        return Some(direct[0].clone());
    }

    for abi in apk_abis {
        if abi_fallbacks(abi).iter().any(|&fb| dev.contains(fb)) {
            return Some(abi.clone());
        }
    }
    None
}

pub fn selection_for(apk: &ApkInfo, device: Option<&DeviceInfo>) -> Option<SplitSelection> {
    let bundle = apk.bundle.as_ref()?;
    if bundle.splits.is_empty() {
        return None;
    }
    let empty: Vec<String> = Vec::new();
    let ctx = SplitSelectContext {
        abi_list: device.map(|d| d.abi_list.as_slice()).unwrap_or(&empty),
        density_dpi: device.and_then(|d| d.density_dpi),
        locale: device.and_then(|d| d.locale.as_deref()),
    };
    Some(select_splits(&bundle.splits, &ctx))
}

fn describe_selection(sel: &SplitSelection, device: &DeviceInfo) -> String {
    let picked: Vec<_> = sel.splits.iter().filter(|s| s.selected).collect();
    let mut parts = Vec::new();

    let has_base = picked.iter().any(|s| s.kind == SplitKind::Base);
    if has_base {
        parts.push("base（主体）".to_string());
    }

    let abis: Vec<&str> = picked
        .iter()
        .filter(|s| s.kind == SplitKind::Abi)
        .filter_map(|s| s.abi.as_deref())
        .collect();
    if !abis.is_empty() {
        let dev_abis = if device.abi_list.is_empty() {
            "未知".to_string()
        } else {
            device.abi_list.join("、")
        };
        parts.push(format!("{}（架构，设备支持 {dev_abis}）", abis.join("、")));
    }

    let dens: Vec<&str> = picked
        .iter()
        .filter(|s| s.kind == SplitKind::Density)
        .filter_map(|s| s.config.as_deref())
        .collect();
    if !dens.is_empty() {
        let dpi_txt = device
            .density_dpi
            .map(|d| format!(" {d}dpi"))
            .unwrap_or_default();
        parts.push(format!("{}（屏幕密度{dpi_txt}）", dens.join("、")));
    }

    let lang_cnt = picked
        .iter()
        .filter(|s| s.kind == SplitKind::Language)
        .count();
    if lang_cnt > 0 {
        parts.push(format!("{lang_cnt} 个语言包"));
    }

    let accounted = usize::from(has_base) + abis.len() + dens.len() + lang_cnt;
    let others = picked.len().saturating_sub(accounted);
    if others > 0 {
        parts.push(format!("{others} 个其他分包"));
    }

    let skipped = sel.splits.len().saturating_sub(picked.len());
    let tail = if skipped > 0 {
        format!("，已跳过 {skipped} 个与设备不匹配的分包")
    } else {
        String::new()
    };
    format!("包含 {}{tail}。", parts.join("、"))
}

pub fn evaluate_compat(apk: Option<&ApkInfo>, device: Option<&DeviceInfo>) -> CompatReport {
    let mut issues = Vec::new();

    let Some(apk) = apk else {
        return CompatReport {
            installable: false,
            level: CompatLevel::Info,
            headline: "请选择或拖入 APK / APKS / XAPK / APKM 安装包".into(),
            issues,
            matched_abi: None,
        };
    };

    if let Some(err) = &apk.parse_error {
        if apk.package_name.is_none() {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "parse-failed".into(),
                title: "安装包无法解析".into(),
                detail: err.clone(),
            });
        }
    }

    let Some(device) = device else {
        issues.push(CompatIssue {
            level: CompatLevel::Info,
            code: "no-device".into(),
            title: "未检测到设备".into(),
            detail: "请用 USB 连接 Android 设备，并确认已开启「USB 调试」。".into(),
        });
        let mut r = finish(issues, None);
        r.installable = false;
        r.headline = "等待连接设备".into();
        return r;
    };

    match device.state {
        DeviceState::Unauthorized => issues.push(CompatIssue {
            level: CompatLevel::Error,
            code: "unauthorized".into(),
            title: "设备未授权".into(),
            detail: "请在设备屏幕上点击「允许 USB 调试」，勾选「一律允许」后重试。".into(),
        }),
        DeviceState::Offline => issues.push(CompatIssue {
            level: CompatLevel::Error,
            code: "offline".into(),
            title: "设备离线".into(),
            detail: "设备连接状态异常，可点击「修复连接」重新握手，或重新插拔 USB。".into(),
        }),
        DeviceState::Connecting => {
            issues.push(CompatIssue {
                level: CompatLevel::Warning,
                code: "connecting".into(),
                title: "正在与设备握手".into(),
                detail: "请稍候，正在建立连接并读取设备信息…".into(),
            });
            let mut r = finish(issues, None);
            r.installable = false;
            r.headline = "正在连接设备…".into();
            return r;
        }
        DeviceState::Device => {}
        other => issues.push(CompatIssue {
            level: CompatLevel::Error,
            code: "not-ready".into(),
            title: "设备当前不可安装".into(),
            detail: format!("设备状态为 {}，请切换到正常系统后重试。", other.label()),
        }),
    }

    // 修复：设备尚未完成富化时，不要拿空的 abi_list 去判「CPU 架构不匹配」
    if device.state == DeviceState::Device && !device.enriched {
        issues.push(CompatIssue {
            level: CompatLevel::Info,
            code: "enriching".into(),
            title: "正在读取设备信息".into(),
            detail: "正在获取 Android 版本、CPU 架构与剩余存储…".into(),
        });
        let mut r = finish(issues, None);
        r.installable = false;
        r.headline = "正在检测设备兼容性…".into();
        return r;
    }

    /* ------------------------- 系统版本 ------------------------- */
    if let (Some(dev_sdk), Some(min_sdk)) = (device.sdk_int, apk.min_sdk) {
        if min_sdk > dev_sdk {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "min-sdk".into(),
                title: "系统版本过低，无法安装".into(),
                detail: format!(
                    "该安装包要求 {}（minSdk {min_sdk}），当前设备为 {}。至少需要升级到 {} 才能安装。",
                    describe_sdk(Some(min_sdk), None),
                    describe_sdk(Some(dev_sdk), device.android_release.as_deref()),
                    describe_sdk(Some(min_sdk), None)
                ),
            });
        } else {
            issues.push(CompatIssue {
                level: CompatLevel::Ok,
                code: "min-sdk-ok".into(),
                title: "系统版本满足要求".into(),
                detail: format!(
                    "要求 {} 及以上，当前 {}。",
                    describe_sdk(Some(min_sdk), None),
                    describe_sdk(Some(dev_sdk), device.android_release.as_deref())
                ),
            });
        }
    }

    /* ------------------------- targetSdk 风险 ------------------------- */
    if let (Some(dev_sdk), Some(target_sdk)) = (device.sdk_int, apk.target_sdk) {
        if dev_sdk >= 34 && target_sdk < 23 {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "target-sdk-blocked".into(),
                title: "系统禁止安装该应用".into(),
                detail: format!(
                    "Android 14 及以上已禁止安装 targetSdk 低于 23 的应用，该包 targetSdk 为 {target_sdk}。请改用适配过的版本。"
                ),
            });
        } else if dev_sdk >= 26 && target_sdk < 26 {
            issues.push(CompatIssue {
                level: CompatLevel::Warning,
                code: "target-sdk-low".into(),
                title: "targetSdk 偏低，可能无法正常运行".into(),
                detail: format!(
                    "该包 targetSdk 为 {target_sdk}，在 {} 上可能因后台限制、权限模型变化而异常。",
                    describe_sdk(Some(dev_sdk), device.android_release.as_deref())
                ),
            });
        } else if dev_sdk >= 33 && target_sdk < 31 {
            issues.push(CompatIssue {
                level: CompatLevel::Info,
                code: "target-sdk-info".into(),
                title: "未适配新版通知权限".into(),
                detail: format!(
                    "targetSdk {target_sdk} 低于 31，在 Android 13+ 上通知可能不会主动弹出授权。"
                ),
            });
        }
    }

    /* ------------------------- CPU 架构 ------------------------- */
    let mut matched_abi: Option<String> = None;
    let bundle_sel = selection_for(apk, Some(device));

    if let Some(sel) = &bundle_sel {
        matched_abi = sel.matched_abi.clone();
        if let Some(err) = &sel.error {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "bundle-no-abi".into(),
                title: "分包与设备架构不匹配".into(),
                detail: err.clone(),
            });
        } else {
            let picked = sel.splits.iter().filter(|s| s.selected).count();
            issues.push(CompatIssue {
                level: CompatLevel::Ok,
                code: "bundle-splits".into(),
                title: format!("分包安装（已为当前设备选择 {picked} / {} 个）", sel.splits.len()),
                detail: describe_selection(sel, device),
            });
            if let Some(warn) = &sel.warning {
                issues.push(CompatIssue {
                    level: CompatLevel::Warning,
                    code: "bundle-warning".into(),
                    title: "分包选择有降级".into(),
                    detail: warn.clone(),
                });
            }
        }
    } else if apk.has_native_libs && !apk.native_abis.is_empty() {
        matched_abi = pick_matched_abi(&apk.native_abis, &device.abi_list);
        let apk_64_only = apk.native_abis.iter().all(|a| is_64bit_abi(a));
        let apk_32_only = apk.native_abis.iter().all(|a| !is_64bit_abi(a));

        if let Some(m) = &matched_abi {
            let bits = if is_64bit_abi(m) { "64 位" } else { "32 位" };
            issues.push(CompatIssue {
                level: CompatLevel::Ok,
                code: "abi-ok".into(),
                title: format!("CPU 架构兼容（{bits}）"),
                detail: format!(
                    "安装包包含 {}，将使用 {m}（{}）运行。",
                    apk.native_abis.join("、"),
                    abi_label(m)
                ),
            });
        } else if device.bitness == ArchBitness::Bit32 && apk_64_only {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "abi-64-only".into(),
                title: "该安装包仅支持 64 位，当前设备为 32 位".into(),
                detail: format!(
                    "安装包只包含 64 位库（{}），而设备 {} 是纯 32 位（{}），无法运行。请下载 32 位版本（通常是 armeabi-v7a）。",
                    apk.native_abis.join("、"),
                    device.display_name(),
                    if device.abi_list.is_empty() { "未知".to_string() } else { device.abi_list.join("、") }
                ),
            });
        } else if device.bitness == ArchBitness::Bit64 && apk_32_only {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "abi-32-only".into(),
                title: "该安装包仅支持 32 位，当前设备为纯 64 位".into(),
                detail: format!(
                    "安装包只包含 32 位库（{}），设备仅支持 {}，无法运行。请下载 64 位版本。",
                    apk.native_abis.join("、"),
                    device.abi_list.join("、")
                ),
            });
        } else {
            issues.push(CompatIssue {
                level: CompatLevel::Error,
                code: "abi-mismatch".into(),
                title: "CPU 架构不匹配".into(),
                detail: format!(
                    "安装包包含 {}，设备支持 {}，两者没有交集。",
                    apk.native_abis.join("、"),
                    if device.abi_list.is_empty() { "未知".to_string() } else { device.abi_list.join("、") }
                ),
            });
        }
    } else if !apk.has_native_libs && apk.package_name.is_some() {
        issues.push(CompatIssue {
            level: CompatLevel::Ok,
            code: "no-native".into(),
            title: "纯 Java / Kotlin 应用".into(),
            detail: "不含 native 库，32 位与 64 位设备均可安装运行。".into(),
        });
    }

    /* ------------------------- 存储空间（含 OBB） ------------------------- */
    let obb_bytes: u64 = apk
        .bundle
        .as_ref()
        .map(|b| b.obb_files.iter().map(|o| o.raw_size).sum())
        .unwrap_or(0);
    let transfer_bytes: u64 = match &bundle_sel {
        Some(sel) => {
            sel.splits
                .iter()
                .filter(|s| s.selected)
                .map(|s| s.raw_size)
                .sum::<u64>()
                .saturating_add(obb_bytes)
        }
        None => apk.file_size,
    };

    if let Some(free) = device.storage_free_bytes {
        if transfer_bytes > 0 {
            let need = transfer_bytes.saturating_mul(3);
            if free < need {
                issues.push(CompatIssue {
                    level: CompatLevel::Warning,
                    code: "storage".into(),
                    title: "存储空间可能不足".into(),
                    detail: format!(
                        "设备剩余 {}，待安装数据 {}，安装过程预计需要约 {}。",
                        format_bytes(free),
                        format_bytes(transfer_bytes),
                        format_bytes(need)
                    ),
                });
            }
        }
    }

    /* ------------------------- 其他提醒 ------------------------- */
    if apk.is_split && apk.bundle.is_none() {
        issues.push(CompatIssue {
            level: CompatLevel::Warning,
            code: "split-apk".into(),
            title: "这可能是单独的配置分包（Split APK）".into(),
            detail: "该包缺少 base 或标记了 isSplitRequired，单独安装可能失败，需要一并提供其他分包。".into(),
        });
    }
    if apk.test_only {
        issues.push(CompatIssue {
            level: CompatLevel::Info,
            code: "test-only".into(),
            title: "测试版安装包".into(),
            detail: "该包标记为 testOnly，安装时需开启「允许测试包」，否则会被系统拒绝。".into(),
        });
    }

    finish(issues, matched_abi)
}

fn finish(mut issues: Vec<CompatIssue>, matched_abi: Option<String>) -> CompatReport {
    let level = issues
        .iter()
        .map(|i| i.level)
        .max()
        .unwrap_or(CompatLevel::Ok);
    let error_count = issues
        .iter()
        .filter(|i| i.level == CompatLevel::Error)
        .count();
    let installable = error_count == 0;

    let headline = if !installable {
        if error_count > 1 {
            format!("存在 {error_count} 项问题，无法安装")
        } else {
            "无法安装".into()
        }
    } else if level == CompatLevel::Warning {
        "可以安装，但需注意".into()
    } else {
        "兼容性检查通过".into()
    };

    issues.sort_by_key(|i| match i.level {
        CompatLevel::Error => 0u8,
        CompatLevel::Warning => 1,
        CompatLevel::Ok => 2,
        CompatLevel::Info => 3,
    });

    CompatReport {
        installable,
        level,
        headline,
        issues,
        matched_abi,
    }
}
