//! A small read-only HTTP server for UI clients (`MPW-WP11`).
//!
//! The daemon's full listener, hooks and sessions arrive with `MPW-WP08`; this is the part
//! the UI needs to read the board. It is deliberately narrow:
//!
//! * **Loopback only.** The bind address must be loopback (`ADR-001`), and the `Host`
//!   header must name a loopback host on this port, so a page on another site cannot reach
//!   it through a DNS name it controls.
//! * **Read only.** `GET` and nothing else.
//! * **Same origin by default.** A request that carries an `Origin` other than the
//!   server's own is refused, unless that origin was allowed explicitly. No wildcard.
//! * **Bounded.** Request heads, files, concurrent connections and time are all limited.
//! * **Static files** come from one folder (`--ui`), by known extensions only, with no
//!   path tricks and no symbolic links.
//!
//! Routes: `/health`, `/v1/home`, `/v1/projects/<id>` and
//! `/v1/projects/<id>/lanes/<lane>?offset=&limit=`.

use crate::board::Board;
use crate::{validate_loopback_bind, DaemonConfig, DaemonService};
use mpw_core::{MpwError, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_BIND: &str = "127.0.0.1:7474";
const MAX_HEAD_BYTES: usize = 8 * 1024;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PAGE: usize = 100;

/// What to serve and where.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub bind_addr: String,
    /// The project root (it holds `.mindplace/log`).
    pub project: PathBuf,
    /// A folder of built UI files, served at `/`.
    pub ui_dir: Option<PathBuf>,
    /// Origins besides the server's own that may call the API, matched exactly.
    pub allow_origins: Vec<String>,
}

/// A bound listener, ready to run.
pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

struct Shared {
    board: Board,
    ui_dir: Option<PathBuf>,
    allow_origins: Vec<String>,
    port: u16,
    bind_addr: String,
    project: PathBuf,
}

impl Server {
    /// Binds the address. The project and the UI folder are checked here, not per request.
    pub fn bind(config: ServerConfig) -> Result<Self> {
        validate_loopback_bind(&config.bind_addr)?;
        let board = Board::open(&config.project)?;
        let ui_dir =
            match config.ui_dir {
                Some(dir) => Some(dir.canonicalize().map_err(|err| {
                    MpwError::InvalidInput(format!("--ui {}: {err}", dir.display()))
                })?),
                None => None,
            };
        let listener = TcpListener::bind(config.bind_addr.trim().replace("localhost", "127.0.0.1"))
            .map_err(|err| MpwError::Unavailable(format!("bind {}: {err}", config.bind_addr)))?;
        let port = listener
            .local_addr()
            .map_err(|err| MpwError::Unavailable(err.to_string()))?
            .port();
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                board,
                ui_dir,
                allow_origins: config.allow_origins,
                port,
                bind_addr: config.bind_addr,
                project: config.project,
            }),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.listener
            .local_addr()
            .expect("a bound listener has an address")
    }

    /// Serves until the process ends.
    pub fn run(self) -> ! {
        let active = Arc::new(AtomicUsize::new(0));
        for stream in self.listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                active.fetch_sub(1, Ordering::SeqCst);
                let _ = respond(&mut stream, 503, "text/plain", b"busy", &[]);
                continue;
            }
            let shared = Arc::clone(&self.shared);
            let active = Arc::clone(&active);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                let _ = handle(&shared, &mut stream);
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        unreachable!("a listener never stops yielding connections")
    }
}

struct Request {
    path: String,
    query: Vec<(String, String)>,
    host: Option<String>,
    origin: Option<String>,
}

enum Parsed {
    Ok(Request),
    Bad(u16, &'static str),
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Parsed> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        if head.len() > MAX_HEAD_BYTES {
            return Ok(Parsed::Bad(431, "request head too large"));
        }
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Ok(Parsed::Bad(400, "incomplete request"));
        }
        head.extend_from_slice(&buffer[..read]);
    }
    if head.len() > MAX_HEAD_BYTES {
        return Ok(Parsed::Bad(431, "request head too large"));
    }
    let Ok(text) = std::str::from_utf8(&head) else {
        return Ok(Parsed::Bad(400, "request is not UTF-8"));
    };
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return Ok(Parsed::Bad(400, "malformed request line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Ok(Parsed::Bad(400, "unsupported HTTP version"));
    }
    if method != "GET" {
        return Ok(Parsed::Bad(405, "only GET is allowed"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if !path.starts_with('/') || path.contains(['%', '\\']) || path.bytes().any(|b| b < 0x21) {
        return Ok(Parsed::Bad(400, "unsupported path"));
    }
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key.to_owned(), value.to_owned())
        })
        .collect();
    let mut request = Request {
        path: path.to_owned(),
        query,
        host: None,
        origin: None,
    };
    for line in lines.take_while(|line| !line.is_empty()) {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim().to_owned();
            match name.trim().to_ascii_lowercase().as_str() {
                "host" => request.host = Some(value),
                "origin" => request.origin = Some(value),
                _ => {}
            }
        }
    }
    Ok(Parsed::Ok(request))
}

/// `127.0.0.1`, `localhost` or `[::1]`, with this server's port or none.
fn host_ok(host: &str, port: u16) -> bool {
    let (name, given) = match host.rsplit_once(':') {
        Some((name, given)) if !given.ends_with(']') => (name, Some(given)),
        _ => (host, None),
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
        && given.is_none_or(|given| given.parse() == Ok(port))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn handle(shared: &Shared, stream: &mut TcpStream) -> std::io::Result<()> {
    let request = match read_request(stream)? {
        Parsed::Ok(request) => request,
        Parsed::Bad(status, message) => {
            return json_error(stream, status, "MPW_INVALID_INPUT", message, &[])
        }
    };
    let Some(host) = request
        .host
        .as_deref()
        .filter(|host| host_ok(host, shared.port))
    else {
        return json_error(
            stream,
            403,
            "MPW_CONTRACT_VIOLATION",
            "unexpected Host header",
            &[],
        );
    };
    let mut extra: Vec<(&str, String)> = Vec::new();
    if let Some(origin) = &request.origin {
        if *origin == format!("http://{host}") {
            // Same origin.
        } else if shared.allow_origins.iter().any(|allowed| allowed == origin) {
            extra.push(("Access-Control-Allow-Origin", origin.clone()));
            extra.push(("Vary", "Origin".to_owned()));
        } else {
            return json_error(
                stream,
                403,
                "MPW_CONTRACT_VIOLATION",
                "cross-origin requests are not allowed",
                &[],
            );
        }
    }
    let extra: Vec<(&str, &str)> = extra.iter().map(|(k, v)| (*k, v.as_str())).collect();

    if request.path == "/health" || request.path.starts_with("/v1/") {
        return match api(shared, &request) {
            Ok(value) => {
                let body = serde_json::to_vec(&value).unwrap_or_default();
                respond(stream, 200, "application/json", &body, &extra)
            }
            Err((status, code, message)) => json_error(stream, status, code, &message, &extra),
        };
    }
    match shared.ui_dir.as_deref() {
        Some(dir) => serve_file(stream, dir, &request.path, &extra),
        None => json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &extra),
    }
}

type ApiError = (u16, &'static str, String);

fn api_error(err: &MpwError) -> ApiError {
    let status = match err {
        MpwError::InvalidInput(message) if message.starts_with("no project") => 404,
        MpwError::InvalidInput(_) => 400,
        _ => 500,
    };
    (status, err.code(), err.to_string())
}

fn number(request: &Request, name: &str, default: usize) -> std::result::Result<usize, ApiError> {
    match request.query.iter().find(|(key, _)| key == name) {
        None => Ok(default),
        Some((_, value)) => value.parse().map_err(|_| {
            (
                400,
                "MPW_INVALID_INPUT",
                format!("{name} must be a whole number"),
            )
        }),
    }
}

fn slug(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn api(shared: &Shared, request: &Request) -> std::result::Result<Value, ApiError> {
    let not_found = || (404, "MPW_INVALID_INPUT", "not found".to_owned());
    let parts: Vec<&str> = request.path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["health"] => {
            let service = DaemonService::new(DaemonConfig {
                bind_addr: shared.bind_addr.clone(),
                state_dir: shared.project.join(".mindplace/runtime"),
            })
            .map_err(|err| api_error(&err))?;
            let mut health = serde_json::to_value(service.health()).unwrap_or_default();
            health["status"] = json!("read-only");
            Ok(health)
        }
        ["v1", "home"] => shared.board.home(now_ms()).map_err(|err| api_error(&err)),
        ["v1", "projects", id] if slug(id) => shared
            .board
            .project(id, now_ms())
            .map_err(|err| api_error(&err)),
        ["v1", "projects", id, "lanes", lane] if slug(id) => {
            let offset = number(request, "offset", 0)?;
            let limit = number(request, "limit", 5)?.clamp(1, MAX_PAGE);
            let lane = lane.replace('-', "_");
            shared
                .board
                .lane(id, &lane, offset, limit, now_ms())
                .map_err(|err| api_error(&err))
        }
        _ => Err(not_found()),
    }
}

fn content_type(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()? {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => return None,
    })
}

fn serve_file(
    stream: &mut TcpStream,
    dir: &Path,
    path: &str,
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let relative = if path == "/" {
        "index.html"
    } else {
        &path[1..]
    };
    let missing =
        |stream: &mut TcpStream| json_error(stream, 404, "MPW_INVALID_INPUT", "not found", extra);
    let parts: Vec<&str> = relative.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || part.starts_with('.') || part.contains(':'))
        || Path::new(relative)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return missing(stream);
    }
    let mut file = dir.to_path_buf();
    for part in &parts {
        file.push(part);
        match std::fs::symlink_metadata(&file) {
            Ok(metadata) if metadata.file_type().is_symlink() => return missing(stream),
            Ok(_) => {}
            Err(_) => return missing(stream),
        }
    }
    let Some(kind) = content_type(&file) else {
        return missing(stream);
    };
    let Ok(metadata) = std::fs::metadata(&file) else {
        return missing(stream);
    };
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return missing(stream);
    }
    match std::fs::read(&file) {
        Ok(body) => respond(stream, 200, kind, &body, extra),
        Err(_) => missing(stream),
    }
}

fn json_error(
    stream: &mut TcpStream,
    status: u16,
    code: &str,
    message: &str,
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let body = json!({ "error": { "code": code, "message": message } }).to_string();
    respond(stream, status, "application/json", body.as_bytes(), extra)
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    kind: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nConnection: close\r\n",
        body.len()
    );
    if kind.starts_with("text/html") {
        head.push_str(
            "Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; \
             img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'\r\n",
        );
    }
    if status == 405 {
        head.push_str("Allow: GET\r\n");
    }
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

/// `mpw-daemon serve --project <dir> [--bind <addr>] [--ui <dir>] [--allow-origin <origin>]`
pub fn serve_command<I, S>(args: I) -> Result<std::convert::Infallible>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut config = ServerConfig {
        bind_addr: DEFAULT_BIND.to_owned(),
        project: PathBuf::new(),
        ui_dir: None,
        allow_origins: Vec::new(),
    };
    let mut args = args.into_iter();
    let mut project = None;
    while let Some(flag) = args.next() {
        let value = || MpwError::InvalidInput(format!("{} needs a value", flag.as_ref()));
        match flag.as_ref() {
            "--project" => project = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref())),
            "--bind" => config.bind_addr = args.next().ok_or_else(value)?.as_ref().to_owned(),
            "--ui" => config.ui_dir = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref())),
            "--allow-origin" => config
                .allow_origins
                .push(args.next().ok_or_else(value)?.as_ref().to_owned()),
            other => {
                return Err(MpwError::InvalidInput(format!(
                    "unknown option '{other}'; usage: mpw-daemon serve --project <dir> \
                     [--bind <addr>] [--ui <dir>] [--allow-origin <origin>]"
                )))
            }
        }
    }
    config.project =
        project.ok_or_else(|| MpwError::InvalidInput("--project <dir> is required".into()))?;
    let server = Server::bind(config)?;
    println!(
        "mpw-daemon read-only API on http://{} (project {})",
        server.local_addr(),
        server.shared.project.display()
    );
    let _ = std::io::stdout().flush();
    server.run()
}
