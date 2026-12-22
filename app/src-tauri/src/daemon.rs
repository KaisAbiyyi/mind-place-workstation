//! Finds, starts, attaches to and stops the `mpw-daemon` this app talks to.
//!
//! * The daemon only ever binds loopback (`127.0.0.1:0` here; the OS picks the port).
//! * A daemon this app starts is stopped when the app ends, and it dies with the app even if
//!   the app is killed (a Windows job object). A daemon that was already running is only
//!   attached to and is never stopped.
//! * One daemon serves every project of one data folder (`MPW_HOME`, `MPW-WP25`).
//! * The owner credential is read from the data folder's own file, held in memory in a [`Secret`]
//!   and never printed, logged, put in a URL or handed to a command line.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TOKEN_FILE: &str = "daemon/owner-token";
const DISCOVERY_FILE: &str = "daemon/endpoint.json";
const LOCK_FILE: &str = "daemon/daemon.lock";
const STATE_DIR: &str = "daemon";
const LISTEN_PREFIX: &str = "mpw-daemon API on http://";
const START_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const STDERR_LINES: usize = 8;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A credential held in memory. It has no `Display`, and its `Debug` shows nothing.
pub struct Secret(String);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The only way to read it; call it where the value is handed to its one consumer.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// What the daemon is started with.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The data folder; the daemon creates it.
    pub home: PathBuf,
    /// The one project of a WP24 setup, for the daemon to put on its list.
    pub import: Option<PathBuf>,
    pub eval_root: Option<PathBuf>,
    pub daemon: PathBuf,
    pub ui: PathBuf,
}

/// A daemon this app is using.
#[derive(Debug)]
pub struct Running {
    origin: String,
    token: Secret,
    child: Option<Child>,
    #[cfg(windows)]
    job: Option<win32job::Job>,
}

impl Running {
    /// `http://127.0.0.1:<port>`: where the UI is served and the only origin allowed to ask for
    /// the credential.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn token(&self) -> &Secret {
        &self.token
    }

    /// True when this app started the daemon (and so stops it).
    pub fn owned(&self) -> bool {
        self.child.is_some()
    }

    /// Ends a daemon this app started, with everything it started. A daemon that was only
    /// attached to is left alone. Safe to call again.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        #[cfg(windows)]
        drop(self.job.take());
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Attaches to the data folder's running daemon, or starts one.
pub fn start(settings: &Settings) -> Result<Running, String> {
    if let Some(running) = attach(&settings.home)? {
        return Ok(running);
    }
    spawn(settings)
}

/// Attaches only to a live daemon of this very data folder. The recorded endpoint alone proves
/// nothing: it outlives the daemon, and its port may since belong to another program or to
/// another folder's daemon. So the daemon's lock must be held, and the daemon that answers must
/// say it is running with this data folder, before the app trusts it with anything.
fn attach(home: &Path) -> Result<Option<Running>, String> {
    if !daemon_lock_held(home) {
        // No daemon is alive for this folder; whatever endpoint is on disk is a leftover.
        return Ok(None);
    }
    let Some(address) = discovery_address(home) else {
        return Ok(None);
    };
    let Some(health) = health_of(address) else {
        return Ok(None);
    };
    if !health.belongs_to(home) {
        return Err(format!(
            "{address} is recorded as the daemon of {} but is not that daemon; \
             stop what is using it or remove daemon/endpoint.json in that folder",
            home.display()
        ));
    }
    if !serves_ui(address) {
        return Err(format!(
            "an mpw-daemon is already running for {} without a UI; stop it and open the app again",
            home.display()
        ));
    }
    Ok(Some(Running {
        origin: origin_of(address),
        token: read_token(home)?,
        child: None,
        #[cfg(windows)]
        job: None,
    }))
}

fn spawn(settings: &Settings) -> Result<Running, String> {
    let mut command = Command::new(&settings.daemon);
    command
        .arg("serve")
        .arg("--home")
        .arg(&settings.home)
        .args(["--bind", "127.0.0.1:0"])
        .arg("--ui")
        .arg(&settings.ui);
    if let Some(project) = &settings.import {
        command.arg("--project").arg(project);
    }
    if let Some(root) = &settings.eval_root {
        command.arg("--eval-root").arg(root);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot start {}: {err}", settings.daemon.display()))?;

    #[cfg(windows)]
    let job = match kill_on_close_job(&child) {
        Ok(job) => Some(job),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
    };

    let (sender, receiver) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        // Keeps draining after the first line so the daemon never blocks on a full pipe.
        std::thread::spawn(move || {
            let mut announced = false;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if !announced {
                    if let Some(address) = parse_listen_line(&line) {
                        announced = true;
                        let _ = sender.send(address);
                    }
                }
            }
        });
    }
    let errors = Arc::new(Mutex::new(VecDeque::<String>::new()));
    if let Some(stderr) = child.stderr.take() {
        let errors = Arc::clone(&errors);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Ok(mut lines) = errors.lock() {
                    if lines.len() == STDERR_LINES {
                        lines.pop_front();
                    }
                    lines.push_back(redact(&line));
                }
            }
        });
    }

    let mut running = Running {
        origin: String::new(),
        token: Secret::new(String::new()),
        child: Some(child),
        #[cfg(windows)]
        job,
    };
    let deadline = Instant::now() + START_TIMEOUT;
    let address = loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(address) => break address,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(failure("mpw-daemon exited before it was ready", &errors));
            }
        }
        let exited = running
            .child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten());
        if let Some(status) = exited {
            return Err(failure(&format!("mpw-daemon exited ({status})"), &errors));
        }
        if Instant::now() >= deadline {
            return Err(failure("mpw-daemon did not become ready in time", &errors));
        }
    };
    // From here an early return drops `running`, which stops the child.
    if !wait_for_daemon(address, &settings.home, Duration::from_secs(5)) {
        return Err(failure("mpw-daemon did not answer /health", &errors));
    }
    running.token = read_token(&settings.home)?;
    running.origin = origin_of(address);
    Ok(running)
}

fn failure(message: &str, errors: &Mutex<VecDeque<String>>) -> String {
    // The daemon may need a moment to finish writing its last line.
    std::thread::sleep(Duration::from_millis(150));
    let lines: Vec<String> = errors
        .lock()
        .map(|lines| lines.iter().cloned().collect())
        .unwrap_or_default();
    if lines.is_empty() {
        message.to_owned()
    } else {
        format!("{message}: {}", lines.join(" | "))
    }
}

#[cfg(windows)]
fn kill_on_close_job(child: &Child) -> Result<win32job::Job, String> {
    use std::os::windows::io::AsRawHandle;
    let describe = |err: win32job::JobError| format!("cannot create the daemon job object: {err}");
    let job = win32job::Job::create().map_err(describe)?;
    let mut limits = job.query_extended_limit_info().map_err(describe)?;
    limits.limit_kill_on_job_close();
    job.set_extended_limit_info(&limits).map_err(describe)?;
    job.assign_process(child.as_raw_handle() as isize)
        .map_err(describe)?;
    Ok(job)
}

/// `mpw-daemon API on http://127.0.0.1:51234 (project ...)` gives the loopback socket.
pub fn parse_listen_line(line: &str) -> Option<SocketAddr> {
    let rest = line.trim().strip_prefix(LISTEN_PREFIX)?;
    let address: SocketAddr = rest.split_whitespace().next()?.parse().ok()?;
    (address.ip().is_loopback() && address.port() != 0).then_some(address)
}

pub fn origin_of(address: SocketAddr) -> String {
    format!("http://{address}")
}

/// True when `url` is on `origin` exactly: same scheme, host and port, with nothing that makes
/// the host something else (`:1234.evil`, `:1234@evil`).
pub fn same_origin(url: &str, origin: &str) -> bool {
    match url.strip_prefix(origin) {
        Some("") => true,
        Some(rest) => rest.starts_with(['/', '?', '#']),
        None => false,
    }
}

/// Reads the owner credential the daemon wrote for this data folder.
pub fn read_token(home: &Path) -> Result<Secret, String> {
    let path = home.join(TOKEN_FILE);
    let file = fs::File::open(&path).map_err(|err| {
        format!(
            "cannot read the daemon credential ({}): {err}",
            path.display()
        )
    })?;
    let mut bytes = Vec::new();
    file.take(65)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot read the daemon credential: {err}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "the daemon credential is not text")?;
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("the daemon credential file is not a valid token".into());
    }
    Ok(Secret::new(text))
}

fn discovery_address(home: &Path) -> Option<SocketAddr> {
    let file = fs::File::open(home.join(DISCOVERY_FILE)).ok()?;
    let mut bytes = Vec::new();
    file.take(1024).read_to_end(&mut bytes).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let address: SocketAddr = value.get("address")?.as_str()?.parse().ok()?;
    (address.ip().is_loopback() && address.port() != 0).then_some(address)
}

/// One plain `GET` to a loopback daemon: the status and the start of the reply.
fn http_get(address: SocketAddr, path: &str) -> std::io::Result<(u16, String)> {
    if !address.ip().is_loopback() {
        return Err(std::io::Error::other("not a loopback address"));
    }
    let mut stream = TcpStream::connect_timeout(&address, PROBE_TIMEOUT)?;
    stream.set_read_timeout(Some(PROBE_TIMEOUT))?;
    stream.set_write_timeout(Some(PROBE_TIMEOUT))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    )?;
    let mut bytes = Vec::new();
    // A timeout after the head arrived is fine; the head is all that is read.
    let _ = stream.take(8 * 1024).read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let status = text
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| std::io::Error::other("not an HTTP reply"))?;
    Ok((status, text))
}

/// What `GET /health` says about the daemon behind an address.
#[derive(Debug)]
struct Health {
    status: String,
    state_dir: PathBuf,
}

impl Health {
    /// True for a running daemon whose state folder is in this data folder.
    fn belongs_to(&self, home: &Path) -> bool {
        self.status == "running" && same_path(&self.state_dir, &home.join(STATE_DIR))
    }
}

fn health_of(address: SocketAddr) -> Option<Health> {
    let (status, reply) = http_get(address, "/health").ok()?;
    if status != 200 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(split_reply(&reply).1).ok()?;
    Some(Health {
        status: value.get("status")?.as_str()?.to_owned(),
        state_dir: PathBuf::from(value.get("state_dir")?.as_str()?),
    })
}

/// The head and the body of an HTTP reply.
fn split_reply(reply: &str) -> (&str, &str) {
    reply.split_once("\r\n\r\n").unwrap_or((reply, ""))
}

fn same_path(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// True while a live daemon holds this data folder's daemon lock (the daemon takes it for its whole
/// life, and the system drops it if the daemon dies). The lock is only tried, never kept.
fn daemon_lock_held(home: &Path) -> bool {
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(home.join(LOCK_FILE))
    else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(fs::TryLockError::WouldBlock) => true,
        Err(fs::TryLockError::Error(_)) => false,
    }
}

/// Plain liveness: something answers `/health` with 200.
#[cfg(test)]
fn is_healthy(address: SocketAddr) -> bool {
    http_get(address, "/health").is_ok_and(|(status, _)| status == 200)
}

/// True when the daemon behind `address` is running for `home`.
fn is_daemon_of(address: SocketAddr, home: &Path) -> bool {
    health_of(address).is_some_and(|health| health.belongs_to(home))
}

fn wait_for_daemon(address: SocketAddr, home: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if is_daemon_of(address, home) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// True when `GET /` is an HTML page: the type is read from the reply's headers only.
fn serves_ui(address: SocketAddr) -> bool {
    http_get(address, "/").is_ok_and(|(status, reply)| {
        status == 200
            && split_reply(&reply).0.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.trim().eq_ignore_ascii_case("content-type")
                        && value
                            .trim_start()
                            .to_ascii_lowercase()
                            .starts_with("text/html")
                })
            })
    })
}

/// Replaces anything shaped like a credential (64 hex characters) in text that may be shown.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= 64 {
            out.push_str("[redacted]");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_hexdigit() {
            run.push(ch);
        } else {
            flush(&mut run, &mut out);
            out.push(ch);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Where the daemon program is: an explicit path, next to this app, or in the workspace build.
pub fn locate_daemon(explicit: Option<OsString>, exe: &Path, manifest: &Path) -> Option<PathBuf> {
    let name = format!("mpw-daemon{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = explicit.filter(|path| !path.is_empty()).map(PathBuf::from) {
        return path.is_file().then_some(path);
    }
    let beside = exe.parent()?.join(&name);
    if beside.is_file() {
        return Some(beside);
    }
    newest(workspace_roots(exe, manifest).into_iter().flat_map(|root| {
        ["release", "debug"]
            .map(|profile| root.join("target").join(profile).join(&name))
            .into_iter()
    }))
}

/// Where the built UI (`ui/dist`) is: an explicit folder, next to this app, or in the workspace.
pub fn locate_ui(explicit: Option<OsString>, exe: &Path, manifest: &Path) -> Option<PathBuf> {
    let has_index = |dir: &PathBuf| dir.join("index.html").is_file();
    if let Some(dir) = explicit.filter(|dir| !dir.is_empty()).map(PathBuf::from) {
        return has_index(&dir).then_some(dir);
    }
    let beside = exe.parent()?.join("ui");
    if has_index(&beside) {
        return Some(beside);
    }
    workspace_roots(exe, manifest)
        .into_iter()
        .map(|root| root.join("ui").join("dist"))
        .find(has_index)
}

/// Folders that may be the workspace root: this app's ancestors, then the source checkout it
/// was built from.
fn workspace_roots(exe: &Path, manifest: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = exe
        .ancestors()
        .skip(1)
        .take(8)
        .map(Path::to_path_buf)
        .collect();
    if let Some(root) = manifest.ancestors().nth(2) {
        roots.push(root.to_path_buf());
    }
    roots
}

fn newest(candidates: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates
        .filter_map(|path| {
            let modified = fs::metadata(&path).ok()?.modified().ok()?;
            Some((modified, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

/// A loopback socket address, for tests.
#[cfg(test)]
fn loopback(port: u16) -> SocketAddr {
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_line_gives_only_a_loopback_socket() {
        let line = "mpw-daemon API on http://127.0.0.1:51234 (home D:\\work\\project)";
        assert_eq!(parse_listen_line(line), Some(loopback(51234)));
        assert_eq!(
            parse_listen_line(&format!("  {line}\r\n")),
            Some(loopback(51234))
        );
        assert_eq!(
            parse_listen_line("mpw-daemon API on http://0.0.0.0:51234 (x)"),
            None
        );
        assert_eq!(
            parse_listen_line("mpw-daemon API on http://192.168.1.4:80 (x)"),
            None
        );
        assert_eq!(
            parse_listen_line("mpw-daemon API on http://127.0.0.1:0 (x)"),
            None
        );
        assert_eq!(
            parse_listen_line("error [MPW_UNAVAILABLE]: bind failed"),
            None
        );
        assert!(parse_listen_line("mpw-daemon API on http://[::1]:7000 (x)").is_some());
    }

    #[test]
    fn origin_match_is_exact() {
        let origin = "http://127.0.0.1:5000";
        assert!(same_origin("http://127.0.0.1:5000", origin));
        assert!(same_origin("http://127.0.0.1:5000/", origin));
        assert!(same_origin("http://127.0.0.1:5000/v1/home?x=1#y", origin));
        assert!(!same_origin("http://127.0.0.1:50001/", origin));
        assert!(!same_origin("http://127.0.0.1:5000.evil.test/", origin));
        assert!(!same_origin("http://127.0.0.1:5000@evil.test/", origin));
        assert!(!same_origin("https://127.0.0.1:5000/", origin));
        assert!(!same_origin("http://localhost:5000/", origin));
        assert!(!same_origin("http://tauri.localhost/", origin));
    }

    #[test]
    fn secret_never_prints() {
        let secret = Secret::new("a".repeat(64));
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        let running = Running {
            origin: "http://127.0.0.1:1".into(),
            token: secret,
            child: None,
            #[cfg(windows)]
            job: None,
        };
        assert!(!format!("{running:?}").contains(&"a".repeat(8)));
    }

    #[test]
    fn credential_shaped_text_is_redacted() {
        let token = "0123456789abcdef".repeat(4);
        assert_eq!(redact(&format!("token={token}!")), "token=[redacted]!");
        assert_eq!(redact("deadbeef is short"), "deadbeef is short");
        assert_eq!(redact(&format!("{token}{token}")), "[redacted]");
    }

    #[test]
    fn token_file_must_be_a_64_hex_credential() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(read_token(dir.path()).is_err());
        fs::create_dir(dir.path().join(STATE_DIR)).expect("mkdir");
        let path = dir.path().join(TOKEN_FILE);
        fs::write(&path, "short").expect("write");
        assert!(read_token(dir.path()).is_err());
        fs::write(&path, "g".repeat(64)).expect("write");
        assert!(read_token(dir.path()).is_err());
        fs::write(&path, format!("{}x", "a".repeat(64))).expect("write");
        assert!(read_token(dir.path()).is_err());
        fs::write(&path, "ab".repeat(32)).expect("write");
        assert_eq!(
            read_token(dir.path()).expect("token").expose(),
            "ab".repeat(32)
        );
    }

    #[test]
    fn discovery_must_name_a_loopback_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(discovery_address(dir.path()), None);
        let file = dir.path().join(DISCOVERY_FILE);
        fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        fs::write(&file, r#"{"address":"127.0.0.1:4242"}"#).expect("write");
        assert_eq!(discovery_address(dir.path()), Some(loopback(4242)));
        fs::write(&file, r#"{"address":"10.0.0.2:4242"}"#).expect("write");
        assert_eq!(discovery_address(dir.path()), None);
        fs::write(&file, r#"{"address":"127.0.0.1:0"}"#).expect("write");
        assert_eq!(discovery_address(dir.path()), None);
        fs::write(&file, "nonsense").expect("write");
        assert_eq!(discovery_address(dir.path()), None);
    }

    #[test]
    fn probes_refuse_non_loopback_and_dead_ports() {
        let outside = SocketAddr::from(([10, 0, 0, 2], 80));
        assert!(http_get(outside, "/health").is_err());
        // Port 1 on loopback has nothing listening.
        assert!(!is_healthy(loopback(1)));
    }

    #[test]
    fn probe_reads_status_and_content_type() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            for reply in [
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nok",
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            ] {
                let (mut stream, _) = listener.accept().expect("accept");
                // Read the whole request first; closing with unread data would reset the socket.
                let mut request = Vec::new();
                let mut chunk = [0u8; 256];
                while !request.ends_with(b"\r\n\r\n") {
                    match std::io::Read::read(&mut stream, &mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => request.extend_from_slice(&chunk[..count]),
                    }
                }
                stream.write_all(reply.as_bytes()).expect("reply");
            }
        });
        assert!(is_healthy(address));
        assert!(serves_ui(address));
        assert!(!is_healthy(address));
        server.join().expect("server");
    }

    #[test]
    fn locates_daemon_and_ui_without_guessing() {
        let root = tempfile::tempdir().expect("tempdir");
        let name = format!("mpw-daemon{}", std::env::consts::EXE_SUFFIX);
        let exe = root
            .path()
            .join("app")
            .join("src-tauri")
            .join("target")
            .join("debug")
            .join("mpw-app.exe");
        let manifest = root.path().join("app").join("src-tauri");
        fs::create_dir_all(exe.parent().expect("parent")).expect("mkdir");
        assert_eq!(locate_daemon(None, &exe, &manifest), None);
        assert_eq!(locate_ui(None, &exe, &manifest), None);

        let debug = root.path().join("target").join("debug");
        fs::create_dir_all(&debug).expect("mkdir");
        fs::write(debug.join(&name), b"x").expect("write");
        assert_eq!(
            locate_daemon(None, &exe, &manifest),
            Some(debug.join(&name))
        );

        let dist = root.path().join("ui").join("dist");
        fs::create_dir_all(&dist).expect("mkdir");
        assert_eq!(locate_ui(None, &exe, &manifest), None, "no index.html yet");
        fs::write(dist.join("index.html"), b"<html>").expect("write");
        assert_eq!(locate_ui(None, &exe, &manifest), Some(dist.clone()));

        // An explicit choice is used as given or refused; it never falls back silently.
        assert_eq!(
            locate_daemon(Some(OsString::from("missing.exe")), &exe, &manifest),
            None
        );
        assert_eq!(
            locate_ui(Some(OsString::from("missing")), &exe, &manifest),
            None
        );
        assert_eq!(
            locate_ui(Some(dist.clone().into_os_string()), &exe, &manifest),
            Some(dist)
        );
        // A program beside the app wins over the workspace build.
        let beside = exe.parent().expect("parent").join(&name);
        fs::write(&beside, b"x").expect("write");
        assert_eq!(locate_daemon(None, &exe, &manifest), Some(beside));
    }

    /// Serves one canned reply per connection, in order, then ends.
    fn serve_replies(replies: Vec<String>) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut request = Vec::new();
                let mut chunk = [0u8; 256];
                while !request.ends_with(b"\r\n\r\n") {
                    match std::io::Read::read(&mut stream, &mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => request.extend_from_slice(&chunk[..count]),
                    }
                }
                stream.write_all(reply.as_bytes()).expect("reply");
            }
        });
        (address, server)
    }

    fn json_reply(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn html_reply() -> String {
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 6\r\n\r\n<html>"
            .to_owned()
    }

    fn health_json(status: &str, state_dir: &Path) -> String {
        serde_json::json!({ "status": status, "state_dir": state_dir }).to_string()
    }

    /// A data folder whose recorded endpoint is `address`, with a credential file.
    fn recorded_home(address: SocketAddr) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(home.path().join(STATE_DIR)).expect("state dir");
        fs::write(
            home.path().join(DISCOVERY_FILE),
            serde_json::json!({ "address": address.to_string() }).to_string(),
        )
        .expect("endpoint");
        fs::write(home.path().join(LOCK_FILE), b"").expect("lock file");
        fs::write(home.path().join(TOKEN_FILE), "ab".repeat(32)).expect("token");
        home
    }

    fn hold_lock(home: &Path) -> fs::File {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(home.join(LOCK_FILE))
            .expect("lock file");
        file.lock().expect("lock");
        file
    }

    #[test]
    fn a_leftover_endpoint_is_not_trusted_when_no_daemon_holds_the_lock() {
        // The port now belongs to something that answers like a daemon would.
        let (address, server) = serve_replies(vec![]);
        let home = recorded_home(address);
        assert!(!daemon_lock_held(home.path()));
        assert!(attach(home.path()).expect("no error").is_none());
        server.join().expect("server");
        // No lock file at all is the same.
        fs::remove_file(home.path().join(LOCK_FILE)).expect("remove");
        assert!(attach(home.path()).expect("no error").is_none());
    }

    #[test]
    fn attach_needs_the_running_daemon_of_this_folder() {
        // A daemon of another home (or a read-only server) behind the recorded port.
        for (status, other_home) in [("running", true), ("read-only", false)] {
            let elsewhere = tempfile::tempdir().expect("tempdir");
            let home = recorded_home(SocketAddr::from(([127, 0, 0, 1], 9)));
            let state = if other_home {
                elsewhere.path().join(STATE_DIR)
            } else {
                home.path().join(STATE_DIR)
            };
            fs::create_dir_all(&state).expect("state");
            let (address, server) =
                serve_replies(vec![json_reply(&health_json(status, &state)), html_reply()]);
            fs::write(
                home.path().join(DISCOVERY_FILE),
                serde_json::json!({ "address": address.to_string() }).to_string(),
            )
            .expect("endpoint");
            let _lock = hold_lock(home.path());
            let error = attach(home.path()).expect_err("must refuse");
            assert!(error.contains("is not that daemon"), "{status}: {error}");
            drop(server);
        }
    }

    #[test]
    fn attach_takes_the_live_daemon_of_this_folder() {
        let home = recorded_home(SocketAddr::from(([127, 0, 0, 1], 9)));
        let state = home.path().join(STATE_DIR);
        let (address, server) = serve_replies(vec![
            json_reply(&health_json("running", &state)),
            html_reply(),
        ]);
        fs::write(
            home.path().join(DISCOVERY_FILE),
            serde_json::json!({ "address": address.to_string() }).to_string(),
        )
        .expect("endpoint");
        let _lock = hold_lock(home.path());
        assert!(daemon_lock_held(home.path()));
        let running = attach(home.path())
            .expect("attaches")
            .expect("a daemon is there");
        assert!(!running.owned());
        assert_eq!(running.origin(), origin_of(address));
        assert_eq!(running.token().expose(), "ab".repeat(32));
        server.join().expect("server");
    }

    #[test]
    fn a_reply_that_is_not_a_daemon_health_is_not_attached() {
        let (address, server) = serve_replies(vec![json_reply("hello, not json")]);
        let home = recorded_home(address);
        let _lock = hold_lock(home.path());
        assert!(attach(home.path()).expect("no error").is_none());
        server.join().expect("server");
    }

    #[test]
    fn the_ui_type_is_read_from_the_headers_only() {
        let (address, server) = serve_replies(vec![
            json_reply("text/html"),
            html_reply(),
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n".into(),
        ]);
        assert!(!serves_ui(address), "text/html in the body is not a page");
        assert!(serves_ui(address));
        assert!(!serves_ui(address), "a 404 is not the UI");
        server.join().expect("server");
    }

    /// Starts the real daemon built in this workspace (when it is built), checks the credential
    /// reaches the app and the daemon answers on loopback, then checks nothing is left behind.
    #[test]
    fn real_daemon_starts_serves_and_leaves_nothing_behind() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let exe = std::env::current_exe().expect("exe");
        let (Some(daemon), Some(ui)) = (
            locate_daemon(None, &exe, &manifest),
            locate_ui(None, &exe, &manifest),
        ) else {
            eprintln!("skipped: build mpw-daemon and ui/dist first");
            return;
        };
        let data = tempfile::tempdir().expect("tempdir");
        let project = tempfile::tempdir().expect("tempdir");
        fs::create_dir(project.path().join(".git")).expect("git dir");
        fs::create_dir_all(project.path().join(".mindplace/log")).expect("log dir");
        let settings = Settings {
            home: data.path().join("home"),
            import: Some(project.path().to_path_buf()),
            eval_root: None,
            daemon,
            ui,
        };
        let mut running = start(&settings).expect("daemon starts");
        assert!(running.owned());
        assert!(running.origin().starts_with("http://127.0.0.1:"));
        assert_eq!(running.token().expose().len(), 64);
        let address: SocketAddr = running
            .origin()
            .trim_start_matches("http://")
            .parse()
            .expect("address");
        assert!(is_healthy(address));
        assert!(serves_ui(address));
        // The project of an older setup is on the list, and its path is not told to anyone.
        let (status, listed) = http_get(address, "/v1/workspace/projects").expect("projects");
        assert_eq!(status, 200);
        // Its log is empty, so it still has to be initialized.
        assert!(listed.contains(r#""state":"registered""#), "{listed}");
        assert!(settings.home.join("projects.json").is_file());

        // A second start for the same data folder attaches and does not own the daemon.
        let mut second = start(&settings).expect("attaches");
        assert!(!second.owned());
        assert_eq!(second.origin(), running.origin());
        second.stop();
        assert!(
            is_healthy(address),
            "stopping an attachment must not stop the daemon"
        );

        running.stop();
        let deadline = Instant::now() + Duration::from_secs(5);
        while is_healthy(address) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!is_healthy(address), "the daemon must be gone after stop");
        running.stop();
    }
}
