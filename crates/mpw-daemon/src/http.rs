//! The loopback API for UI clients, dispatch and hooks.
//!
//! * **Loopback only.** The bind address must be loopback (`ADR-001`), and the `Host`
//!   header must name a loopback host on this port, so a page on another site cannot reach
//!   it through a DNS name it controls.
//! * **Explicit mutations.** Dispatch uses a local owner token; hook delivery uses its
//!   dispatch credential. Only the operator API accepts same-origin browser actions.
//! * **Same origin by default.** A request that carries an `Origin` other than the
//!   server's own is refused, unless that origin was allowed explicitly. No wildcard.
//! * **Bounded.** Request heads, files, concurrent connections and time are all limited.
//! * **Static files** come from one folder (`--ui`), by known extensions only, with no
//!   path tricks and no symbolic links.
//!
//! Routes: `/health`, `/v1/home`, `/v1/projects/<id>`,
//! `/v1/projects/<id>/lanes/<lane>?offset=&limit=`,
//! `/v1/projects/<id>/tasks/<kind>/<name>` and `/v1/projects/<id>/rules/budget`.

use crate::board::Board;
use crate::eval_api::{self, EvalService};
use crate::runtime::{
    decode, DispatchRequest, HookRequest, PtyCloseRequest, PtyInputRequest, PtyResizeRequest,
    ResumeRequest, Runtime,
};
use crate::{validate_loopback_bind, DaemonConfig, DaemonService};
use mpw_core::{MpwError, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_BIND: &str = "127.0.0.1:7474";
const MAX_HEAD_BYTES: usize = 8 * 1024;
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024;
/// One evaluation contract (64 KiB) once it is wrapped in JSON.
const MAX_CONTRACT_BODY_BYTES: usize = 256 * 1024;
/// Every contract of an experiment at once.
const MAX_IMPORT_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

struct RequestIo {
    stream: TcpStream,
    deadline: Instant,
}

impl RequestIo {
    fn remaining(&self) -> std::io::Result<Duration> {
        let time = self.deadline.saturating_duration_since(Instant::now());
        if time.is_zero() {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "request deadline elapsed",
            ))
        } else {
            Ok(time)
        }
    }
}

impl Read for RequestIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}

impl Write for RequestIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trickled_bytes_do_not_extend_the_connection_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        sender.write_all(b"G").unwrap();
        let writer = std::thread::spawn(move || {
            for byte in b"ET /health HTTP/1.1\r\n\r\n" {
                std::thread::sleep(Duration::from_millis(35));
                if sender.write_all(&[*byte]).is_err() {
                    break;
                }
            }
        });
        let mut stream = RequestIo {
            stream,
            deadline: Instant::now() + Duration::from_millis(200),
        };
        let mut request = [0; b"GET /health HTTP/1.1\r\n\r\n".len()];
        let error = stream.read_exact(&mut request).unwrap_err();
        assert_eq!(request[0], b'G');
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ));
        drop(stream);
        writer.join().unwrap();
    }
}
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
    /// Folder holding the evaluation experiments (`/v1/operator/eval/*`). Defaults to
    /// `<project>/.mindplace/eval`. Only used when the owner runtime is enabled.
    pub eval_root: Option<PathBuf>,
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
    runtime: Option<Arc<Runtime>>,
    eval: Option<Arc<EvalService>>,
}

impl Server {
    /// Binds the address. The project and the UI folder are checked here, not per request.
    pub fn bind(config: ServerConfig) -> Result<Self> {
        Self::bind_with_runtime(config, None)
    }

    /// Binds the managed runtime and publishes the actual loopback socket to disk.
    pub fn bind_runtime(config: ServerConfig, cli: PathBuf) -> Result<Self> {
        Self::bind_with_runtime(config, Some(cli))
    }

    fn bind_with_runtime(config: ServerConfig, cli: Option<PathBuf>) -> Result<Self> {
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
        let address = listener
            .local_addr()
            .map_err(|err| MpwError::Unavailable(err.to_string()))?;
        let eval = match &cli {
            Some(cli) => {
                let root = config
                    .eval_root
                    .clone()
                    .unwrap_or_else(|| config.project.join(".mindplace").join("eval"));
                let root = std::path::absolute(root)
                    .map_err(|err| MpwError::InvalidInput(format!("eval root: {err}")))?;
                let project = std::path::absolute(&config.project)
                    .map_err(|err| MpwError::InvalidInput(format!("project: {err}")))?;
                Some(Arc::new(EvalService::new(
                    root,
                    project,
                    cli.to_string_lossy().into_owned(),
                )))
            }
            None => None,
        };
        let runtime = cli
            .map(|cli| Runtime::open(&config.project, cli, address, None))
            .transpose()?;
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                board,
                ui_dir,
                allow_origins: config.allow_origins,
                port: address.port(),
                bind_addr: if runtime.is_some() {
                    address.to_string()
                } else {
                    config.bind_addr
                },
                project: config.project,
                runtime,
                eval,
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
            let Ok(stream) = stream else { continue };
            let mut stream = RequestIo {
                stream,
                deadline: Instant::now() + IO_TIMEOUT,
            };
            if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                active.fetch_sub(1, Ordering::SeqCst);
                let _ = respond(&mut stream, 503, "text/plain", b"busy", &[]);
                continue;
            }
            let shared = Arc::clone(&self.shared);
            let active = Arc::clone(&active);
            std::thread::spawn(move || {
                let _ = handle(&shared, &mut stream);
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        unreachable!("a listener never stops yielding connections")
    }
}

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    host: Option<String>,
    origin: Option<String>,
    auth: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}

enum Parsed {
    Ok(Request),
    Bad(u16, &'static str),
}

fn read_request(stream: &mut RequestIo) -> std::io::Result<Parsed> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    let delimiter = loop {
        if let Some(index) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
        if head.len() > MAX_HEAD_BYTES {
            return Ok(Parsed::Bad(431, "request head too large"));
        }
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Ok(Parsed::Bad(400, "incomplete request"));
        }
        head.extend_from_slice(&buffer[..read]);
    };
    if delimiter > MAX_HEAD_BYTES {
        return Ok(Parsed::Bad(431, "request head too large"));
    }
    let received = head.split_off(delimiter);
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
    if !matches!(method, "GET" | "POST") {
        return Ok(Parsed::Bad(405, "method not allowed"));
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
        method: method.to_owned(),
        path: path.to_owned(),
        query,
        host: None,
        origin: None,
        auth: None,
        content_type: None,
        body: Vec::new(),
    };
    let mut length = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Ok(Parsed::Bad(400, "malformed header"));
        };
        let value = value.trim();
        let header = match name.to_ascii_lowercase().as_str() {
            "host" => &mut request.host,
            "origin" => &mut request.origin,
            "authorization" => &mut request.auth,
            "content-type" => &mut request.content_type,
            "transfer-encoding" => return Ok(Parsed::Bad(400, "transfer encoding is unsupported")),
            "content-length" => {
                if length.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Ok(Parsed::Bad(400, "invalid content length"));
                }
                length = value.parse::<usize>().ok();
                if length.is_none_or(|bytes| bytes > body_limit(&request.path)) {
                    return Ok(Parsed::Bad(413, "request body too large"));
                }
                continue;
            }
            _ => continue,
        };
        if header.replace(value.to_owned()).is_some() {
            return Ok(Parsed::Bad(400, "duplicate request header"));
        }
    }
    let length = length.unwrap_or(0);
    if received.len() > length || (request.method == "GET" && length != 0) {
        return Ok(Parsed::Bad(400, "unexpected request body"));
    }
    request.body = received;
    let offset = request.body.len();
    request.body.resize(length, 0);
    if stream.read_exact(&mut request.body[offset..]).is_err() {
        return Ok(Parsed::Bad(400, "incomplete request body"));
    }
    Ok(Parsed::Ok(request))
}

/// The largest body a path takes.
fn body_limit(path: &str) -> usize {
    match path {
        "/v1/operator/eval/contracts/save" => MAX_CONTRACT_BODY_BYTES,
        "/v1/operator/eval/contracts/import" => MAX_IMPORT_BODY_BYTES,
        _ => MAX_BODY_BYTES,
    }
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

fn handle(shared: &Shared, stream: &mut RequestIo) -> std::io::Result<()> {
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
    if request.path.starts_with("/v1/operator/") {
        return operator(shared, &request, stream, host);
    }
    if request.method == "POST" {
        return match shared.runtime.as_ref() {
            Some(runtime) => mutate(runtime, &request, stream),
            None => json_error(stream, 405, "MPW_INVALID_INPUT", "only GET is allowed", &[]),
        };
    }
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

fn operator(
    shared: &Shared,
    request: &Request,
    stream: &mut RequestIo,
    host: &str,
) -> std::io::Result<()> {
    let Some(runtime) = &shared.runtime else {
        return json_error(
            stream,
            404,
            "MPW_INVALID_INPUT",
            "operator API not available",
            &[],
        );
    };
    if request
        .origin
        .as_ref()
        .is_some_and(|origin| *origin != format!("http://{host}"))
        || !request
            .auth
            .as_deref()
            .and_then(|auth| auth.strip_prefix("Bearer "))
            .is_some_and(|token| runtime.authorize_owner(token))
    {
        return json_error(
            stream,
            403,
            "MPW_CONTRACT_VIOLATION",
            "operator credential and same origin required",
            &[],
        );
    }
    let path = request.path.trim_start_matches("/v1/operator/");
    if let Some(route) = path.strip_prefix("eval/") {
        let Some(service) = &shared.eval else {
            return json_error(
                stream,
                404,
                "MPW_INVALID_INPUT",
                "eval API not available",
                &[],
            );
        };
        let body = if request.method == "POST" {
            if request.content_type.as_deref() != Some("application/json") {
                return json_error(
                    stream,
                    400,
                    "MPW_INVALID_INPUT",
                    "eval POST needs application/json",
                    &[],
                );
            }
            request.body.as_slice()
        } else {
            &[]
        };
        let outcome = eval_api::route(service, &request.method, route, &request.query, body);
        // Reading a repository can take longer than the connection deadline, and the work is
        // already done: the answer gets a deadline of its own.
        stream.deadline = Instant::now() + IO_TIMEOUT;
        return match outcome {
            Ok(value) => respond(
                stream,
                200,
                "application/json",
                value.to_string().as_bytes(),
                &[],
            ),
            Err((status, code, message)) => json_error(stream, status, code, &message, &[]),
        };
    }
    let result = match request.method.as_str() {
        "GET" => match path.split('/').collect::<Vec<_>>().as_slice() {
            ["task", project, kind, name] if slug(project) && slug(kind) && slug(name) => {
                runtime.operator_task(&format!("{project}/{kind}/{name}"))
            }
            ["pace"] => runtime.operator_pace(),
            ["chat"] => Ok(crate::chat::capabilities()),
            ["chat", id] => runtime.chat.result(id),
            ["templates", project] if slug(project) => runtime.operator_templates(project),
            ["terminal", dispatch] => number_u64(request, "offset", 0)
                .map_err(|(_, _, message)| MpwError::InvalidInput(message))
                .and_then(|offset| runtime.pty_read(dispatch, offset, 0)),
            _ => return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]),
        },
        "POST" if request.content_type.as_deref() == Some("application/json") => match path {
            "dispatch" => {
                decode::<DispatchRequest>(&request.body).and_then(|body| runtime.dispatch(body))
            }
            "input" => {
                decode::<PtyInputRequest>(&request.body).and_then(|body| runtime.pty_input(body))
            }
            "resume" => {
                decode::<ResumeRequest>(&request.body).and_then(|body| runtime.resume(body))
            }
            "done" => decode(&request.body).and_then(|body| runtime.operator_done(body)),
            "complete" => decode(&request.body).and_then(|body| runtime.operator_complete(body)),
            "rework" => decode(&request.body).and_then(|body| runtime.operator_rework(body)),
            "templates" => decode(&request.body).and_then(|body| runtime.save_template(body)),
            "chat" => decode(&request.body).and_then(|body| runtime.start_chat(body)),
            _ => return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]),
        },
        _ => {
            return json_error(
                stream,
                400,
                "MPW_INVALID_INPUT",
                "expected GET or JSON POST",
                &[],
            )
        }
    };
    mutation_response(stream, result)
}

fn mutate(
    runtime: &Arc<Runtime>,
    request: &Request,
    stream: &mut RequestIo,
) -> std::io::Result<()> {
    if request.origin.is_some() {
        return json_error(
            stream,
            403,
            "MPW_CONTRACT_VIOLATION",
            "browser origins cannot mutate daemon state",
            &[],
        );
    }
    let Some(token) = request
        .auth
        .as_deref()
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return json_error(
            stream,
            403,
            "MPW_CONTRACT_VIOLATION",
            "missing daemon credential",
            &[],
        );
    };
    if request.content_type.as_deref() != Some("application/json") {
        return json_error(
            stream,
            400,
            "MPW_INVALID_INPUT",
            "expected application/json",
            &[],
        );
    }
    let result = match request.path.as_str() {
        "/v1/dispatch" if runtime.authorize_owner(token) => {
            decode::<DispatchRequest>(&request.body).and_then(|body| runtime.dispatch(body))
        }
        "/v1/resume" if runtime.authorize_owner(token) => {
            decode::<ResumeRequest>(&request.body).and_then(|body| runtime.resume(body))
        }
        "/v1/pty/input" if runtime.authorize_owner(token) => {
            decode::<PtyInputRequest>(&request.body).and_then(|body| runtime.pty_input(body))
        }
        "/v1/pty/resize" if runtime.authorize_owner(token) => {
            decode::<PtyResizeRequest>(&request.body).and_then(|body| runtime.pty_resize(body))
        }
        "/v1/pty/close" if runtime.authorize_owner(token) => {
            decode::<PtyCloseRequest>(&request.body).and_then(|body| runtime.pty_close(body))
        }
        "/v1/dispatch" | "/v1/resume" | "/v1/pty/input" | "/v1/pty/resize" | "/v1/pty/close" => {
            Err(MpwError::ContractViolation(
                "invalid daemon owner credential".into(),
            ))
        }
        "/v1/hooks" => {
            decode::<HookRequest>(&request.body).and_then(|body| runtime.hook(token, body))
        }
        _ => return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]),
    };
    mutation_response(stream, result)
}

fn mutation_response(stream: &mut RequestIo, result: Result<Value>) -> std::io::Result<()> {
    match result {
        Ok(value) => respond(
            stream,
            200,
            "application/json",
            value.to_string().as_bytes(),
            &[],
        ),
        Err(err) => {
            let status = match &err {
                MpwError::AcceptancePending(_)
                | MpwError::NotClaimable(_)
                | MpwError::StaleDispatch(_)
                | MpwError::IllegalTransition(_) => 409,
                MpwError::ContractViolation(_) => 403,
                MpwError::InvalidInput(_) => 400,
                _ => 503,
            };
            json_error(stream, status, err.code(), &err.to_string(), &[])
        }
    }
}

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

fn number_u64(request: &Request, name: &str, default: u64) -> std::result::Result<u64, ApiError> {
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
                state_dir: shared.project.join(if shared.runtime.is_some() {
                    crate::runtime::STATE_DIR
                } else {
                    ".mindplace/runtime"
                }),
            })
            .map_err(|err| api_error(&err))?;
            let mut health = serde_json::to_value(service.health()).unwrap_or_default();
            health["status"] = json!(if shared.runtime.is_some() {
                "running"
            } else {
                "read-only"
            });
            Ok(health)
        }
        ["v1", "sessions"] => shared
            .runtime
            .as_ref()
            .ok_or_else(not_found)?
            .sessions()
            .map_err(|err| api_error(&err)),
        ["v1", "pty", dispatch] => {
            let offset = number_u64(request, "offset", 0)?;
            let wait_ms = number_u64(request, "wait_ms", 0)?;
            shared
                .runtime
                .as_ref()
                .ok_or_else(not_found)?
                .pty_read(dispatch, offset, wait_ms)
                .map_err(|err| api_error(&err))
        }
        ["v1", "home"] => shared.board.home(now_ms()).map_err(|err| api_error(&err)),
        ["v1", "projects", id] if slug(id) => shared
            .board
            .project(id, now_ms())
            .map_err(|err| api_error(&err)),
        ["v1", "projects", id, "tasks", kind, name] if slug(id) && slug(kind) && slug(name) => {
            shared
                .board
                .task(id, &format!("{id}/{kind}/{name}"), now_ms())
                .map_err(|err| api_error(&err))
        }
        ["v1", "projects", id, "rules", "budget"] if slug(id) => {
            shared.board.rules_budget(id).map_err(|err| api_error(&err))
        }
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
    stream: &mut RequestIo,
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
        |stream: &mut RequestIo| json_error(stream, 404, "MPW_INVALID_INPUT", "not found", extra);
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
    stream: &mut RequestIo,
    status: u16,
    code: &str,
    message: &str,
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let body = json!({ "error": { "code": code, "message": message } }).to_string();
    respond(stream, status, "application/json", body.as_bytes(), extra)
}

fn respond(
    stream: &mut RequestIo,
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
        409 => "Conflict",
        413 => "Content Too Large",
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

/// `mpw-daemon serve --project <dir> [--bind <addr>] [--ui <dir>] [--eval-root <dir>]
/// [--allow-origin <origin>]`. Without `--eval-root`, `MPW_EVAL_ROOT` names it.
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
        eval_root: None,
    };
    let mut args = args.into_iter();
    let mut project = None;
    while let Some(flag) = args.next() {
        let value = || MpwError::InvalidInput(format!("{} needs a value", flag.as_ref()));
        match flag.as_ref() {
            "--project" => project = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref())),
            "--bind" => config.bind_addr = args.next().ok_or_else(value)?.as_ref().to_owned(),
            "--ui" => config.ui_dir = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref())),
            "--eval-root" => {
                config.eval_root = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref()))
            }
            "--allow-origin" => config
                .allow_origins
                .push(args.next().ok_or_else(value)?.as_ref().to_owned()),
            other => {
                return Err(MpwError::InvalidInput(format!(
                    "unknown option '{other}'; usage: mpw-daemon serve --project <dir> \
                     [--bind <addr>] [--ui <dir>] [--eval-root <dir>] [--allow-origin <origin>]"
                )))
            }
        }
    }
    config.project =
        project.ok_or_else(|| MpwError::InvalidInput("--project <dir> is required".into()))?;
    if config.eval_root.is_none() {
        config.eval_root = std::env::var_os("MPW_EVAL_ROOT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
    }
    let binary = std::env::current_exe().map_err(crate::runtime::unavailable)?;
    let sibling = binary.with_file_name(format!("mpw{}", std::env::consts::EXE_SUFFIX));
    let cli = if sibling.is_file() {
        sibling
    } else {
        crate::runner::executable("mpw", None).unwrap_or(sibling)
    };
    let server = Server::bind_runtime(config, cli)?;
    println!(
        "mpw-daemon API on http://{} (project {})",
        server.local_addr(),
        server.shared.project.display()
    );
    let _ = std::io::stdout().flush();
    server.run()
}
