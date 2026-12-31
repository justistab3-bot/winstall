#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use image::{ImageFormat, RgbaImage};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use winstall_core::{
    evaluate_compat, looks_like_package, selection_for, AdbEvent, AdbManager, AdbStatus, ApkCache,
    ApkInfo, AppAction, AppActionResult, AppManager, AppSettings, BundleInfo, BundleKind,
    CompatReport, DeviceInfo, IconRgba, InstallOptions, InstallProgress, InstallResult,
    InstalledApp, Installer, SettingsStore,
};

struct BackendState {
    adb: Arc<AdbManager>,
    installer: Arc<Installer>,
    apps: Arc<AppManager>,
    apk_cache: Arc<ApkCache>,
    settings_store: SettingsStore,
    settings: Mutex<AppSettings>,
    install_cancel: Mutex<Option<Arc<AtomicBool>>>,
    initial_paths: Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
struct ApkDto {
    file_path: String,
    file_name: String,
    file_size: u64,
    package_name: Option<String>,
    version_name: Option<String>,
    version_code: Option<u64>,
    min_sdk: Option<u32>,
    target_sdk: Option<u32>,
    compile_sdk: Option<u32>,
    app_label: Option<String>,
    icon_data_url: Option<String>,
    native_abis: Vec<String>,
    has_native_libs: bool,
    debuggable: bool,
    test_only: bool,
    is_split: bool,
    permissions: Vec<String>,
    launchable_activity: Option<String>,
    parse_error: Option<String>,
    bundle_kind: BundleKind,
    bundle: Option<BundleInfo>,
}

#[derive(Debug, Clone, Serialize)]
struct InitialStateDto {
    version: String,
    settings: AppSettings,
    adb_status: AdbStatus,
    devices: Vec<DeviceInfo>,
    initial_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct CompatEvalDto {
    report: CompatReport,
    selected_splits: usize,
    total_splits: usize,
    selected_split_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct AppDetailDto {
    label: Option<String>,
    icon_data_url: Option<String>,
}

fn encode_icon_data_url(icon: Option<&IconRgba>) -> Option<String> {
    let icon = icon?;
    let img = RgbaImage::from_raw(icon.width, icon.height, icon.pixels.clone())?;
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
    Some(format!("data:image/png;base64,{b64}"))
}

fn apk_to_dto(apk: &ApkInfo) -> ApkDto {
    ApkDto {
        file_path: apk.file_path.to_string_lossy().into_owned(),
        file_name: apk.file_name.clone(),
        file_size: apk.file_size,
        package_name: apk.package_name.clone(),
        version_name: apk.version_name.clone(),
        version_code: apk.version_code,
        min_sdk: apk.min_sdk,
        target_sdk: apk.target_sdk,
        compile_sdk: apk.compile_sdk,
        app_label: apk.app_label.clone(),
        icon_data_url: encode_icon_data_url(apk.icon.as_ref()),
        native_abis: apk.native_abis.clone(),
        has_native_libs: apk.has_native_libs,
        debuggable: apk.debuggable,
        test_only: apk.test_only,
        is_split: apk.is_split,
        permissions: apk.permissions.clone(),
        launchable_activity: apk.launchable_activity.clone(),
        parse_error: apk.parse_error.clone(),
        bundle_kind: apk.bundle_kind,
        bundle: apk.bundle.clone(),
    }
}

#[tauri::command]
fn get_initial_state(state: State<'_, BackendState>) -> InitialStateDto {
    let settings = state.settings.lock().unwrap().clone();
    let initial_paths = std::mem::take(&mut *state.initial_paths.lock().unwrap());
    InitialStateDto {
        version: env!("CARGO_PKG_VERSION").to_string(),
        settings,
        adb_status: state.adb.get_status(),
        devices: state.adb.get_devices(),
        initial_paths,
    }
}

#[tauri::command]
async fn refresh_devices(state: State<'_, BackendState>) -> Result<Vec<DeviceInfo>, String> {
    let adb = Arc::clone(&state.adb);
    tauri::async_runtime::spawn_blocking(move || adb.refresh_devices())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn repair_adb(state: State<'_, BackendState>) -> Result<AdbStatus, String> {
    let adb = Arc::clone(&state.adb);
    tauri::async_runtime::spawn_blocking(move || {
        adb.repair();
        adb.get_status()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_settings(state: State<'_, BackendState>, settings: AppSettings) -> AppSettings {
    let prev_override = state.settings.lock().unwrap().adb_path_override.clone();
    *state.settings.lock().unwrap() = settings.clone();
    state.settings_store.save(&settings);
    state
        .adb
        .set_detect_root_on_enrich(settings.root_install);
    if prev_override != settings.adb_path_override {
        state
            .adb
            .set_adb_path_override(settings.adb_path_override.clone());
        let adb = Arc::clone(&state.adb);
        std::thread::spawn(move || {
            adb.repair();
        });
    }
    settings
}

#[tauri::command]
async fn parse_packages(
    state: State<'_, BackendState>,
    paths: Vec<String>,
) -> Result<Vec<ApkDto>, String> {
    let cache = Arc::clone(&state.apk_cache);
    let valid_paths: Vec<PathBuf> = paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| looks_like_package(p))
        .collect();
    tauri::async_runtime::spawn_blocking(move || {
        cache
            .parse_many(&valid_paths)
            .iter()
            .map(apk_to_dto)
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn evaluate_package_compat(
    state: State<'_, BackendState>,
    path: String,
    device_id: Option<String>,
) -> CompatEvalDto {
    let apk = state.apk_cache.parse_cached(&PathBuf::from(path));
    let device = device_id.and_then(|id| state.adb.get_device(&id));
    let report = evaluate_compat(Some(&apk), device.as_ref());
    let (selected_splits, total_splits, selected_split_names) =
        if let Some(sel) = selection_for(&apk, device.as_ref()) {
            let names = sel
                .splits
                .iter()
                .filter(|s| s.selected)
                .map(|s| s.entry_name.clone())
                .collect::<Vec<_>>();
            (names.len(), sel.splits.len(), names)
        } else {
            (0, 0, Vec::new())
        };
    CompatEvalDto {
        report,
        selected_splits,
        total_splits,
        selected_split_names,
    }
}

#[tauri::command]
async fn start_install(
    app: AppHandle,
    state: State<'_, BackendState>,
    path: String,
    device_id: String,
    options: InstallOptions,
) -> Result<InstallResult, String> {
    let device = state
        .adb
        .get_device(&device_id)
        .ok_or_else(|| "目标设备已断开连接".to_string())?;
    let apk = state.apk_cache.parse_cached(&PathBuf::from(path));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = state.install_cancel.lock().unwrap();
        if let Some(prev) = guard.as_ref() {
            prev.store(true, Ordering::Relaxed);
        }
        *guard = Some(Arc::clone(&cancel));
    }

    let installer = Arc::clone(&state.installer);
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        installer.install(&device, &apk, &options, cancel, move |prog: InstallProgress| {
            let _ = handle.emit("install-progress", prog);
        })
    })
    .await
    .map_err(|e| e.to_string())?;

    *state.install_cancel.lock().unwrap() = None;
    Ok(result)
}

#[tauri::command]
fn cancel_install(state: State<'_, BackendState>) {
    if let Some(flag) = state.install_cancel.lock().unwrap().as_ref() {
        flag.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
async fn launch_app(
    state: State<'_, BackendState>,
    device_id: String,
    package_name: String,
) -> Result<bool, String> {
    let device = state
        .adb
        .get_device(&device_id)
        .ok_or_else(|| "目标设备未连接".to_string())?;
    let installer = Arc::clone(&state.installer);
    tauri::async_runtime::spawn_blocking(move || installer.launch(&device, &package_name))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_installed_apps(
    state: State<'_, BackendState>,
    device_id: String,
) -> Result<Vec<InstalledApp>, String> {
    let device = state
        .adb
        .get_device(&device_id)
        .ok_or_else(|| "目标设备未连接".to_string())?;
    let apps = Arc::clone(&state.apps);
    tauri::async_runtime::spawn_blocking(move || apps.list(&device))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn resolve_app_detail(
    state: State<'_, BackendState>,
    device_id: String,
    apk_path: String,
) -> Result<AppDetailDto, String> {
    let device = state
        .adb
        .get_device(&device_id)
        .ok_or_else(|| "目标设备未连接".to_string())?;
    let apps = Arc::clone(&state.apps);
    tauri::async_runtime::spawn_blocking(move || {
        let info = apps.resolve_details(&device, &apk_path)?;
        Ok::<AppDetailDto, String>(AppDetailDto {
            label: info.app_label,
            icon_data_url: encode_icon_data_url(info.icon.as_ref()),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn run_app_action(
    state: State<'_, BackendState>,
    device_id: String,
    package_name: String,
    action: AppAction,
) -> Result<AppActionResult, String> {
    let device = state
        .adb
        .get_device(&device_id)
        .ok_or_else(|| "目标设备未连接".to_string())?;
    let apps = Arc::clone(&state.apps);
    tauri::async_runtime::spawn_blocking(move || apps.run(&device, &package_name, action))
        .await
        .map_err(|e| e.to_string())
}

/// Remove inherited WebView2 environment variables that override Tauri's isolated
/// per-app user data directory or browser arguments on Windows.
///
/// Microsoft's WebView2 Loader gives `WEBVIEW2_USER_DATA_FOLDER` and
/// `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` higher precedence than the options passed
/// to `CreateCoreWebView2EnvironmentWithOptions`. When another application or tool sets
/// these globally, WebView2 forces Winstall into a shared user data folder with
/// mismatched environment options and aborts immediately with `HRESULT(0x8007139F)`
/// (`ERROR_INVALID_STATE`).
#[cfg(windows)]
fn sanitize_webview2_env() {
    std::env::remove_var("WEBVIEW2_USER_DATA_FOLDER");
    std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");

    if let Some(dir) = std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER") {
        if dir.is_empty() || !std::path::Path::new(&dir).is_dir() {
            std::env::remove_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER");
        }
    }
}

fn main() {
    #[cfg(windows)]
    sanitize_webview2_env();

    let settings_store = SettingsStore::new();
    let settings = settings_store.load();

    let adb = Arc::new(AdbManager::new());
    adb.set_adb_path_override(settings.adb_path_override.clone());
    adb.set_detect_root_on_enrich(settings.root_install);

    let installer = Arc::new(Installer::new(Arc::clone(&adb)));
    let apps = Arc::new(AppManager::new(Arc::clone(&adb)));
    let apk_cache = Arc::new(ApkCache::new(64));

    let initial_paths: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| looks_like_package(&PathBuf::from(arg)))
        .collect();

    let state = BackendState {
        adb: Arc::clone(&adb),
        installer,
        apps,
        apk_cache,
        settings_store,
        settings: Mutex::new(settings),
        install_cancel: Mutex::new(None),
        initial_paths: Mutex::new(initial_paths),
    };

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(move |app| {
            let handle = app.handle().clone();
            let adb_ref = Arc::clone(&app.state::<BackendState>().adb);
            adb_ref.set_listener(move |event| match event {
                AdbEvent::DevicesChanged(devices) => {
                    let _ = handle.emit("adb-devices", devices);
                }
                AdbEvent::StatusChanged(status) => {
                    let _ = handle.emit("adb-status", status);
                }
            });
            // Auto-locate ADB, start server, fetch initial devices, then begin live tracking
            // in the background so window startup is never blocked.
            std::thread::spawn(move || {
                if adb_ref.ensure_server() {
                    let _ = adb_ref.refresh_devices();
                    adb_ref.start_tracking();
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            refresh_devices,
            repair_adb,
            save_settings,
            parse_packages,
            evaluate_package_compat,
            start_install,
            cancel_install,
            launch_app,
            list_installed_apps,
            resolve_app_detail,
            run_app_action,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Winstall Tauri application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            app_handle.state::<BackendState>().adb.stop_tracking();
        }
    });
}

#[cfg(all(test, windows))]
mod tests {
    use super::sanitize_webview2_env;

    #[test]
    fn sanitize_webview2_env_clears_conflicting_and_invalid_vars() {
        let orig_udf = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER");
        let orig_args = std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
        let orig_exe = std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER");

        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", r"C:\Temp\shared-webview2");
        std::env::set_var(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "--remote-debugging-port=9334",
        );
        std::env::set_var(
            "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER",
            r"C:\nonexistent-webview2-runtime-dir-for-test",
        );

        sanitize_webview2_env();

        assert!(std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none());
        assert!(std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_none());
        assert!(std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").is_none());

        // Existing directory for Fixed-Version WebView2 runtime should be preserved.
        let valid_dir = std::env::temp_dir();
        std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", &valid_dir);
        sanitize_webview2_env();
        assert_eq!(
            std::env::var_os("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").as_deref(),
            Some(valid_dir.as_os_str())
        );

        // Restore original process environment.
        match orig_udf {
            Some(v) => std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", v),
            None => std::env::remove_var("WEBVIEW2_USER_DATA_FOLDER"),
        }
        match orig_args {
            Some(v) => std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", v),
            None => std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"),
        }
        match orig_exe {
            Some(v) => std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", v),
            None => std::env::remove_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER"),
        }
    }
}
