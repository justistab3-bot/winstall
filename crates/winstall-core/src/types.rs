use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 设备 CPU 位宽：32 位 / 64 位 / 两者皆可 / 未知
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchBitness {
    Bit32,
    Bit64,
    Both,
    Unknown,
}

impl ArchBitness {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bit32 => "32 位系统",
            Self::Bit64 => "64 位系统",
            Self::Both => "32 / 64 位",
            Self::Unknown => "架构未知",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceState {
    Device,
    Unauthorized,
    Offline,
    Bootloader,
    Recovery,
    Sideload,
    Connecting,
    Unknown,
}

impl DeviceState {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            "authorizing" | "connecting" => Self::Connecting,
            "recovery" | "rescue" => Self::Recovery,
            "sideload" => Self::Sideload,
            "bootloader" | "fastboot" => Self::Bootloader,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Device => "已连接",
            Self::Unauthorized => "未授权",
            Self::Offline => "离线",
            Self::Connecting => "握手中",
            Self::Recovery => "Recovery",
            Self::Sideload => "Sideload",
            Self::Bootloader => "Bootloader",
            Self::Unknown => "未知状态",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// 稳定身份：正常等于 serial；无序列号设备为 "transport-<n>"
    pub id: String,
    pub serial: String,
    /// 为 true 时所有 adb 调用必须改用 -t <transport_id>
    pub serial_missing: bool,
    pub state: DeviceState,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,

    pub enriched: bool,
    pub enrich_error: Option<String>,
    pub android_release: Option<String>,
    pub sdk_int: Option<u32>,
    pub abi: Option<String>,
    pub abi_list: Vec<String>,
    pub abi_list_32: Vec<String>,
    pub abi_list_64: Vec<String>,
    pub bitness: ArchBitness,
    pub manufacturer: Option<String>,
    pub brand: Option<String>,
    pub is_emulator: bool,
    pub density_dpi: Option<u32>,
    pub locale: Option<String>,
    pub storage_free_bytes: Option<u64>,
    /// null 表示尚未检测，避免无谓触发设备 su 授权弹窗
    pub has_root: Option<bool>,
}

impl DeviceInfo {
    pub fn blank(
        id: String,
        serial: String,
        serial_missing: bool,
        state: DeviceState,
        model: Option<String>,
        product: Option<String>,
        device: Option<String>,
        transport_id: Option<String>,
    ) -> Self {
        Self {
            id,
            serial,
            serial_missing,
            state,
            model,
            product,
            device,
            transport_id,
            enriched: false,
            enrich_error: None,
            android_release: None,
            sdk_int: None,
            abi: None,
            abi_list: Vec::new(),
            abi_list_32: Vec::new(),
            abi_list_64: Vec::new(),
            bitness: ArchBitness::Unknown,
            manufacturer: None,
            brand: None,
            is_emulator: false,
            density_dpi: None,
            locale: None,
            storage_free_bytes: None,
            has_root: None,
        }
    }

    pub fn display_name(&self) -> &str {
        if let Some(m) = self.model.as_deref() {
            if !m.is_empty() {
                return m;
            }
        }
        if self.serial_missing {
            "未知设备"
        } else {
            &self.serial
        }
    }
}

/* ------------------------------ 分包安装 ------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BundleKind {
    Apk,
    Apks,
    Xapk,
    Apkm,
}

impl BundleKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Apk => "APK",
            Self::Apks => "APKS",
            Self::Xapk => "XAPK",
            Self::Apkm => "APKM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitKind {
    Base,
    Abi,
    Density,
    Language,
    Texture,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitApk {
    pub entry_name: String,
    pub size: u64,
    pub raw_size: u64,
    pub kind: SplitKind,
    pub config: Option<String>,
    pub abi: Option<String>,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObbEntry {
    pub entry_name: String,
    pub raw_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleInfo {
    pub kind: BundleKind,
    pub splits: Vec<SplitApk>,
    pub obb_files: Vec<ObbEntry>,
    pub warning: Option<String>,
    pub error: Option<String>,
}

/// 解码后的 RGBA8 图标像素，供原生 GPU 纹理零开销直传（避免 PNG/Base64 往返）
#[derive(Debug, Clone)]
pub struct IconRgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApkInfo {
    pub file_path: PathBuf,
    pub file_name: String,
    pub file_size: u64,
    pub package_name: Option<String>,
    pub version_name: Option<String>,
    /// 完整 64 位 versionCode（合并 versionCodeMajor << 32 | versionCode）
    pub version_code: Option<u64>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub compile_sdk: Option<u32>,
    pub app_label: Option<String>,
    #[serde(skip)]
    pub icon: Option<IconRgba>,
    pub native_abis: Vec<String>,
    pub has_native_libs: bool,
    pub debuggable: bool,
    pub test_only: bool,
    pub is_split: bool,
    pub permissions: Vec<String>,
    pub launchable_activity: Option<String>,
    pub parse_error: Option<String>,
    pub bundle_kind: BundleKind,
    pub bundle: Option<BundleInfo>,
}

impl ApkInfo {
    pub fn display_title(&self) -> &str {
        self.app_label
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.package_name.as_deref())
            .unwrap_or(&self.file_name)
    }

    pub fn is_usable(&self) -> bool {
        self.parse_error.is_none() || self.package_name.is_some()
    }
}

/* ------------------------------ 兼容性判定 ------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompatLevel {
    Ok = 0,
    Info = 1,
    Warning = 2,
    Error = 3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatIssue {
    pub level: CompatLevel,
    pub code: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompatReport {
    pub installable: bool,
    pub level: CompatLevel,
    pub headline: String,
    pub issues: Vec<CompatIssue>,
    pub matched_abi: Option<String>,
}

/* ------------------------------ 安装流水线 ------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallStage {
    Idle,
    Preparing,
    Pushing,
    Installing,
    Cleaning,
    Success,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallProgress {
    pub task_id: String,
    pub stage: InstallStage,
    /// 0..=100
    pub percent: u8,
    pub indeterminate: bool,
    pub message: String,
    pub raw: Option<String>,
    pub bytes_sent: Option<u64>,
    pub bytes_total: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallResult {
    pub task_id: String,
    pub ok: bool,
    pub stage: InstallStage,
    pub error_title: Option<String>,
    pub error_detail: Option<String>,
    pub raw_output: Option<String>,
    pub package_name: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallOptions {
    pub replace: bool,
    pub grant_all: bool,
    pub allow_downgrade: bool,
    pub allow_test: bool,
    pub launch_after_install: bool,
    pub auto_cleanup: bool,
    pub root_install: bool,
    /// 仅当 root_install 同为 true 时才允许生效（修复旧版关闭 root 后仍触发强卸的 bug）
    pub root_force_uninstall: bool,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            replace: true,
            grant_all: true,
            allow_downgrade: false,
            allow_test: false,
            launch_after_install: false,
            auto_cleanup: true,
            root_install: false,
            root_force_uninstall: false,
        }
    }
}

/* ------------------------------ 应用管理 ------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppAction {
    Launch,
    ForceStop,
    Disable,
    Enable,
    ClearData,
    Uninstall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub package_name: String,
    pub apk_path: Option<String>,
    pub is_system: bool,
    pub is_disabled: bool,
    pub version_code: Option<u64>,
    pub uid: Option<u32>,
    pub label: Option<String>,
    #[serde(skip)]
    pub icon: Option<IconRgba>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppActionResult {
    pub package_name: String,
    pub action: AppAction,
    pub ok: bool,
    pub message: String,
}

/* --------------------------------- ADB --------------------------------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdbSource {
    Bundled,
    Sdk,
    Path,
    AppData,
    Custom,
}

impl AdbSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bundled => "应用内置 platform-tools",
            Self::Sdk => "Android SDK",
            Self::Path => "系统 PATH",
            Self::AppData => "应用数据目录",
            Self::Custom => "自定义路径",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AdbLogLevel {
    Info,
    Fixed,
    Warn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdbLogEntry {
    pub id: u64,
    pub timestamp_secs: u64,
    pub level: AdbLogLevel,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdbStatus {
    pub available: bool,
    pub adb_path: Option<PathBuf>,
    pub source: Option<AdbSource>,
    pub client_version: Option<String>,
    pub server_version: Option<String>,
    pub server_port: u16,
    pub port_conflict: bool,
    pub version_conflict: bool,
    pub busy: bool,
    pub last_error: Option<String>,
    pub logs: Vec<AdbLogEntry>,
}

impl Default for AdbStatus {
    fn default() -> Self {
        Self {
            available: false,
            adb_path: None,
            source: None,
            client_version: None,
            server_version: None,
            server_port: 5037,
            port_conflict: false,
            version_conflict: false,
            busy: false,
            last_error: None,
            logs: Vec::new(),
        }
    }
}

/* --------------------------------- 设置 --------------------------------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub adb_path_override: String,
    pub replace: bool,
    pub grant_all: bool,
    pub allow_downgrade: bool,
    pub allow_test: bool,
    pub launch_after_install: bool,
    pub auto_cleanup: bool,
    pub batch_install: bool,
    pub root_install: bool,
    pub root_force_uninstall: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            adb_path_override: String::new(),
            replace: true,
            grant_all: true,
            allow_downgrade: false,
            allow_test: false,
            launch_after_install: false,
            auto_cleanup: true,
            batch_install: true,
            root_install: false,
            root_force_uninstall: false,
        }
    }
}

impl AppSettings {
    pub fn to_install_options(&self) -> InstallOptions {
        InstallOptions {
            replace: self.replace,
            grant_all: self.grant_all,
            allow_downgrade: self.allow_downgrade,
            allow_test: self.allow_test,
            launch_after_install: self.launch_after_install,
            auto_cleanup: self.auto_cleanup,
            root_install: self.root_install,
            root_force_uninstall: self.root_install && self.root_force_uninstall,
        }
    }
}

/* ------------------------------- 格式化工具 ------------------------------- */

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    } else {
        let m = ms / 60_000;
        let s = (ms % 60_000 + 500) / 1000;
        format!("{m} 分 {s} 秒")
    }
}
