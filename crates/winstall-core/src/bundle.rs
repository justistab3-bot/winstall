//! 分包（.apks / .xapk / .apkm）扫描、分类、解压与按设备智能选择。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. BCP-47 语言标签（如 `b+zh+Hans+CN`）正确提取语言码 `zh`，不再误取 `"b"` 导致语言分包全军覆没。
//! 2. 使用真实 ISO 639-1 语言白名单判断 2 字母语言码，防止 `split_vr.apk` / `split_tv.apk` / `split_ui.apk` 被误判为语言分包而跳过。
//! 3. ABI 选择与 `compat::pick_matched_abi` 共享同一套回退规则（例如 `armeabi` 可在 `armeabi-v7a` 设备上运行）。
//! 4. OBB 条目保留解压后体积，供兼容性预检准确估算所需存储空间。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::compat::pick_matched_abi;
use crate::types::{BundleKind, ObbEntry, SplitApk, SplitKind};
use crate::zip::{ZipError, ZipReader};

/// 常见 ISO 639-1 两位语言码（用于精确区分语言分包与功能模块如 vr/tv/ui/ar/ai）
const ISO_639_1: &[&str] = &[
    "aa", "ab", "ae", "af", "ak", "am", "an", "ar", "as", "av", "ay", "az", "ba", "be", "bg",
    "bh", "bi", "bm", "bn", "bo", "br", "bs", "ca", "ce", "ch", "co", "cr", "cs", "cu", "cv",
    "cy", "da", "de", "dv", "dz", "ee", "el", "en", "eo", "es", "et", "eu", "fa", "ff", "fi",
    "fj", "fo", "fr", "fy", "ga", "gd", "gl", "gn", "gu", "gv", "ha", "he", "hi", "ho", "hr",
    "ht", "hu", "hy", "hz", "ia", "id", "ie", "ig", "ii", "ik", "in", "io", "is", "it", "iu",
    "iw", "ja", "ji", "jv", "ka", "kg", "ki", "kj", "kk", "kl", "km", "kn", "ko", "kr", "ks",
    "ku", "kv", "kw", "ky", "la", "lb", "lg", "li", "ln", "lo", "lt", "lu", "lv", "mg", "mh",
    "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "na", "nb", "nd", "ne", "ng", "nl", "nn",
    "no", "nr", "nv", "ny", "oc", "oj", "om", "or", "os", "pa", "pi", "pl", "ps", "pt", "qu",
    "rm", "rn", "ro", "ru", "rw", "sa", "sc", "sd", "se", "sg", "si", "sk", "sl", "sm", "sn",
    "so", "sq", "sr", "ss", "st", "su", "sv", "sw", "ta", "te", "tg", "th", "ti", "tk", "tl",
    "tn", "to", "tr", "ts", "tt", "tw", "ty", "ug", "uk", "ur", "uz", "ve", "vi", "vo", "wa",
    "wo", "xh", "yi", "yo", "za", "zh", "zu",
];

pub fn normalize_abi_token(token: &str) -> Option<&'static str> {
    let norm: String = token
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if matches!(c, '-' | '.' | ' ') { '_' } else { c })
        .collect();
    Some(match norm.as_str() {
        "arm64_v8a" | "arm64v8a" => "arm64-v8a",
        "armeabi_v7a" | "armeabiv7a" => "armeabi-v7a",
        "armeabi" => "armeabi",
        "x86_64" | "x8664" => "x86_64",
        "x86" => "x86",
        "mips64" => "mips64",
        "mips" => "mips",
        "riscv64" => "riscv64",
        _ => return None,
    })
}

fn density_dpi(key: &str) -> Option<u32> {
    Some(match key {
        "ldpi" => 120,
        "mdpi" => 160,
        "tvdpi" => 213,
        "hdpi" => 240,
        "xhdpi" => 320,
        "xxhdpi" => 480,
        "xxxhdpi" => 640,
        _ => return None,
    })
}

fn is_always_density(key: &str) -> bool {
    matches!(key, "nodpi" | "anydpi")
}

fn is_texture_token(key: &str) -> bool {
    matches!(key, "astc" | "etc2" | "etc1" | "pvrtc" | "s3tc" | "3dflex")
}

fn is_iso_lang(code: &str) -> bool {
    let lower = code.to_ascii_lowercase();
    ISO_639_1.binary_search(&lower.as_str()).is_ok()
}

fn is_language_token(token: &str) -> bool {
    let t = token.trim();
    if t.is_empty() {
        return false;
    }
    // bundletool BCP-47 形式：b+zh+Hans+CN / b+en
    if let Some(rest) = t.strip_prefix("b+").or_else(|| t.strip_prefix("B+")) {
        let mut parts = rest.split('+');
        if let Some(lang) = parts.next() {
            if (lang.len() == 2 || lang.len() == 3) && lang.bytes().all(|b| b.is_ascii_alphabetic())
            {
                return true;
            }
        }
        return false;
    }
    // 2 位语言码：严格对照 ISO 639-1
    if t.len() == 2 && t.bytes().all(|b| b.is_ascii_alphabetic()) {
        return is_iso_lang(t);
    }
    // lang_REGION 或 lang_rREGION 或 lang_123
    let sep = t.find(['_', '-']);
    if let Some(idx) = sep {
        let (lang, region_with_sep) = t.split_at(idx);
        let region = &region_with_sep[1..];
        let region = region.strip_prefix('r').unwrap_or(region);
        let lang_ok = lang.len() == 2 && is_iso_lang(lang);
        let region_ok = (region.len() == 2 && region.bytes().all(|b| b.is_ascii_alphabetic()))
            || (region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit()));
        return lang_ok && region_ok;
    }
    false
}

/// 从配置标识中提取主语言码（修复 `b+zh+Hans+CN` 误取 `"b"` 的 bug）
pub fn extract_language_code(config: &str) -> String {
    let lower = config.trim().to_ascii_lowercase();
    let stripped = lower.strip_prefix("b+").unwrap_or(&lower);
    let primary = stripped
        .split(['-', '_', '+'])
        .find(|s| !s.is_empty())
        .unwrap_or("");
    // Android 历史语言别名归一化
    match primary {
        "in" => "id".to_string(),
        "iw" => "he".to_string(),
        "ji" => "yi".to_string(),
        other => other.to_string(),
    }
}

fn strip_apk_ext(entry_name: &str) -> &str {
    let file = entry_name.rsplit('/').next().unwrap_or(entry_name);
    if file.len() >= 4 && file[file.len() - 4..].eq_ignore_ascii_case(".apk") {
        &file[..file.len() - 4]
    } else {
        file
    }
}

fn is_base_name(entry_name: &str) -> bool {
    let base = strip_apk_ext(entry_name).to_ascii_lowercase();
    base == "base" || base == "base-master" || base == "master" || base.ends_with("-master")
}

fn config_candidates(entry_name: &str) -> Vec<&str> {
    let base = strip_apk_ext(entry_name);
    let mut out = Vec::new();

    // <module>.config.<config>（例如 split_delivery.config.arm64_v8a）
    let dots: Vec<&str> = base.split('.').collect();
    if dots.len() >= 3 && dots[dots.len() - 2].eq_ignore_ascii_case("config") {
        if let Some(&last) = dots.last() {
            if !last.is_empty() {
                out.push(last);
            }
        }
    }

    // split_config.<x> / config.<x> / split_<x>
    let lower = base.to_ascii_lowercase();
    for prefix in ["split_config.", "split_config_", "config.", "config_", "split.", "split_"] {
        if lower.starts_with(prefix) && base.len() > prefix.len() {
            out.push(&base[prefix.len()..]);
        }
    }

    // base-<x> / base.<x>
    for prefix in ["base-", "base."] {
        if lower.starts_with(prefix) && base.len() > prefix.len() {
            out.push(&base[prefix.len()..]);
        }
    }

    // 兜底：最后一个 '-' 之后
    if let Some(pos) = base.rfind('-') {
        if pos > 0 && pos + 1 < base.len() {
            out.push(&base[pos + 1..]);
        }
    }

    out.push(base);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitClass {
    pub kind: SplitKind,
    pub config: Option<String>,
    pub abi: Option<String>,
}

pub fn classify_split(entry_name: &str) -> SplitClass {
    if is_base_name(entry_name) {
        return SplitClass {
            kind: SplitKind::Base,
            config: None,
            abi: None,
        };
    }

    for raw in config_candidates(entry_name) {
        let token = raw.trim();
        if let Some(abi) = normalize_abi_token(token) {
            return SplitClass {
                kind: SplitKind::Abi,
                config: Some(token.to_string()),
                abi: Some(abi.to_string()),
            };
        }
        let lower: String = token
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c == '-' || c == '.' { '_' } else { c })
            .collect();
        if density_dpi(&lower).is_some() || is_always_density(&lower) {
            return SplitClass {
                kind: SplitKind::Density,
                config: Some(token.to_string()),
                abi: None,
            };
        }
        if is_texture_token(&lower) {
            return SplitClass {
                kind: SplitKind::Texture,
                config: Some(token.to_string()),
                abi: None,
            };
        }
        if is_language_token(token) {
            return SplitClass {
                kind: SplitKind::Language,
                config: Some(token.to_string()),
                abi: None,
            };
        }
    }

    SplitClass {
        kind: SplitKind::Other,
        config: None,
        abi: None,
    }
}

pub fn is_bundle_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "apks" | "xapk" | "apkm"))
        .unwrap_or(false)
}

pub fn detect_bundle_kind(path: &Path, entry_names: &[String]) -> BundleKind {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        match ext.to_ascii_lowercase().as_str() {
            "xapk" => return BundleKind::Xapk,
            "apkm" => return BundleKind::Apkm,
            "apks" => return BundleKind::Apks,
            _ => {}
        }
    }
    let has = |target: &str| entry_names.iter().any(|e| e.eq_ignore_ascii_case(target));
    if has("toc.pb") {
        return BundleKind::Apks;
    }
    if has("manifest.json") {
        return BundleKind::Xapk;
    }
    if has("info.json") {
        return BundleKind::Apkm;
    }
    if entry_names
        .iter()
        .any(|e| e.to_ascii_lowercase().ends_with(".apk"))
    {
        return BundleKind::Apks;
    }
    BundleKind::Apk
}

/* ------------------------------ 分包扫描与解压 ------------------------------ */

pub struct BundleScan {
    pub kind: BundleKind,
    pub splits: Vec<SplitApk>,
    pub base_entry: Option<String>,
    pub obb_entries: Vec<ObbEntry>,
    pub manifest_package: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BundleManifest {
    package_name: Option<String>,
    split_apks: Option<Vec<ManifestSplitItem>>,
    split_apk_list: Option<Vec<ManifestSplitItem>>,
}

#[derive(Debug, Deserialize)]
struct ManifestSplitItem {
    file: Option<String>,
    id: Option<String>,
}

fn read_manifest(reader: &mut ZipReader) -> Option<BundleManifest> {
    for name in ["manifest.json", "info.json"] {
        if let Ok(text) = reader.read_text(name) {
            if let Ok(parsed) = serde_json::from_str::<BundleManifest>(&text) {
                return Some(parsed);
            }
        }
    }
    None
}

pub fn scan_bundle(path: &Path) -> BundleScan {
    let mut reader = match ZipReader::open(path) {
        Ok(r) => r,
        Err(e) => {
            return BundleScan {
                kind: BundleKind::Apks,
                splits: Vec::new(),
                base_entry: None,
                obb_entries: Vec::new(),
                manifest_package: None,
                error: Some(e.to_string()),
            };
        }
    };

    let entries = reader.entries().to_vec();
    let names: Vec<String> = entries.iter().map(|e| e.file_name.clone()).collect();
    let kind = detect_bundle_kind(path, &names);

    let apk_entries: Vec<_> = entries
        .iter()
        .filter(|e| !e.is_directory && e.file_name.to_ascii_lowercase().ends_with(".apk"))
        .collect();
    let obb_entries: Vec<ObbEntry> = entries
        .iter()
        .filter(|e| !e.is_directory && e.file_name.to_ascii_lowercase().ends_with(".obb"))
        .map(|e| ObbEntry {
            entry_name: e.file_name.clone(),
            raw_size: e.uncompressed_size,
        })
        .collect();

    if apk_entries.is_empty() {
        return BundleScan {
            kind,
            splits: Vec::new(),
            base_entry: None,
            obb_entries,
            manifest_package: None,
            error: Some("这个压缩包里没有任何 .apk 文件".into()),
        };
    }

    let manifest = if matches!(kind, BundleKind::Xapk | BundleKind::Apkm) {
        read_manifest(&mut reader)
    } else {
        None
    };

    let mut declared = HashMap::new();
    if let Some(m) = &manifest {
        let items = m
            .split_apks
            .as_deref()
            .or(m.split_apk_list.as_deref())
            .unwrap_or(&[]);
        for item in items {
            if let (Some(file), Some(id)) = (&item.file, &item.id) {
                declared.insert(file.to_ascii_lowercase(), id.clone());
                if let Some(short) = file.rsplit('/').next() {
                    declared.insert(short.to_ascii_lowercase(), id.clone());
                }
            }
        }
    }

    let mut splits: Vec<SplitApk> = apk_entries
        .iter()
        .map(|e| {
            let short = e
                .file_name
                .rsplit('/')
                .next()
                .unwrap_or(&e.file_name)
                .to_ascii_lowercase();
            let declared_id = declared
                .get(&e.file_name.to_ascii_lowercase())
                .or_else(|| declared.get(&short));
            let c = if let Some(id) = declared_id {
                classify_split(&format!("{id}.apk"))
            } else {
                classify_split(&e.file_name)
            };
            SplitApk {
                entry_name: e.file_name.clone(),
                size: e.compressed_size,
                raw_size: e.uncompressed_size,
                kind: c.kind,
                config: c.config,
                abi: c.abi,
                selected: false,
            }
        })
        .collect();

    let mut base_entry = splits
        .iter()
        .find(|s| s.kind == SplitKind::Base)
        .map(|s| s.entry_name.clone());

    if base_entry.is_none() {
        if let Some((idx, _)) = splits
            .iter()
            .enumerate()
            .max_by_key(|(_, s)| s.raw_size)
        {
            splits[idx].kind = SplitKind::Base;
            base_entry = Some(splits[idx].entry_name.clone());
        }
    }

    BundleScan {
        kind,
        splits,
        base_entry,
        obb_entries,
        manifest_package: manifest.and_then(|m| m.package_name),
        error: None,
    }
}

pub struct BundleExtractor {
    reader: ZipReader,
    dest_dir: PathBuf,
}

impl BundleExtractor {
    pub fn open(file_path: impl AsRef<Path>, dest_dir: impl AsRef<Path>) -> Result<Self, ZipError> {
        let dest = dest_dir.as_ref().to_path_buf();
        fs::create_dir_all(&dest)?;
        let reader = ZipReader::open(file_path)?;
        Ok(Self {
            reader,
            dest_dir: dest,
        })
    }

    pub fn extract(
        &mut self,
        entry_name: &str,
        out_name: Option<&str>,
    ) -> Result<PathBuf, ZipError> {
        let raw = out_name
            .unwrap_or_else(|| entry_name.rsplit('/').next().unwrap_or("entry"));
        let safe: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dest = self.dest_dir.join(safe);
        self.reader.extract_to_file(entry_name, &dest)?;
        Ok(dest)
    }
}

/* ------------------------------ 按设备选择分包 ------------------------------ */

pub struct SplitSelectContext<'a> {
    pub abi_list: &'a [String],
    pub density_dpi: Option<u32>,
    pub locale: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct SplitSelection {
    pub splits: Vec<SplitApk>,
    pub matched_abi: Option<String>,
    pub error: Option<String>,
    pub warning: Option<String>,
}

pub fn select_splits(all: &[SplitApk], ctx: &SplitSelectContext<'_>) -> SplitSelection {
    let mut matched_abi: Option<String> = None;
    let mut error: Option<String> = None;
    let mut warning: Option<String> = None;

    // 1. ABI：与 compat 引擎共享同一套回退匹配规则
    let abi_values: Vec<String> = all
        .iter()
        .filter(|s| s.kind == SplitKind::Abi)
        .filter_map(|s| s.abi.clone())
        .collect();

    if !abi_values.is_empty() {
        matched_abi = pick_matched_abi(&abi_values, ctx.abi_list);
        if matched_abi.is_none() {
            let mut uniq: Vec<&str> = abi_values.iter().map(String::as_str).collect();
            uniq.sort_unstable();
            uniq.dedup();
            let have = uniq.join("、");
            let dev = if ctx.abi_list.is_empty() {
                "未知".to_string()
            } else {
                ctx.abi_list.join("、")
            };
            error = Some(format!(
                "这个安装包只提供了 {have} 的架构分包，而当前设备支持 {dev}，没有可用的分包"
            ));
        }
    }

    // 2. 密度：选最接近设备 dpi 的那个；nodpi/anydpi 始终保留
    let mut chosen_density: Option<String> = None;
    if let Some(dev_dpi) = ctx.density_dpi.filter(|&d| d > 0) {
        let mut best_dist = u32::MAX;
        for s in all.iter().filter(|s| s.kind == SplitKind::Density) {
            let cfg = s.config.as_deref().unwrap_or("");
            let key: String = cfg
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c == '-' || c == '.' { '_' } else { c })
                .collect();
            if is_always_density(&key) {
                continue;
            }
            if let Some(dpi) = density_dpi(&key) {
                let dist = dpi.abs_diff(dev_dpi);
                if dist < best_dist {
                    best_dist = dist;
                    chosen_density = s.config.clone();
                }
            }
        }
    }

    // 3. 语言：设备主语言 + 英语
    let mut want_langs = HashSet::new();
    if let Some(loc) = ctx.locale.filter(|s| !s.trim().is_empty()) {
        let dev_lang = extract_language_code(loc);
        if !dev_lang.is_empty() {
            want_langs.insert(dev_lang);
            want_langs.insert("en".to_string());
        }
    }

    let mut out: Vec<SplitApk> = all
        .iter()
        .map(|s| {
            let keep = match s.kind {
                SplitKind::Base => true,
                SplitKind::Abi => s.abi.is_some() && s.abi == matched_abi,
                SplitKind::Density => {
                    let cfg = s.config.as_deref().unwrap_or("");
                    let key: String = cfg
                        .to_ascii_lowercase()
                        .chars()
                        .map(|c| if c == '-' || c == '.' { '_' } else { c })
                        .collect();
                    if is_always_density(&key) {
                        true
                    } else {
                        match &chosen_density {
                            None => true,
                            Some(chosen) => s.config.as_deref() == Some(chosen.as_str()),
                        }
                    }
                }
                SplitKind::Language => {
                    if want_langs.is_empty() {
                        true
                    } else {
                        let code = extract_language_code(s.config.as_deref().unwrap_or(""));
                        want_langs.contains(&code)
                    }
                }
                SplitKind::Texture | SplitKind::Other => true,
            };
            let mut cloned = s.clone();
            cloned.selected = keep;
            cloned
        })
        .collect();

    // 兜底：若存在语言分包但无一命中，全部保留
    let has_lang = out.iter().any(|s| s.kind == SplitKind::Language);
    let any_lang_selected = out
        .iter()
        .any(|s| s.kind == SplitKind::Language && s.selected);
    if has_lang && !any_lang_selected {
        for s in &mut out {
            if s.kind == SplitKind::Language {
                s.selected = true;
            }
        }
        warning = Some("未能匹配设备语言，已包含全部语言分包".into());
    }

    if !out.iter().any(|s| s.kind == SplitKind::Base) && error.is_none() {
        error = Some("这个包里找不到 base 分包（可能是纯配置分包），无法安装".into());
    }

    SplitSelection {
        splits: out,
        matched_abi,
        error,
        warning,
    }
}
