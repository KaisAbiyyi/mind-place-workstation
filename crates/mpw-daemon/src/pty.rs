//! Interactive PTY session management (`MPW-WP09`, ConPTY on Windows / openpty on Unix).
//!
//! Sessions are owned by the daemon so UI windows and CLI clients may attach,
//! detach (close), and reattach without killing the running agent process.

use crate::runner::{extract_provider_session_id, CommandSpec};
use mpw_core::ports::{PortHealth, PortKind, Runner};
use mpw_core::{MpwError, Result};
use portable_pty::{native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const DEFAULT_COLS: u16 = 120;
pub const DEFAULT_ROWS: u16 = 32;
pub const MIN_COLS: u16 = 20;
pub const MAX_COLS: u16 = 400;
pub const MIN_ROWS: u16 = 5;
pub const MAX_ROWS: u16 = 200;
pub const RING_CAPACITY: usize = 512 * 1024;
pub const MAX_INPUT_BYTES: usize = 32 * 1024;
pub const MAX_WAIT_MS: u64 = 2_000;
const LOG_LIMIT: usize = 1024 * 1024;

/// Validated terminal dimensions for a PTY session.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PtySizeSpec {
    pub cols: u16,
    pub rows: u16,
}

impl Default for PtySizeSpec {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        }
    }
}

impl PtySizeSpec {
    pub fn validated(cols: Option<u16>, rows: Option<u16>) -> Result<Self> {
        let cols = cols.unwrap_or(DEFAULT_COLS);
        let rows = rows.unwrap_or(DEFAULT_ROWS);
        if !(MIN_COLS..=MAX_COLS).contains(&cols) {
            return Err(MpwError::InvalidInput(format!(
                "PTY cols must be between {MIN_COLS} and {MAX_COLS}"
            )));
        }
        if !(MIN_ROWS..=MAX_ROWS).contains(&rows) {
            return Err(MpwError::InvalidInput(format!(
                "PTY rows must be between {MIN_ROWS} and {MAX_ROWS}"
            )));
        }
        Ok(Self { cols, rows })
    }

    fn to_pty_size(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// A chunk of PTY output read from the daemon's scrollback buffer or log file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PtyChunk {
    pub dispatch: String,
    pub offset: u64,
    pub next_offset: u64,
    pub truncated: bool,
    pub alive: bool,
    pub exit_code: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    pub data: String,
    pub data_base64: String,
}

/// Port adapter reporting local PTY / ConPTY readiness (`ADR-001`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PtyRunnerAdapter;

impl Runner for PtyRunnerAdapter {
    fn adapter_name(&self) -> &'static str {
        "pty"
    }

    fn health(&self) -> Result<PortHealth> {
        let detail = if cfg!(windows) {
            "ConPTY interactive runner"
        } else {
            "POSIX PTY interactive runner"
        };
        Ok(PortHealth {
            port: PortKind::Runner,
            adapter: self.adapter_name().to_owned(),
            ready: true,
            detail: Some(detail.to_owned()),
        })
    }
}

struct PtyState {
    buffer: VecDeque<u8>,
    start_offset: u64,
    total_bytes: u64,
    alive: bool,
    exit_code: Option<u32>,
    cols: u16,
    rows: u16,
    provider_session_id: Option<String>,
}

/// Handle held by the daemon for a live interactive PTY session.
pub struct PtyHandle {
    dispatch: String,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    state: Mutex<PtyState>,
    notify: Condvar,
}

pub(crate) struct SpawnedPty {
    pub handle: Arc<PtyHandle>,
    pub child: Box<dyn Child + Send + Sync>,
    pub pid: Option<u32>,
    pub reader: JoinHandle<Option<String>>,
}

/// Starts a command in a PTY. Without a `log_path` its output stays in memory only and is not
/// scanned for a session id: a login terminal may show codes that must not be kept.
pub(crate) fn spawn(
    dispatch: String,
    spec: &CommandSpec,
    size: PtySizeSpec,
    log_path: Option<PathBuf>,
    initial_offset: u64,
) -> Result<SpawnedPty> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(size.to_pty_size())
        .map_err(|err| MpwError::Unavailable(format!("open PTY: {err}")))?;

    let mut command = CommandBuilder::new(&spec.program);
    command.cwd(&spec.cwd);
    for arg in &spec.args {
        command.arg(arg);
    }
    // The builder adds variables from the Windows registry that this process does not have.
    // Start from this process's own environment so `env_remove` covers everything.
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        let removed = spec.env_remove.iter().any(|name| {
            if cfg!(windows) {
                name.eq_ignore_ascii_case(&key)
            } else {
                *name == key
            }
        });
        if !removed {
            command.env(key, value);
        }
    }
    for (key, value) in &spec.env_set {
        command.env(key, value);
    }
    command.env("TERM", "xterm-256color");

    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|err| MpwError::Unavailable(format!("spawn PTY command: {err}")))?;
    // Drop the slave handle in the parent so EOF propagates when the child exits.
    drop(pair.slave);

    let pid = child.process_id();
    let killer = child.clone_killer();
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|err| MpwError::Unavailable(format!("clone PTY reader: {err}")))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|err| MpwError::Unavailable(format!("take PTY writer: {err}")))?;

    let handle = Arc::new(PtyHandle {
        dispatch,
        master: Mutex::new(Some(pair.master)),
        writer: Mutex::new(Some(writer)),
        killer: Mutex::new(killer),
        state: Mutex::new(PtyState {
            buffer: VecDeque::new(),
            start_offset: initial_offset,
            total_bytes: initial_offset,
            alive: true,
            exit_code: None,
            cols: size.cols,
            rows: size.rows,
            provider_session_id: None,
        }),
        notify: Condvar::new(),
    });

    let reader_handle = Arc::clone(&handle);
    let join = std::thread::spawn(move || {
        let recorded = log_path.is_some();
        let mut log = log_path.as_deref().and_then(open_log);
        let mut remaining_log = log
            .as_ref()
            .and_then(|file| file.metadata().ok())
            .map_or(LOG_LIMIT, |meta| {
                LOG_LIMIT.saturating_sub(meta.len() as usize)
            });
        let mut buf = [0u8; 4096];
        let mut line_tail = String::new();
        let mut dsr_tail = Vec::new();
        let mut found_session_id: Option<String> = None;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => {
                    let slice = &buf[..count];
                    // Windows ConPTY with INHERIT_CURSOR emits CSI 6 n and waits
                    // for a cursor-position report before flushing output.
                    if contains_dsr_query(&mut dsr_tail, slice) {
                        if let Ok(mut guard) = reader_handle.writer.lock() {
                            if let Some(writer) = guard.as_mut() {
                                let _ = writer.write_all(b"\x1b[1;1R");
                                let _ = writer.flush();
                            }
                        }
                    }
                    if let Some(file) = &mut log {
                        let keep = count.min(remaining_log);
                        if keep > 0 {
                            if file.write_all(&slice[..keep]).is_ok() {
                                let _ = file.flush();
                                remaining_log -= keep;
                            } else {
                                log = None;
                            }
                        }
                    }
                    if recorded && found_session_id.is_none() {
                        found_session_id = scan_session_id(&mut line_tail, slice);
                    }
                    if let Ok(mut state) = reader_handle.state.lock() {
                        if let Some(sid) = &found_session_id {
                            if state.provider_session_id.is_none() {
                                state.provider_session_id = Some(sid.clone());
                            }
                        }
                        state.buffer.extend(slice);
                        state.total_bytes = state.total_bytes.saturating_add(count as u64);
                        if state.buffer.len() > RING_CAPACITY {
                            let excess = state.buffer.len() - RING_CAPACITY;
                            state.buffer.drain(..excess);
                            state.start_offset = state.start_offset.saturating_add(excess as u64);
                        }
                        reader_handle.notify.notify_all();
                    }
                }
                Err(_) => break,
            }
        }
        if found_session_id.is_none() && !line_tail.is_empty() {
            found_session_id = extract_provider_session_id(&line_tail);
        }
        if let Ok(mut state) = reader_handle.state.lock() {
            if let Some(sid) = &found_session_id {
                if state.provider_session_id.is_none() {
                    state.provider_session_id = Some(sid.clone());
                }
            }
            reader_handle.notify.notify_all();
        }
        found_session_id
    });

    Ok(SpawnedPty {
        handle,
        child,
        pid,
        reader: join,
    })
}

impl PtyHandle {
    /// Closes the PTY master handle so OS pseudoconsole (ConPTY) flushes and signals EOF.
    pub fn close_master(&self) {
        if let Ok(mut writer) = self.writer.lock() {
            *writer = None;
        }
        if let Ok(mut master) = self.master.lock() {
            *master = None;
        }
    }

    pub fn mark_exited(&self, exit_code: Option<u32>) {
        self.close_master();
        if let Ok(mut state) = self.state.lock() {
            state.alive = false;
            state.exit_code = exit_code;
            self.notify.notify_all();
        }
    }

    pub fn total_bytes(&self) -> u64 {
        self.state.lock().map_or(0, |state| state.total_bytes)
    }

    pub fn is_alive(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.alive)
    }

    pub fn provider_session_id(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.provider_session_id.clone())
    }

    /// Reads PTY output from `offset`. Optionally waits up to `wait_ms` (clamped
    /// to `MAX_WAIT_MS`) for new bytes when currently caught up and still alive.
    pub fn read(&self, offset: u64, wait_ms: u64) -> Result<PtyChunk> {
        let wait = Duration::from_millis(wait_ms.min(MAX_WAIT_MS));
        let deadline = Instant::now() + wait;
        let mut state = self
            .state
            .lock()
            .map_err(|_| MpwError::Unavailable("PTY state lock poisoned".into()))?;
        while state.alive && state.total_bytes <= offset && !wait.is_zero() {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (guard, timeout) = self
                .notify
                .wait_timeout(state, remaining)
                .map_err(|_| MpwError::Unavailable("PTY condvar wait poisoned".into()))?;
            state = guard;
            if timeout.timed_out() {
                break;
            }
        }
        let truncated = offset < state.start_offset;
        let actual_start = offset.max(state.start_offset);
        let skip = actual_start.saturating_sub(state.start_offset) as usize;
        let bytes: Vec<u8> = if skip < state.buffer.len() {
            state.buffer.iter().skip(skip).copied().collect()
        } else {
            Vec::new()
        };
        Ok(PtyChunk {
            dispatch: self.dispatch.clone(),
            offset: actual_start,
            next_offset: state.total_bytes,
            truncated,
            alive: state.alive,
            exit_code: state.exit_code,
            cols: state.cols,
            rows: state.rows,
            data: String::from_utf8_lossy(&bytes).into_owned(),
            data_base64: base64_encode(&bytes),
        })
    }

    pub fn write_input(&self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Err(MpwError::InvalidInput("PTY input cannot be empty".into()));
        }
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(MpwError::InvalidInput(format!(
                "PTY input exceeds {MAX_INPUT_BYTES} bytes"
            )));
        }
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| MpwError::Unavailable("PTY writer lock poisoned".into()))?;
        let writer = guard
            .as_mut()
            .ok_or_else(|| MpwError::StaleDispatch("PTY session has already exited".into()))?;
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(|err| MpwError::Unavailable(format!("write PTY input: {err}")))
    }

    pub fn resize(&self, size: PtySizeSpec) -> Result<()> {
        {
            let guard = self
                .master
                .lock()
                .map_err(|_| MpwError::Unavailable("PTY master lock poisoned".into()))?;
            let master = guard
                .as_ref()
                .ok_or_else(|| MpwError::StaleDispatch("PTY session has already exited".into()))?;
            master
                .resize(size.to_pty_size())
                .map_err(|err| MpwError::Unavailable(format!("resize PTY: {err}")))?;
        }
        if let Ok(mut state) = self.state.lock() {
            state.cols = size.cols;
            state.rows = size.rows;
        }
        Ok(())
    }

    pub fn kill(&self) -> Result<()> {
        let mut killer = self
            .killer
            .lock()
            .map_err(|_| MpwError::Unavailable("PTY killer lock poisoned".into()))?;
        match killer.kill() {
            // portable-pty reports a successful TerminateProcess as an error on Windows, so
            // its answer says nothing there. The session shows when the program has ended.
            Err(err) if !cfg!(windows) => {
                Err(MpwError::Unavailable(format!("kill PTY child: {err}")))
            }
            _ => Ok(()),
        }
    }
}

/// Reads persisted PTY/stdout log bytes when a session is no longer live in memory.
pub(crate) fn read_persisted_log(
    path: &Path,
    dispatch: &str,
    offset: u64,
    size: PtySizeSpec,
) -> Result<PtyChunk> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PtyChunk {
                dispatch: dispatch.to_owned(),
                offset,
                next_offset: offset,
                truncated: false,
                alive: false,
                exit_code: None,
                cols: size.cols,
                rows: size.rows,
                data: String::new(),
                data_base64: String::new(),
            });
        }
        Err(err) => return Err(MpwError::Unavailable(format!("open PTY log: {err}"))),
    };
    let len = file
        .metadata()
        .map_err(|err| MpwError::Unavailable(err.to_string()))?
        .len();
    let clamped = offset.min(len);
    file.seek(SeekFrom::Start(clamped))
        .map_err(|err| MpwError::Unavailable(err.to_string()))?;
    let mut bytes = Vec::new();
    file.take(RING_CAPACITY as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| MpwError::Unavailable(err.to_string()))?;
    let next_offset = clamped.saturating_add(bytes.len() as u64);
    Ok(PtyChunk {
        dispatch: dispatch.to_owned(),
        offset: clamped,
        next_offset,
        truncated: false,
        alive: false,
        exit_code: None,
        cols: size.cols,
        rows: size.rows,
        data: String::from_utf8_lossy(&bytes).into_owned(),
        data_base64: base64_encode(&bytes),
    })
}

pub(crate) fn persisted_log_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

fn open_log(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).ok()
}

fn contains_dsr_query(tail: &mut Vec<u8>, chunk: &[u8]) -> bool {
    const DSR: &[u8] = b"\x1b[6n";
    let mut window = Vec::with_capacity(tail.len() + chunk.len());
    window.extend_from_slice(tail);
    window.extend_from_slice(chunk);
    let found = window.windows(DSR.len()).any(|w| w == DSR);
    tail.clear();
    let keep = window.len().min(DSR.len() - 1);
    tail.extend_from_slice(&window[window.len() - keep..]);
    found
}

fn scan_session_id(tail: &mut String, bytes: &[u8]) -> Option<String> {
    let chunk = String::from_utf8_lossy(bytes);
    tail.push_str(&chunk);
    if tail.len() > 16 * 1024 {
        let mut boundary = tail.len() - 8 * 1024;
        while boundary < tail.len() && !tail.is_char_boundary(boundary) {
            boundary += 1;
        }
        tail.drain(..boundary);
    }
    while let Some(pos) = tail.find('\n') {
        let line = tail[..pos].trim().to_owned();
        tail.drain(..=pos);
        if let Some(sid) = extract_provider_session_id(&line) {
            return Some(sid);
        }
    }
    None
}

/// Encodes raw bytes as standard RFC 4648 base64 without line breaks.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Decodes standard RFC 4648 base64 input.
pub fn base64_decode(input: &str) -> Result<Vec<u8>> {
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err(MpwError::InvalidInput("invalid base64 length".into()));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let pad = chunk.iter().rev().take_while(|&&b| b == b'=').count();
        if pad > 2 {
            return Err(MpwError::InvalidInput("invalid base64 padding".into()));
        }
        let mut vals = [0u32; 4];
        for (i, &byte) in chunk.iter().enumerate() {
            vals[i] = match byte {
                b'A'..=b'Z' => (byte - b'A') as u32,
                b'a'..=b'z' => (byte - b'a' + 26) as u32,
                b'0'..=b'9' => (byte - b'0' + 52) as u32,
                b'+' => 62,
                b'/' => 63,
                b'=' if i >= 4 - pad => 0,
                _ => return Err(MpwError::InvalidInput("invalid base64 character".into())),
            };
        }
        let triple = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push(((triple >> 16) & 0xff) as u8);
        if pad < 2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if pad == 0 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrips_binary_and_utf8() {
        for sample in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            b"hello\r\n\x1b[32mgreen\x1b[0m",
        ] {
            let encoded = base64_encode(sample);
            let decoded = base64_decode(&encoded).expect("valid base64");
            assert_eq!(decoded, sample);
        }
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab!d").is_err());
    }

    #[test]
    fn validates_pty_dimensions() {
        assert_eq!(
            PtySizeSpec::validated(None, None).unwrap(),
            PtySizeSpec::default()
        );
        assert!(PtySizeSpec::validated(Some(10), Some(32)).is_err());
        assert!(PtySizeSpec::validated(Some(120), Some(2)).is_err());
        assert!(PtySizeSpec::validated(Some(500), Some(32)).is_err());
    }

    #[test]
    fn pty_runner_adapter_reports_ready_health() {
        let adapter = PtyRunnerAdapter;
        assert_eq!(adapter.adapter_name(), "pty");
        let health = adapter.health().unwrap();
        assert_eq!(health.port, PortKind::Runner);
        assert!(health.ready);
    }
}
