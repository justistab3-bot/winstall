//! 真实运行界面截图生成器（仅在 `--features capture` 时编译，不进发布版二进制）。
//!
//! 通过 `eframe` 真实渲染完整 GPU 画面并使用 `ViewportCommand::Screenshot` 捕获像素级无损 PNG。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use winstall_core::{
    AdbLogEntry, AdbLogLevel, AdbSource, AdbStatus, ApkInfo, ArchBitness, BundleInfo, BundleKind,
    DeviceInfo, DeviceState, IconRgba, InstallProgress, InstallStage, InstalledApp, SplitApk,
    SplitKind, ThemeMode,
};

use crate::theme::apply_theme;
use crate::{AppFilter, WinstallApp};

pub struct CaptureDriver {
    out_dir: PathBuf,
    step: usize,
    frames_in_step: u32,
    waiting_shot: bool,
}

const SHOTS: &[&str] = &[
    "01-dark-main.png",
    "02-light-compat.png",
    "03-installing-logs.png",
    "04-app-manager.png",
];

impl CaptureDriver {
    pub fn from_env() -> Option<Self> {
        let dir = std::env::var_os("WINSTALL_CAPTURE_DIR")?;
        let out_dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&out_dir);
        Some(Self {
            out_dir,
            step: 0,
            frames_in_step: 0,
            waiting_shot: false,
        })
    }
}

fn make_gradient_icon(top: [u8; 3], bot: [u8; 3], badge: [u8; 3]) -> IconRgba {
    let size = 96u32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let half = size as f32 * 0.5;
    for y in 0..size {
        let ty = y as f32 / (size - 1) as f32;
        for x in 0..size {
            let dx = x as f32 - half;
            let dy = y as f32 - half;
            let dist = dx.hypot(dy);
            let idx = ((y * size + x) * 4) as usize;
            let in_center = dist < size as f32 * 0.24;
            let in_ring = dist >= size as f32 * 0.24 && dist < size as f32 * 0.30;
            if in_center {
                pixels[idx] = badge[0];
                pixels[idx + 1] = badge[1];
                pixels[idx + 2] = badge[2];
                pixels[idx + 3] = 255;
            } else if in_ring {
                pixels[idx] = 255;
                pixels[idx + 1] = 255;
                pixels[idx + 2] = 255;
                pixels[idx + 3] = 235;
            } else {
                pixels[idx] = (top[0] as f32 * (1.0 - ty) + bot[0] as f32 * ty) as u8;
                pixels[idx + 1] = (top[1] as f32 * (1.0 - ty) + bot[1] as f32 * ty) as u8;
                pixels[idx + 2] = (top[2] as f32 * (1.0 - ty) + bot[2] as f32 * ty) as u8;
                pixels[idx + 3] = 255;
            }
        }
    }
    IconRgba {
        width: size,
        height: size,
        pixels,
    }
}

fn demo_adb_status() -> AdbStatus {
    AdbStatus {
        available: true,
        adb_path: Some(PathBuf::from("/opt/android-sdk/platform-tools/adb")),
        source: Some(AdbSource::Sdk),
        client_version: Some("37.0.1-15733141".into()),
        server_version: Some("37.0.1-15733141".into()),
        server_port: 5037,
        port_conflict: false,
        version_conflict: false,
        busy: false,
        last_error: None,
        logs: vec![
            AdbLogEntry {
                id: 1,
                timestamp_secs: 1700000001,
                level: AdbLogLevel::Info,
                title: "已定位 adb：/opt/android-sdk/platform-tools/adb".into(),
                detail: Some("来源：Android SDK · 客户端 37.0.1-15733141".into()),
            },
            AdbLogEntry {
                id: 2,
                timestamp_secs: 1700000002,
                level: AdbLogLevel::Fixed,
                title: "检测到旧版 ADB 服务，已自动重启并恢复端口 5037".into(),
                detail: Some("track-devices --proto-text 实时监听已就绪".into()),
            },
        ],
    }
}

fn demo_device_flagship() -> DeviceInfo {
    let mut d = DeviceInfo::blank(
        "23116PN5BC".into(),
        "23116PN5BC".into(),
        false,
        DeviceState::Device,
        Some("Xiaomi 14".into()),
        Some("houji".into()),
        Some("houji".into()),
        Some("1".into()),
    );
    d.enriched = true;
    d.android_release = Some("14".into());
    d.sdk_int = Some(34);
    d.abi = Some("arm64-v8a".into());
    d.abi_list = vec!["arm64-v8a".into(), "armeabi-v7a".into(), "armeabi".into()];
    d.abi_list_64 = vec!["arm64-v8a".into()];
    d.abi_list_32 = vec!["armeabi-v7a".into(), "armeabi".into()];
    d.bitness = ArchBitness::Both;
    d.manufacturer = Some("Xiaomi".into());
    d.brand = Some("Xiaomi".into());
    d.density_dpi = Some(480);
    d.locale = Some("zh-CN".into());
    d.storage_free_bytes = Some(68_934_225_920);
    d.has_root = Some(true);
    d
}

fn demo_device_legacy32() -> DeviceInfo {
    let mut d = DeviceInfo::blank(
        "transport-2".into(),
        "(no serial number)".into(),
        true,
        DeviceState::Device,
        Some("K99 Pad (32-bit)".into()),
        Some("k99".into()),
        Some("k99".into()),
        Some("2".into()),
    );
    d.enriched = true;
    d.android_release = Some("5.1".into());
    d.sdk_int = Some(22);
    d.abi = Some("armeabi-v7a".into());
    d.abi_list = vec!["armeabi-v7a".into(), "armeabi".into()];
    d.abi_list_32 = vec!["armeabi-v7a".into(), "armeabi".into()];
    d.bitness = ArchBitness::Bit32;
    d.manufacturer = Some("Generic".into());
    d.density_dpi = Some(320);
    d.locale = Some("zh-CN".into());
    d.storage_free_bytes = Some(961_544_192);
    d.has_root = Some(false);
    d
}

fn demo_bundle_apk() -> ApkInfo {
    ApkInfo {
        file_path: PathBuf::from("/Downloads/WeChat_8.0.79.apks"),
        file_name: "WeChat_8.0.79.apks".into(),
        file_size: 321_703_936,
        package_name: Some("com.tencent.mm".into()),
        version_name: Some("8.0.79".into()),
        version_code: Some(2920),
        min_sdk: Some(24),
        target_sdk: Some(34),
        compile_sdk: Some(35),
        app_label: Some("微信".into()),
        icon: Some(make_gradient_icon([7, 193, 96], [5, 150, 75], [255, 255, 255])),
        native_abis: vec!["arm64-v8a".into()],
        has_native_libs: true,
        debuggable: false,
        test_only: false,
        is_split: false,
        permissions: Vec::new(),
        launchable_activity: None,
        parse_error: None,
        bundle_kind: BundleKind::Apks,
        bundle: Some(BundleInfo {
            kind: BundleKind::Apks,
            splits: vec![
                SplitApk {
                    entry_name: "base.apk".into(),
                    size: 165_000_000,
                    raw_size: 218_103_808,
                    kind: SplitKind::Base,
                    config: None,
                    abi: None,
                    selected: true,
                },
                SplitApk {
                    entry_name: "split_config.arm64_v8a.apk".into(),
                    size: 88_000_000,
                    raw_size: 149_946_368,
                    kind: SplitKind::Abi,
                    config: Some("arm64_v8a".into()),
                    abi: Some("arm64-v8a".into()),
                    selected: true,
                },
                SplitApk {
                    entry_name: "split_config.armeabi_v7a.apk".into(),
                    size: 74_000_000,
                    raw_size: 121_634_816,
                    kind: SplitKind::Abi,
                    config: Some("armeabi_v7a".into()),
                    abi: Some("armeabi-v7a".into()),
                    selected: false,
                },
                SplitApk {
                    entry_name: "split_config.xxhdpi.apk".into(),
                    size: 512_000,
                    raw_size: 702_464,
                    kind: SplitKind::Density,
                    config: Some("xxhdpi".into()),
                    abi: None,
                    selected: true,
                },
                SplitApk {
                    entry_name: "split_config.b+zh+Hans.apk".into(),
                    size: 1_800_000,
                    raw_size: 2_202_009,
                    kind: SplitKind::Language,
                    config: Some("b+zh+Hans".into()),
                    abi: None,
                    selected: true,
                },
                SplitApk {
                    entry_name: "split_config.fr.apk".into(),
                    size: 1_100_000,
                    raw_size: 1_310_720,
                    kind: SplitKind::Language,
                    config: Some("fr".into()),
                    abi: None,
                    selected: false,
                },
                SplitApk {
                    entry_name: "split_delivery.apk".into(),
                    size: 18_000_000,
                    raw_size: 23_068_672,
                    kind: SplitKind::Other,
                    config: None,
                    abi: None,
                    selected: true,
                },
            ],
            obb_files: Vec::new(),
            warning: None,
            error: None,
        }),
    }
}

fn demo_arm64_only_apk() -> ApkInfo {
    ApkInfo {
        file_path: PathBuf::from("/Downloads/Magisk-v28.1.apk"),
        file_name: "Magisk-v28.1.apk".into(),
        file_size: 12_897_484,
        package_name: Some("com.topjohnwu.magisk".into()),
        version_name: Some("28.1".into()),
        version_code: Some(28100),
        min_sdk: Some(23),
        target_sdk: Some(34),
        compile_sdk: Some(34),
        app_label: Some("Magisk".into()),
        icon: Some(make_gradient_icon([0, 175, 155], [0, 115, 108], [240, 255, 252])),
        native_abis: vec!["arm64-v8a".into()],
        has_native_libs: true,
        debuggable: false,
        test_only: false,
        is_split: false,
        permissions: Vec::new(),
        launchable_activity: None,
        parse_error: None,
        bundle_kind: BundleKind::Apk,
        bundle: None,
    }
}

fn demo_apps() -> Vec<InstalledApp> {
    vec![
        InstalledApp {
            package_name: "com.tencent.mm".into(),
            apk_path: Some("/data/app/com.tencent.mm/base.apk".into()),
            is_system: false,
            is_disabled: false,
            version_code: Some(2920),
            uid: Some(10241),
            label: Some("微信".into()),
            icon: Some(make_gradient_icon([7, 193, 96], [5, 150, 75], [255, 255, 255])),
        },
        InstalledApp {
            package_name: "com.eg.android.AlipayGphone".into(),
            apk_path: Some("/data/app/com.eg.android.AlipayGphone/base.apk".into()),
            is_system: false,
            is_disabled: false,
            version_code: Some(7200),
            uid: Some(10248),
            label: Some("支付宝".into()),
            icon: Some(make_gradient_icon([22, 119, 255], [10, 88, 210], [255, 255, 255])),
        },
        InstalledApp {
            package_name: "tv.danmaku.bili".into(),
            apk_path: Some("/data/app/tv.danmaku.bili/base.apk".into()),
            is_system: false,
            is_disabled: false,
            version_code: Some(8120300),
            uid: Some(10265),
            label: Some("哔哩哔哩".into()),
            icon: Some(make_gradient_icon([251, 114, 153], [228, 82, 126], [255, 255, 255])),
        },
        InstalledApp {
            package_name: "com.topjohnwu.magisk".into(),
            apk_path: Some("/data/app/com.topjohnwu.magisk/base.apk".into()),
            is_system: false,
            is_disabled: false,
            version_code: Some(28100),
            uid: Some(10290),
            label: Some("Magisk".into()),
            icon: Some(make_gradient_icon([0, 175, 155], [0, 115, 108], [240, 255, 252])),
        },
        InstalledApp {
            package_name: "com.github.android".into(),
            apk_path: Some("/data/app/com.github.android/base.apk".into()),
            is_system: false,
            is_disabled: false,
            version_code: Some(822),
            uid: Some(10301),
            label: Some("GitHub".into()),
            icon: Some(make_gradient_icon([36, 41, 47], [18, 21, 26], [255, 255, 255])),
        },
        InstalledApp {
            package_name: "com.miui.analytics".into(),
            apk_path: Some("/system/priv-app/AnalyticsCore/AnalyticsCore.apk".into()),
            is_system: true,
            is_disabled: true,
            version_code: Some(20240812),
            uid: Some(10088),
            label: None,
            icon: None,
        },
        InstalledApp {
            package_name: "com.android.settings".into(),
            apk_path: Some("/system_ext/priv-app/Settings/Settings.apk".into()),
            is_system: true,
            is_disabled: false,
            version_code: Some(34),
            uid: Some(1000),
            label: Some("设置".into()),
            icon: Some(make_gradient_icon([100, 116, 139], [71, 85, 105], [226, 232, 240])),
        },
        InstalledApp {
            package_name: "com.android.systemui".into(),
            apk_path: Some("/system_ext/priv-app/SystemUI/SystemUI.apk".into()),
            is_system: true,
            is_disabled: false,
            version_code: Some(34),
            uid: Some(10101),
            label: None,
            icon: None,
        },
    ]
}

fn setup_step(app: &mut WinstallApp, ctx: &egui::Context, step: usize) {
    app.adb_status = demo_adb_status();
    app.logs_open = false;
    app.settings_open = false;
    app.apps_open = false;
    app.installing = false;
    app.progress = None;
    app.toast = None;
    app.parsing = false;

    match step {
        0 => {
            // 01-dark-main.png：深色模式 · 旗舰设备 + 微信 .apks 分包预检 + 开始安装按钮
            app.settings.theme = ThemeMode::Dark;
            apply_theme(ctx, ThemeMode::Dark);
            app.devices = vec![demo_device_flagship(), demo_device_legacy32()];
            app.selected_device_id = Some("23116PN5BC".into());
            app.apks = vec![demo_bundle_apk()];
            app.active_apk_idx = 0;
            app.compat_expanded = false;
        }
        1 => {
            // 02-light-compat.png：浅色模式 · 纯 32 位 Android 5.1 设备拦下 64 位 APK
            app.settings.theme = ThemeMode::Light;
            apply_theme(ctx, ThemeMode::Light);
            app.devices = vec![demo_device_legacy32()];
            app.selected_device_id = Some("transport-2".into());
            app.apks = vec![demo_arm64_only_apk()];
            app.active_apk_idx = 0;
            app.compat_expanded = true;
        }
        2 => {
            // 03-installing-logs.png：深色模式 · 实时字节推送进度 + 底部 ADB 诊断日志抽屉
            app.settings.theme = ThemeMode::Dark;
            apply_theme(ctx, ThemeMode::Dark);
            app.devices = vec![demo_device_flagship()];
            app.selected_device_id = Some("23116PN5BC".into());
            app.apks = vec![demo_bundle_apk()];
            app.active_apk_idx = 0;
            app.compat_expanded = false;
            app.installing = true;
            app.batch_idx = 1;
            app.batch_total = 3;
            app.push_started_at = Some(Instant::now() - Duration::from_secs(5));
            app.progress = Some(InstallProgress {
                task_id: "demo-1".into(),
                stage: InstallStage::Pushing,
                percent: 64,
                indeterminate: false,
                message: "正在推送分包 2 / 5…".into(),
                raw: None,
                bytes_sent: Some(251_658_240),
                bytes_total: Some(393_923_321),
            });
            app.logs_open = true;
        }
        3 => {
            // 04-app-manager.png：深色模式 · 应用管理弹窗
            app.settings.theme = ThemeMode::Dark;
            apply_theme(ctx, ThemeMode::Dark);
            app.devices = vec![demo_device_flagship()];
            app.selected_device_id = Some("23116PN5BC".into());
            app.apks = vec![demo_bundle_apk()];
            app.active_apk_idx = 0;
            app.apps_open = true;
            app.apps_device_id = Some("23116PN5BC".into());
            app.apps = demo_apps();
            app.apps_filter = AppFilter::All;
            app.apps_query.clear();
        }
        _ => {}
    }
}

pub fn tick_capture(app: &mut WinstallApp, ctx: &egui::Context) {
    let Some(mut drv) = app.capture.take() else {
        return;
    };

    // 检查是否收到了截屏事件
    let shot_img = ctx.input(|i| {
        i.events.iter().find_map(|ev| match ev {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    });

    if drv.waiting_shot {
        if let Some(img) = shot_img {
            let file_name = SHOTS[drv.step];
            let path = drv.out_dir.join(file_name);
            let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            let _ = image::save_buffer(
                &path,
                &rgba,
                img.width() as u32,
                img.height() as u32,
                image::ColorType::Rgba8,
            );
            eprintln!("[capture] saved {}", path.display());
            drv.step += 1;
            drv.frames_in_step = 0;
            drv.waiting_shot = false;
            if drv.step >= SHOTS.len() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        ctx.request_repaint();
        app.capture = Some(drv);
        return;
    }

    if drv.frames_in_step == 0 {
        setup_step(app, ctx, drv.step);
    }
    drv.frames_in_step += 1;

    // 渲染 4 帧确保布局与 GPU 纹理完全就绪后再触发截图
    if drv.frames_in_step >= 4 {
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        drv.waiting_shot = true;
    }
    ctx.request_repaint();
    app.capture = Some(drv);
}
