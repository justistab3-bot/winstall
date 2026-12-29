//! 高速只读随机访问 ZIP / ZIP64 解析器。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. `extract_with_descriptor` 不再二次解压（旧版 `extract()` 对已解压的数据又调了一次 `inflateRawSync`）。
//! 2. 0 字节空文件条目直接返回空 `Vec`，不再误入 data-descriptor 兜底分支。
//! 3. `locate_eocd` 优先严格匹配 `comment_len` 到文件末尾，避免 ZIP 注释中的伪 EOCD 签名干扰。
//! 4. 完整支持 64 位整数（ZIP64 不再受 JS `MAX_SAFE_INTEGER`/`NaN` 陷阱影响）。
//! 5. `extract_to_file` 流式分块（无 256MB 上限），DEFLATE 流自然终止不吃尾部 data descriptor，并校验 CRC32。

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use thiserror::Error;

const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_EOCD64_LOCATOR: u32 = 0x0706_4b50;
const SIG_EOCD64: u32 = 0x0606_4b50;
const SIG_CDFH: u32 = 0x0201_4b50;
const SIG_LFH: u32 = 0x0403_4b50;

const EOCD_MIN_SIZE: usize = 22;
const MAX_TAIL_SCAN: usize = 0xffff + EOCD_MIN_SIZE;

pub const METHOD_STORE: u16 = 0;
pub const METHOD_DEFLATE: u16 = 8;

pub const FLAG_ENCRYPTED: u16 = 0x0001;
pub const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;

/// 内存直读条目上限（manifest / arsc / 图标等小文件用；大文件请走 `extract_to_file`）
const MAX_MEM_ENTRY_SIZE: u64 = 128 * 1024 * 1024;
const STREAM_BUF_SIZE: usize = 256 * 1024;

#[derive(Debug, Error)]
pub enum ZipError {
    #[error("IO 错误: {0}")]
    Io(#[from] io::Error),
    #[error("不是有效的 ZIP/APK: {0}")]
    InvalidFormat(String),
    #[error("压缩包内找不到条目: {0}")]
    EntryNotFound(String),
    #[error("条目已加密，无法读取: {0}")]
    Encrypted(String),
    #[error("不支持的压缩方法 ({method}): {name}")]
    UnsupportedMethod { name: String, method: u16 },
    #[error("条目超出内存读取上限: {0}")]
    EntryTooLarge(String),
    #[error("CRC32 校验失败 ({name}): 期望 {expected:#010x}，实际 {actual:#010x}")]
    CrcMismatch {
        name: String,
        expected: u32,
        actual: u32,
    },
}

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub file_name: String,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub compression_method: u16,
    pub local_header_offset: u64,
    pub crc32: u32,
    pub flags: u16,
    pub is_directory: bool,
}

enum ZipSource {
    File { file: File, size: u64 },
    Memory(Vec<u8>),
}

impl ZipSource {
    fn size(&self) -> u64 {
        match self {
            Self::File { size, .. } => *size,
            Self::Memory(buf) => buf.len() as u64,
        }
    }

    fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        let total = self.size();
        if offset >= total || len == 0 {
            return Ok(Vec::new());
        }
        let avail = (total - offset).min(len as u64) as usize;
        match self {
            Self::Memory(buf) => {
                let start = offset as usize;
                Ok(buf[start..start + avail].to_vec())
            }
            Self::File { file, .. } => {
                file.seek(SeekFrom::Start(offset))?;
                let mut out = vec![0u8; avail];
                let mut done = 0;
                while done < avail {
                    let n = file.read(&mut out[done..])?;
                    if n == 0 {
                        break;
                    }
                    done += n;
                }
                out.truncate(done);
                Ok(out)
            }
        }
    }
}

/// 面向有限字节区间的 `Read` 适配器，供流式解压使用
struct SliceReader<'a> {
    src: &'a mut ZipSource,
    pos: u64,
    end: u64,
}

impl<'a> Read for SliceReader<'a> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let want = ((self.end - self.pos) as usize).min(buf.len());
        match self.src {
            ZipSource::Memory(mem) => {
                let start = self.pos as usize;
                let avail = want.min(mem.len().saturating_sub(start));
                buf[..avail].copy_from_slice(&mem[start..start + avail]);
                self.pos += avail as u64;
                Ok(avail)
            }
            ZipSource::File { file, .. } => {
                file.seek(SeekFrom::Start(self.pos))?;
                let n = file.read(&mut buf[..want])?;
                self.pos += n as u64;
                Ok(n)
            }
        }
    }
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

#[inline]
fn u64_le(b: &[u8], off: usize) -> u64 {
    if off + 8 <= b.len() {
        u64::from_le_bytes([
            b[off],
            b[off + 1],
            b[off + 2],
            b[off + 3],
            b[off + 4],
            b[off + 5],
            b[off + 6],
            b[off + 7],
        ])
    } else {
        0
    }
}

/// 优先寻找 comment_len 精确贴合尾部的 EOCD；若文件尾部有附加数据再放宽匹配。
fn locate_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < EOCD_MIN_SIZE {
        return None;
    }
    let mut loose_match = None;
    for i in (0..=tail.len() - EOCD_MIN_SIZE).rev() {
        if u32_le(tail, i) != SIG_EOCD {
            continue;
        }
        let comment_len = u16_le(tail, i + 20) as usize;
        if i + EOCD_MIN_SIZE + comment_len == tail.len() {
            return Some(i);
        }
        if loose_match.is_none() && i + EOCD_MIN_SIZE + comment_len <= tail.len() {
            loose_match = Some(i);
        }
    }
    loose_match
}

fn looks_like_cdfh(src: &mut ZipSource, offset: u64) -> bool {
    if offset + 4 > src.size() {
        return false;
    }
    src.read_at(offset, 4)
        .map(|b| b.len() == 4 && u32_le(&b, 0) == SIG_CDFH)
        .unwrap_or(false)
}

fn scan_for_cdfh(src: &mut ZipSource) -> Option<u64> {
    const CHUNK: usize = 1 << 20;
    let total = src.size();
    let mut pos = 0u64;
    while pos < total {
        let len = (CHUNK + 3).min((total - pos) as usize);
        let Ok(buf) = src.read_at(pos, len) else {
            break;
        };
        if buf.len() < 4 {
            break;
        }
        for i in 0..=buf.len() - 4 {
            if u32_le(&buf, i) == SIG_CDFH {
                return Some(pos + i as u64);
            }
        }
        if buf.len() < CHUNK {
            break;
        }
        pos += CHUNK as u64;
    }
    None
}

fn apply_zip64_extra(entry: &mut ZipEntry, extra: &[u8]) {
    let mut p = 0;
    while p + 4 <= extra.len() {
        let id = u16_le(extra, p);
        let len = u16_le(extra, p + 2) as usize;
        let body = p + 4;
        let end = body.saturating_add(len);
        if end > extra.len() {
            break;
        }
        if id == 0x0001 {
            let mut q = body;
            if entry.uncompressed_size == 0xffff_ffff && q + 8 <= end {
                entry.uncompressed_size = u64_le(extra, q);
                q += 8;
            }
            if entry.compressed_size == 0xffff_ffff && q + 8 <= end {
                entry.compressed_size = u64_le(extra, q);
                q += 8;
            }
            if entry.local_header_offset == 0xffff_ffff && q + 8 <= end {
                entry.local_header_offset = u64_le(extra, q);
            }
            break;
        }
        p = end;
    }
}

fn parse_central_directory(cd: &[u8]) -> Vec<ZipEntry> {
    let mut entries = Vec::new();
    let mut p = 0usize;
    while p + 46 <= cd.len() && u32_le(cd, p) == SIG_CDFH {
        let flags = u16_le(cd, p + 8);
        let method = u16_le(cd, p + 10);
        let crc32 = u32_le(cd, p + 16);
        let comp_size = u32_le(cd, p + 20) as u64;
        let uncomp_size = u32_le(cd, p + 24) as u64;
        let name_len = u16_le(cd, p + 28) as usize;
        let extra_len = u16_le(cd, p + 30) as usize;
        let comment_len = u16_le(cd, p + 32) as usize;
        let local_off = u32_le(cd, p + 42) as u64;

        let name_start = p + 46;
        let Some(extra_start) = name_start.checked_add(name_len) else {
            break;
        };
        if extra_start > cd.len() {
            break;
        }
        let file_name = String::from_utf8_lossy(&cd[name_start..extra_start]).into_owned();
        let is_directory = file_name.ends_with('/');

        let mut entry = ZipEntry {
            file_name,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            compression_method: method,
            local_header_offset: local_off,
            crc32,
            flags,
            is_directory,
        };

        if extra_len > 0 {
            if let Some(extra_end) = extra_start.checked_add(extra_len) {
                if extra_end <= cd.len() {
                    apply_zip64_extra(&mut entry, &cd[extra_start..extra_end]);
                }
            }
        }
        entries.push(entry);

        match extra_start
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
        {
            Some(next) if next > p => p = next,
            _ => break,
        }
    }
    entries
}

fn read_central_directory(src: &mut ZipSource) -> Result<Vec<ZipEntry>, ZipError> {
    let total = src.size();
    if total < EOCD_MIN_SIZE as u64 {
        return Err(ZipError::InvalidFormat("文件过小，不是有效的 ZIP".into()));
    }

    let tail_len = (total as usize).min(MAX_TAIL_SCAN);
    let tail_start = total - tail_len as u64;
    let tail = src.read_at(tail_start, tail_len)?;

    let eocd_pos = locate_eocd(&tail)
        .ok_or_else(|| ZipError::InvalidFormat("未找到 EOCD 签名，不是有效的 ZIP/APK".into()))?;
    let eocd_file_offset = tail_start + eocd_pos as u64;

    let mut cd_size = u32_le(&tail, eocd_pos + 12) as u64;
    let mut cd_start = u32_le(&tail, eocd_pos + 16) as u64;

    // ZIP64 EOCD Locator (20 bytes right before EOCD)
    let mut locator_offset: Option<u64> = None;
    if eocd_file_offset >= 20 {
        let loc_off = eocd_file_offset - 20;
        let loc = src.read_at(loc_off, 20)?;
        if loc.len() == 20 && u32_le(&loc, 0) == SIG_EOCD64_LOCATOR {
            locator_offset = Some(loc_off);
            let eocd64_off = u64_le(&loc, 8);
            if eocd64_off.saturating_add(56) <= total {
                let rec = src.read_at(eocd64_off, 56)?;
                if rec.len() == 56 && u32_le(&rec, 0) == SIG_EOCD64 {
                    let z64_size = u64_le(&rec, 40);
                    let z64_start = u64_le(&rec, 48);
                    if z64_size > 0 {
                        cd_size = z64_size;
                    }
                    cd_start = z64_start;
                }
            }
        }
    }

    // 校验中央目录起点，不匹配时自动回退扫描
    let mut candidates = vec![cd_start];
    if cd_size > 0 && eocd_file_offset >= cd_size {
        candidates.push(eocd_file_offset - cd_size);
    }
    if let Some(loc_off) = locator_offset {
        if cd_size > 0 && loc_off >= cd_size {
            candidates.push(loc_off - cd_size);
        }
    }

    let resolved = candidates
        .into_iter()
        .find(|&cand| looks_like_cdfh(src, cand))
        .or_else(|| scan_for_cdfh(src))
        .ok_or_else(|| ZipError::InvalidFormat("中央目录损坏：找不到 CDFH 签名".into()))?;
    cd_start = resolved;

    if cd_size == 0 || cd_start.saturating_add(cd_size) > total {
        let bound = locator_offset.filter(|&o| o > cd_start).unwrap_or(total);
        cd_size = bound.saturating_sub(cd_start);
    }
    if cd_size > 128 * 1024 * 1024 {
        return Err(ZipError::InvalidFormat("中央目录体积异常".into()));
    }

    let cd = src.read_at(cd_start, cd_size as usize)?;
    let entries = parse_central_directory(&cd);
    if entries.is_empty() {
        return Err(ZipError::InvalidFormat("中央目录为空或格式无法识别".into()));
    }
    Ok(entries)
}

pub struct ZipReader {
    src: ZipSource,
    file_path: PathBuf,
    entries: Vec<ZipEntry>,
    by_name: HashMap<String, usize>,
    /// 预先排序的所有 local_header_offset，用于 O(log N) 推断 data-descriptor 边界
    sorted_offsets: Vec<u64>,
}

impl ZipReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ZipError> {
        let path_buf = path.as_ref().to_path_buf();
        let file = File::open(&path_buf)?;
        let size = file.metadata()?.len();
        let mut src = ZipSource::File { file, size };
        let entries = read_central_directory(&mut src)?;
        Ok(Self::from_parts(src, path_buf, entries))
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, ZipError> {
        let mut src = ZipSource::Memory(bytes);
        let entries = read_central_directory(&mut src)?;
        Ok(Self::from_parts(src, PathBuf::from("<memory>"), entries))
    }

    fn from_parts(src: ZipSource, file_path: PathBuf, entries: Vec<ZipEntry>) -> Self {
        let mut by_name = HashMap::with_capacity(entries.len());
        let mut sorted_offsets = Vec::with_capacity(entries.len());
        for (idx, e) in entries.iter().enumerate() {
            by_name.entry(e.file_name.clone()).or_insert(idx);
            sorted_offsets.push(e.local_header_offset);
        }
        sorted_offsets.sort_unstable();
        sorted_offsets.dedup();
        Self {
            src,
            file_path,
            entries,
            by_name,
            sorted_offsets,
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn file_size(&self) -> u64 {
        self.src.size()
    }

    pub fn entries(&self) -> &[ZipEntry] {
        &self.entries
    }

    pub fn has(&self, name: &str) -> bool {
        self.lookup_index(name).is_some()
    }

    pub fn get_entry(&self, name: &str) -> Option<&ZipEntry> {
        self.lookup_index(name).map(|i| &self.entries[i])
    }

    fn lookup_index(&self, name: &str) -> Option<usize> {
        if let Some(&i) = self.by_name.get(name) {
            return Some(i);
        }
        let normalized = name.replace('\\', "/");
        let trimmed = normalized.trim_start_matches('/');
        self.by_name.get(trimmed).copied()
    }

    fn next_header_after(&self, local_header_offset: u64) -> u64 {
        let pos = self
            .sorted_offsets
            .partition_point(|&off| off <= local_header_offset);
        self.sorted_offsets
            .get(pos)
            .copied()
            .unwrap_or_else(|| self.src.size())
    }

    fn locate_data_start(&mut self, entry: &ZipEntry) -> Result<u64, ZipError> {
        let total = self.src.size();
        if entry.local_header_offset.saturating_add(30) > total {
            return Err(ZipError::InvalidFormat(format!(
                "{} 的本地文件头越界",
                entry.file_name
            )));
        }
        let lfh = self.src.read_at(entry.local_header_offset, 30)?;
        if lfh.len() < 30 || u32_le(&lfh, 0) != SIG_LFH {
            return Err(ZipError::InvalidFormat(format!(
                "{} 的本地文件头签名无效",
                entry.file_name
            )));
        }
        let name_len = u16_le(&lfh, 26) as u64;
        let extra_len = u16_le(&lfh, 28) as u64;
        let data_start = entry
            .local_header_offset
            .saturating_add(30)
            .saturating_add(name_len)
            .saturating_add(extra_len);
        if data_start > total {
            return Err(ZipError::InvalidFormat(format!(
                "{} 的数据起点越界",
                entry.file_name
            )));
        }
        Ok(data_start)
    }

    /// 读取并解压单个条目到内存（适用于 manifest / arsc / 图标等小文件）
    pub fn read_entry(&mut self, name: &str) -> Result<Vec<u8>, ZipError> {
        let idx = self
            .lookup_index(name)
            .ok_or_else(|| ZipError::EntryNotFound(name.to_string()))?;
        let entry = self.entries[idx].clone();

        if (entry.flags & FLAG_ENCRYPTED) != 0 {
            return Err(ZipError::Encrypted(entry.file_name));
        }
        if entry.compression_method != METHOD_STORE && entry.compression_method != METHOD_DEFLATE {
            return Err(ZipError::UnsupportedMethod {
                name: entry.file_name,
                method: entry.compression_method,
            });
        }
        if entry.uncompressed_size > MAX_MEM_ENTRY_SIZE {
            return Err(ZipError::EntryTooLarge(entry.file_name));
        }

        // 修复：0 字节空文件条目（且非 data descriptor）直接返回空 Vec
        if entry.compressed_size == 0
            && entry.uncompressed_size == 0
            && (entry.flags & FLAG_DATA_DESCRIPTOR) == 0
        {
            return Ok(Vec::new());
        }

        let data_start = self.locate_data_start(&entry)?;
        let total = self.src.size();

        let has_valid_comp_size = entry.compressed_size > 0
            && data_start.saturating_add(entry.compressed_size) <= total;

        let data_end = if has_valid_comp_size {
            data_start + entry.compressed_size
        } else {
            self.next_header_after(entry.local_header_offset)
                .min(total)
        };

        if data_end < data_start {
            return Err(ZipError::InvalidFormat(format!(
                "无法确定 {} 的数据范围",
                entry.file_name
            )));
        }

        if entry.compression_method == METHOD_STORE {
            let mut len = (data_end - data_start) as usize;
            if !has_valid_comp_size && (entry.flags & FLAG_DATA_DESCRIPTOR) != 0 {
                // 若 STORE + data descriptor 且无大小，尝试扣除末尾 16/12 字节描述符
                if entry.uncompressed_size > 0
                    && (entry.uncompressed_size as usize) <= len
                {
                    len = entry.uncompressed_size as usize;
                }
            }
            if len as u64 > MAX_MEM_ENTRY_SIZE {
                return Err(ZipError::EntryTooLarge(entry.file_name));
            }
            return Ok(self.src.read_at(data_start, len)?);
        }

        // METHOD_DEFLATE：用流式 DeflateDecoder（遇到 DEFLATE EOB 块自动停止，
        // 即使末尾带有 data descriptor 也不会二次解压或报尾部垃圾错）
        let slice_reader = SliceReader {
            src: &mut self.src,
            pos: data_start,
            end: data_end,
        };
        let mut decoder = DeflateDecoder::new(slice_reader);
        let mut out = Vec::with_capacity(
            (entry.uncompressed_size as usize).min(4 * 1024 * 1024),
        );
        let mut limited = (&mut decoder).take(MAX_MEM_ENTRY_SIZE + 1);
        limited.read_to_end(&mut out)?;
        if out.len() as u64 > MAX_MEM_ENTRY_SIZE {
            return Err(ZipError::EntryTooLarge(entry.file_name));
        }
        Ok(out)
    }

    pub fn read_text(&mut self, name: &str) -> Result<String, ZipError> {
        let bytes = self.read_entry(name)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// 将条目**流式**解压到磁盘，无 256MB 内存上限，且实时校验 CRC32。
    pub fn extract_to_file(
        &mut self,
        name: &str,
        dest_path: impl AsRef<Path>,
    ) -> Result<u64, ZipError> {
        let idx = self
            .lookup_index(name)
            .ok_or_else(|| ZipError::EntryNotFound(name.to_string()))?;
        let entry = self.entries[idx].clone();

        if (entry.flags & FLAG_ENCRYPTED) != 0 {
            return Err(ZipError::Encrypted(entry.file_name));
        }
        if entry.compression_method != METHOD_STORE && entry.compression_method != METHOD_DEFLATE {
            return Err(ZipError::UnsupportedMethod {
                name: entry.file_name,
                method: entry.compression_method,
            });
        }

        let mut dest = File::create(dest_path)?;
        if entry.compressed_size == 0
            && entry.uncompressed_size == 0
            && (entry.flags & FLAG_DATA_DESCRIPTOR) == 0
        {
            return Ok(0);
        }

        let data_start = self.locate_data_start(&entry)?;
        let total = self.src.size();
        let has_valid_comp = entry.compressed_size > 0
            && data_start.saturating_add(entry.compressed_size) <= total;

        let data_end = if has_valid_comp {
            data_start + entry.compressed_size
        } else {
            let inferred = self.next_header_after(entry.local_header_offset).min(total);
            if entry.compression_method == METHOD_STORE
                && entry.uncompressed_size > 0
                && data_start + entry.uncompressed_size <= inferred
            {
                data_start + entry.uncompressed_size
            } else {
                inferred
            }
        };

        let mut reader = SliceReader {
            src: &mut self.src,
            pos: data_start,
            end: data_end,
        };
        let mut buf = vec![0u8; STREAM_BUF_SIZE];
        let mut hasher = crc32fast::Hasher::new();
        let mut written = 0u64;

        if entry.compression_method == METHOD_STORE {
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                dest.write_all(&buf[..n])?;
                written += n as u64;
            }
        } else {
            let mut decoder = DeflateDecoder::new(reader);
            loop {
                let n = decoder.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                dest.write_all(&buf[..n])?;
                written += n as u64;
            }
        }
        dest.flush()?;

        // 当中央目录记录了非零 CRC32 时验证完整性
        if entry.crc32 != 0 {
            let actual = hasher.finalize();
            if actual != entry.crc32 {
                return Err(ZipError::CrcMismatch {
                    name: entry.file_name,
                    expected: entry.crc32,
                    actual,
                });
            }
        }

        Ok(written)
    }
}
