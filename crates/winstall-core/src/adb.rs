//! 高速跨平台 ADB 管理器：进程执行、自动发现、端口/版本冲突自愈、实时设备监听与富化。
//!
//! 相比旧版 TypeScript 实现修复了以下 bug：
//! 1. 字节级 stdout/stderr 收集后再统一 UTF-8 解码，杜绝多字节中文字符跨块切分乱码。
//! 2. 跨平台端口占用检测与清理（Windows `netstat`/`tasklist`/`taskkill` + Linux `ss`/`lsof`/`kill` + macOS `lsof`/`kill`）。
//! 3. `parse_df_free_bytes` 支持长设备名换行输出（两行折行）与表头列定位。
//! 4. `start_tracking` 先停止旧 tracker 再启动新进程，杜绝修改路径/修复时泄漏多个 `adb track-devices` 进程。
//! 5. `repair()` 保持 `busy=true` 直到全流程结束，并重置重连计数、重启 tracker。
//! 6. 设备从 `offline`/`unauthorized` 恢复为 `device` 时重置 `enriched = false` 以重新读取最新信息。
//! 7. `list_devices` 临时失败不再用空列表清空已连接设备。
//! 8. `parse_plain_devices` 遇到无序列号设备时触发 `devices -l` 补全 `transport_id`，消除 5 秒轮询时的 ID 闪烁。

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::compat::is_64bit_abi;
use crate::types::{
    AdbLogEntry, AdbLogLevel, AdbSource, AdbStatus, ArchBitness, DeviceInfo, DeviceState,
};

pub const NO_SERIAL: &str = "(no serial number)";

#[cfg(windows)]
const ADB_EXE: &str = "adb.exe";
#[cfg(not(windows))]
const ADB_EXE: &str = "adb";

/* ------------------------------ 子进程执行器 ------------------------------ */

#[derive(Debug, Clone)]
pub struct RunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub aborted: bool,
    pub spawn_error: Option<String>,
    pub duration_ms: u64,
}

fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// 无 shell 直接拉起子进程，字节级收集输出（不切碎 UTF-8），支持超时与取消，永不 panic。
pub fn run_process(
    exe: &Path,
    args: &[String],
    timeout_ms: u64,
    cancel: Option<&Arc<AtomicBool>>,
) -> RunResult {
    let started = Instant::now();
    if let Some(c) = cancel {
        if c.load(Ordering::Relaxed) {
            return RunResult {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                aborted: true,
                spawn_error: None,
                duration_ms: 0,
            };
        }
    }

    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_hidden(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return RunResult {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                aborted: false,
                spawn_error: Some(e.to_string()),
                duration_ms: started.elapsed().as_millis() as u64,
            };
        }
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = if timeout_ms > 0 {
        Some(started + Duration::from_millis(timeout_ms))
    } else {
        None
    };

    let mut timed_out = false;
    let mut aborted = false;
    let mut exit_code: Option<i32> = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if let Some(c) = cancel {
                    if c.load(Ordering::Relaxed) {
                        aborted = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
                if let Some(dl) = deadline {
                    if Instant::now() >= dl {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }

    let stdout_bytes = out_thread.join().unwrap_or_default();
    let stderr_bytes = err_thread.join().unwrap_or_default();

    RunResult {
        code: exit_code,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        timed_out,
        aborted,
        spawn_error: None,
        duration_ms: started.elapsed().as_millis() as u64,
    }
}

pub fn non_empty_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| l.trim_end_matches('\r').trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// 保留空行（Android 5.x PTY `\r\r\n` + `getprop` 空行占位，按行号取值绝不错位）
pub fn raw_lines(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').trim().to_string())
        .collect();
    if parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    parts
}

/* ------------------------------ 解析函数（公开便于回归测试） ------------------------------ */

fn is_state_token(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "device"
            | "offline"
            | "unauthorized"
            | "authorizing"
            | "connecting"
            | "recovery"
            | "rescue"
            | "sideload"
            | "bootloader"
            | "fastboot"
            | "host"
            | "no"
    )
}

#[derive(Debug, Clone)]
pub struct ParsedDevice {
    pub id: String,
    pub serial: String,
    pub serial_missing: bool,
    pub state: DeviceState,
    pub model: Option<String>,
    pub product: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

/// 构造设备定位参数：无序列号设备必须改用 `-t <transport_id>`
pub fn device_selector(
    serial: &str,
    serial_missing: bool,
    transport_id: Option<&str>,
) -> Vec<String> {
    let s = serial.trim();
    let missing = serial_missing || s.is_empty() || s == NO_SERIAL;
    if !missing {
        return vec!["-s".into(), s.to_string()];
    }
    if let Some(tid) = transport_id.filter(|t| !t.trim().is_empty()) {
        return vec!["-t".into(), tid.trim().to_string()];
    }
    vec!["-s".into(), s.to_string()]
}

pub fn parse_client_version(out: &str) -> Option<String> {
    for line in out.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Version ") {
            if let Some(v) = rest.split_whitespace().next() {
                return Some(v.to_string());
            }
        }
        if let Some(rest) = l.strip_prefix("Android Debug Bridge version ") {
            if let Some(v) = rest.split_whitespace().next() {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub fn parse_proto_text_devices(payload: &str) -> Vec<ParsedDevice> {
    let mut out = Vec::new();
    let mut cur: Option<HashMap<String, String>> = None;

    for raw in payload.split('\n') {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("device") && line.ends_with('{') {
            cur = Some(HashMap::new());
            continue;
        }
        if line == "}" {
            if let Some(map) = cur.take() {
                let transport_id = map
                    .get("transport_id")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let raw_serial = map.get("serial").map(|s| s.trim()).unwrap_or("");
                let serial_missing = raw_serial.is_empty() || raw_serial == NO_SERIAL;
                let serial = if serial_missing {
                    NO_SERIAL.to_string()
                } else {
                    raw_serial.to_string()
                };
                let id = if serial_missing {
                    transport_id
                        .as_ref()
                        .map(|t| format!("transport-{t}"))
                        .unwrap_or_else(|| serial.clone())
                } else {
                    serial.clone()
                };
                out.push(ParsedDevice {
                    id,
                    serial,
                    serial_missing,
                    state: DeviceState::parse(map.get("state").map(String::as_str).unwrap_or("")),
                    model: map.get("model").filter(|s| !s.is_empty()).cloned(),
                    product: map.get("product").filter(|s| !s.is_empty()).cloned(),
                    device: map.get("device").filter(|s| !s.is_empty()).cloned(),
                    transport_id,
                });
            }
            continue;
        }
        if let Some(map) = cur.as_mut() {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_string();
                let val = v.trim().trim_matches('"').to_string();
                map.insert(key, val);
            }
        }
    }
    out
}

pub fn parse_plain_devices(payload: &str) -> Vec<ParsedDevice> {
    let mut out = Vec::new();
    for raw in payload.split('\n') {
        let line = raw.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with('*') || line.starts_with("List of devices") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(state_idx) = (1..tokens.len()).find(|&i| is_state_token(tokens[i])) else {
            continue;
        };
        let serial = tokens[..state_idx].join(" ");
        let serial_missing = serial == NO_SERIAL;
        out.push(ParsedDevice {
            id: serial.clone(),
            serial,
            serial_missing,
            state: DeviceState::parse(tokens[state_idx]),
            model: None,
            product: None,
            device: None,
            transport_id: None,
        });
    }
    out
}

pub fn parse_devices_line(row: &str) -> Option<ParsedDevice> {
    let line = row.trim();
    if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
        return None;
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let state_idx = (1..tokens.len()).find(|&i| is_state_token(tokens[i]))?;

    let serial = tokens[..state_idx].join(" ");
    let serial_missing = serial == NO_SERIAL;
    let state = DeviceState::parse(tokens[state_idx]);

    let mut kv: HashMap<&str, &str> = HashMap::new();
    for &tok in &tokens[state_idx + 1..] {
        if let Some((k, v)) = tok.split_once(':') {
            kv.insert(k, v);
        }
    }

    let transport_id = kv.get("transport_id").map(|s| (*s).to_string());
    let id = if serial_missing {
        transport_id
            .as_ref()
            .map(|t| format!("transport-{t}"))
            .unwrap_or_else(|| serial.clone())
    } else {
        serial.clone()
    };

    Some(ParsedDevice {
        id,
        serial,
        serial_missing,
        state,
        model: kv.get("model").map(|s| (*s).to_string()),
        product: kv.get("product").map(|s| (*s).to_string()),
        device: kv.get("device").map(|s| (*s).to_string()),
        transport_id,
    })
}

fn parse_size_cell(cell: &str, default_unit: u64) -> Option<u64> {
    let s = cell.trim();
    if s.is_empty() || s.ends_with('%') {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    let unit_str = s[split..].trim().to_ascii_uppercase();
    let mult: f64 = if unit_str.is_empty() {
        default_unit as f64
    } else if unit_str.starts_with('K') {
        1024.0
    } else if unit_str.starts_with('M') {
        1024.0 * 1024.0
    } else if unit_str.starts_with('G') {
        1024.0 * 1024.0 * 1024.0
    } else if unit_str.starts_with('T') {
        1024.0 * 1024.0 * 1024.0 * 1024.0
    } else if unit_str == "B" {
        1.0
    } else {
        return None;
    };
    Some((num * mult).round() as u64)
}

/// 解析 `df /data` 剩余字节数：兼容 Android 5.x 人类可读、1K-blocks 以及长设备名换行折行输出。
pub fn parse_df_free_bytes(text: &str) -> Option<u64> {
    let rows = non_empty_lines(text);
    if rows.is_empty() {
        return None;
    }

    let (header_idx, header) = rows.iter().enumerate().find_map(|(i, r)| {
        let cols: Vec<&str> = r.split_whitespace().collect();
        if cols
            .iter()
            .any(|c| c.eq_ignore_ascii_case("Filesystem") || *c == "文件系统")
        {
            Some((i, cols))
        } else {
            None
        }
    })?;

    let col_idx = header
        .iter()
        .position(|h| {
            h.eq_ignore_ascii_case("Free")
                || h.eq_ignore_ascii_case("Available")
                || h.eq_ignore_ascii_case("Avail")
                || *h == "可用"
        })
        .or_else(|| {
            header.iter().position(|h| {
                let l = h.to_ascii_lowercase();
                l.starts_with("free") || l.starts_with("avail")
            })
        })?;

    let unit: u64 = if header.iter().any(|h| {
        let l = h.to_ascii_lowercase();
        l.contains("1k-blocks") || l.contains("1024-blocks")
    }) {
        1024
    } else if header
        .iter()
        .any(|h| h.to_ascii_lowercase().contains("512-blocks"))
    {
        512
    } else {
        1
    };

    // 合并被长块设备路径折断的两行（例如第 1 行只有 `/dev/block/...`，第 2 行才是数字和 `/data`）
    let mut logical_rows: Vec<Vec<String>> = Vec::new();
    let mut i = header_idx + 1;
    while i < rows.len() {
        let mut f: Vec<String> = rows[i].split_whitespace().map(str::to_string).collect();
        if f.len() == 1 && i + 1 < rows.len() {
            let next: Vec<String> = rows[i + 1].split_whitespace().map(str::to_string).collect();
            f.extend(next);
            i += 2;
        } else {
            i += 1;
        }
        logical_rows.push(f);
    }

    for f in logical_rows {
        let is_data = f.first().map(String::as_str) == Some("/data")
            || f.last().map(String::as_str) == Some("/data");
        if !is_data {
            continue;
        }
        if let Some(cell) = f.get(col_idx) {
            if let Some(bytes) = parse_size_cell(cell, unit) {
                return Some(bytes);
            }
        }
    }
    None
}

pub fn compute_bitness(
    abi_list: &[String],
    abi_list_32: &[String],
    abi_list_64: &[String],
    primary_abi: Option<&str>,
) -> ArchBitness {
    let has32 = !abi_list_32.is_empty();
    let has64 = !abi_list_64.is_empty();
    if has32 && has64 {
        return ArchBitness::Both;
    }
    if has64 {
        return ArchBitness::Bit64;
    }
    if has32 {
        return ArchBitness::Bit32;
    }
    let all: Vec<&str> = if !abi_list.is_empty() {
        abi_list.iter().map(String::as_str).collect()
    } else if let Some(p) = primary_abi {
        vec![p]
    } else {
        Vec::new()
    };
    if all.is_empty() {
        return ArchBitness::Unknown;
    }
    let only32 = all.iter().all(|a| !is_64bit_abi(a));
    let only64 = all.iter().all(|a| is_64bit_abi(a));
    if only32 {
        ArchBitness::Bit32
    } else if only64 {
        ArchBitness::Bit64
    } else {
        ArchBitness::Both
    }
}

/* ------------------------------ 跨平台端口检测与清理 ------------------------------ */

fn is_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

struct PortOwner {
    pid: u32,
    name: String,
}

#[cfg(windows)]
fn find_port_owner(port: u16) -> Option<PortOwner> {
    let r = run_process(
        Path::new("netstat"),
        &["-ano".into(), "-p".into(), "TCP".into()],
        8000,
        None,
    );
    let suffix = format!(":{port}");
    for row in non_empty_lines(&r.stdout) {
        let f: Vec<&str> = row.split_whitespace().collect();
        if f.len() < 5 || !f[3].eq_ignore_ascii_case("LISTENING") || !f[1].ends_with(&suffix) {
            continue;
        }
        let Ok(pid) = f[4].parse::<u32>() else {
            continue;
        };
        if pid == 0 {
            continue;
        }
        let tl = run_process(
            Path::new("tasklist"),
            &[
                "/FI".into(),
                format!("PID eq {pid}"),
                "/FO".into(),
                "CSV".into(),
                "/NH".into(),
            ],
            6000,
            None,
        );
        let name = non_empty_lines(&tl.stdout)
            .first()
            .and_then(|line| line.strip_prefix('"')?.split('"').next())
            .map(str::to_string)
            .unwrap_or_else(|| format!("PID {pid}"));
        return Some(PortOwner { pid, name });
    }
    None
}

#[cfg(not(windows))]
fn find_port_owner(port: u16) -> Option<PortOwner> {
    // 优先使用 Linux `ss -ltnp`
    let r = run_process(Path::new("ss"), &["-ltnp".into()], 5000, None);
    let suffix = format!(":{port}");
    if r.spawn_error.is_none() {
        for row in non_empty_lines(&r.stdout) {
            let f: Vec<&str> = row.split_whitespace().collect();
            if f.len() < 4 || !f[3].ends_with(&suffix) {
                continue;
            }
            // users:(("adb",pid=1234,fd=6))
            if let Some(pid_pos) = row.find("pid=") {
                let after = &row[pid_pos + 4..];
                let pid_str: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(pid) = pid_str.parse::<u32>() {
                    let name = row
                        .find("((\"")
                        .and_then(|p| row[p + 3..].split('"').next())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("PID {pid}"));
                    return Some(PortOwner { pid, name });
                }
            }
        }
    }
    // 回退到 lsof（macOS / 精简 Linux）
    let lsof = run_process(
        Path::new("lsof"),
        &[
            "-nP".into(),
            format!("-iTCP:{port}"),
            "-sTCP:LISTEN".into(),
            "-Fpc".into(),
        ],
        5000,
        None,
    );
    let mut pid = None;
    let mut name = None;
    for line in non_empty_lines(&lsof.stdout) {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix('c') {
            name = Some(rest.to_string());
        }
    }
    pid.map(|p| PortOwner {
        pid: p,
        name: name.unwrap_or_else(|| format!("PID {p}")),
    })
}

fn kill_process(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let r = run_process(
            Path::new("taskkill"),
            &["/F".into(), "/PID".into(), pid.to_string()],
            6000,
            None,
        );
        r.code == Some(0)
    }
    #[cfg(not(windows))]
    {
        let r = run_process(
            Path::new("kill"),
            &["-9".into(), pid.to_string()],
            5000,
            None,
        );
        r.code == Some(0)
    }
}

/* ------------------------------ AdbManager ------------------------------ */

#[derive(Debug, Clone)]
pub enum AdbEvent {
    DevicesChanged(Vec<DeviceInfo>),
    StatusChanged(AdbStatus),
}

type EventCallback = Arc<dyn Fn(AdbEvent) + Send + Sync>;

struct AdbInner {
    status: AdbStatus,
    adb_path_override: String,
    detect_root_on_enrich: bool,
    devices: HashMap<String, DeviceInfo>,
    enriching: HashSet<String>,
    tracker_child: Option<Child>,
    tracker_gen: u64,
    stopped: bool,
    log_seq: u64,
    listener: Option<EventCallback>,
}

pub struct AdbManager {
    inner: Mutex<AdbInner>,
}

const PROBE_CMD: &str = concat!(
    "getprop ro.build.version.release; ",
    "getprop ro.build.version.sdk; ",
    "getprop ro.product.cpu.abilist; ",
    "getprop ro.product.cpu.abilist32; ",
    "getprop ro.product.cpu.abilist64; ",
    "getprop ro.product.cpu.abi; ",
    "getprop ro.product.model; ",
    "getprop ro.product.manufacturer; ",
    "getprop ro.product.brand; ",
    "getprop ro.build.characteristics; ",
    "getprop ro.hardware; ",
    "getprop ro.sf.lcd_density; ",
    "getprop persist.sys.locale; ",
    "getprop ro.product.locale; ",
    "df /data"
);
const DF_LINE_INDEX: usize = 14;

impl Default for AdbManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AdbManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(AdbInner {
                status: AdbStatus::default(),
                adb_path_override: String::new(),
                detect_root_on_enrich: false,
                devices: HashMap::new(),
                enriching: HashSet::new(),
                tracker_child: None,
                tracker_gen: 0,
                stopped: true,
                log_seq: 0,
                listener: None,
            }),
        }
    }

    pub fn set_listener(&self, cb: impl Fn(AdbEvent) + Send + Sync + 'static) {
        if let Ok(mut g) = self.inner.lock() {
            g.listener = Some(Arc::new(cb));
        }
    }

    pub fn set_adb_path_override(&self, path: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.adb_path_override = path;
        }
    }

    pub fn set_detect_root_on_enrich(&self, enabled: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.detect_root_on_enrich = enabled;
        }
    }

    pub fn get_status(&self) -> AdbStatus {
        self.inner
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or_default()
    }

    pub fn get_devices(&self) -> Vec<DeviceInfo> {
        let mut list: Vec<DeviceInfo> = self
            .inner
            .lock()
            .map(|g| g.devices.values().cloned().collect())
            .unwrap_or_default();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn get_device(&self, id: &str) -> Option<DeviceInfo> {
        self.inner.lock().ok()?.devices.get(id).cloned()
    }

    fn emit_status(&self) {
        let (cb, st) = {
            let Ok(g) = self.inner.lock() else { return };
            (g.listener.clone(), g.status.clone())
        };
        if let Some(cb) = cb {
            cb(AdbEvent::StatusChanged(st));
        }
    }

    fn emit_devices(&self) {
        let (cb, list) = {
            let Ok(g) = self.inner.lock() else { return };
            let mut devs: Vec<DeviceInfo> = g.devices.values().cloned().collect();
            devs.sort_by(|a, b| a.id.cmp(&b.id));
            (g.listener.clone(), devs)
        };
        if let Some(cb) = cb {
            cb(AdbEvent::DevicesChanged(list));
        }
    }

    fn log(&self, level: AdbLogLevel, title: impl Into<String>, detail: Option<String>) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(mut g) = self.inner.lock() {
            g.log_seq += 1;
            let entry = AdbLogEntry {
                id: g.log_seq,
                timestamp_secs: now,
                level,
                title: title.into(),
                detail,
            };
            g.status.logs.push(entry);
            if g.status.logs.len() > 160 {
                let drop_n = g.status.logs.len() - 160;
                g.status.logs.drain(0..drop_n);
            }
        }
        self.emit_status();
    }

    /* ---------------------------- 定位 adb ---------------------------- */

    pub fn locate_adb(&self) -> Option<(PathBuf, AdbSource)> {
        let override_path = self
            .inner
            .lock()
            .map(|g| g.adb_path_override.clone())
            .unwrap_or_default();

        let mut candidates: Vec<(PathBuf, AdbSource)> = Vec::new();
        let mut push = |p: PathBuf, src: AdbSource| {
            if !p.as_os_str().is_empty() {
                candidates.push((p, src));
            }
        };

        if !override_path.trim().is_empty() {
            push(PathBuf::from(override_path.trim()), AdbSource::Custom);
        }
        if let Ok(env_adb) = std::env::var("APK_INSTALLER_ADB") {
            if !env_adb.trim().is_empty() {
                push(PathBuf::from(env_adb.trim()), AdbSource::Custom);
            }
        }

        // 1) 同目录或相邻 resources/platform-tools
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                push(dir.join(ADB_EXE), AdbSource::Bundled);
                push(dir.join("platform-tools").join(ADB_EXE), AdbSource::Bundled);
                push(
                    dir.join("resources").join("platform-tools").join(ADB_EXE),
                    AdbSource::Bundled,
                );
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            push(cwd.join(ADB_EXE), AdbSource::Bundled);
            push(cwd.join("platform-tools").join(ADB_EXE), AdbSource::Bundled);
            push(
                cwd.join("resources").join("platform-tools").join(ADB_EXE),
                AdbSource::Bundled,
            );
        }
        if let Some(data_dir) = dirs::data_local_dir() {
            push(
                data_dir
                    .join("winstall")
                    .join("platform-tools")
                    .join(ADB_EXE),
                AdbSource::AppData,
            );
            push(
                data_dir
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(ADB_EXE),
                AdbSource::Sdk,
            );
        }

        // 2) ANDROID_HOME / ANDROID_SDK_ROOT
        for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Ok(root) = std::env::var(var) {
                if !root.trim().is_empty() {
                    push(
                        PathBuf::from(root.trim())
                            .join("platform-tools")
                            .join(ADB_EXE),
                        AdbSource::Sdk,
                    );
                }
            }
        }

        // 3) 常见 SDK 路径
        if let Some(home) = dirs::home_dir() {
            push(
                home.join("AppData")
                    .join("Local")
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(ADB_EXE),
                AdbSource::Sdk,
            );
            push(
                home.join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(ADB_EXE),
                AdbSource::Sdk,
            );
            push(
                home.join("Library")
                    .join("Android")
                    .join("sdk")
                    .join("platform-tools")
                    .join(ADB_EXE),
                AdbSource::Sdk,
            );
            push(
                home.join("scoop")
                    .join("apps")
                    .join("adb")
                    .join("current")
                    .join(ADB_EXE),
                AdbSource::Sdk,
            );
            push(
                home.join("scoop").join("shims").join(ADB_EXE),
                AdbSource::Sdk,
            );
        }
        for fixed in [
            "/opt/android-sdk/platform-tools",
            "C:\\Android\\Sdk\\platform-tools",
            "C:\\Android\\platform-tools",
            "C:\\platform-tools",
            "C:\\Program Files (x86)\\Android\\android-sdk\\platform-tools",
            "C:\\Program Files\\Android\\Android Studio\\platform-tools",
        ] {
            push(PathBuf::from(fixed).join(ADB_EXE), AdbSource::Sdk);
        }

        // 4) 系统 PATH
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                push(dir.join(ADB_EXE), AdbSource::Path);
            }
        }

        candidates.into_iter().find(|(p, _)| p.is_file())
    }

    /* ---------------------------- 执行封装 ---------------------------- */

    pub fn exec(
        &self,
        args: &[String],
        timeout_ms: u64,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> RunResult {
        let (adb_path, port) = {
            let Ok(g) = self.inner.lock() else {
                return RunResult {
                    code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    timed_out: false,
                    aborted: false,
                    spawn_error: Some("内部锁异常".into()),
                    duration_ms: 0,
                };
            };
            (g.status.adb_path.clone(), g.status.server_port)
        };

        let Some(exe) = adb_path else {
            return RunResult {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                timed_out: false,
                aborted: false,
                spawn_error: Some("adb 不可用".into()),
                duration_ms: 0,
            };
        };

        let mut full = Vec::with_capacity(args.len() + 2);
        full.push("-P".into());
        full.push(port.to_string());
        full.extend_from_slice(args);
        run_process(&exe, &full, timeout_ms, cancel)
    }

    pub fn exec_on(
        &self,
        device: &DeviceInfo,
        args: &[String],
        timeout_ms: u64,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> RunResult {
        let mut full = device_selector(
            &device.serial,
            device.serial_missing,
            device.transport_id.as_deref(),
        );
        full.extend_from_slice(args);
        self.exec(&full, timeout_ms, cancel)
    }

    pub fn shell_on(
        &self,
        device: &DeviceInfo,
        cmd: &str,
        timeout_ms: u64,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> RunResult {
        self.exec_on(
            device,
            &["shell".into(), cmd.to_string()],
            timeout_ms,
            cancel,
        )
    }

    /* ---------------------------- 服务自愈 ---------------------------- */

    fn resolve_conflict(&self) -> bool {
        let port = self.get_status().server_port;
        let Some(owner) = find_port_owner(port) else {
            let _ = self.exec(&["kill-server".into()], 10_000, None);
            self.log(
                AdbLogLevel::Fixed,
                "ADB 服务状态异常，已强制重置",
                Some(format!("端口 {port} 未被占用但服务启动失败")),
            );
            return true;
        };

        let is_adb = owner.name.eq_ignore_ascii_case("adb")
            || owner.name.eq_ignore_ascii_case("adb.exe");
        if is_adb {
            let ok = kill_process(owner.pid);
            self.log(
                if ok { AdbLogLevel::Fixed } else { AdbLogLevel::Warn },
                if ok {
                    format!("已结束占用 {port} 端口的旧 ADB 服务")
                } else {
                    format!("无法结束旧 ADB 服务（PID {}）", owner.pid)
                },
                Some(format!("{} · PID {}", owner.name, owner.pid)),
            );
            return ok;
        }

        if let Some(alt) = (5038..=5057).find(|&p| is_port_free(p)) {
            if let Ok(mut g) = self.inner.lock() {
                g.status.server_port = alt;
                g.status.port_conflict = true;
            }
            self.log(
                AdbLogLevel::Warn,
                format!("端口 {port} 被「{}」占用，已自动切换到 {alt}", owner.name),
                Some(format!("占用进程 PID {}。切换到独立端口后不受该程序影响。", owner.pid)),
            );
            return true;
        }

        let err = format!("端口 {port} 被 {} 占用，且未找到可用替代端口", owner.name);
        if let Ok(mut g) = self.inner.lock() {
            g.status.last_error = Some(err.clone());
        }
        self.log(AdbLogLevel::Warn, "ADB 端口冲突无法自动解决", Some(err));
        false
    }

    pub fn ensure_server(&self) -> bool {
        self.ensure_server_inner(true)
    }

    fn ensure_server_inner(&self, manage_busy: bool) -> bool {
        if manage_busy {
            if let Ok(mut g) = self.inner.lock() {
                g.status.busy = true;
            }
            self.emit_status();
        }

        let ok = self.do_ensure_server();

        if let Ok(mut g) = self.inner.lock() {
            g.status.available = ok && g.status.adb_path.is_some() && g.status.last_error.is_none();
            if manage_busy {
                g.status.busy = false;
            }
        }
        self.emit_status();
        ok
    }

    fn do_ensure_server(&self) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            g.status.last_error = None;
        }

        let Some((path, source)) = self.locate_adb() else {
            let err = "未找到 adb。请安装 Android SDK platform-tools，或在设置中手动指定 adb 路径。";
            if let Ok(mut g) = self.inner.lock() {
                g.status.adb_path = None;
                g.status.source = None;
                g.status.last_error = Some(err.into());
            }
            self.log(AdbLogLevel::Warn, "未找到 adb 可执行文件", None);
            return false;
        };

        let changed_path = {
            let Ok(mut g) = self.inner.lock() else {
                return false;
            };
            let diff = g.status.adb_path.as_ref() != Some(&path);
            g.status.adb_path = Some(path.clone());
            g.status.source = Some(source);
            diff
        };
        if changed_path {
            self.log(
                AdbLogLevel::Info,
                format!("已定位 adb：{}", path.display()),
                Some(format!("来源：{}", source.label())),
            );
        }

        // 1) 版本探测
        let ver = self.exec(&["version".into()], 8_000, None);
        if let Some(se) = ver.spawn_error {
            let err = format!("无法执行 adb：{se}");
            if let Ok(mut g) = self.inner.lock() {
                g.status.last_error = Some(err.clone());
            }
            self.log(AdbLogLevel::Warn, "无法执行 adb", Some(err));
            return false;
        }
        let client_ver = parse_client_version(&ver.stdout);
        if let Ok(mut g) = self.inner.lock() {
            g.status.client_version = client_ver.clone();
        }

        // 2) 启动 daemon
        let mut start = self.exec(&["start-server".into()], 25_000, None);
        let mut combined = format!("{}\n{}", start.stdout, start.stderr);
        let combined_lower = combined.to_ascii_lowercase();

        if combined_lower.contains("doesn't match this client")
            || combined_lower.contains("does not match this client")
        {
            if let Ok(mut g) = self.inner.lock() {
                g.status.version_conflict = true;
            }
            self.log(
                AdbLogLevel::Fixed,
                "检测到版本不一致的旧 ADB 服务，已自动重启",
                Some(format!("当前 adb {}", client_ver.as_deref().unwrap_or("未知"))),
            );
        }

        let failed = start.code != Some(0)
            || combined_lower.contains("cannot bind")
            || combined_lower.contains("could not read ok from adb server")
            || combined_lower.contains("failed to start daemon")
            || combined_lower.contains("address already in use")
            || combined.contains("以一种访问权限不允许的方式");

        if failed && self.resolve_conflict() {
            start = self.exec(&["start-server".into()], 25_000, None);
            combined = format!("{}\n{}", start.stdout, start.stderr);
            if combined.to_ascii_lowercase().contains("doesn't match this client") {
                if let Ok(mut g) = self.inner.lock() {
                    g.status.version_conflict = true;
                }
            }
        }

        // 3) 探活校验
        let probe = self.exec(&["devices".into()], 12_000, None);
        let probe_out = format!("{}\n{}", probe.stdout, probe.stderr);
        if probe.spawn_error.is_some()
            || (probe.code != Some(0) && !probe_out.contains("List of devices attached"))
        {
            let err = non_empty_lines(&probe_out)
                .into_iter()
                .next()
                .or(probe.spawn_error)
                .unwrap_or_else(|| "ADB 服务无法响应，请检查是否有其他手机助手类软件占用端口。".into());
            if let Ok(mut g) = self.inner.lock() {
                g.status.last_error = Some(err.clone());
            }
            self.log(AdbLogLevel::Warn, "ADB 服务校验失败", Some(err));
            return false;
        }

        if let Ok(mut g) = self.inner.lock() {
            g.status.server_version = client_ver;
        }
        true
    }

    /// 手动修复连接（修复旧版提前清除 busy 且未重启 tracker 的 bug）
    pub fn repair(self: &Arc<Self>) -> bool {
        self.log(AdbLogLevel::Info, "开始手动修复 ADB 连接…", None);
        self.stop_tracking();
        if let Ok(mut g) = self.inner.lock() {
            g.status.busy = true;
            g.status.server_port = 5037;
            g.status.port_conflict = false;
            g.status.version_conflict = false;
        }
        self.emit_status();

        let _ = self.exec(&["kill-server".into()], 10_000, None);
        let ok = self.ensure_server_inner(false);
        if ok {
            let _ = self.exec(&["reconnect".into(), "offline".into()], 10_000, None);
            self.log(AdbLogLevel::Fixed, "ADB 连接已重置", None);
            let _ = self.refresh_devices();
            self.start_tracking();
        }

        if let Ok(mut g) = self.inner.lock() {
            g.status.busy = false;
            g.status.available = ok && g.status.adb_path.is_some() && g.status.last_error.is_none();
        }
        self.emit_status();
        ok
    }

    /* ---------------------------- 设备枚举与富化 ---------------------------- */

    pub fn list_devices(&self) -> Option<Vec<ParsedDevice>> {
        let r = self.exec(&["devices".into(), "-l".into()], 12_000, None);
        // 修复：瞬时超时或 spawn 失败返回 None，避免误把已连接设备全部清空
        if r.spawn_error.is_some() || r.timed_out || r.code != Some(0) {
            return None;
        }
        let mut out = Vec::new();
        for row in non_empty_lines(&r.stdout) {
            if let Some(p) = parse_devices_line(&row) {
                out.push(p);
            }
        }
        Some(out)
    }

    fn apply_snapshot(self: &Arc<Self>, list: Vec<ParsedDevice>) {
        let mut to_enrich: Vec<String> = Vec::new();
        let mut changed = false;

        {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            let mut seen = HashSet::with_capacity(list.len());
            for item in list {
                seen.insert(item.id.clone());
                if let Some(existing) = g.devices.get_mut(&item.id) {
                    let prev_state = existing.state;
                    let state_changed = prev_state != item.state;
                    let meta_changed = (item.model.is_some() && existing.model != item.model)
                        || (item.transport_id.is_some()
                            && existing.transport_id != item.transport_id);

                    if state_changed || meta_changed {
                        existing.state = item.state;
                        if item.model.is_some() {
                            existing.model = item.model;
                        }
                        if item.product.is_some() {
                            existing.product = item.product;
                        }
                        if item.device.is_some() {
                            existing.device = item.device;
                        }
                        if item.transport_id.is_some() {
                            existing.transport_id = item.transport_id;
                        }
                        // 修复：设备从非 device 状态恢复连接后，重新富化以刷新存储与属性
                        if state_changed && existing.state == DeviceState::Device {
                            existing.enriched = false;
                            existing.enrich_error = None;
                        }
                        changed = true;
                        if existing.state == DeviceState::Device && !existing.enriched {
                            to_enrich.push(item.id.clone());
                        }
                    }
                } else {
                    let dev = DeviceInfo::blank(
                        item.id.clone(),
                        item.serial,
                        item.serial_missing,
                        item.state,
                        item.model,
                        item.product,
                        item.device,
                        item.transport_id,
                    );
                    let need_enrich = dev.state == DeviceState::Device;
                    g.devices.insert(item.id.clone(), dev);
                    changed = true;
                    if need_enrich {
                        to_enrich.push(item.id);
                    }
                }
            }

            let before = g.devices.len();
            g.devices.retain(|k, _| seen.contains(k));
            if g.devices.len() != before {
                changed = true;
            }
        }

        if changed {
            self.emit_devices();
        }
        for id in to_enrich {
            let mgr = Arc::clone(self);
            std::thread::spawn(move || mgr.enrich_device(&id));
        }
    }

    pub fn refresh_devices(self: &Arc<Self>) -> Vec<DeviceInfo> {
        let needs_init = {
            let st = self.get_status();
            !st.busy && (st.adb_path.is_none() || !st.available)
        };
        if needs_init && self.ensure_server() {
            self.start_tracking();
        }
        if let Some(list) = self.list_devices() {
            self.apply_snapshot(list);
        }
        self.get_devices()
    }

    pub fn check_root(&self, device: &DeviceInfo) -> bool {
        let r = self.shell_on(device, "su -c id", 25_000, None);
        let ok = r.code == Some(0) && r.stdout.contains("uid=0");
        let mut changed = false;
        if let Ok(mut g) = self.inner.lock() {
            if let Some(dev) = g.devices.get_mut(&device.id) {
                if dev.has_root != Some(ok) {
                    dev.has_root = Some(ok);
                    changed = true;
                }
            }
        }
        if changed {
            self.emit_devices();
        }
        ok
    }

    pub fn enrich_device(&self, id: &str) {
        let dev = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            if g.enriching.contains(id) {
                return;
            }
            let Some(dev) = g.devices.get(id).cloned() else {
                return;
            };
            if dev.state != DeviceState::Device {
                return;
            }
            g.enriching.insert(id.to_string());
            dev
        };

        let r = self.shell_on(&dev, PROBE_CMD, 20_000, None);
        let mut updated = dev.clone();

        if r.spawn_error.is_some() || (r.code != Some(0) && r.stdout.trim().is_empty()) {
            updated.enrich_error = r
                .spawn_error
                .or_else(|| non_empty_lines(&r.stderr).into_iter().next())
                .or_else(|| Some("读取设备信息失败".into()));
            updated.enriched = true;
        } else {
            let rows = raw_lines(&r.stdout);
            let get = |idx: usize| rows.get(idx).map(String::as_str).unwrap_or("");
            let mut release = get(0).to_string();
            let mut sdk_raw = get(1).to_string();

            if !sdk_raw.trim().chars().all(|c| c.is_ascii_digit()) || sdk_raw.trim().is_empty() {
                let slow = self.shell_on(
                    &dev,
                    "getprop ro.build.version.release; getprop ro.build.version.sdk",
                    15_000,
                    None,
                );
                let sr = raw_lines(&slow.stdout);
                if let Some(s1) = sr.get(1) {
                    if !s1.trim().is_empty() && s1.trim().chars().all(|c| c.is_ascii_digit()) {
                        release = sr.first().cloned().unwrap_or_default();
                        sdk_raw = s1.clone();
                    }
                }
            }

            let split_abi = |s: &str| -> Vec<String> {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            };

            let abi_list = split_abi(get(2));
            let abi_list_32 = split_abi(get(3));
            let abi_list_64 = split_abi(get(4));
            let primary_abi = {
                let p = get(5).trim();
                if !p.is_empty() {
                    Some(p.to_string())
                } else {
                    abi_list.first().cloned()
                }
            };

            updated.android_release = (!release.trim().is_empty()).then(|| release.trim().to_string());
            updated.sdk_int = sdk_raw.trim().parse::<u32>().ok().filter(|&v| v > 0);
            updated.bitness = compute_bitness(
                &abi_list,
                &abi_list_32,
                &abi_list_64,
                primary_abi.as_deref(),
            );
            updated.abi = primary_abi;
            updated.abi_list = abi_list;
            updated.abi_list_32 = abi_list_32;
            updated.abi_list_64 = abi_list_64;

            if !get(6).trim().is_empty() {
                updated.model = Some(get(6).trim().to_string());
            }
            updated.manufacturer = (!get(7).trim().is_empty()).then(|| get(7).trim().to_string());
            updated.brand = (!get(8).trim().is_empty()).then(|| get(8).trim().to_string());

            let chars = get(9).to_ascii_lowercase();
            let hw = get(10).to_ascii_lowercase();
            let model_l = updated
                .model
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            updated.is_emulator = chars.contains("emulator")
                || ["goldfish", "ranchu", "generic_x86", "vbox", "qemu"]
                    .iter()
                    .any(|k| hw.contains(k))
                || model_l.contains("sdk_gphone")
                || model_l.contains("emulator");

            updated.density_dpi = get(11).trim().parse::<u32>().ok().filter(|&v| v > 0);
            updated.locale = if !get(12).trim().is_empty() {
                Some(get(12).trim().to_string())
            } else if !get(13).trim().is_empty() {
                Some(get(13).trim().to_string())
            } else {
                None
            };

            if rows.len() > DF_LINE_INDEX {
                updated.storage_free_bytes = parse_df_free_bytes(&rows[DF_LINE_INDEX..].join("\n"));
            }
            updated.enriched = true;
            updated.enrich_error = None;
        }

        let (still_present, check_root_now) = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.enriching.remove(id);
            let detect = g.detect_root_on_enrich;
            if let Some(slot) = g.devices.get_mut(id) {
                updated.has_root = slot.has_root;
                *slot = updated.clone();
                (true, detect && updated.has_root.is_none())
            } else {
                (false, false)
            }
        };

        if still_present {
            self.emit_devices();
            if check_root_now {
                self.check_root(&updated);
            }
        }
    }

    /* ---------------------------- 实时设备跟踪 ---------------------------- */

    pub fn stop_tracking(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.stopped = true;
            g.tracker_gen += 1;
            if let Some(mut child) = g.tracker_child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    pub fn start_tracking(self: &Arc<Self>) {
        // 先彻底停掉旧 tracker，杜绝重复启动导致的进程泄漏
        self.stop_tracking();
        let gen = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.stopped = false;
            g.tracker_gen += 1;
            g.tracker_gen
        };

        // 1) 实时 track-devices 监听线程
        let mgr_track = Arc::clone(self);
        std::thread::spawn(move || mgr_track.tracker_loop(gen));

        // 2) 5 秒兜底轮询线程
        let mgr_poll = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(5));
            let active = mgr_poll
                .inner
                .lock()
                .map(|g| !g.stopped && g.tracker_gen == gen)
                .unwrap_or(false);
            if !active {
                break;
            }
            let _ = mgr_poll.refresh_devices();
        });
    }

    fn tracker_loop(self: &Arc<Self>, gen: u64) {
        let mut with_proto = true;
        let mut retry = 0u32;

        loop {
            let (exe, port, active) = {
                let Ok(g) = self.inner.lock() else { break };
                (
                    g.status.adb_path.clone(),
                    g.status.server_port,
                    !g.stopped && g.tracker_gen == gen,
                )
            };
            if !active {
                break;
            }
            let Some(exe) = exe else { break };

            let mut cmd = Command::new(&exe);
            cmd.arg("-P").arg(port.to_string()).arg("track-devices");
            if with_proto {
                cmd.arg("--proto-text");
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            configure_hidden(&mut cmd);

            let Ok(mut child) = cmd.spawn() else { break };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill();
                break;
            };
            let stderr_pipe = child.stderr.take();

            if let Ok(mut g) = self.inner.lock() {
                if g.stopped || g.tracker_gen != gen {
                    let _ = child.kill();
                    break;
                }
                g.tracker_child = Some(child);
            }

            let started = Instant::now();
            let err_thread = std::thread::spawn(move || {
                let mut s = String::new();
                if let Some(mut p) = stderr_pipe {
                    let _ = p.read_to_string(&mut s);
                }
                s
            });

            let mut buf = Vec::<u8>::new();
            let mut chunk = [0u8; 4096];
            let mut proto_mode = with_proto;

            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        self.drain_tracker_buffer(&mut buf, &mut proto_mode);
                    }
                }
            }

            let stderr_text = err_thread.join().unwrap_or_default();
            if let Ok(mut g) = self.inner.lock() {
                if g.tracker_gen == gen {
                    if let Some(mut c) = g.tracker_child.take() {
                        let _ = c.wait();
                    }
                }
                if g.stopped || g.tracker_gen != gen {
                    break;
                }
            }

            let stderr_l = stderr_text.to_ascii_lowercase();
            if with_proto
                && started.elapsed() < Duration::from_millis(1500)
                && (stderr_l.contains("unknown")
                    || stderr_l.contains("unrecognized")
                    || stderr_l.contains("usage"))
            {
                self.log(
                    AdbLogLevel::Info,
                    "当前 adb 不支持 --proto-text，已回退兼容模式",
                    None,
                );
                with_proto = false;
                continue;
            }

            retry += 1;
            if retry > 5 {
                break;
            }
            std::thread::sleep(Duration::from_secs(retry as u64));
        }
    }

    fn drain_tracker_buffer(self: &Arc<Self>, buf: &mut Vec<u8>, proto_mode: &mut bool) {
        loop {
            if buf.len() < 4 {
                return;
            }
            let len_str = std::str::from_utf8(&buf[..4]).ok();
            let parsed_len = len_str
                .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|s| usize::from_str_radix(s, 16).ok());

            let Some(len) = parsed_len else {
                // 非长度前缀纯文本输出：等到完整换行后再解析，避免半行截断清空设备列表
                if let Some(nl) = buf.iter().rposition(|&b| b == b'\n') {
                    *proto_mode = false;
                    let text = String::from_utf8_lossy(&buf[..=nl]).into_owned();
                    buf.drain(..=nl);
                    self.handle_tracker_payload(&text, false);
                }
                return;
            };

            if buf.len() < 4 + len {
                return;
            }
            let payload = String::from_utf8_lossy(&buf[4..4 + len]).into_owned();
            buf.drain(..4 + len);
            self.handle_tracker_payload(&payload, *proto_mode);
        }
    }

    fn handle_tracker_payload(self: &Arc<Self>, payload: &str, proto_mode: bool) {
        let list = if proto_mode {
            parse_proto_text_devices(payload)
        } else {
            let plain = parse_plain_devices(payload);
            // 修复：纯文本模式不含 transport_id；若存在无序列号设备，立即调用 devices -l 拿精确 ID
            if plain.iter().any(|d| d.serial_missing) {
                if let Some(full) = self.list_devices() {
                    self.apply_snapshot(full);
                    return;
                }
            }
            plain
        };
        if list.is_empty() && payload.trim().is_empty() {
            self.apply_snapshot(Vec::new());
            return;
        }
        self.apply_snapshot(list);
    }
}

impl Drop for AdbManager {
    fn drop(&mut self) {
        self.stop_tracking();
    }
}
