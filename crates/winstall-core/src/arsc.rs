//! resources.arsc（ResTable）高速解析器。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. 修正 `ENTRY_FLAG_COMPACT (0x0008)` 解码布局：严格按 AOSP `ResTable_entry`
//!    8 字节紧凑格式 `(key: u16, flags_and_type: u16, data: u32)` 解析，支持现代 AGP 8+ APK。
//! 2. 修正 `NO_ENTRY16 (0xFFFF)` 检查：仅在 16 位偏移表阶段检查，绝不误伤 32 位字节偏移。
//! 3. 修正 `ResTable_package` 头部长度与 `typeIdOffset`，兼容老版 aapt（284 字节头）与新版。
//! 4. 修正 `get_int` 对空字符串资源的解析（不再把 `""` 当 0）。
//! 5. 语言配置排序确定化：默认配置 > 中文 (`zh`) > 英文 (`en`) > 其他语言。

use std::collections::{HashMap, HashSet};

use crate::axml::parse_string_pool;

const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_TABLE_TYPE: u16 = 0x0002;
const RES_TABLE_PACKAGE_TYPE: u16 = 0x0200;
const RES_TABLE_TYPE_TYPE: u16 = 0x0201;

const TYPE_FLAG_SPARSE: u8 = 0x01;
const TYPE_FLAG_OFFSET16: u8 = 0x02;

const ENTRY_FLAG_COMPLEX: u16 = 0x0001;
const ENTRY_FLAG_COMPACT: u16 = 0x0008;

const NO_ENTRY32: u32 = 0xffff_ffff;
const NO_ENTRY16: u16 = 0xffff;

const MAX_REF_DEPTH: usize = 8;
const MAX_ENTRIES_PER_CHUNK: u32 = 200_000;

pub const TYPE_REFERENCE: u8 = 0x01;
pub const TYPE_ATTRIBUTE: u8 = 0x02;
pub const TYPE_STRING: u8 = 0x03;
pub const TYPE_FLOAT: u8 = 0x04;
pub const TYPE_DYNAMIC_REFERENCE: u8 = 0x07;
pub const TYPE_INT_DEC: u8 = 0x10;
pub const TYPE_INT_HEX: u8 = 0x11;
pub const TYPE_INT_BOOLEAN: u8 = 0x12;

#[inline]
fn is_int_like(t: u8) -> bool {
    (0x10..=0x12).contains(&t) || (0x1c..=0x1f).contains(&t)
}

#[inline]
fn is_color_type(t: u8) -> bool {
    (0x1c..=0x1f).contains(&t)
}

#[inline]
fn u8_at(b: &[u8], off: usize) -> u8 {
    b.get(off).copied().unwrap_or(0)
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

#[derive(Debug, Clone)]
pub struct ArscConfig {
    pub language: String,
    pub country: String,
    pub density: u16,
    pub sdk_version: u16,
    pub is_default: bool,
    pub density_score: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ArscValue {
    pub data_type: u8,
    pub data: u32,
}

#[derive(Debug, Clone)]
enum ArscEntry {
    Value(ArscValue),
    Map,
}

#[derive(Debug, Clone)]
struct ArscTypeChunk {
    type_id: u8,
    config: ArscConfig,
    entries: HashMap<u32, ArscEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectMode {
    Default,
    Density,
}

pub struct ArscTable {
    global_strings: Vec<String>,
    /// package_id -> (type_id -> Vec<ArscTypeChunk>)
    chunks_by_package: HashMap<u32, HashMap<u8, Vec<ArscTypeChunk>>>,
}

fn unpack_locale_part(buf: &[u8], off: usize, base: u8) -> String {
    let b0 = u8_at(buf, off);
    let b1 = u8_at(buf, off + 1);
    if b0 == 0 && b1 == 0 {
        return String::new();
    }
    if (b0 & 0x80) != 0 {
        let c0 = (b1 & 0x1f) + base;
        let c1 = (((b1 & 0xe0) >> 5) | ((b0 & 0x03) << 3)) + base;
        let c2 = ((b0 & 0x7c) >> 2) + base;
        return [c0 as char, c1 as char, c2 as char].into_iter().collect();
    }
    let mut s = String::with_capacity(2);
    if b0 != 0 {
        s.push(b0 as char);
    }
    if b1 != 0 {
        s.push(b1 as char);
    }
    s
}

fn parse_config(buf: &[u8], off: usize, limit: usize) -> ArscConfig {
    let size = if off + 4 <= limit {
        u32_le(buf, off) as usize
    } else {
        0
    };
    let usable = size.min(limit.saturating_sub(off));

    let language = if usable >= 12 {
        unpack_locale_part(buf, off + 8, b'a')
    } else {
        String::new()
    };
    let country = if usable >= 12 {
        unpack_locale_part(buf, off + 10, b'0')
    } else {
        String::new()
    };
    let density = if usable >= 16 {
        u16_le(buf, off + 14)
    } else {
        0
    };
    let sdk_version = if usable >= 26 {
        u16_le(buf, off + 24)
    } else {
        0
    };

    let all_zero = usable <= 4 || buf[off + 4..off + usable].iter().all(|&b| b == 0);
    let density_score = match density {
        0 => 160,
        0xfffe => 0, // ANYDPI
        0xffff => 1, // NODPI
        d => d as u32,
    };

    ArscConfig {
        language,
        country,
        density,
        sdk_version,
        is_default: all_zero,
        density_score,
    }
}

fn read_res_value(buf: &[u8], pos: usize, limit: usize) -> Option<ArscValue> {
    if pos + 8 > limit {
        return None;
    }
    Some(ArscValue {
        data_type: buf[pos + 3],
        data: u32_le(buf, pos + 4),
    })
}

fn parse_entry(buf: &[u8], pos: usize, limit: usize) -> Option<ArscEntry> {
    if pos + 8 > limit {
        return None;
    }
    let word0 = u16_le(buf, pos);
    let flags = u16_le(buf, pos + 2);

    // 1) AOSP 紧凑条目（ResTable_entry with FLAG_COMPACT = 0x0008）：
    //    offset 0: uint16 key_index
    //    offset 2: uint16 flags（高 8 位是 Res_value.dataType，低 8 位含 FLAG_COMPACT）
    //    offset 4: uint32 data（Res_value.data）
    if (flags & ENTRY_FLAG_COMPACT) != 0 {
        let data_type = (flags >> 8) as u8;
        let data = u32_le(buf, pos + 4);
        return Some(ArscEntry::Value(ArscValue { data_type, data }));
    }

    // 2) 复杂条目（style / array / bag），对应用名与图标无意义
    if (flags & ENTRY_FLAG_COMPLEX) != 0 {
        return Some(ArscEntry::Map);
    }

    // 3) 标准条目：ResTable_entry(entry_size >= 8) 后紧跟 Res_value(8 字节)
    let entry_size = (word0 as usize).max(8);
    let value = read_res_value(buf, pos + entry_size, limit)?;
    Some(ArscEntry::Value(value))
}

fn parse_type_chunk(buf: &[u8], start: usize, limit: usize) -> Option<ArscTypeChunk> {
    if start + 20 > limit {
        return None;
    }
    let header_size = u16_le(buf, start + 2) as usize;
    let chunk_size = u32_le(buf, start + 4) as usize;
    let chunk_end = start.saturating_add(chunk_size).min(limit);
    let type_id = u8_at(buf, start + 8);
    let flags = u8_at(buf, start + 9);
    let entry_count = u32_le(buf, start + 12);
    let entries_start = u32_le(buf, start + 16) as usize;

    if entry_count > MAX_ENTRIES_PER_CHUNK {
        return None;
    }

    let config = parse_config(buf, start + 20, chunk_end);

    let per_entry = if (flags & TYPE_FLAG_SPARSE) != 0 {
        4usize
    } else if (flags & TYPE_FLAG_OFFSET16) != 0 {
        2usize
    } else {
        4usize
    };
    let need_bytes = (entry_count as usize).saturating_mul(per_entry);

    let mut offsets_base = start + header_size;
    if offsets_base < start + 20 || offsets_base.saturating_add(need_bytes) > chunk_end {
        let config_sz = if start + 24 <= chunk_end {
            (u32_le(buf, start + 20) as usize).max(4)
        } else {
            4
        };
        let alt = start + 20 + config_sz;
        let alt_aligned = (alt + 3) & !3;
        if alt_aligned.saturating_add(need_bytes) <= chunk_end {
            offsets_base = alt_aligned;
        } else if offsets_base.saturating_add(need_bytes) > chunk_end {
            return None;
        }
    }

    let data_base = start.saturating_add(entries_start);
    if data_base > chunk_end {
        return None;
    }

    let mut entries = HashMap::new();

    if (flags & TYPE_FLAG_SPARSE) != 0 {
        for i in 0..entry_count as usize {
            let p = offsets_base + i * 4;
            if p + 4 > chunk_end {
                break;
            }
            let idx = u16_le(buf, p);
            let off16 = u16_le(buf, p + 2);
            if idx == NO_ENTRY16 || off16 == NO_ENTRY16 {
                continue;
            }
            let pos = data_base.saturating_add((off16 as usize) * 4);
            if let Some(parsed) = parse_entry(buf, pos, chunk_end) {
                entries.insert(idx as u32, parsed);
            }
        }
    } else if (flags & TYPE_FLAG_OFFSET16) != 0 {
        for i in 0..entry_count as usize {
            let p = offsets_base + i * 2;
            if p + 2 > chunk_end {
                break;
            }
            let off16 = u16_le(buf, p);
            if off16 == NO_ENTRY16 {
                continue;
            }
            let pos = data_base.saturating_add((off16 as usize) * 4);
            if let Some(parsed) = parse_entry(buf, pos, chunk_end) {
                entries.insert(i as u32, parsed);
            }
        }
    } else {
        for i in 0..entry_count as usize {
            let p = offsets_base + i * 4;
            if p + 4 > chunk_end {
                break;
            }
            let off32 = u32_le(buf, p);
            if off32 == NO_ENTRY32 {
                continue;
            }
            let pos = data_base.saturating_add(off32 as usize);
            if let Some(parsed) = parse_entry(buf, pos, chunk_end) {
                entries.insert(i as u32, parsed);
            }
        }
    }

    Some(ArscTypeChunk {
        type_id,
        config,
        entries,
    })
}

impl ArscTable {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 12 || u16_le(data, 0) != RES_TABLE_TYPE {
            return None;
        }
        let header_size = (u16_le(data, 2) as usize).max(12);
        let declared = u32_le(data, 4) as usize;
        let limit = if declared > 0 {
            declared.min(data.len())
        } else {
            data.len()
        };

        let mut global_strings = Vec::new();
        let mut chunks_by_package: HashMap<u32, HashMap<u8, Vec<ArscTypeChunk>>> = HashMap::new();

        let mut p = header_size;
        while p + 8 <= limit {
            let chunk_type = u16_le(data, p);
            let chunk_size = u32_le(data, p + 4) as usize;
            if chunk_size < 8 || p.saturating_add(chunk_size) > limit {
                break;
            }
            match chunk_type {
                RES_STRING_POOL_TYPE if global_strings.is_empty() => {
                    global_strings = parse_string_pool(data, p, limit);
                }
                RES_TABLE_PACKAGE_TYPE => {
                    Self::parse_package(data, p, limit, &mut chunks_by_package);
                }
                _ => {}
            }
            p += chunk_size;
        }

        Some(Self {
            global_strings,
            chunks_by_package,
        })
    }

    fn parse_package(
        buf: &[u8],
        start: usize,
        limit: usize,
        chunks_by_package: &mut HashMap<u32, HashMap<u8, Vec<ArscTypeChunk>>>,
    ) {
        if start + 280 > limit {
            return;
        }
        let header_size = u16_le(buf, start + 2) as usize;
        let chunk_size = u32_le(buf, start + 4) as usize;
        let chunk_end = start.saturating_add(chunk_size).min(limit);
        let pkg_id = u32_le(buf, start + 8);

        let by_type = chunks_by_package.entry(pkg_id).or_default();

        // 兼容老版 280/284 字节头与新版 288 字节头
        let mut p = start + header_size.max(280);
        while p + 8 <= chunk_end {
            let ct = u16_le(buf, p);
            let sz = u32_le(buf, p + 4) as usize;
            if sz < 8 || p.saturating_add(sz) > chunk_end {
                break;
            }
            if ct == RES_TABLE_TYPE_TYPE {
                if let Some(chunk) = parse_type_chunk(buf, p, chunk_end) {
                    by_type.entry(chunk.type_id).or_default().push(chunk);
                }
            }
            p += sz;
        }
    }

    pub fn get_string(&self, res_id: u32) -> Option<String> {
        self.get_string_internal(res_id, 0, SelectMode::Default)
    }

    pub fn get_int(&self, res_id: u32) -> Option<i64> {
        self.get_int_internal(res_id, 0)
    }

    pub fn get_color(&self, res_id: u32) -> Option<u32> {
        self.get_color_internal(res_id, 0)
    }

    /// 图标场景下按密度择优返回所有不重复的字符串路径候选
    pub fn get_string_candidates(&self, res_id: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (_, entry) in self.candidates(res_id, SelectMode::Density) {
            if let Some(s) = self.entry_to_string(entry, 0, SelectMode::Density) {
                if !s.is_empty() && seen.insert(s.clone()) {
                    out.push(s);
                }
            }
        }
        out
    }

    fn candidates(&self, res_id: u32, mode: SelectMode) -> Vec<(&ArscConfig, &ArscEntry)> {
        if res_id == 0 {
            return Vec::new();
        }
        let pkg_id = (res_id >> 24) & 0xff;
        let type_id = ((res_id >> 16) & 0xff) as u8;
        let entry_idx = res_id & 0xffff;

        let by_type = self.chunks_by_package.get(&pkg_id).or_else(|| {
            if self.chunks_by_package.len() == 1 {
                self.chunks_by_package.values().next()
            } else {
                None
            }
        });
        let Some(by_type) = by_type else {
            return Vec::new();
        };
        let Some(chunks) = by_type.get(&type_id) else {
            return Vec::new();
        };

        let mut out: Vec<(&ArscConfig, &ArscEntry)> = chunks
            .iter()
            .filter_map(|c| c.entries.get(&entry_idx).map(|e| (&c.config, e)))
            .collect();

        if out.len() > 1 {
            out.sort_by(|(a, _), (b, _)| compare_config(a, b, mode));
        }
        out
    }

    fn get_string_internal(&self, res_id: u32, depth: usize, mode: SelectMode) -> Option<String> {
        if depth > MAX_REF_DEPTH {
            return None;
        }
        for (_, entry) in self.candidates(res_id, mode) {
            if let Some(s) = self.entry_to_string(entry, depth, mode) {
                return Some(s);
            }
        }
        None
    }

    fn entry_to_string(
        &self,
        entry: &ArscEntry,
        depth: usize,
        mode: SelectMode,
    ) -> Option<String> {
        if depth > MAX_REF_DEPTH {
            return None;
        }
        let ArscEntry::Value(v) = entry else {
            return None;
        };
        match v.data_type {
            TYPE_STRING => self.global_strings.get(v.data as usize).cloned(),
            TYPE_REFERENCE | TYPE_DYNAMIC_REFERENCE => {
                self.get_string_internal(v.data, depth + 1, mode)
            }
            TYPE_INT_DEC | TYPE_INT_HEX | TYPE_INT_BOOLEAN => Some((v.data as i32).to_string()),
            TYPE_FLOAT => Some(f32::from_bits(v.data).to_string()),
            _ => None,
        }
    }

    fn get_int_internal(&self, res_id: u32, depth: usize) -> Option<i64> {
        if depth > MAX_REF_DEPTH {
            return None;
        }
        for (_, entry) in self.candidates(res_id, SelectMode::Default) {
            let ArscEntry::Value(v) = entry else {
                continue;
            };
            if is_int_like(v.data_type) {
                return Some((v.data as i32) as i64);
            }
            if v.data_type == TYPE_REFERENCE
                || v.data_type == TYPE_DYNAMIC_REFERENCE
                || v.data_type == TYPE_ATTRIBUTE
            {
                if let Some(n) = self.get_int_internal(v.data, depth + 1) {
                    return Some(n);
                }
            }
            if v.data_type == TYPE_STRING {
                if let Some(s) = self.global_strings.get(v.data as usize) {
                    let t = s.trim();
                    if !t.is_empty() {
                        if let Ok(n) = t.parse::<i64>() {
                            return Some(n);
                        }
                    }
                }
            }
        }
        None
    }

    fn get_color_internal(&self, res_id: u32, depth: usize) -> Option<u32> {
        if depth > MAX_REF_DEPTH {
            return None;
        }
        for (_, entry) in self.candidates(res_id, SelectMode::Default) {
            let ArscEntry::Value(v) = entry else {
                continue;
            };
            if is_color_type(v.data_type) {
                return Some(v.data);
            }
            if v.data_type == TYPE_REFERENCE || v.data_type == TYPE_DYNAMIC_REFERENCE {
                if let Some(c) = self.get_color_internal(v.data, depth + 1) {
                    return Some(c);
                }
            }
        }
        None
    }
}

fn locale_rank(cfg: &ArscConfig) -> u8 {
    if cfg.language.is_empty() && cfg.country.is_empty() {
        0 // 默认无 locale 优先
    } else if cfg.language.eq_ignore_ascii_case("zh") {
        1 // 其次中文
    } else if cfg.language.eq_ignore_ascii_case("en") {
        2 // 其次英文
    } else {
        3
    }
}

fn compare_config(a: &ArscConfig, b: &ArscConfig, mode: SelectMode) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let lr = locale_rank(a).cmp(&locale_rank(b));
    if lr != Ordering::Equal {
        return lr;
    }
    match mode {
        SelectMode::Default => {
            if a.is_default != b.is_default {
                return if a.is_default {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let dr = b.density_score.cmp(&a.density_score);
            if dr != Ordering::Equal {
                return dr;
            }
        }
        SelectMode::Density => {
            let dr = b.density_score.cmp(&a.density_score);
            if dr != Ordering::Equal {
                return dr;
            }
            if a.is_default != b.is_default {
                return if a.is_default {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
        }
    }
    a.sdk_version.cmp(&b.sdk_version)
}
