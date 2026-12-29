//! 零依赖二进制 AndroidManifest.xml / Drawable XML（AXML）解析器。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. 完整合并 64 位 `versionCode`（`versionCodeMajor << 32 | versionCode`），不再截断高 32 位。
//! 2. 解析 `TYPE_DIMENSION` (0x05) 与 `TYPE_FRACTION` (0x06)，修复 `<shape>` / `<vector>` 尺寸属性丢失。
//! 3. 命名空间隔离：android 命名空间属性与自定义命名空间属性分开存放，`app:name` / `tools:label` 不再覆盖 `android:name`。
//! 4. StringPool 增加严格上限与越界校验，防止恶意/损坏 AXML 导致 OOM。
//! 5. `parse_start_element` 使用 `chunk_header_size` 而不是硬编码 16。
//! 6. `find_launchable_activity` 跳过 `android:enabled="false"` 的 Activity，并同时收集 `uses-permission-sdk-23`。

use std::collections::HashMap;
use thiserror::Error;

const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_XML_TYPE: u16 = 0x0003;
const RES_XML_START_NAMESPACE_TYPE: u16 = 0x0100;
const RES_XML_END_NAMESPACE_TYPE: u16 = 0x0101;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
const RES_XML_END_ELEMENT_TYPE: u16 = 0x0103;
const RES_XML_CDATA_TYPE: u16 = 0x0104;
const RES_XML_RESOURCE_MAP_TYPE: u16 = 0x0180;

const NO_ENTRY: u32 = 0xffff_ffff;
const MAX_STRING_COUNT: u32 = 500_000;
const ANDROID_NS_URI: &str = "http://schemas.android.com/apk/res/android";

/* Res_value 数据类型 */
pub const TYPE_NULL: u8 = 0x00;
pub const TYPE_REFERENCE: u8 = 0x01;
pub const TYPE_ATTRIBUTE: u8 = 0x02;
pub const TYPE_STRING: u8 = 0x03;
pub const TYPE_FLOAT: u8 = 0x04;
pub const TYPE_DIMENSION: u8 = 0x05;
pub const TYPE_FRACTION: u8 = 0x06;
pub const TYPE_DYNAMIC_REFERENCE: u8 = 0x07;
pub const TYPE_INT_DEC: u8 = 0x10;
pub const TYPE_INT_HEX: u8 = 0x11;
pub const TYPE_INT_BOOLEAN: u8 = 0x12;
pub const TYPE_INT_COLOR_ARGB8: u8 = 0x1c;
pub const TYPE_INT_COLOR_RGB8: u8 = 0x1d;
pub const TYPE_INT_COLOR_ARGB4: u8 = 0x1e;
pub const TYPE_INT_COLOR_RGB4: u8 = 0x1f;

#[derive(Debug, Error)]
pub enum AxmlError {
    #[error("AXML 数据过短")]
    TooShort,
    #[error("不是合法 AXML：chunk type={0:#06x}")]
    InvalidMagic(u16),
    #[error("AXML 中没有找到根元素")]
    NoRoot,
}

#[derive(Debug, Clone)]
pub enum AxmlValue {
    String(String),
    Int { value: i64, hex: bool },
    Bool(bool),
    Reference(u32),
    Attribute(u32),
    Float(f32),
    Dimension { value: f32, unit: u8 },
    Fraction(f32),
    Null,
}

impl AxmlValue {
    pub fn as_string(&self) -> Option<String> {
        match self {
            Self::String(s) => Some(s.clone()),
            Self::Int { value, .. } => Some(value.to_string()),
            Self::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
            Self::Reference(id) | Self::Attribute(id) => Some(format!("@{id:x}")),
            Self::Float(f) | Self::Dimension { value: f, .. } | Self::Fraction(f) => {
                Some(f.to_string())
            }
            Self::Null => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int { value, .. } => Some(*value as f64),
            Self::Float(f) => f.is_finite().then_some(*f as f64),
            Self::Dimension { value, .. } => value.is_finite().then_some(*value as f64),
            Self::Fraction(f) => f.is_finite().then_some(*f as f64),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    return None;
                }
                if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16).ok().map(|v| v as f64)
                } else {
                    t.parse::<f64>().ok().filter(|v| v.is_finite())
                }
            }
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int { value, .. } => Some(*value),
            Self::Bool(b) => Some(if *b { 1 } else { 0 }),
            Self::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    return None;
                }
                if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    i64::from_str_radix(hex, 16).ok()
                } else {
                    t.parse::<i64>().ok()
                }
            }
            Self::Float(f) if f.is_finite() => Some(*f as i64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Int { value, .. } => Some(*value != 0),
            Self::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_ref_id(&self) -> Option<u32> {
        match self {
            Self::Reference(id) | Self::Attribute(id) => Some(*id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AxmlNode {
    pub name: String,
    /// `android:` 命名空间属性（最高优先级）
    pub android_attrs: HashMap<String, AxmlValue>,
    /// 无命名空间属性（如 `<manifest package="..." split="...">`）
    pub plain_attrs: HashMap<String, AxmlValue>,
    /// 其他第三方命名空间属性（不会污染 android: 或无命名空间属性）
    pub other_attrs: HashMap<String, AxmlValue>,
    pub children: Vec<AxmlNode>,
}

impl AxmlNode {
    /// 获取属性：优先 android 命名空间 → 无命名空间 → 其他命名空间
    pub fn get_attr(&self, key: &str) -> Option<&AxmlValue> {
        self.android_attrs
            .get(key)
            .or_else(|| self.plain_attrs.get(key))
            .or_else(|| self.other_attrs.get(key))
    }

    pub fn attr_string(&self, key: &str) -> Option<String> {
        self.get_attr(key).and_then(AxmlValue::as_string)
    }

    pub fn attr_i64(&self, key: &str) -> Option<i64> {
        self.get_attr(key).and_then(AxmlValue::as_i64)
    }

    pub fn attr_f64(&self, key: &str) -> Option<f64> {
        self.get_attr(key).and_then(AxmlValue::as_f64)
    }

    pub fn attr_bool(&self, key: &str) -> Option<bool> {
        self.get_attr(key).and_then(AxmlValue::as_bool)
    }

    pub fn attr_ref_id(&self, key: &str) -> Option<u32> {
        self.get_attr(key).and_then(AxmlValue::as_ref_id)
    }

    pub fn find_element(&self, name: &str) -> Option<&AxmlNode> {
        if self.name == name {
            return Some(self);
        }
        for c in &self.children {
            if let Some(found) = c.find_element(name) {
                return Some(found);
            }
        }
        None
    }

    pub fn find_elements<'a>(&'a self, name: &str, out: &mut Vec<&'a AxmlNode>) {
        if self.name == name {
            out.push(self);
        }
        for c in &self.children {
            c.find_elements(name, out);
        }
    }
}

fn android_attr_name(res_id: u32) -> Option<&'static str> {
    Some(match res_id {
        0x0101_0000 => "theme",
        0x0101_0001 => "label",
        0x0101_0002 => "icon",
        0x0101_0003 => "name",
        0x0101_0004 => "permission",
        0x0101_000d => "enabled",
        0x0101_000e => "exported",
        0x0101_000f => "debuggable",
        0x0101_0119 => "src",
        0x0101_0199 => "drawable",
        0x0101_019a => "shape",
        0x0101_019d => "startColor",
        0x0101_019e => "endColor",
        0x0101_01a5 => "color",
        0x0101_020b => "centerColor",
        0x0101_020c => "minSdkVersion",
        0x0101_021b => "versionCode",
        0x0101_021c => "versionName",
        0x0101_0260 => "thickness",
        0x0101_0270 => "targetSdkVersion",
        0x0101_0271 => "maxSdkVersion",
        0x0101_0272 => "testOnly",
        0x0101_02be => "logo",
        0x0101_0324 => "scaleX",
        0x0101_0325 => "scaleY",
        0x0101_0326 => "rotation",
        0x0101_03b5 => "pivotX",
        0x0101_03b6 => "pivotY",
        0x0101_0402 => "viewportWidth",
        0x0101_0403 => "viewportHeight",
        0x0101_0404 => "fillColor",
        0x0101_0405 => "pathData",
        0x0101_0406 => "strokeColor",
        0x0101_0407 => "strokeWidth",
        0x0101_0457 => "translateX",
        0x0101_0458 => "translateY",
        0x0101_04cb => "strokeAlpha",
        0x0101_04cc => "fillAlpha",
        0x0101_051e => "fillType",
        0x0101_052c => "roundIcon",
        0x0101_0572 => "compileSdkVersion",
        0x0101_0573 => "compileSdkVersionCodename",
        0x0101_0576 => "versionCodeMajor",
        0x0101_0591 => "isSplitRequired",
        _ => return None,
    })
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> u16 {
    if off + 2 <= b.len() {
        u16::from_le_bytes([b[off], b[off + 1]])
    } else {
        0
    }
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> u32 {
    if off + 4 <= b.len() {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    } else {
        0
    }
}

fn decode_len8(buf: &[u8], mut p: usize, limit: usize) -> (usize, usize) {
    if p >= limit {
        return (0, p);
    }
    let mut len = buf[p] as usize;
    p += 1;
    if (len & 0x80) != 0 {
        if p >= limit {
            return (len & 0x7f, p);
        }
        len = ((len & 0x7f) << 8) | (buf[p] as usize);
        p += 1;
    }
    (len, p)
}

fn decode_len16(buf: &[u8], mut p: usize, limit: usize) -> (usize, usize) {
    if p + 2 > limit {
        return (0, p);
    }
    let mut len = u16_le(buf, p) as usize;
    p += 2;
    if (len & 0x8000) != 0 {
        if p + 2 > limit {
            return (len & 0x7fff, p);
        }
        len = ((len & 0x7fff) << 16) | (u16_le(buf, p) as usize);
        p += 2;
    }
    (len, p)
}

pub(crate) fn parse_string_pool(buf: &[u8], start: usize, limit: usize) -> Vec<String> {
    if start + 28 > limit || u16_le(buf, start) != RES_STRING_POOL_TYPE {
        return Vec::new();
    }
    let header_size = u16_le(buf, start + 2) as usize;
    let chunk_size = u32_le(buf, start + 4) as usize;
    let chunk_end = start.saturating_add(chunk_size).min(limit);
    let string_count = u32_le(buf, start + 8);
    let flags = u32_le(buf, start + 16);
    let strings_start = u32_le(buf, start + 20) as usize;
    let is_utf8 = (flags & 0x100) != 0;

    if string_count > MAX_STRING_COUNT || strings_start == 0 || start + strings_start > chunk_end {
        return Vec::new();
    }

    let offsets_base = start + header_size;
    let data_base = start + strings_start;
    let count = string_count as usize;
    let mut out = vec![String::new(); count];

    for (i, slot) in out.iter_mut().enumerate() {
        let off_pos = offsets_base + i * 4;
        if off_pos + 4 > chunk_end {
            break;
        }
        let offset = u32_le(buf, off_pos);
        if offset == NO_ENTRY {
            continue;
        }
        let p = data_base.saturating_add(offset as usize);
        if p >= chunk_end {
            continue;
        }
        if is_utf8 {
            let (_, next1) = decode_len8(buf, p, chunk_end);
            let (byte_len, from) = decode_len8(buf, next1, chunk_end);
            let to = from.saturating_add(byte_len).min(chunk_end);
            if from < to {
                *slot = String::from_utf8_lossy(&buf[from..to]).into_owned();
            }
        } else {
            let (char_len, from) = decode_len16(buf, p, chunk_end);
            let to = from.saturating_add(char_len.saturating_mul(2)).min(chunk_end);
            if from < to {
                let units: Vec<u16> = buf[from..to]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                *slot = String::from_utf16_lossy(&units);
            }
        }
    }

    out
}

/// 解码 Android `complex` 定点数（用于 TYPE_DIMENSION / TYPE_FRACTION）
fn decode_complex(data: u32) -> f32 {
    let mantissa = ((data as i32) >> 8) as f32;
    let radix = (data >> 4) & 0x3;
    let scale = match radix {
        0 => 1.0_f32,                 // 23p0
        1 => 1.0 / (1 << 7) as f32,   // 16p7
        2 => 1.0 / (1 << 15) as f32,  // 8p15
        _ => 1.0 / (1 << 23) as f32,  // 0p23
    };
    mantissa * scale
}

fn read_res_value(buf: &[u8], pos: usize, limit: usize, pool: &[String]) -> AxmlValue {
    if pos + 8 > limit {
        return AxmlValue::Null;
    }
    let data_type = buf[pos + 3];
    let data = u32_le(buf, pos + 4);
    match data_type {
        TYPE_STRING => AxmlValue::String(
            pool.get(data as usize).cloned().unwrap_or_default(),
        ),
        TYPE_INT_BOOLEAN => AxmlValue::Bool(data != 0),
        TYPE_INT_DEC => AxmlValue::Int {
            value: (data as i32) as i64,
            hex: false,
        },
        TYPE_INT_HEX
        | TYPE_INT_COLOR_ARGB8
        | TYPE_INT_COLOR_RGB8
        | TYPE_INT_COLOR_ARGB4
        | TYPE_INT_COLOR_RGB4 => AxmlValue::Int {
            value: data as i64,
            hex: true,
        },
        TYPE_REFERENCE | TYPE_DYNAMIC_REFERENCE => AxmlValue::Reference(data),
        TYPE_ATTRIBUTE => AxmlValue::Attribute(data),
        TYPE_FLOAT => AxmlValue::Float(f32::from_bits(data)),
        TYPE_DIMENSION => AxmlValue::Dimension {
            value: decode_complex(data),
            unit: (data & 0x0f) as u8,
        },
        TYPE_FRACTION => AxmlValue::Fraction(decode_complex(data)),
        _ => AxmlValue::Null,
    }
}

fn strip_ns_prefix(name: &str) -> &str {
    name.split_once(':').map(|(_, rest)| rest).unwrap_or(name)
}

fn parse_start_element(
    buf: &[u8],
    chunk_start: usize,
    chunk_header_size: usize,
    chunk_size: usize,
    limit: usize,
    pool: &[String],
    resource_map: &[u32],
) -> Option<AxmlNode> {
    let chunk_end = chunk_start.saturating_add(chunk_size).min(limit);
    let ext = chunk_start + chunk_header_size.max(16);
    if ext + 20 > chunk_end {
        return None;
    }

    let name_index = u32_le(buf, ext + 4) as usize;
    let attr_start = u16_le(buf, ext + 8) as usize;
    let attr_size = (u16_le(buf, ext + 10) as usize).max(20);
    let attr_count = u16_le(buf, ext + 12) as usize;

    let name = pool.get(name_index).cloned().unwrap_or_default();
    let mut android_attrs = HashMap::new();
    let mut plain_attrs = HashMap::new();
    let mut other_attrs = HashMap::new();
    let attr_base = ext + attr_start;

    for i in 0..attr_count {
        let a = attr_base + i * attr_size;
        if a + 20 > chunk_end {
            break;
        }
        let ns_idx = u32_le(buf, a);
        let attr_name_idx = u32_le(buf, a + 4) as usize;
        let raw_val_idx = u32_le(buf, a + 8);
        let typed = read_res_value(buf, a + 12, chunk_end, pool);

        let raw_name = pool.get(attr_name_idx).map(String::as_str).unwrap_or("");
        let ns_uri = if ns_idx != NO_ENTRY {
            pool.get(ns_idx as usize).map(String::as_str).unwrap_or("")
        } else {
            ""
        };

        let res_id = resource_map.get(attr_name_idx).copied().unwrap_or(0);
        let canonical = if res_id != 0 {
            android_attr_name(res_id)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let s = strip_ns_prefix(raw_name);
                    if !s.is_empty() {
                        s.to_string()
                    } else {
                        format!("attr_{res_id:#x}")
                    }
                })
        } else {
            strip_ns_prefix(raw_name).to_string()
        };

        if canonical.is_empty() {
            continue;
        }

        let value = match typed {
            AxmlValue::Null if raw_val_idx != NO_ENTRY => pool
                .get(raw_val_idx as usize)
                .cloned()
                .map(AxmlValue::String)
                .unwrap_or(AxmlValue::Null),
            other => other,
        };

        if ns_uri == ANDROID_NS_URI || (ns_uri.is_empty() && res_id != 0 && (res_id >> 24) == 0x01)
        {
            android_attrs.insert(canonical, value);
        } else if ns_uri.is_empty() {
            plain_attrs.insert(canonical, value);
        } else {
            other_attrs.insert(canonical, value);
        }
    }

    Some(AxmlNode {
        name,
        android_attrs,
        plain_attrs,
        other_attrs,
        children: Vec::new(),
    })
}

pub fn parse_axml(data: &[u8]) -> Result<AxmlNode, AxmlError> {
    if data.len() < 8 {
        return Err(AxmlError::TooShort);
    }
    let chunk_type = u16_le(data, 0);
    let header_size = u16_le(data, 2) as usize;
    let declared_size = u32_le(data, 4) as usize;
    if chunk_type != RES_XML_TYPE {
        return Err(AxmlError::InvalidMagic(chunk_type));
    }
    let limit = if declared_size > 0 {
        declared_size.min(data.len())
    } else {
        data.len()
    };

    let mut pool: Vec<String> = Vec::new();
    let mut resource_map: Vec<u32> = Vec::new();
    let mut stack: Vec<AxmlNode> = Vec::new();
    let mut root: Option<AxmlNode> = None;

    let mut p = header_size.max(8);
    while p + 8 <= limit {
        let ct = u16_le(data, p);
        let chs = u16_le(data, p + 2) as usize;
        let cs = u32_le(data, p + 4) as usize;
        if cs < 8 || p.saturating_add(cs) > limit {
            break;
        }

        match ct {
            RES_STRING_POOL_TYPE => {
                pool = parse_string_pool(data, p, limit);
            }
            RES_XML_RESOURCE_MAP_TYPE => {
                if cs >= chs {
                    let count = (cs - chs) / 4;
                    resource_map.clear();
                    resource_map.reserve(count);
                    for i in 0..count {
                        let off = p + chs + i * 4;
                        if off + 4 <= limit {
                            resource_map.push(u32_le(data, off));
                        }
                    }
                }
            }
            RES_XML_START_ELEMENT_TYPE => {
                if let Some(node) = parse_start_element(data, p, chs, cs, limit, &pool, &resource_map)
                {
                    stack.push(node);
                }
            }
            RES_XML_END_ELEMENT_TYPE => {
                if let Some(done) = stack.pop() {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(done);
                    } else if root.is_none() {
                        root = Some(done);
                    }
                }
            }
            RES_XML_START_NAMESPACE_TYPE
            | RES_XML_END_NAMESPACE_TYPE
            | RES_XML_CDATA_TYPE => {}
            _ => {}
        }
        p += cs;
    }

    // 容错：未闭合的标签压回栈顶
    while let Some(done) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(done);
        } else if root.is_none() {
            root = Some(done);
        }
    }

    root.ok_or(AxmlError::NoRoot)
}

/* ------------------------------ Manifest 语义摘要 ----------------------------- */

#[derive(Debug, Clone)]
pub struct ManifestSummary {
    pub package_name: Option<String>,
    pub version_code: Option<u64>,
    pub version_name: Option<String>,
    pub compile_sdk: Option<u32>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub app_label: Option<AxmlValue>,
    pub app_icon: Option<AxmlValue>,
    pub round_icon: Option<AxmlValue>,
    pub debuggable: bool,
    pub test_only: bool,
    pub is_split_required: bool,
    pub split: Option<String>,
    pub permissions: Vec<String>,
    pub launchable_activity: Option<String>,
    pub version_code_value: Option<AxmlValue>,
    pub min_sdk_value: Option<AxmlValue>,
    pub target_sdk_value: Option<AxmlValue>,
}

fn intent_filter_has(node: &AxmlNode, child_name: &str, want: &str) -> bool {
    node.children.iter().any(|c| {
        c.name == child_name && c.attr_string("name").as_deref() == Some(want)
    })
}

pub fn find_launchable_activity(root: &AxmlNode) -> Option<String> {
    let app = root.find_element("application")?;
    for node in &app.children {
        if node.name != "activity" && node.name != "activity-alias" {
            continue;
        }
        if node.attr_bool("enabled") == Some(false) {
            continue;
        }
        let Some(name) = node.attr_string("name") else {
            continue;
        };
        for filter in &node.children {
            if filter.name != "intent-filter" {
                continue;
            }
            if intent_filter_has(filter, "action", "android.intent.action.MAIN")
                && intent_filter_has(filter, "category", "android.intent.category.LAUNCHER")
            {
                return Some(name);
            }
        }
    }
    None
}

pub fn summarize_manifest(root: &AxmlNode) -> ManifestSummary {
    let app = root.find_element("application");
    let uses_sdk = root.find_element("uses-sdk");

    let vc_minor = root.attr_i64("versionCode");
    let vc_major = root.attr_i64("versionCodeMajor");
    let version_code = match (vc_major, vc_minor) {
        (Some(maj), Some(min)) => Some(((maj as u32 as u64) << 32) | (min as u32 as u64)),
        (None, Some(min)) if min >= 0 => Some(min as u64),
        (None, Some(min)) => Some(min as u32 as u64),
        _ => None,
    };

    let mut perm_nodes = Vec::new();
    root.find_elements("uses-permission", &mut perm_nodes);
    root.find_elements("uses-permission-sdk-23", &mut perm_nodes);
    let mut permissions = Vec::with_capacity(perm_nodes.len());
    for p in perm_nodes {
        if let Some(n) = p.attr_string("name") {
            if !permissions.contains(&n) {
                permissions.push(n);
            }
        }
    }

    let to_u32 = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok()).filter(|&x| x > 0);

    ManifestSummary {
        package_name: root.attr_string("package"),
        version_code,
        version_name: root.attr_string("versionName"),
        compile_sdk: to_u32(root.attr_i64("compileSdkVersion")),
        min_sdk: uses_sdk.and_then(|u| to_u32(u.attr_i64("minSdkVersion"))),
        target_sdk: uses_sdk.and_then(|u| to_u32(u.attr_i64("targetSdkVersion"))),
        app_label: app.and_then(|a| a.get_attr("label").cloned()),
        app_icon: app.and_then(|a| a.get_attr("icon").cloned()),
        round_icon: app.and_then(|a| a.get_attr("roundIcon").cloned()),
        debuggable: app.and_then(|a| a.attr_bool("debuggable")).unwrap_or(false),
        test_only: app.and_then(|a| a.attr_bool("testOnly")).unwrap_or(false),
        is_split_required: app
            .and_then(|a| a.attr_bool("isSplitRequired"))
            .unwrap_or(false),
        split: root.attr_string("split"),
        permissions,
        launchable_activity: find_launchable_activity(root),
        version_code_value: root.get_attr("versionCode").cloned(),
        min_sdk_value: uses_sdk.and_then(|u| u.get_attr("minSdkVersion").cloned()),
        target_sdk_value: uses_sdk.and_then(|u| u.get_attr("targetSdkVersion").cloned()),
    }
}
