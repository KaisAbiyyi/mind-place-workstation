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
//! A workspace (`serve --home`) adds `/v1/workspace/projects`, `/v1/projects/<id>/connections`
//! and the owner routes in `workspace.rs`.

use crate::board::Board;
use crate::eval_api::{self, EvalService};
use crate::runtime::{
    decode, DispatchRequest, HookRequest, PtyCloseRequest, PtyInputRequest, PtyResizeRequest,
    ResumeRequest, Runtime,
};
use crate::workspace::{Open, Workspace};
use crate::{validate_loopback_bind, DaemonConfig, DaemonService};
use mpw_core::{MpwError, Result};
use serde::Deserialize;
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
    /// `MPW_HOME`: serve every project of its registry instead of one folder. `project` is
    /// then only an older setup's project to take over, and may be empty.
    pub home: Option<PathBuf>,
}

/// A bound listener, ready to run.
pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

/// A single project folder, or a workspace with a registry of them.
enum Served {
    Project {
        board: Board,
        project: PathBuf,
        runtime: Option<Arc<Runtime>>,
    },
    Workspace(Arc<Workspace>),
}

impl Served {
    fn authorize_owner(&self, token: &str) -> bool {
        match self {
            Self::Project { runtime, .. } => runtime
                .as_ref()
                .is_some_and(|runtime| runtime.authorize_owner(token)),
            Self::Workspace(workspace) => workspace.authorize_owner(token),
        }
    }

    fn has_operator(&self) -> bool {
        !matches!(self, Self::Project { runtime: None, .. })
    }

    /// The runtime of a project, found in a workspace by `find`.
    fn runtime(&self, find: impl FnOnce(&Workspace) -> Result<Arc<Open>>) -> Result<Arc<Runtime>> {
        match self {
            Self::Project { runtime, .. } => runtime
                .clone()
                .ok_or_else(|| MpwError::Unavailable("the daemon is read-only".into())),
            Self::Workspace(workspace) => Ok(Arc::clone(&find(workspace)?.runtime)),
        }
    }

    /// Runs a read on the board of one project, with the id its store knows.
    fn board<T>(&self, id: &str, read: impl FnOnce(&Board, &str) -> Result<T>) -> Result<T> {
        match self {
            Self::Project { board, .. } => read(board, id),
            Self::Workspace(workspace) => {
                let open = workspace.project(id)?;
                read(&open.board, &workspace.topic(&open, id)?)
            }
        }
    }
}

struct Shared {
    served: Served,
    ui_dir: Option<PathBuf>,
    allow_origins: Vec<String>,
    port: u16,
    bind_addr: String,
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
        if config.home.is_some() && cli.is_none() {
            return Err(MpwError::InvalidInput(
                "a workspace needs the owner runtime".into(),
            ));
        }
        let board = match &config.home {
            Some(_) => None,
            None => Some(Board::open(&config.project)?),
        };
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
                    .unwrap_or_else(|| match &config.home {
                        Some(home) => home.join("eval"),
                        None => config.project.join(".mindplace").join("eval"),
                    });
                let root = std::path::absolute(root)
                    .map_err(|err| MpwError::InvalidInput(format!("eval root: {err}")))?;
                // Checkouts must not lie inside this folder.
                let project = std::path::absolute(config.home.as_ref().unwrap_or(&config.project))
                    .map_err(|err| MpwError::InvalidInput(format!("project: {err}")))?;
                Some(Arc::new(EvalService::new(
                    root,
                    project,
                    cli.to_string_lossy().into_owned(),
                )))
            }
            None => None,
        };
        let served = match (board, cli) {
            (Some(board), cli) => Served::Project {
                board,
                runtime: cli
                    .map(|cli| Runtime::open(&config.project, cli, address, None))
                    .transpose()?,
                project: config.project,
            },
            (None, cli) => Served::Workspace(Workspace::open(
                config.home.as_deref().expect("checked above"),
                cli.expect("checked above"),
                address,
                Some(config.project.as_path()).filter(|path| !path.as_os_str().is_empty()),
            )?),
        };
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                ui_dir,
                allow_origins: config.allow_origins,
                port: address.port(),
                bind_addr: if served.has_operator() {
                    address.to_string()
                } else {
                    config.bind_addr
                },
                served,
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
        "/v1/operator/workspace/projects/init/apply"
        | "/v1/operator/workspace/projects/init/survey" => MAX_IMPORT_BODY_BYTES,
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
        return match shared.served.has_operator() {
            true => mutate(&shared.served, &request, stream),
            false => json_error(stream, 405, "MPW_INVALID_INPUT", "only GET is allowed", &[]),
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
    let served = &shared.served;
    if !served.has_operator() {
        return json_error(
            stream,
            404,
            "MPW_INVALID_INPUT",
            "operator API not available",
            &[],
        );
    }
    if request
        .origin
        .as_ref()
        .is_some_and(|origin| *origin != format!("http://{host}"))
        || !request
            .auth
            .as_deref()
            .and_then(|auth| auth.strip_prefix("Bearer "))
            .is_some_and(|token| served.authorize_owner(token))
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
    let parts: Vec<&str> = path.split('/').collect();
    let json_body = request.content_type.as_deref() == Some("application/json");
    if let Served::Workspace(workspace) = served {
        let answer = match request.method.as_str() {
            "GET" => workspace.get(&parts),
            "POST" if json_body => workspace.post(&parts, &request.body),
            _ => None,
        };
        if let Some(result) = answer {
            return mutation_response(stream, result);
        }
    }
    let result = match request.method.as_str() {
        "GET" => match parts.as_slice() {
            ["task", project, kind, name] if slug(project) && slug(kind) && slug(name) => served
                .runtime(|workspace| workspace.project(project))
                .and_then(|runtime| runtime.operator_task(&format!("{project}/{kind}/{name}"))),
            ["pace"] => match served {
                Served::Workspace(workspace) => workspace.pace(),
                Served::Project { .. } => served
                    .runtime(|_| unreachable!("a single project"))
                    .and_then(|runtime| runtime.operator_pace()),
            },
            ["chat"] => Ok(crate::chat::capabilities()),
            ["chat", id] => chat_result(served, id),
            ["templates", project] if slug(project) => served
                .runtime(|workspace| workspace.project(project))
                .and_then(|runtime| runtime.operator_templates(project)),
            ["terminal", dispatch] => number_u64(request, "offset", 0)
                .and_then(|offset| Ok((offset, number_u64(request, "wait_ms", 0)?)))
                .map_err(|(_, _, message)| MpwError::InvalidInput(message))
                .and_then(|(offset, wait_ms)| match served {
                    Served::Workspace(workspace) => workspace.terminal(dispatch, offset, wait_ms),
                    Served::Project { .. } => served
                        .runtime(|_| unreachable!("a single project"))?
                        .pty_read(dispatch, offset, wait_ms),
                }),
            _ => return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]),
        },
        "POST" if json_body => {
            // What the request is about says which project it goes to.
            let target = || decode::<Target>(&request.body);
            let by_task =
                || target().and_then(|body| served.runtime(|work| work.task_project(&body.task)));
            let by_dispatch = || {
                target().and_then(|body| served.runtime(|work| work.by_dispatch(&body.dispatch)))
            };
            let by_project =
                || target().and_then(|body| served.runtime(|work| work.project(&body.project)));
            match path {
                "dispatch" => match served {
                    Served::Workspace(workspace) => target()
                        .and_then(|body| workspace.task_project(&body.task))
                        .and_then(|open| workspace.dispatch(&open, decode(&request.body)?)),
                    Served::Project { .. } => by_task().and_then(|runtime| {
                        runtime.dispatch(decode::<DispatchRequest>(&request.body)?)
                    }),
                },
                "input" => decode::<PtyInputRequest>(&request.body).and_then(|body| match served {
                    Served::Workspace(workspace) => workspace.input(body),
                    Served::Project { .. } => by_dispatch()?.pty_input(body),
                }),
                "resize" => {
                    by_dispatch().and_then(|runtime| runtime.pty_resize(decode(&request.body)?))
                }
                "close" => {
                    by_dispatch().and_then(|runtime| runtime.pty_close(decode(&request.body)?))
                }
                "resume" => match served {
                    Served::Workspace(workspace) => target()
                        .and_then(|body| workspace.by_dispatch(&body.dispatch))
                        .and_then(|open| workspace.resume_task(&open, decode(&request.body)?)),
                    Served::Project { .. } => by_dispatch().and_then(|runtime| {
                        runtime.resume(decode::<ResumeRequest>(&request.body)?)
                    }),
                },
                "done" => {
                    by_task().and_then(|runtime| runtime.operator_done(decode(&request.body)?))
                }
                "complete" => {
                    by_task().and_then(|runtime| runtime.operator_complete(decode(&request.body)?))
                }
                "rework" => {
                    by_task().and_then(|runtime| runtime.operator_rework(decode(&request.body)?))
                }
                "templates" => {
                    by_project().and_then(|runtime| runtime.save_template(decode(&request.body)?))
                }
                "chat" => {
                    by_project().and_then(|runtime| runtime.start_chat(decode(&request.body)?))
                }
                _ => return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]),
            }
        }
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

/// The fields of a request that say which project it is about. The real type checks the rest.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Target {
    task: String,
    dispatch: String,
    project: String,
}

/// A chat answer by its id, wherever it was asked.
fn chat_result(served: &Served, id: &str) -> Result<Value> {
    match served {
        Served::Project { .. } => served
            .runtime(|_| unreachable!("a single project"))?
            .chat
            .result(id),
        Served::Workspace(workspace) => {
            let mut last = Err(MpwError::InvalidInput("unknown chat".into()));
            for open in workspace.opened()? {
                last = open.runtime.chat.result(id);
                if last.is_ok() {
                    break;
                }
            }
            last
        }
    }
}

fn mutate(served: &Served, request: &Request, stream: &mut RequestIo) -> std::io::Result<()> {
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
    if request.path == "/v1/hooks" {
        let result = decode::<HookRequest>(&request.body).and_then(|body| match served {
            Served::Project { .. } => served
                .runtime(|_| unreachable!("a single project"))?
                .hook(token, body),
            Served::Workspace(workspace) => workspace.hook(token, body),
        });
        return mutation_response(stream, result);
    }
    if !matches!(
        request.path.as_str(),
        "/v1/dispatch" | "/v1/resume" | "/v1/pty/input" | "/v1/pty/resize" | "/v1/pty/close"
    ) {
        return json_error(stream, 404, "MPW_INVALID_INPUT", "not found", &[]);
    }
    // The CLI holds the token of its own project, also when a workspace serves it.
    let runtime = match served {
        Served::Project { runtime, .. } => runtime
            .clone()
            .filter(|runtime| runtime.authorize_owner(token)),
        Served::Workspace(workspace) => workspace
            .by_token(token)
            .ok()
            .flatten()
            .map(|open| Arc::clone(&open.runtime)),
    };
    let body = &request.body;
    // In a workspace the accounts decide what a dispatch or a resume may run as.
    let workspace = match served {
        Served::Workspace(workspace) => workspace
            .by_token(token)
            .ok()
            .flatten()
            .map(|open| (workspace, open)),
        Served::Project { .. } => None,
    };
    let result = match (runtime, request.path.as_str()) {
        (None, _) => Err(MpwError::ContractViolation(
            "invalid daemon owner credential".into(),
        )),
        (Some(runtime), "/v1/dispatch") => {
            decode::<DispatchRequest>(body).and_then(|body| match &workspace {
                Some((workspace, open)) => workspace.dispatch(open, body),
                None => runtime.dispatch(body),
            })
        }
        (Some(runtime), "/v1/resume") => {
            decode::<ResumeRequest>(body).and_then(|body| match &workspace {
                Some((workspace, open)) => workspace.resume_task(open, body),
                None => runtime.resume(body),
            })
        }
        (Some(runtime), "/v1/pty/input") => {
            decode::<PtyInputRequest>(body).and_then(|body| runtime.pty_input(body))
        }
        (Some(runtime), "/v1/pty/resize") => {
            decode::<PtyResizeRequest>(body).and_then(|body| runtime.pty_resize(body))
        }
        (Some(runtime), _) => {
            decode::<PtyCloseRequest>(body).and_then(|body| runtime.pty_close(body))
        }
    };
    mutation_response(stream, result)
}

fn mutation_response(stream: &mut RequestIo, result: Result<Value>) -> std::io::Result<()> {
    // Starting a runner or running git can outlast the connection deadline, and the work is
    // already done: the answer gets a deadline of its own.
    stream.deadline = Instant::now() + IO_TIMEOUT;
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
                state_dir: match &shared.served {
                    Served::Workspace(workspace) => workspace.state_dir(),
                    Served::Project {
                        project, runtime, ..
                    } => project.join(if runtime.is_some() {
                        crate::runtime::STATE_DIR
                    } else {
                        ".mindplace/runtime"
                    }),
                },
            })
            .map_err(|err| api_error(&err))?;
            let mut health = serde_json::to_value(service.health()).unwrap_or_default();
            health["status"] = json!(if shared.served.has_operator() {
                "running"
            } else {
                "read-only"
            });
            Ok(health)
        }
        ["v1", "workspace", "projects"] => match &shared.served {
            Served::Workspace(workspace) => {
                workspace.projects(false).map_err(|err| api_error(&err))
            }
            Served::Project { .. } => Err(not_found()),
        },
        ["v1", "sessions"] => match &shared.served {
            Served::Workspace(workspace) => workspace.cli_sessions(),
            Served::Project { runtime, .. } => runtime.as_ref().ok_or_else(not_found)?.sessions(),
        }
        .map_err(|err| api_error(&err)),
        ["v1", "pty", dispatch] => {
            let offset = number_u64(request, "offset", 0)?;
            let wait_ms = number_u64(request, "wait_ms", 0)?;
            match &shared.served {
                Served::Workspace(workspace) => workspace.public_read(dispatch, offset, wait_ms),
                Served::Project { runtime, .. } => runtime
                    .as_ref()
                    .ok_or_else(not_found)?
                    .pty_read(dispatch, offset, wait_ms),
            }
            .map_err(|err| api_error(&err))
        }
        ["v1", "home"] => match &shared.served {
            Served::Workspace(workspace) => workspace.home_view(now_ms()),
            Served::Project { board, .. } => board.home(now_ms()),
        }
        .map_err(|err| api_error(&err)),
        ["v1", "projects", id] if slug(id) => shared
            .served
            .board(id, |board, id| board.project(id, now_ms()))
            .map_err(|err| api_error(&err)),
        ["v1", "projects", id, "connections"] if slug(id) => match &shared.served {
            Served::Workspace(workspace) => {
                workspace.connections(id).map_err(|err| api_error(&err))
            }
            Served::Project { .. } => Err(not_found()),
        },
        ["v1", "projects", id, "tasks", kind, name] if slug(id) && slug(kind) && slug(name) => {
            shared
                .served
                .board(id, |board, id| {
                    board.task(id, &format!("{id}/{kind}/{name}"), now_ms())
                })
                .map_err(|err| api_error(&err))
        }
        ["v1", "projects", id, "rules", "budget"] if slug(id) => shared
            .served
            .board(id, |board, id| board.rules_budget(id))
            .map_err(|err| api_error(&err)),
        ["v1", "projects", id, "lanes", lane] if slug(id) => {
            let offset = number(request, "offset", 0)?;
            let limit = number(request, "limit", 5)?.clamp(1, MAX_PAGE);
            let lane = lane.replace('-', "_");
            shared
                .served
                .board(id, |board, id| {
                    board.lane(id, &lane, offset, limit, now_ms())
                })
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

/// `mpw-daemon serve (--home <dir> | --project <dir>) [--bind <addr>] [--ui <dir>] [--eval-root <dir>]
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
        home: None,
    };
    let mut args = args.into_iter();
    let mut project = None;
    while let Some(flag) = args.next() {
        let value = || MpwError::InvalidInput(format!("{} needs a value", flag.as_ref()));
        match flag.as_ref() {
            "--home" => config.home = Some(PathBuf::from(args.next().ok_or_else(value)?.as_ref())),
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
                    "unknown option '{other}'; usage: mpw-daemon serve (--home <dir> | --project <dir>) \
                     [--bind <addr>] [--ui <dir>] [--eval-root <dir>] [--allow-origin <origin>]"
                )))
            }
        }
    }
    config.project = match project {
        Some(project) => project,
        None if config.home.is_some() => PathBuf::new(),
        None => {
            return Err(MpwError::InvalidInput(
                "--home <dir> or --project <dir> is required".into(),
            ))
        }
    };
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
    match &server.shared.served {
        Served::Project { project, .. } => println!(
            "mpw-daemon API on http://{} (project {})",
            server.local_addr(),
            project.display()
        ),
        Served::Workspace(workspace) => println!(
            "mpw-daemon API on http://{} (workspace {})",
            server.local_addr(),
            workspace.root().display()
        ),
    }
    let _ = std::io::stdout().flush();
    server.run()
}
