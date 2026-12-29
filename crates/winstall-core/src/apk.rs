//! 统一 APK / 分包容器（.apk / .apks / .xapk / .apkm）高速解析入口 + 缓存。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. `looks_like_apk` 与全链路统一支持 `.apkm` 扩展名。
//! 2. `ABI_ORDER` 补全 `riscv64`。
//! 3. 分包解析使用原子计数器 + PID + 时间戳生成唯一临时目录，彻底杜绝并发/同毫秒解析时的目录碰撞。
//! 4. 缓存校验 `(mtime, file_size)` 且绝不缓存失败结果（防止瞬时锁/文件未就绪导致永久报错）。

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::arsc::ArscTable;
use crate::axml::{parse_axml, summarize_manifest, AxmlValue};
use crate::bundle::{is_bundle_extension, scan_bundle, BundleExtractor};
use crate::types::{ApkInfo, BundleInfo, BundleKind, IconRgba};
use crate::vector::{read_raster_icon, render_drawable_file_to_rgba, resolve_icon_value};
use crate::zip::ZipReader;

const ABI_ORDER: &[&str] = &[
    "arm64-v8a",
    "armeabi-v7a",
    "armeabi",
    "x86_64",
    "x86",
    "mips64",
    "mips",
    "riscv64",
];

const DENSITY_SUFFIXES: &[&str] = &[
    "xxxhdpi", "xxhdpi", "xhdpi", "hdpi", "mdpi", "ldpi", "nodpi", "",
];
const ICON_BASE_NAMES: &[&str] = &[
    "ic_launcher",
    "ic_launcher_round",
    "app_icon",
    "ic_launcher_foreground",
    "launcher_icon",
    "icon",
];
const ICON_DIRS: &[&str] = &["res/mipmap", "res/drawable"];
const ICON_EXTS: &[&str] = &[".png", ".webp", ".jpg", ".jpeg"];

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn looks_like_package(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "apk" | "apks" | "xapk" | "apkm"))
        .unwrap_or(false)
}

fn abi_rank(abi: &str) -> usize {
    ABI_ORDER
        .iter()
        .position(|&a| a == abi)
        .unwrap_or(ABI_ORDER.len())
}

fn density_weight(dir_name: &str) -> u32 {
    let lower = dir_name.to_ascii_lowercase();
    let suffix = lower
        .strip_prefix("mipmap-")
        .or_else(|| lower.strip_prefix("drawable-"))
        .unwrap_or("");
    let key = suffix.split('-').next().unwrap_or("");
    match key {
        "xxxhdpi" => 640,
        "xxhdpi" => 480,
        "xhdpi" => 320,
        "hdpi" => 240,
        "tvdpi" => 213,
        "mdpi" => 160,
        "ldpi" => 120,
        "nodpi" => 0,
        _ => 1,
    }
}

fn scan_for_launcher_icon(zip: &mut ZipReader, arsc: Option<&ArscTable>) -> Option<IconRgba> {
    // 1) 常见启动图标路径
    for base in ICON_BASE_NAMES {
        for dens in DENSITY_SUFFIXES {
            for dir in ICON_DIRS {
                for ext in ICON_EXTS {
                    let p = if dens.is_empty() {
                        format!("{dir}/{base}{ext}")
                    } else {
                        format!("{dir}-{dens}/{base}{ext}")
                    };
                    if zip.has(&p) {
                        if let Some(rgba) = read_raster_icon(zip, &p) {
                            return Some(rgba);
                        }
                    }
                }
            }
        }
    }

    // 2) anydpi-v26 自适应图标 XML
    for base in ICON_BASE_NAMES {
        for dens in ["anydpi-v26", "anydpi"] {
            for dir in ICON_DIRS {
                let p = format!("{dir}-{dens}/{base}.xml");
                if zip.has(&p) {
                    if let Some(rgba) = render_drawable_file_to_rgba(zip, arsc, &p) {
                        return Some(rgba);
                    }
                }
            }
        }
    }

    // 3) 兜底：res/mipmap-*/ 下密度最高的非垃圾位图
    let mut rasters: Vec<(u32, u64, String)> = zip
        .entries()
        .iter()
        .filter_map(|e| {
            if e.is_directory {
                return None;
            }
            let lower = e.file_name.to_ascii_lowercase();
            if !lower.starts_with("res/mipmap-") {
                return None;
            }
            let parts: Vec<&str> = e.file_name.split('/').collect();
            if parts.len() != 3 {
                return None;
            }
            if !(lower.ends_with(".png")
                || lower.ends_with(".webp")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg"))
            {
                return None;
            }
            for junk in [
                "background",
                "splash",
                "banner",
                "notification",
                "shadow",
                "screenshot",
                "preview",
                "thumb",
            ] {
                if lower.contains(junk) {
                    return None;
                }
            }
            Some((
                density_weight(parts[1]),
                e.uncompressed_size,
                e.file_name.clone(),
            ))
        })
        .collect();

    rasters.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, name) in rasters.into_iter().take(6) {
        if let Some(rgba) = read_raster_icon(zip, &name) {
            return Some(rgba);
        }
    }
    None
}

fn resolve_label(arsc: Option<&ArscTable>, val: Option<&AxmlValue>) -> Option<String> {
    match val? {
        AxmlValue::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        v => {
            let id = v.as_ref_id()?;
            if id == 0 {
                return None;
            }
            let s = arsc?.get_string(id)?;
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
    }
}

fn resolve_u32_ref(arsc: Option<&ArscTable>, val: Option<&AxmlValue>) -> Option<u32> {
    let id = val?.as_ref_id()?;
    if id == 0 {
        return None;
    }
    let n = arsc?.get_int(id)?;
    u32::try_from(n).ok().filter(|&x| x > 0)
}

fn resolve_u64_ref(arsc: Option<&ArscTable>, val: Option<&AxmlValue>) -> Option<u64> {
    let id = val?.as_ref_id()?;
    if id == 0 {
        return None;
    }
    let n = arsc?.get_int(id)?;
    u64::try_from(n).ok()
}

fn empty_apk_info(file_path: PathBuf, bundle_kind: BundleKind) -> ApkInfo {
    let file_name = file_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    ApkInfo {
        file_path,
        file_name,
        file_size: 0,
        package_name: None,
        version_name: None,
        version_code: None,
        min_sdk: None,
        target_sdk: None,
        compile_sdk: None,
        app_label: None,
        icon: None,
        native_abis: Vec::new(),
        has_native_libs: false,
        debuggable: false,
        test_only: false,
        is_split: false,
        permissions: Vec::new(),
        launchable_activity: None,
        parse_error: None,
        bundle_kind,
        bundle: None,
    }
}

pub fn unique_temp_dir(prefix: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("{prefix}-{pid}-{ts:x}-{seq}"))
}

/// 解析单个安装包（自动区分 `.apk` 与 `.apks`/`.xapk`/`.apkm`）。
/// 永不 panic —— 任何失败都写入 `parse_error`。
pub fn parse_apk(file_path: impl AsRef<Path>) -> ApkInfo {
    let path = file_path.as_ref();
    if is_bundle_extension(path) {
        parse_bundle_apk(path)
    } else {
        parse_single_apk(path)
    }
}

fn parse_single_apk(file_path: &Path) -> ApkInfo {
    let mut info = empty_apk_info(file_path.to_path_buf(), BundleKind::Apk);

    match fs::metadata(file_path) {
        Ok(meta) => {
            info.file_size = meta.len();
            if !meta.is_file() {
                info.parse_error = Some("路径不是普通文件".into());
                return info;
            }
        }
        Err(e) => {
            info.parse_error = Some(format!("无法读取文件：{e}"));
            return info;
        }
    }

    let mut zip = match ZipReader::open(file_path) {
        Ok(z) => z,
        Err(e) => {
            info.parse_error = Some(format!("ZIP 解析失败：{e}"));
            return info;
        }
    };

    // 如果没有扩展名提示但内部没有 AndroidManifest.xml 却包含 .apk 条目，按分包容器解析
    if !zip.has("AndroidManifest.xml")
        && zip
            .entries()
            .iter()
            .any(|e| !e.is_directory && e.file_name.to_ascii_lowercase().ends_with(".apk"))
    {
        drop(zip);
        return parse_bundle_apk(file_path);
    }

    // 1. 扫描 native ABI
    let mut abis = BTreeSet::new();
    for e in zip.entries() {
        if e.is_directory {
            continue;
        }
        let mut parts = e.file_name.split('/');
        if let (Some("lib"), Some(abi), Some(so), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if !abi.is_empty() && so.ends_with(".so") {
                abis.insert(abi.to_string());
            }
        }
    }
    let mut native_abis: Vec<String> = abis.into_iter().collect();
    native_abis.sort_by(|a, b| abi_rank(a).cmp(&abi_rank(b)).then_with(|| a.cmp(b)));
    info.has_native_libs = !native_abis.is_empty();
    info.native_abis = native_abis;

    // 2. 读取 resources.arsc
    let arsc = if zip.has("resources.arsc") {
        zip.read_entry("resources.arsc")
            .ok()
            .and_then(|buf| ArscTable::parse(&buf))
    } else {
        None
    };

    // 3. 解析 AndroidManifest.xml
    let summary = match zip.read_entry("AndroidManifest.xml") {
        Ok(buf) => match parse_axml(&buf) {
            Ok(root) => Some(summarize_manifest(&root)),
            Err(e) => {
                info.parse_error = Some(format!("AndroidManifest.xml 解析失败：{e}"));
                None
            }
        },
        Err(e) => {
            info.parse_error = Some(format!("AndroidManifest.xml 读取失败：{e}"));
            None
        }
    };

    if let Some(s) = summary {
        info.package_name = s.package_name;
        info.version_name = s.version_name;
        info.debuggable = s.debuggable;
        info.test_only = s.test_only;
        info.permissions = s.permissions;
        info.launchable_activity = s.launchable_activity;
        info.is_split = s.split.as_deref().is_some_and(|x| !x.is_empty()) || s.is_split_required;
        info.compile_sdk = s.compile_sdk;

        info.version_code = s
            .version_code
            .or_else(|| resolve_u64_ref(arsc.as_ref(), s.version_code_value.as_ref()));
        info.min_sdk = s
            .min_sdk
            .or_else(|| resolve_u32_ref(arsc.as_ref(), s.min_sdk_value.as_ref()));
        info.target_sdk = s
            .target_sdk
            .or_else(|| resolve_u32_ref(arsc.as_ref(), s.target_sdk_value.as_ref()));

        info.app_label = resolve_label(arsc.as_ref(), s.app_label.as_ref());
        info.icon = resolve_icon_value(&mut zip, arsc.as_ref(), s.app_icon.as_ref())
            .or_else(|| resolve_icon_value(&mut zip, arsc.as_ref(), s.round_icon.as_ref()))
            .or_else(|| scan_for_launcher_icon(&mut zip, arsc.as_ref()));
    } else {
        info.icon = scan_for_launcher_icon(&mut zip, arsc.as_ref());
    }

    info
}

fn parse_bundle_apk(file_path: &Path) -> ApkInfo {
    let file_size = fs::metadata(file_path).map(|m| m.len()).unwrap_or(0);
    let scan = scan_bundle(file_path);

    if let Some(err) = scan.error {
        let mut info = empty_apk_info(file_path.to_path_buf(), scan.kind);
        info.file_size = file_size;
        info.parse_error = Some(err.clone());
        info.bundle = Some(BundleInfo {
            kind: scan.kind,
            splits: scan.splits,
            obb_files: scan.obb_entries,
            warning: None,
            error: Some(err),
        });
        return info;
    }

    let Some(base_entry) = scan.base_entry else {
        let mut info = empty_apk_info(file_path.to_path_buf(), scan.kind);
        info.file_size = file_size;
        info.parse_error = Some("找不到 base 分包".into());
        info.bundle = Some(BundleInfo {
            kind: scan.kind,
            splits: scan.splits,
            obb_files: scan.obb_entries,
            warning: None,
            error: Some("找不到 base 分包".into()),
        });
        return info;
    };

    let tmp_dir = unique_temp_dir("winstall-bundle");
    let extract_res = BundleExtractor::open(file_path, &tmp_dir)
        .and_then(|mut ex| ex.extract(&base_entry, Some("base.apk")));

    let mut info = match extract_res {
        Ok(local_base) => {
            let mut inner = parse_single_apk(&local_base);
            inner.file_path = file_path.to_path_buf();
            inner.file_name = file_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            inner.file_size = file_size;
            inner.is_split = false;
            inner.bundle_kind = scan.kind;
            inner.bundle = Some(BundleInfo {
                kind: scan.kind,
                splits: scan.splits,
                obb_files: scan.obb_entries,
                warning: None,
                error: None,
            });
            if inner.package_name.is_none() {
                inner.package_name = scan.manifest_package;
            }
            if inner.package_name.is_none() && inner.parse_error.is_none() {
                inner.parse_error = Some("base 分包里没有解析到包名".into());
            }
            inner
        }
        Err(e) => {
            let mut failed = empty_apk_info(file_path.to_path_buf(), scan.kind);
            failed.file_size = file_size;
            failed.parse_error = Some(format!("分包解析失败：{e}"));
            failed.bundle = Some(BundleInfo {
                kind: scan.kind,
                splits: scan.splits,
                obb_files: scan.obb_entries,
                warning: None,
                error: Some(e.to_string()),
            });
            failed
        }
    };

    let _ = fs::remove_dir_all(&tmp_dir);
    info.bundle_kind = scan.kind;
    info
}

/* ------------------------------ APK 解析缓存 ------------------------------ */

struct CacheEntry {
    mtime_nanos: u128,
    file_size: u64,
    info: ApkInfo,
}

/// 线程安全 APK 解析缓存（校验 mtime + file_size，且绝不缓存失败结果）
pub struct ApkCache {
    map: Mutex<HashMap<PathBuf, CacheEntry>>,
    max_entries: usize,
}

impl Default for ApkCache {
    fn default() -> Self {
        Self::new(64)
    }
}

impl ApkCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            max_entries,
        }
    }

    pub fn parse_cached(&self, path: &Path) -> ApkInfo {
        let meta = fs::metadata(path).ok();
        let key_meta = meta.as_ref().and_then(|m| {
            let mtime = m
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos();
            Some((mtime, m.len()))
        });

        if let Some((mtime_nanos, file_size)) = key_meta {
            if let Ok(guard) = self.map.lock() {
                if let Some(hit) = guard.get(path) {
                    if hit.mtime_nanos == mtime_nanos && hit.file_size == file_size {
                        return hit.info.clone();
                    }
                }
            }
        }

        let info = parse_apk(path);

        // 修复：只缓存成功的解析结果，避免瞬时文件锁被永久缓存
        if info.parse_error.is_none() {
            if let Some((mtime_nanos, file_size)) = key_meta {
                if let Ok(mut guard) = self.map.lock() {
                    if guard.len() >= self.max_entries {
                        guard.clear();
                    }
                    guard.insert(
                        path.to_path_buf(),
                        CacheEntry {
                            mtime_nanos,
                            file_size,
                            info: info.clone(),
                        },
                    );
                }
            }
        }

        info
    }

    /// 并行批量解析多个安装包（充分利用多核 CPU）
    pub fn parse_many(&self, paths: &[PathBuf]) -> Vec<ApkInfo> {
        if paths.len() <= 1 {
            return paths.iter().map(|p| self.parse_cached(p)).collect();
        }
        std::thread::scope(|s| {
            let handles: Vec<_> = paths
                .iter()
                .map(|p| s.spawn(move || self.parse_cached(p)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("parse worker panicked"))
                .collect()
        })
    }
}
