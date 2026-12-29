#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "capture")]
mod capture;
mod theme;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea,
    Stroke, TextureHandle, TextureOptions, Vec2,
};
use winstall_core::{
    evaluate_compat, format_bytes, format_duration_ms, looks_like_package, selection_for,
    AdbEvent, AdbLogLevel, AdbManager, AdbStatus, ApkCache, ApkInfo, AppAction, AppActionResult,
    AppManager, AppSettings, CompatLevel, DeviceInfo, DeviceState, IconRgba, InstallProgress,
    InstallResult, InstallStage, InstalledApp, Installer, SettingsStore, SplitKind, ThemeMode,
};

use theme::{apply_theme, configure_fonts, palette, Palette};

/* ------------------------------ 后台消息 ------------------------------ */

enum WorkerMsg {
    DevicesChanged(Vec<DeviceInfo>),
    AdbStatusChanged(AdbStatus),
    ParsedApks {
        apks: Vec<ApkInfo>,
        skipped: usize,
    },
    InstallProgress {
        batch_idx: usize,
        batch_total: usize,
        progress: InstallProgress,
    },
    InstallStepDone {
        batch_idx: usize,
        batch_total: usize,
        apk_label: String,
        device_label: String,
        result: InstallResult,
    },
    InstallFinished,
    LaunchResult {
        ok: bool,
        message: String,
    },
    AppsLoaded {
        device_id: String,
        apps: Vec<InstalledApp>,
    },
    AppResolved {
        device_id: String,
        package_name: String,
        label: Option<String>,
        icon: Option<IconRgba>,
        error: Option<String>,
    },
    AppsBatchResolveDone(usize),
    AppActionDone {
        device_id: String,
        app_label: String,
        result: AppActionResult,
    },
}

/* ------------------------------ Toast ------------------------------ */

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastSeverity {
    Ok,
    Warn,
    Err,
    Info,
}

struct Toast {
    title: String,
    detail: Option<String>,
    severity: ToastSeverity,
    expires_at: Instant,
}

/* ------------------------------ 应用管理筛选 ------------------------------ */

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppFilter {
    All,
    User,
    System,
}

/* ------------------------------ 主状态机 ------------------------------ */

struct WinstallApp {
    adb: Arc<AdbManager>,
    apk_cache: Arc<ApkCache>,
    settings_store: SettingsStore,
    settings: AppSettings,
    adb_path_draft: String,

    tx: mpsc::Sender<WorkerMsg>,
    rx: mpsc::Receiver<WorkerMsg>,
    egui_ctx: egui::Context,

    // 设备与 ADB
    adb_status: AdbStatus,
    devices: Vec<DeviceInfo>,
    selected_device_id: Option<String>,

    // 安装包与队列
    apks: Vec<ApkInfo>,
    active_apk_idx: usize,
    parsing: bool,
    compat_expanded: bool,

    // 安装状态
    installing: bool,
    install_cancel: Option<Arc<AtomicBool>>,
    progress: Option<InstallProgress>,
    batch_idx: usize,
    batch_total: usize,
    push_started_at: Option<Instant>,
    last_installed_pkgs: HashSet<String>,

    // GPU 图标纹理缓存（路径/包名 -> TextureHandle）
    textures: HashMap<String, TextureHandle>,

    // 抽屉与弹窗
    logs_open: bool,
    settings_open: bool,
    apps_open: bool,

    // 应用管理状态（修复旧版刷新丢失已解析图标名称 & 切换设备串数据问题）
    apps_device_id: Option<String>,
    apps: Vec<InstalledApp>,
    apps_loading: bool,
    apps_resolving_batch: bool,
    apps_busy_pkg: Option<String>,
    apps_filter: AppFilter,
    apps_query: String,

    // Toast
    toast: Option<Toast>,

    #[cfg(feature = "capture")]
    capture: Option<capture::CaptureDriver>,
}

impl WinstallApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_files: Vec<PathBuf>) -> Self {
        configure_fonts(&cc.egui_ctx);

        let settings_store = SettingsStore::new();
        let settings = settings_store.load();
        apply_theme(&cc.egui_ctx, settings.theme);

        let (tx, rx) = mpsc::channel();
        let egui_ctx = cc.egui_ctx.clone();

        #[cfg(feature = "capture")]
        let capture_drv = capture::CaptureDriver::from_env();
        #[cfg(feature = "capture")]
        let is_capturing = capture_drv.is_some();
        #[cfg(not(feature = "capture"))]
        let is_capturing = false;

        let adb = Arc::new(AdbManager::new());
        adb.set_adb_path_override(settings.adb_path_override.clone());
        adb.set_detect_root_on_enrich(settings.root_install);

        if !is_capturing {
            let tx_ev = tx.clone();
            let ctx_ev = egui_ctx.clone();
            adb.set_listener(move |ev| {
                let msg = match ev {
                    AdbEvent::DevicesChanged(d) => WorkerMsg::DevicesChanged(d),
                    AdbEvent::StatusChanged(s) => WorkerMsg::AdbStatusChanged(s),
                };
                let _ = tx_ev.send(msg);
                ctx_ev.request_repaint();
            });

            // 后台非阻塞初始化 ADB（首屏秒开）
            let adb_init = Arc::clone(&adb);
            std::thread::spawn(move || {
                if adb_init.ensure_server() {
                    let _ = adb_init.refresh_devices();
                    adb_init.start_tracking();
                }
            });
        }

        let adb_path_draft = settings.adb_path_override.clone();
        let mut app = Self {
            adb,
            apk_cache: Arc::new(ApkCache::new(64)),
            settings_store,
            settings,
            adb_path_draft,
            tx,
            rx,
            egui_ctx,
            adb_status: AdbStatus::default(),
            devices: Vec::new(),
            selected_device_id: None,
            apks: Vec::new(),
            active_apk_idx: 0,
            parsing: false,
            compat_expanded: false,
            installing: false,
            install_cancel: None,
            progress: None,
            batch_idx: 0,
            batch_total: 0,
            push_started_at: None,
            last_installed_pkgs: HashSet::new(),
            textures: HashMap::new(),
            logs_open: false,
            settings_open: false,
            apps_open: false,
            apps_device_id: None,
            apps: Vec::new(),
            apps_loading: false,
            apps_resolving_batch: false,
            apps_busy_pkg: None,
            apps_filter: AppFilter::All,
            apps_query: String::new(),
            toast: None,
            #[cfg(feature = "capture")]
            capture: capture_drv,
        };

        if !initial_files.is_empty() && !is_capturing {
            app.load_paths(initial_files);
        }
        app
    }

    fn show_toast(&mut self, title: impl Into<String>, detail: Option<String>, severity: ToastSeverity) {
        let dur = if severity == ToastSeverity::Err {
            Duration::from_secs(8)
        } else {
            Duration::from_secs(4)
        };
        self.toast = Some(Toast {
            title: title.into(),
            detail,
            severity,
            expires_at: Instant::now() + dur,
        });
    }

    fn active_device(&self) -> Option<&DeviceInfo> {
        if let Some(id) = &self.selected_device_id {
            if let Some(d) = self.devices.iter().find(|d| &d.id == id) {
                return Some(d);
            }
        }
        self.devices.first()
    }

    fn active_apk(&self) -> Option<&ApkInfo> {
        self.apks.get(self.active_apk_idx)
    }

    fn texture_for(&mut self, key: &str, icon: Option<&IconRgba>) -> Option<TextureHandle> {
        if let Some(tex) = self.textures.get(key) {
            return Some(tex.clone());
        }
        let icon = icon?;
        if icon.width == 0 || icon.height == 0 {
            return None;
        }
        let img = ColorImage::from_rgba_unmultiplied(
            [icon.width as usize, icon.height as usize],
            &icon.pixels,
        );
        let handle = self
            .egui_ctx
            .load_texture(key, img, TextureOptions::LINEAR);
        self.textures.insert(key.to_string(), handle.clone());
        Some(handle)
    }

    fn save_settings(&mut self) {
        self.settings_store.save(&self.settings);
    }

    fn apply_adb_path_override(&mut self) {
        let val = self.adb_path_draft.trim().to_string();
        self.settings.adb_path_override = val.clone();
        self.save_settings();
        self.adb.set_adb_path_override(val);
        let adb = Arc::clone(&self.adb);
        std::thread::spawn(move || {
            adb.stop_tracking();
            if adb.ensure_server() {
                let _ = adb.refresh_devices();
                adb.start_tracking();
            }
        });
        self.show_toast("已应用 ADB 路径设置", None, ToastSeverity::Info);
    }

    fn trigger_repair(&mut self) {
        if self.adb_status.busy {
            return;
        }
        self.adb_status.busy = true;
        let adb = Arc::clone(&self.adb);
        std::thread::spawn(move || {
            let _ = adb.repair();
        });
    }

    fn trigger_refresh_devices(&self) {
        let adb = Arc::clone(&self.adb);
        std::thread::spawn(move || {
            let _ = adb.refresh_devices();
        });
    }

    fn pick_files(&mut self) {
        if self.parsing || self.installing {
            return;
        }
        if let Some(paths) = rfd::FileDialog::new()
            .set_title("选择 Android 安装包")
            .add_filter("Android 安装包", &["apk", "apks", "xapk", "apkm"])
            .add_filter("全部文件", &["*"])
            .pick_files()
        {
            if !paths.is_empty() {
                self.load_paths(paths);
            }
        }
    }

    fn load_paths(&mut self, paths: Vec<PathBuf>) {
        if self.installing {
            self.show_toast("当前正在安装，请等待完成或取消后再切换安装包", None, ToastSeverity::Warn);
            return;
        }
        let valid: Vec<PathBuf> = paths.iter().filter(|p| looks_like_package(p)).cloned().collect();
        let skipped = paths.len().saturating_sub(valid.len());
        if valid.is_empty() {
            self.show_toast(
                "不支持的文件类型",
                Some("请拖入 .apk / .apks / .xapk / .apkm 安装包。".into()),
                ToastSeverity::Warn,
            );
            return;
        }

        self.parsing = true;
        let cache = Arc::clone(&self.apk_cache);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let limited: Vec<PathBuf> = valid.into_iter().take(32).collect();

        std::thread::spawn(move || {
            let apks = cache.parse_many(&limited);
            let _ = tx.send(WorkerMsg::ParsedApks { apks, skipped });
            ctx.request_repaint();
        });
    }

    fn start_install(&mut self) {
        if self.installing || self.apks.is_empty() {
            return;
        }
        let Some(device) = self.active_device().cloned() else {
            return;
        };
        let auto_continue = self.apks.len() > 1 && self.settings.batch_install;
        let queue: Vec<ApkInfo> = if auto_continue {
            self.apks[self.active_apk_idx..].to_vec()
        } else {
            vec![self.apks[self.active_apk_idx].clone()]
        };
        let start_idx = self.active_apk_idx;
        let total = self.apks.len();
        let options = self.settings.to_install_options();
        let cancel = Arc::new(AtomicBool::new(false));

        self.installing = true;
        self.install_cancel = Some(Arc::clone(&cancel));
        self.push_started_at = None;
        self.batch_idx = start_idx + 1;
        self.batch_total = if auto_continue { total } else { 1 };
        self.progress = Some(InstallProgress {
            task_id: String::new(),
            stage: InstallStage::Preparing,
            percent: 0,
            indeterminate: true,
            message: "正在准备安装环境…".into(),
            raw: None,
            bytes_sent: None,
            bytes_total: None,
        });

        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();

        std::thread::spawn(move || {
            let installer = Installer::new(Arc::clone(&adb));
            for (offset, apk) in queue.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let cur_idx = start_idx + offset;
                let cur_dev = adb.get_device(&device.id).unwrap_or_else(|| device.clone());
                let report = evaluate_compat(Some(&apk), Some(&cur_dev));
                if !report.installable {
                    let first = report
                        .issues
                        .iter()
                        .find(|i| i.level == CompatLevel::Error);
                    let res = InstallResult {
                        task_id: String::new(),
                        ok: false,
                        stage: InstallStage::Failed,
                        error_title: Some(
                            first
                                .map(|i| i.title.clone())
                                .unwrap_or_else(|| "兼容性检查未通过".into()),
                        ),
                        error_detail: first.map(|i| i.detail.clone()),
                        raw_output: None,
                        package_name: apk.package_name.clone(),
                        duration_ms: 0,
                    };
                    let _ = tx.send(WorkerMsg::InstallStepDone {
                        batch_idx: cur_idx,
                        batch_total: total,
                        apk_label: apk.display_title().to_string(),
                        device_label: cur_dev.display_name().to_string(),
                        result: res,
                    });
                    ctx.request_repaint();
                    break;
                }

                let tx_p = tx.clone();
                let ctx_p = ctx.clone();
                let res = installer.install(&cur_dev, &apk, &options, Arc::clone(&cancel), move |p| {
                    let _ = tx_p.send(WorkerMsg::InstallProgress {
                        batch_idx: cur_idx,
                        batch_total: total,
                        progress: p,
                    });
                    ctx_p.request_repaint();
                });

                let ok = res.ok;
                let _ = tx.send(WorkerMsg::InstallStepDone {
                    batch_idx: cur_idx,
                    batch_total: total,
                    apk_label: apk.display_title().to_string(),
                    device_label: cur_dev.display_name().to_string(),
                    result: res,
                });
                ctx.request_repaint();

                if !ok {
                    break;
                }
            }
            let _ = tx.send(WorkerMsg::InstallFinished);
            ctx.request_repaint();
        });
    }

    fn cancel_install(&mut self) {
        if let Some(c) = &self.install_cancel {
            c.store(true, Ordering::Relaxed);
        }
    }

    fn launch_pkg(&self, pkg: String) {
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let ok = Installer::new(adb).launch(&dev, &pkg);
            let _ = tx.send(WorkerMsg::LaunchResult {
                ok,
                message: if ok {
                    "应用已启动".into()
                } else {
                    "启动失败，该应用可能没有可启动的主界面".into()
                },
            });
            ctx.request_repaint();
        });
    }

    /* ---------------------------- 应用管理操作 ---------------------------- */

    fn open_apps_dialog(&mut self) {
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        self.apps_open = true;
        if self.apps_device_id.as_deref() != Some(dev.id.as_str()) {
            self.apps.clear();
            self.apps_device_id = Some(dev.id.clone());
        }
        self.reload_apps();
    }

    fn reload_apps(&mut self) {
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        self.apps_loading = true;
        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let dev_id = dev.id.clone();
        std::thread::spawn(move || {
            let list = AppManager::new(adb).list(&dev);
            let _ = tx.send(WorkerMsg::AppsLoaded {
                device_id: dev_id,
                apps: list,
            });
            ctx.request_repaint();
        });
    }

    fn resolve_single_app(&mut self, pkg: String, apk_path: Option<String>) {
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        let Some(path) = apk_path else {
            self.show_toast("无法解析", Some("该应用没有可访问的 APK 路径".into()), ToastSeverity::Warn);
            return;
        };
        self.apps_busy_pkg = Some(pkg.clone());
        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let dev_id = dev.id.clone();
        std::thread::spawn(move || {
            let mgr = AppManager::new(adb);
            let (label, icon, error) = match mgr.resolve_details(&dev, &path) {
                Ok(info) => (info.app_label, info.icon, info.parse_error),
                Err(e) => (None, None, Some(e)),
            };
            let _ = tx.send(WorkerMsg::AppResolved {
                device_id: dev_id,
                package_name: pkg,
                label,
                icon,
                error,
            });
            ctx.request_repaint();
        });
    }

    fn resolve_user_apps_batch(&mut self) {
        if self.apps_resolving_batch {
            return;
        }
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        let targets: Vec<(String, String)> = self
            .apps
            .iter()
            .filter(|a| !a.is_system && a.label.is_none())
            .filter_map(|a| Some((a.package_name.clone(), a.apk_path.clone()?)))
            .collect();
        if targets.is_empty() {
            self.show_toast("无需解析", Some("所有用户应用均已解析，或当前无用户应用。".into()), ToastSeverity::Info);
            return;
        }

        self.apps_resolving_batch = true;
        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let dev_id = dev.id.clone();

        std::thread::spawn(move || {
            let mgr = AppManager::new(adb);
            let mut done = 0usize;
            // 4 并发拉取解析，极速完成全部用户应用解析（不再静默截断到 12 个）
            for chunk in targets.chunks(4) {
                std::thread::scope(|s| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|(pkg, path)| {
                            let mgr_ref = &mgr;
                            let dev_ref = &dev;
                            s.spawn(move || {
                                let res = mgr_ref.resolve_details(dev_ref, path);
                                (pkg.clone(), res)
                            })
                        })
                        .collect();
                    for h in handles {
                        if let Ok((pkg, res)) = h.join() {
                            let (label, icon, error) = match res {
                                Ok(info) => (info.app_label, info.icon, info.parse_error),
                                Err(e) => (None, None, Some(e)),
                            };
                            let _ = tx.send(WorkerMsg::AppResolved {
                                device_id: dev_id.clone(),
                                package_name: pkg,
                                label,
                                icon,
                                error,
                            });
                            done += 1;
                            ctx.request_repaint();
                        }
                    }
                });
            }
            let _ = tx.send(WorkerMsg::AppsBatchResolveDone(done));
            ctx.request_repaint();
        });
    }

    fn run_app_action(&mut self, app: &InstalledApp, action: AppAction) {
        let Some(dev) = self.active_device().cloned() else {
            return;
        };
        let pkg = app.package_name.clone();
        let label = app.label.clone().unwrap_or_else(|| pkg.clone());
        self.apps_busy_pkg = Some(pkg.clone());

        let adb = Arc::clone(&self.adb);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        let dev_id = dev.id.clone();

        std::thread::spawn(move || {
            let result = AppManager::new(adb).run(&dev, &pkg, action);
            let _ = tx.send(WorkerMsg::AppActionDone {
                device_id: dev_id,
                app_label: label,
                result,
            });
            ctx.request_repaint();
        });
    }

    /* ---------------------------- 处理后台事件 ---------------------------- */

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::DevicesChanged(list) => {
                    self.devices = list;
                    if self.devices.is_empty() {
                        self.selected_device_id = None;
                    } else if self
                        .selected_device_id
                        .as_deref()
                        .is_none_or(|id| !self.devices.iter().any(|d| d.id == id))
                    {
                        self.selected_device_id = Some(self.devices[0].id.clone());
                    }
                }
                WorkerMsg::AdbStatusChanged(st) => {
                    self.adb_status = st;
                }
                WorkerMsg::ParsedApks { apks, skipped } => {
                    self.parsing = false;
                    let (usable, broken): (Vec<_>, Vec<_>) =
                        apks.into_iter().partition(|a| a.is_usable());
                    if usable.is_empty() {
                        self.apks.clear();
                        self.active_apk_idx = 0;
                        let reason = broken
                            .first()
                            .and_then(|b| b.parse_error.clone())
                            .unwrap_or_else(|| {
                                "文件可能已损坏、下载不完整，或不是有效的 APK / APKS / XAPK / APKM。"
                                    .into()
                            });
                        self.show_toast("无法读取安装包", Some(reason), ToastSeverity::Err);
                    } else {
                        let ok_cnt = usable.len();
                        self.apks = usable;
                        self.active_apk_idx = 0;
                        self.compat_expanded = false;
                        if !broken.is_empty() {
                            self.show_toast(
                                format!("已载入 {ok_cnt} 个安装包，{} 个失败", broken.len()),
                                broken.first().and_then(|b| b.parse_error.clone()),
                                ToastSeverity::Warn,
                            );
                        } else if skipped > 0 {
                            self.show_toast(
                                format!("已载入 {ok_cnt} 个安装包"),
                                Some(format!("已自动忽略 {skipped} 个非安装包文件。")),
                                ToastSeverity::Info,
                            );
                        } else if ok_cnt > 1 {
                            self.show_toast(
                                format!("已载入 {ok_cnt} 个安装包"),
                                self.settings
                                    .batch_install
                                    .then(|| "开启了批量安装，点击安装后将按顺序依次安装。".into()),
                                ToastSeverity::Info,
                            );
                        }
                    }
                }
                WorkerMsg::InstallProgress {
                    batch_idx,
                    batch_total,
                    progress,
                } => {
                    self.active_apk_idx = batch_idx.min(self.apks.len().saturating_sub(1));
                    self.batch_idx = batch_idx + 1;
                    self.batch_total = batch_total;
                    if progress.stage == InstallStage::Pushing && self.push_started_at.is_none() {
                        self.push_started_at = Some(Instant::now());
                    } else if progress.stage != InstallStage::Pushing {
                        self.push_started_at = None;
                    }
                    self.progress = Some(progress);
                }
                WorkerMsg::InstallStepDone {
                    batch_idx,
                    batch_total,
                    apk_label,
                    device_label,
                    result,
                } => {
                    self.push_started_at = None;
                    if result.ok {
                        if let Some(pkg) = result.package_name.as_deref() {
                            self.last_installed_pkgs.insert(pkg.to_string());
                        }
                        let title = if batch_total > 1 && self.settings.batch_install {
                            format!("第 {} / {batch_total} 个安装成功", batch_idx + 1)
                        } else {
                            "安装成功".into()
                        };
                        self.show_toast(
                            title,
                            Some(format!(
                                "{apk_label} 已安装到 {device_label} · 耗时 {}",
                                format_duration_ms(result.duration_ms)
                            )),
                            ToastSeverity::Ok,
                        );
                    } else {
                        let title = result
                            .error_title
                            .unwrap_or_else(|| "安装失败".into());
                        let detail = result.error_detail.map(|d| {
                            if batch_total > 1 {
                                format!("{apk_label}：{d}")
                            } else {
                                d
                            }
                        });
                        self.show_toast(title, detail, ToastSeverity::Err);
                    }
                }
                WorkerMsg::InstallFinished => {
                    self.installing = false;
                    self.install_cancel = None;
                    self.progress = None;
                    self.push_started_at = None;
                }
                WorkerMsg::LaunchResult { ok, message } => {
                    if !ok {
                        self.show_toast("打开失败", Some(message), ToastSeverity::Warn);
                    }
                }
                WorkerMsg::AppsLoaded { device_id, apps } => {
                    self.apps_loading = false;
                    if self.apps_device_id.as_deref() != Some(device_id.as_str()) {
                        continue;
                    }
                    // 修复：刷新列表时保留已解析出的应用名称和图标，绝不白白丢弃
                    let prev_meta: HashMap<String, (Option<String>, Option<IconRgba>)> = self
                        .apps
                        .iter()
                        .filter(|a| a.label.is_some() || a.icon.is_some())
                        .map(|a| (a.package_name.clone(), (a.label.clone(), a.icon.clone())))
                        .collect();
                    self.apps = apps
                        .into_iter()
                        .map(|mut a| {
                            if let Some((lbl, ico)) = prev_meta.get(&a.package_name) {
                                a.label = lbl.clone();
                                a.icon = ico.clone();
                            }
                            a
                        })
                        .collect();
                }
                WorkerMsg::AppResolved {
                    device_id,
                    package_name,
                    label,
                    icon,
                    error,
                } => {
                    if self.apps_busy_pkg.as_deref() == Some(package_name.as_str()) {
                        self.apps_busy_pkg = None;
                    }
                    if self.apps_device_id.as_deref() != Some(device_id.as_str()) {
                        continue;
                    }
                    if let Some(slot) = self.apps.iter_mut().find(|a| a.package_name == package_name) {
                        slot.label = label.clone();
                        slot.icon = icon;
                    }
                    if !self.apps_resolving_batch && label.is_none() {
                        self.show_toast(
                            "未能解析应用名",
                            error.or_else(|| Some("该应用可能没有本地化名称".into())),
                            ToastSeverity::Warn,
                        );
                    }
                }
                WorkerMsg::AppsBatchResolveDone(cnt) => {
                    self.apps_resolving_batch = false;
                    self.show_toast(format!("已解析 {cnt} 个用户应用名称与图标"), None, ToastSeverity::Ok);
                }
                WorkerMsg::AppActionDone {
                    device_id,
                    app_label,
                    result,
                } => {
                    self.apps_busy_pkg = None;
                    self.show_toast(
                        result.message,
                        Some(app_label),
                        if result.ok {
                            ToastSeverity::Ok
                        } else {
                            ToastSeverity::Err
                        },
                    );
                    if result.ok
                        && self.apps_device_id.as_deref() == Some(device_id.as_str())
                        && matches!(
                            result.action,
                            AppAction::Uninstall | AppAction::Disable | AppAction::Enable
                        )
                    {
                        self.reload_apps();
                    }
                }
            }
        }

        if let Some(t) = &self.toast {
            if Instant::now() >= t.expires_at {
                self.toast = None;
            }
        }
    }

    /* ------------------------------ UI 渲染 ------------------------------ */

    fn render_header(&mut self, ctx: &egui::Context, p: Palette) {
        egui::TopBottomPanel::top("header")
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(16, 10))
                    .stroke(Stroke::new(1.0_f32, p.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // 品牌徽章
                    Frame::new()
                        .fill(p.accent)
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(7, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("W")
                                    .strong()
                                    .size(14.0)
                                    .color(p.accent_text),
                            );
                        });
                    ui.label(RichText::new("Winstall").strong().size(15.5).color(p.text));
                    ui.label(
                        RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.5)
                            .monospace()
                            .color(p.text_muted),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("设置").clicked() {
                            self.adb_path_draft = self.settings.adb_path_override.clone();
                            self.settings_open = true;
                        }
                        let theme_label = match self.settings.theme {
                            ThemeMode::Dark => "浅色",
                            ThemeMode::Light => "深色",
                        };
                        if ui.button(theme_label).clicked() {
                            self.settings.theme = match self.settings.theme {
                                ThemeMode::Dark => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::Dark,
                            };
                            apply_theme(ctx, self.settings.theme);
                            self.save_settings();
                        }

                        // ADB 状态胶囊
                        let (dot_col, status_txt) = if self.adb_status.busy {
                            (p.info, "ADB 初始化中")
                        } else if self.adb_status.available {
                            (p.ok, "ADB 就绪")
                        } else {
                            (p.err, "ADB 异常")
                        };
                        let pill = Frame::new()
                            .fill(p.surface_alt)
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .corner_radius(CornerRadius::same(99))
                            .inner_margin(Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    status_dot(ui, dot_col, 7.0);
                                    ui.label(RichText::new(status_txt).size(12.0).color(p.text));
                                });
                            });
                        if pill.response.interact(egui::Sense::click()).clicked() {
                            self.logs_open = !self.logs_open;
                        }
                    });
                });
            });
    }

    fn render_footer(&mut self, ctx: &egui::Context, p: Palette) {
        egui::TopBottomPanel::bottom("footer")
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(16, 0))
                    .stroke(Stroke::new(1.0_f32, p.border)),
            )
            .show(ctx, |ui| {
                // 诊断抽屉内容（展开时显示）
                if self.logs_open {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("ADB 环境与自动修复记录")
                                .strong()
                                .size(13.5)
                                .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("收起").clicked() {
                                self.logs_open = false;
                            }
                            if ui
                                .add_enabled(!self.adb_status.busy, egui::Button::new("修复连接"))
                                .clicked()
                            {
                                self.trigger_repair();
                            }
                        });
                    });
                    ui.add_space(6.0);
                    Frame::new()
                        .fill(p.surface_alt)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            egui::Grid::new("adb_meta_grid")
                                .num_columns(2)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("adb 路径").size(12.0).color(p.text_muted));
                                    ui.label(
                                        RichText::new(
                                            self.adb_status
                                                .adb_path
                                                .as_ref()
                                                .map(|x| x.display().to_string())
                                                .unwrap_or_else(|| "未找到".into()),
                                        )
                                        .size(12.0)
                                        .monospace()
                                        .color(p.text),
                                    );
                                    ui.end_row();

                                    ui.label(RichText::new("来源 / 版本 / 端口").size(12.0).color(p.text_muted));
                                    ui.label(
                                        RichText::new(format!(
                                            "{}  ·  {}  ·  端口 {}",
                                            self.adb_status
                                                .source
                                                .map(|s| s.label())
                                                .unwrap_or("未确定"),
                                            self.adb_status
                                                .client_version
                                                .as_deref()
                                                .unwrap_or("—"),
                                            self.adb_status.server_port
                                        ))
                                        .size(12.0)
                                        .monospace()
                                        .color(p.text),
                                    );
                                    ui.end_row();
                                });
                        });

                    ui.add_space(6.0);
                    ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                        if self.adb_status.logs.is_empty() {
                            ui.label(RichText::new("暂无诊断记录。").size(12.0).color(p.text_muted));
                        } else {
                            for entry in self.adb_status.logs.iter().rev() {
                                let col = match entry.level {
                                    AdbLogLevel::Fixed => p.ok,
                                    AdbLogLevel::Warn => p.warn,
                                    AdbLogLevel::Info => p.info,
                                };
                                ui.horizontal_wrapped(|ui| {
                                    status_dot(ui, col, 6.0);
                                    ui.label(RichText::new(&entry.title).size(12.0).strong().color(p.text));
                                    if let Some(d) = &entry.detail {
                                        ui.label(RichText::new(d).size(11.5).color(p.text_muted));
                                    }
                                });
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.separator();
                }

                // 底部状态栏（单行点击展开/收起，方向箭头严格一致）
                let bar_resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 34.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let dot = if self.adb_status.busy {
                                p.info
                            } else if self.adb_status.available {
                                p.ok
                            } else {
                                p.err
                            };
                            status_dot(ui, dot, 7.0);

                            let summary = if self.adb_status.busy {
                                "正在初始化 ADB 服务…".to_string()
                            } else if !self.adb_status.available {
                                self.adb_status
                                    .last_error
                                    .clone()
                                    .unwrap_or_else(|| "ADB 不可用".into())
                            } else {
                                let mut parts = vec![
                                    format!(
                                        "ADB {}",
                                        self.adb_status.client_version.as_deref().unwrap_or("")
                                    )
                                    .trim()
                                    .to_string(),
                                    format!("端口 {}", self.adb_status.server_port),
                                ];
                                if self.adb_status.port_conflict {
                                    parts.push("已自动避让端口冲突".into());
                                }
                                if self.adb_status.version_conflict {
                                    parts.push("已自动重启服务".into());
                                }
                                parts.join(" · ")
                            };

                            ui.label(
                                RichText::new(summary)
                                    .size(12.0)
                                    .color(if self.adb_status.available { p.text_muted } else { p.err }),
                            );

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let arrow = if self.logs_open { "▼" } else { "▲" };
                                ui.label(RichText::new(arrow).size(11.0).color(p.text_muted));
                                if !self.adb_status.logs.is_empty() {
                                    ui.label(
                                        RichText::new(format!("{} 条日志", self.adb_status.logs.len()))
                                            .size(11.5)
                                            .color(p.text_muted),
                                    );
                                }
                            });
                        },
                    )
                    .response
                    .interact(egui::Sense::click());
                if bar_resp.clicked() {
                    self.logs_open = !self.logs_open;
                }
            });
    }

    fn render_device_section(&mut self, ui: &mut egui::Ui, p: Palette) {
        // 多设备切换栏
        if self.devices.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                let active_id = self.active_device().map(|d| d.id.clone());
                let devs = self.devices.clone();
                for d in devs {
                    let selected = active_id.as_deref() == Some(d.id.as_str());
                    let btn = egui::Button::new(
                        RichText::new(d.display_name())
                            .size(12.5)
                            .color(if selected { p.accent_text } else { p.text }),
                    )
                    .fill(if selected { p.accent } else { p.surface_alt })
                    .corner_radius(CornerRadius::same(99));
                    if ui.add(btn).clicked() {
                        self.selected_device_id = Some(d.id);
                    }
                }
            });
            ui.add_space(4.0);
        }

        let Some(dev) = self.active_device().cloned() else {
            // 空设备卡片
            card_frame(p, p.border).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("未检测到 Android 设备").strong().size(15.0).color(p.text));
                        ui.label(
                            RichText::new("请用 USB 数据线连接设备，并在「开发者选项」中开启 USB 调试。插上即自动识别。")
                                .size(12.5)
                                .color(p.text_muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(!self.adb_status.busy, egui::Button::new("修复连接"))
                            .clicked()
                        {
                            self.trigger_repair();
                        }
                        if ui.button("刷新").clicked() {
                            self.trigger_refresh_devices();
                        }
                    });
                });
            });
            return;
        };

        let ready = dev.state == DeviceState::Device;
        let (badge_col, badge_bg, border_col) = match dev.state {
            DeviceState::Device => (p.ok, p.ok_soft, p.border),
            DeviceState::Offline => (p.err, p.err_soft, p.err),
            DeviceState::Connecting => (p.info, p.info_soft, p.info),
            _ => (p.warn, p.warn_soft, p.warn),
        };

        card_frame(p, border_col).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(dev.display_name()).strong().size(16.0).color(p.text));
                badge_pill(ui, dev.state.label(), badge_col, badge_bg);
                if dev.has_root == Some(true) {
                    badge_pill(ui, "ROOT", p.accent, p.accent_soft);
                }
                if dev.is_emulator {
                    badge_pill(ui, "模拟器", p.info, p.info_soft);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ready {
                        if ui.button("管理应用").clicked() {
                            self.open_apps_dialog();
                        }
                    } else {
                        // 修复：离线/未授权设备卡片上直接提供「修复连接」按钮
                        if ui
                            .add_enabled(!self.adb_status.busy, egui::Button::new("修复连接"))
                            .clicked()
                        {
                            self.trigger_repair();
                        }
                    }
                    if ui.button("刷新").clicked() {
                        self.trigger_refresh_devices();
                    }
                });
            });

            ui.add_space(4.0);
            if dev.enriched {
                let mut sub = format!(
                    "Android {}",
                    dev.android_release.as_deref().unwrap_or("?")
                );
                if let Some(sdk) = dev.sdk_int {
                    sub.push_str(&format!(" (API {sdk})"));
                }
                if let Some(m) = &dev.manufacturer {
                    sub.push_str(&format!("  ·  {m}"));
                }
                if !dev.serial_missing {
                    sub.push_str(&format!("  ·  {}", dev.serial));
                } else if let Some(tid) = &dev.transport_id {
                    sub.push_str(&format!("  ·  transport #{tid}"));
                }
                ui.label(RichText::new(sub).size(12.5).color(p.text_muted));

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    meta_chip(ui, dev.bitness.label(), p.accent, p.accent_soft);
                    if !dev.abi_list.is_empty() {
                        meta_chip(ui, &dev.abi_list.join(" · "), p.text_muted, p.surface_alt);
                    }
                    if let Some(free) = dev.storage_free_bytes {
                        meta_chip(
                            ui,
                            &format!("剩余 {}", format_bytes(free)),
                            p.text_muted,
                            p.surface_alt,
                        );
                    }
                    if let Some(dpi) = dev.density_dpi {
                        meta_chip(ui, &format!("{dpi} dpi"), p.text_muted, p.surface_alt);
                    }
                    if let Some(loc) = &dev.locale {
                        meta_chip(ui, loc, p.text_muted, p.surface_alt);
                    }
                });
            } else if ready {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("正在读取设备系统版本与 CPU 架构…").size(12.5).color(p.text_muted));
                });
            }

            if !ready {
                ui.add_space(4.0);
                let hint = match dev.state {
                    DeviceState::Unauthorized => {
                        "请在设备屏幕上点击「允许 USB 调试」，建议勾选「一律允许」。"
                    }
                    DeviceState::Offline => "设备连接异常，请点击右侧「修复连接」重新握手，或重新插拔 USB。",
                    DeviceState::Connecting => "正在与设备建立调试会话，请稍候…",
                    _ => "设备当前状态不可安装应用，请切换到正常 Android 系统。",
                };
                ui.label(RichText::new(hint).size(12.5).color(badge_col));
            }
        });
    }

    fn render_apk_section(&mut self, ui: &mut egui::Ui, p: Palette) {
        // 批量队列切换条
        if self.apks.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for i in 0..self.apks.len() {
                    let selected = i == self.active_apk_idx;
                    let lbl = format!("{}. {}", i + 1, self.apks[i].display_title());
                    let (bg, fg) = if selected {
                        if self.installing {
                            (p.accent_soft, p.accent)
                        } else {
                            (p.accent, p.accent_text)
                        }
                    } else {
                        (p.surface_alt, p.text)
                    };
                    let btn = egui::Button::new(RichText::new(lbl).size(12.0).color(fg))
                        .fill(bg)
                        .corner_radius(CornerRadius::same(99));
                    if ui.add_enabled(!self.installing, btn).clicked() {
                        self.active_apk_idx = i;
                        self.compat_expanded = false;
                    }
                }
            });
            ui.add_space(4.0);
        }

        let Some(apk) = self.active_apk().cloned() else {
            // 空态拖放区
            let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
            let stroke_col = if hovering { p.accent } else { p.border_strong };
            let fill_col = if hovering { p.accent_soft } else { p.surface };

            let resp = Frame::new()
                .fill(fill_col)
                .stroke(Stroke::new(1.5_f32, stroke_col))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(24, 44))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        if self.parsing {
                            ui.spinner();
                            ui.add_space(10.0);
                            ui.label(RichText::new("正在高速解析安装包…").strong().size(16.0).color(p.text));
                            ui.label(
                                RichText::new("大型分包容器正在流式解压 base 分包，请稍候")
                                    .size(12.5)
                                    .color(p.text_muted),
                            );
                        } else {
                            let title = if hovering {
                                "松开鼠标即可载入安装包"
                            } else {
                                "拖入安装包到此处"
                            };
                            ui.label(RichText::new(title).strong().size(17.0).color(p.text));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("支持 .apk / .apks / .xapk / .apkm，支持同时拖入多个批量安装")
                                    .size(12.5)
                                    .color(p.text_muted),
                            );
                            ui.add_space(16.0);
                            // 修复：parsing 期间按钮一并禁用
                            let btn = egui::Button::new(
                                RichText::new("选择安装包")
                                    .strong()
                                    .size(13.5)
                                    .color(p.accent_text),
                            )
                            .fill(p.accent)
                            .min_size(Vec2::new(136.0, 36.0));
                            if ui.add_enabled(!self.parsing, btn).clicked() {
                                self.pick_files();
                            }
                        }
                    });
                })
                .response;
            let _ = resp;
            return;
        };

        let device = self.active_device().cloned();
        let report = evaluate_compat(Some(&apk), device.as_ref());
        let tex_key = format!("apk:{}", apk.file_path.display());
        let icon_tex = self.texture_for(&tex_key, apk.icon.as_ref());

        card_frame(p, p.border).show(ui, |ui| {
            // 1) 头部：图标 + 元信息 + 更换/移除按钮
            ui.horizontal(|ui| {
                // 图标 56x56
                if let Some(tex) = &icon_tex {
                    ui.add(
                        egui::Image::new(tex)
                            .fit_to_exact_size(Vec2::splat(56.0))
                            .corner_radius(CornerRadius::same(12)),
                    );
                } else {
                    let ch = apk
                        .display_title()
                        .chars()
                        .next()
                        .unwrap_or('A')
                        .to_uppercase()
                        .to_string();
                    Frame::new()
                        .fill(p.accent_soft)
                        .corner_radius(CornerRadius::same(12))
                        .show(ui, |ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::splat(56.0),
                                Layout::centered_and_justified(egui::Direction::TopDown),
                                |ui| {
                                    ui.label(RichText::new(ch).strong().size(24.0).color(p.accent));
                                },
                            );
                        });
                }

                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(apk.display_title()).strong().size(16.0).color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(!self.installing, egui::Button::new("移除"))
                                .clicked()
                            {
                                self.apks.clear();
                                self.active_apk_idx = 0;
                                self.compat_expanded = false;
                            }
                            if ui
                                .add_enabled(!self.installing, egui::Button::new("更换"))
                                .clicked()
                            {
                                self.pick_files();
                            }
                        });
                    });

                    let mut sub = apk
                        .package_name
                        .clone()
                        .unwrap_or_else(|| "未知包名".into());
                    if let Some(vc) = apk.version_code {
                        sub.push_str(&format!("  ·  版本号 {vc}"));
                    }
                    sub.push_str(&format!("  ·  {}", format_bytes(apk.file_size)));
                    ui.label(RichText::new(sub).size(12.0).monospace().color(p.text_muted))
                        .on_hover_text(apk.file_path.display().to_string());

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if let Some(vn) = &apk.version_name {
                            meta_chip(ui, &format!("v{vn}"), p.text_muted, p.surface_alt);
                        }
                        if let Some(ms) = apk.min_sdk {
                            meta_chip(ui, &format!("minSdk {ms}"), p.text_muted, p.surface_alt);
                        }
                        if let Some(ts) = apk.target_sdk {
                            meta_chip(ui, &format!("targetSdk {ts}"), p.text_muted, p.surface_alt);
                        }
                        if let Some(sel) = selection_for(&apk, device.as_ref()) {
                            let picked = sel.splits.iter().filter(|s| s.selected).count();
                            meta_chip(
                                ui,
                                &format!("{} 分包 {}/{}", apk.bundle_kind.label(), picked, sel.splits.len()),
                                p.accent,
                                p.accent_soft,
                            );
                            if let Some(abi) = &sel.matched_abi {
                                meta_chip(ui, abi, p.text_muted, p.surface_alt);
                            }
                        } else if !apk.native_abis.is_empty() {
                            meta_chip(ui, &apk.native_abis.join(" / "), p.text_muted, p.surface_alt);
                        } else {
                            meta_chip(ui, "纯 Java", p.text_muted, p.surface_alt);
                        }
                        if apk.debuggable {
                            meta_chip(ui, "可调试", p.warn, p.warn_soft);
                        }
                    });
                });
            });

            ui.add_space(10.0);

            // 2) 安装中进度面板 或 兼容性预检横幅
            if let Some(prog) = self.progress.clone() {
                Frame::new()
                    .fill(p.accent_soft)
                    .stroke(Stroke::new(1.0_f32, p.accent))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let idx = match prog.stage {
                                InstallStage::Preparing | InstallStage::Pushing => 0,
                                InstallStage::Installing => 1,
                                InstallStage::Cleaning | InstallStage::Success => 2,
                                _ => 0,
                            };
                            for (i, name) in ["1. 推送", "2. 安装", "3. 完成"].iter().enumerate() {
                                let active = i <= idx;
                                badge_pill(
                                    ui,
                                    name,
                                    if active { p.accent_text } else { p.text_muted },
                                    if active { p.accent } else { p.surface },
                                );
                            }
                            if self.batch_total > 1 {
                                badge_pill(
                                    ui,
                                    &format!("第 {} / {} 个", self.batch_idx, self.batch_total),
                                    p.info,
                                    p.info_soft,
                                );
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if !prog.indeterminate {
                                    ui.label(
                                        RichText::new(format!("{}%", prog.percent))
                                            .strong()
                                            .size(13.5)
                                            .monospace()
                                            .color(p.accent),
                                    );
                                }
                            });
                        });

                        ui.add_space(8.0);
                        let frac = if prog.indeterminate {
                            // 轻量级平滑脉动位置（零重动画对象）
                            let t = ui.ctx().input(|i| i.time);
                            ui.ctx().request_repaint_after(Duration::from_millis(50));
                            ((t * 0.6) % 1.0) as f32
                        } else {
                            prog.percent as f32 / 100.0
                        };
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_height(8.0)
                                .fill(p.accent),
                        );

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let mut status_text = prog.message.clone();
                            if let (Some(sent), Some(tot)) = (prog.bytes_sent, prog.bytes_total) {
                                if prog.stage == InstallStage::Pushing && tot > 0 {
                                    let speed = self
                                        .push_started_at
                                        .map(|s| s.elapsed().as_secs_f64())
                                        .filter(|&e| e > 0.3 && sent > 0)
                                        .map(|e| format!("  ·  {}/s", format_bytes((sent as f64 / e) as u64)))
                                        .unwrap_or_default();
                                    status_text.push_str(&format!(
                                        "   {} / {}{speed}",
                                        format_bytes(sent),
                                        format_bytes(tot)
                                    ));
                                }
                            }
                            ui.label(RichText::new(status_text).size(12.5).color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button(RichText::new("取消").color(p.err))
                                    .clicked()
                                {
                                    self.cancel_install();
                                }
                            });
                        });
                    });
            } else {
                // 兼容性横幅（修复：展开后依然可以点击折叠！）
                let (fg, bg) = level_colors(report.level, p);
                Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, fg))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let has_more = report.issues.len() > 2;
                        ui.horizontal(|ui| {
                            status_dot(ui, fg, 8.0);
                            ui.label(RichText::new(&report.headline).strong().size(13.5).color(fg));
                            if has_more {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let txt = if self.compat_expanded {
                                        "收起详情 ▲".to_string()
                                    } else {
                                        format!("展开全部 {} 条 ▼", report.issues.len())
                                    };
                                    if ui.button(RichText::new(txt).size(11.5).color(fg)).clicked() {
                                        self.compat_expanded = !self.compat_expanded;
                                    }
                                });
                            }
                        });

                        let show_n = if self.compat_expanded {
                            report.issues.len()
                        } else {
                            report.issues.len().min(2)
                        };
                        if show_n > 0 {
                            ui.add_space(6.0);
                            for issue in &report.issues[..show_n] {
                                let (ifg, _) = level_colors(issue.level, p);
                                ui.horizontal_top(|ui| {
                                    ui.add_space(2.0);
                                    status_dot(ui, ifg, 6.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(
                                            RichText::new(&issue.title)
                                                .strong()
                                                .size(12.5)
                                                .color(p.text),
                                        );
                                        if !issue.detail.is_empty() {
                                            ui.label(
                                                RichText::new(&issue.detail)
                                                    .size(12.0)
                                                    .color(p.text_muted),
                                            );
                                        }
                                    });
                                });
                            }
                        }
                    });
            }

            // 若是分包容器且已展开，顺便展示分包选择清单
            if self.compat_expanded {
                if let Some(sel) = selection_for(&apk, device.as_ref()) {
                    ui.add_space(8.0);
                    Frame::new()
                        .fill(p.surface_alt)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(RichText::new("分包清单").strong().size(12.0).color(p.text_muted));
                            for s in &sel.splits {
                                ui.horizontal(|ui| {
                                    let mark = if s.selected { "✓" } else { "×" };
                                    let col = if s.selected { p.ok } else { p.text_muted };
                                    ui.label(RichText::new(mark).strong().color(col));
                                    ui.label(
                                        RichText::new(&s.entry_name)
                                            .size(11.5)
                                            .monospace()
                                            .color(if s.selected { p.text } else { p.text_muted }),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let kind_tag = match s.kind {
                                            SplitKind::Base => "base",
                                            SplitKind::Abi => s.abi.as_deref().unwrap_or("abi"),
                                            SplitKind::Density => s.config.as_deref().unwrap_or("density"),
                                            SplitKind::Language => s.config.as_deref().unwrap_or("lang"),
                                            SplitKind::Texture => s.config.as_deref().unwrap_or("texture"),
                                            SplitKind::Other => "module",
                                        };
                                        ui.label(
                                            RichText::new(format!("{} · {kind_tag}", format_bytes(s.raw_size)))
                                                .size(11.5)
                                                .monospace()
                                                .color(p.text_muted),
                                        );
                                    });
                                });
                            }
                        });
                }
            }

            ui.add_space(12.0);

            // 3) 底部主操作栏
            let installed_now = apk
                .package_name
                .as_deref()
                .is_some_and(|pkg| self.last_installed_pkgs.contains(pkg));
            let dev_ready = device
                .as_ref()
                .is_some_and(|d| d.state == DeviceState::Device);

            ui.horizontal(|ui| {
                if let Some(d) = &device {
                    if installed_now && !self.installing {
                        status_dot(ui, p.ok, 7.0);
                        ui.label(
                            RichText::new(format!("已安装到 {}", d.display_name()))
                                .size(12.5)
                                .color(p.ok),
                        );
                    } else if report.installable && dev_ready && !self.installing {
                        ui.label(
                            RichText::new(format!("将安装到 {}", d.display_name()))
                                .size(12.5)
                                .color(p.text_muted),
                        );
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if installed_now && !self.installing && dev_ready {
                        let open_btn = egui::Button::new(
                            RichText::new("打开应用")
                                .strong()
                                .size(14.0)
                                .color(p.accent_text),
                        )
                        .fill(p.accent)
                        .min_size(Vec2::new(124.0, 38.0));
                        if ui.add(open_btn).clicked() {
                            if let Some(pkg) = apk.package_name.clone() {
                                self.launch_pkg(pkg);
                            }
                        }
                        if ui
                            .add_enabled(
                                report.installable,
                                egui::Button::new("重新安装").min_size(Vec2::new(92.0, 38.0)),
                            )
                            .clicked()
                        {
                            self.start_install();
                        }
                    } else {
                        let can_install = report.installable && dev_ready && !self.installing;
                        let label = if self.installing {
                            "安装中…"
                        } else if report.installable {
                            "开始安装"
                        } else {
                            "无法安装"
                        };
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .strong()
                                .size(14.0)
                                .color(if can_install { p.accent_text } else { p.text_muted }),
                        )
                        .fill(if can_install { p.accent } else { p.surface_alt })
                        .min_size(Vec2::new(132.0, 38.0));
                        if ui.add_enabled(can_install, btn).clicked() {
                            self.start_install();
                        }
                    }
                });
            });
        });
    }

    fn render_settings_window(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.settings_open {
            return;
        }
        let mut open = self.settings_open;
        let supports_grant = self
            .active_device()
            .and_then(|d| d.sdk_int)
            .is_none_or(|sdk| sdk >= 23);
        let has_root_state = self.active_device().and_then(|d| d.has_root);

        egui::Window::new("设置")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
                    let mut changed = false;

                    ui.label(RichText::new("外观").strong().size(12.0).color(p.accent));
                    ui.horizontal(|ui| {
                        ui.label("界面主题");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .selectable_label(self.settings.theme == ThemeMode::Light, "浅色")
                                .clicked()
                            {
                                self.settings.theme = ThemeMode::Light;
                                apply_theme(ctx, ThemeMode::Light);
                                changed = true;
                            }
                            if ui
                                .selectable_label(self.settings.theme == ThemeMode::Dark, "深色")
                                .clicked()
                            {
                                self.settings.theme = ThemeMode::Dark;
                                apply_theme(ctx, ThemeMode::Dark);
                                changed = true;
                            }
                        });
                    });

                    ui.separator();
                    ui.label(RichText::new("安装选项").strong().size(12.0).color(p.accent));

                    changed |= setting_toggle(
                        ui,
                        p,
                        "批量安装",
                        "拖入多个安装包时按顺序连续安装，遇错即停。",
                        &mut self.settings.batch_install,
                        true,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "覆盖安装 (-r)",
                        "已安装同包名应用时直接替换并保留数据。",
                        &mut self.settings.replace,
                        true,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "自动授予全部运行时权限 (-g)",
                        if supports_grant {
                            "安装时自动授权（Android 6.0+）。"
                        } else {
                            "当前设备低于 Android 6.0，不支持该参数，已自动跳过。"
                        },
                        &mut self.settings.grant_all,
                        supports_grant,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "允许版本降级 (-d)",
                        "设备已装更高版本时强制降级安装，可能丢失数据。",
                        &mut self.settings.allow_downgrade,
                        true,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "允许测试包 (-t)",
                        "允许安装标记为 testOnly 的调试安装包。",
                        &mut self.settings.allow_test,
                        true,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "安装后自动启动",
                        "安装成功后自动拉起应用主界面。",
                        &mut self.settings.launch_after_install,
                        true,
                    );
                    changed |= setting_toggle(
                        ui,
                        p,
                        "自动清理设备临时文件",
                        "安装结束后删除 /data/local/tmp 下的临时安装包。",
                        &mut self.settings.auto_cleanup,
                        true,
                    );

                    ui.separator();
                    ui.label(RichText::new("Root 强制安装").strong().size(12.0).color(p.accent));

                    let root_desc = match has_root_state {
                        Some(true) => "当前设备已确认具备 Root 权限，将通过 su 执行 pm 绕过厂商限制。",
                        Some(false) => "当前设备未检测到可用 su，开启后仍会退回普通安装。",
                        None => "通过 su 执行安装命令，首次会在设备上弹 Root 授权框。",
                    };
                    let prev_root = self.settings.root_install;
                    if setting_toggle(
                        ui,
                        p,
                        "通过 root 执行安装",
                        root_desc,
                        &mut self.settings.root_install,
                        true,
                    ) {
                        changed = true;
                        self.adb.set_detect_root_on_enrich(self.settings.root_install);
                        if !self.settings.root_install {
                            // 关闭 root 时同步关闭依赖开关，彻底杜绝残留误触发
                            self.settings.root_force_uninstall = false;
                        } else if !prev_root {
                            let adb = Arc::clone(&self.adb);
                            std::thread::spawn(move || {
                                for d in adb.get_devices() {
                                    if d.state == DeviceState::Device && d.has_root.is_none() {
                                        adb.check_root(&d);
                                    }
                                }
                            });
                        }
                    }

                    changed |= setting_toggle(
                        ui,
                        p,
                        "签名冲突/降级时先卸载旧版本",
                        "危险操作：将清除旧版本应用的全部本地数据后再重装。",
                        &mut self.settings.root_force_uninstall,
                        self.settings.root_install,
                    );

                    ui.separator();
                    ui.label(RichText::new("ADB 路径").strong().size(12.0).color(p.accent));
                    ui.label(
                        RichText::new("留空则自动探测（内置 → Android SDK → 系统 PATH）。修改后点「应用」生效。")
                            .size(11.5)
                            .color(p.text_muted),
                    );
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.adb_path_draft)
                                .desired_width(300.0)
                                .hint_text("例如 D:\\Android\\platform-tools\\adb.exe"),
                        );
                        if ui.button("应用").clicked() {
                            self.apply_adb_path_override();
                        }
                        if ui.button("自动").clicked() {
                            self.adb_path_draft.clear();
                            self.apply_adb_path_override();
                        }
                    });

                    ui.separator();
                    ui.label(
                        RichText::new(format!(
                            "Winstall v{} · 100% 纯 Rust 原生驱动 · 不联网、不上传任何数据。",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .size(11.5)
                        .color(p.text_muted),
                    );

                    if changed {
                        self.save_settings();
                    }
                });
            });
        self.settings_open = open;
    }

    fn render_apps_window(&mut self, ctx: &egui::Context, p: Palette) {
        if !self.apps_open {
            return;
        }
        let mut open = self.apps_open;
        let dev_name = self
            .active_device()
            .map(|d| d.display_name().to_string())
            .unwrap_or_else(|| "未连接设备".into());

        let mut user_cnt = 0usize;
        let mut sys_cnt = 0usize;
        for a in &self.apps {
            if a.is_system {
                sys_cnt += 1;
            } else {
                user_cnt += 1;
            }
        }

        let mut pending_resolve: Option<(String, Option<String>)> = None;
        let mut pending_action: Option<(InstalledApp, AppAction)> = None;
        let mut want_reload = false;
        let mut want_batch_resolve = false;

        egui::Window::new(format!("管理应用 · {dev_name}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(720.0, 520.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                // 工具栏
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.apps_filter == AppFilter::All,
                            format!("全部 {}", self.apps.len()),
                        )
                        .clicked()
                    {
                        self.apps_filter = AppFilter::All;
                    }
                    if ui
                        .selectable_label(
                            self.apps_filter == AppFilter::User,
                            format!("用户 {user_cnt}"),
                        )
                        .clicked()
                    {
                        self.apps_filter = AppFilter::User;
                    }
                    if ui
                        .selectable_label(
                            self.apps_filter == AppFilter::System,
                            format!("系统 {sys_cnt}"),
                        )
                        .clicked()
                    {
                        self.apps_filter = AppFilter::System;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(!self.apps_loading, egui::Button::new("刷新"))
                            .clicked()
                        {
                            want_reload = true;
                        }
                        if ui
                            .add_enabled(
                                !self.apps_resolving_batch && !self.apps_loading,
                                egui::Button::new(if self.apps_resolving_batch {
                                    "解析中…"
                                } else {
                                    "解析用户应用名"
                                }),
                            )
                            .clicked()
                        {
                            want_batch_resolve = true;
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.apps_query)
                                .desired_width(180.0)
                                .hint_text("搜索包名或应用名…"),
                        );
                    });
                });

                ui.separator();

                if self.apps_loading && self.apps.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(40.0);
                        ui.spinner();
                        ui.label(RichText::new("正在读取已安装应用列表…").color(p.text_muted));
                    });
                    return;
                }

                let q = self.apps_query.trim().to_ascii_lowercase();
                let filtered: Vec<InstalledApp> = self
                    .apps
                    .iter()
                    .filter(|a| match self.apps_filter {
                        AppFilter::All => true,
                        AppFilter::User => !a.is_system,
                        AppFilter::System => a.is_system,
                    })
                    .filter(|a| {
                        q.is_empty()
                            || a.package_name.to_ascii_lowercase().contains(&q)
                            || a.label
                                .as_deref()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&q)
                    })
                    .cloned()
                    .collect();

                if filtered.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(40.0);
                        ui.label(RichText::new("没有匹配的应用").color(p.text_muted));
                    });
                    return;
                }

                // 虚拟滚动列表：几百上千个应用也能保持 120 FPS 丝滑滚动
                let row_h = 42.0;
                ScrollArea::vertical().auto_shrink([false; 2]).show_rows(
                    ui,
                    row_h,
                    filtered.len(),
                    |ui, range| {
                        for app in &filtered[range] {
                            let busy = self.apps_busy_pkg.as_deref() == Some(app.package_name.as_str());
                            let tex_key = format!("app:{}", app.package_name);
                            let ico = self.texture_for(&tex_key, app.icon.as_ref());

                            Frame::new()
                                .fill(p.surface)
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if let Some(t) = &ico {
                                            ui.add(
                                                egui::Image::new(t)
                                                    .fit_to_exact_size(Vec2::splat(28.0))
                                                    .corner_radius(CornerRadius::same(6)),
                                            );
                                        } else {
                                            let ch = app
                                                .label
                                                .as_deref()
                                                .unwrap_or(&app.package_name)
                                                .chars()
                                                .next()
                                                .unwrap_or('A')
                                                .to_uppercase()
                                                .to_string();
                                            Frame::new()
                                                .fill(p.surface_alt)
                                                .corner_radius(CornerRadius::same(6))
                                                .show(ui, |ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::splat(28.0),
                                                        Layout::centered_and_justified(
                                                            egui::Direction::TopDown,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(ch)
                                                                    .strong()
                                                                    .size(12.5)
                                                                    .color(p.text_muted),
                                                            );
                                                        },
                                                    );
                                                });
                                        }

                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            ui.horizontal(|ui| {
                                                if let Some(lbl) = &app.label {
                                                    ui.label(
                                                        RichText::new(lbl)
                                                            .strong()
                                                            .size(13.0)
                                                            .color(p.text),
                                                    );
                                                } else {
                                                    ui.label(
                                                        RichText::new(&app.package_name)
                                                            .size(12.5)
                                                            .monospace()
                                                            .color(p.text),
                                                    );
                                                }
                                                if app.is_system {
                                                    badge_pill(ui, "系统", p.text_muted, p.surface_alt);
                                                }
                                                if app.is_disabled {
                                                    badge_pill(ui, "已停用", p.warn, p.warn_soft);
                                                }
                                            });
                                            if app.label.is_some() {
                                                let mut sub = app.package_name.clone();
                                                if let Some(vc) = app.version_code {
                                                    sub.push_str(&format!(" · v{vc}"));
                                                }
                                                ui.label(
                                                    RichText::new(sub)
                                                        .size(11.0)
                                                        .monospace()
                                                        .color(p.text_muted),
                                                );
                                            }
                                        });

                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if busy {
                                                ui.spinner();
                                            } else {
                                                if ui
                                                    .small_button(RichText::new("卸载").color(p.err))
                                                    .clicked()
                                                {
                                                    pending_action = Some((app.clone(), AppAction::Uninstall));
                                                }
                                                if ui.small_button("清数据").clicked() {
                                                    pending_action = Some((app.clone(), AppAction::ClearData));
                                                }
                                                let toggle_lbl = if app.is_disabled { "启用" } else { "停用" };
                                                let toggle_act = if app.is_disabled {
                                                    AppAction::Enable
                                                } else {
                                                    AppAction::Disable
                                                };
                                                if ui.small_button(toggle_lbl).clicked() {
                                                    pending_action = Some((app.clone(), toggle_act));
                                                }
                                                if ui.small_button("强停").clicked() {
                                                    pending_action = Some((app.clone(), AppAction::ForceStop));
                                                }
                                                if ui.small_button("打开").clicked() {
                                                    pending_action = Some((app.clone(), AppAction::Launch));
                                                }
                                                if app.label.is_none() && app.apk_path.is_some() {
                                                    if ui.small_button("解析").clicked() {
                                                        pending_resolve = Some((
                                                            app.package_name.clone(),
                                                            app.apk_path.clone(),
                                                        ));
                                                    }
                                                }
                                            }
                                        });
                                    });
                                });
                        }
                    },
                );
            });

        self.apps_open = open;
        if want_reload {
            self.reload_apps();
        }
        if want_batch_resolve {
            self.resolve_user_apps_batch();
        }
        if let Some((pkg, path)) = pending_resolve {
            self.resolve_single_app(pkg, path);
        }
        if let Some((app, act)) = pending_action {
            self.run_app_action(&app, act);
        }
    }

    fn render_toast(&mut self, ctx: &egui::Context, p: Palette) {
        let Some(toast) = &self.toast else { return };
        let (fg, bg) = match toast.severity {
            ToastSeverity::Ok => (p.ok, p.ok_soft),
            ToastSeverity::Warn => (p.warn, p.warn_soft),
            ToastSeverity::Err => (p.err, p.err_soft),
            ToastSeverity::Info => (p.info, p.info_soft),
        };
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("winstall_toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -48.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, fg))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            status_dot(ui, fg, 7.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(&toast.title).strong().size(13.0).color(p.text));
                                if let Some(d) = &toast.detail {
                                    ui.label(RichText::new(d).size(12.0).color(p.text_muted));
                                }
                            });
                            ui.add_space(8.0);
                            if ui.small_button("×").clicked() {
                                dismiss = true;
                            }
                        });
                    });
            });
        if dismiss {
            self.toast = None;
        }
    }
}

impl eframe::App for WinstallApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(feature = "capture")]
        capture::tick_capture(self, ctx);

        self.drain_messages();

        // 处理全窗口文件拖放
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.load_paths(dropped);
        }

        let p = palette(self.settings.theme);

        self.render_header(ctx, p);
        self.render_footer(ctx, p);

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(24, 18)))
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    let max_w = ui.available_width().min(860.0);
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(max_w);
                        ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                            self.render_device_section(ui, p);
                            ui.add_space(12.0);
                            self.render_apk_section(ui, p);
                        });
                    });
                });
            });

        // 全窗口拖拽悬浮提示（已载入包时也给清晰反馈）
        if !self.apks.is_empty() && ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            egui::Area::new(egui::Id::new("drop_overlay"))
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 60.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(p.accent)
                        .corner_radius(CornerRadius::same(99))
                        .inner_margin(Margin::symmetric(16, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("松开鼠标以载入新的安装包")
                                    .strong()
                                    .size(13.0)
                                    .color(p.accent_text),
                            );
                        });
                });
        }

        self.render_settings_window(ctx, p);
        self.render_apps_window(ctx, p);
        self.render_toast(ctx, p);

        if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

/* ------------------------------ 小型 UI 组件 ------------------------------ */

fn card_frame(p: Palette, border: Color32) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

fn status_dot(ui: &mut egui::Ui, color: Color32, diameter: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), diameter * 0.5, color);
}

fn badge_pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).strong().size(11.0).color(fg));
        });
}

fn meta_chip(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(fg));
        });
}

fn level_colors(level: CompatLevel, p: Palette) -> (Color32, Color32) {
    match level {
        CompatLevel::Ok => (p.ok, p.ok_soft),
        CompatLevel::Info => (p.info, p.info_soft),
        CompatLevel::Warning => (p.warn, p.warn_soft),
        CompatLevel::Error => (p.err, p.err_soft),
    }
}

fn setting_toggle(
    ui: &mut egui::Ui,
    p: Palette,
    title: &str,
    desc: &str,
    value: &mut bool,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width(360.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(title).strong().size(13.0).color(p.text));
                ui.label(RichText::new(desc).size(11.5).color(p.text_muted));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.checkbox(value, "").changed() {
                    changed = true;
                }
            });
        });
    });
    ui.add_space(4.0);
    changed
}

fn load_window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../build/icon.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

fn main() -> eframe::Result<()> {
    let initial_files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Winstall")
        .with_inner_size([980.0, 760.0])
        .with_min_inner_size([780.0, 560.0])
        .with_drag_and_drop(true);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Winstall",
        options,
        Box::new(move |cc| Ok(Box::new(WinstallApp::new(cc, initial_files)))),
    )
}
