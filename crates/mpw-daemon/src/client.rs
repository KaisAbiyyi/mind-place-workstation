//! Client for the daemon discovered through a project's local runtime directory.

use crate::http::MAX_BODY_BYTES;
use crate::runtime::{
    decode, endpoint, owner_token, read_bounded, unavailable, DispatchRequest, HookRequest,
    PtyCloseRequest, PtyInputRequest, PtyResizeRequest, ResumeRequest,
};
use mpw_core::{MpwError, Result};
use serde_json::Value;
use std::io::Write;
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

pub fn dispatch(project: &Path, request: &DispatchRequest) -> Result<Value> {
    let token = owner_token(project)?;
    post(project, "/v1/dispatch", &token, request)
}

pub fn hook(project: &Path, request: &HookRequest) -> Result<Value> {
    if !crate::runtime::valid_dispatch(&request.dispatch) {
        return Err(MpwError::InvalidInput("invalid dispatch credential".into()));
    }
    post(project, "/v1/hooks", &request.dispatch, request)
}

pub fn sessions(project: &Path) -> Result<Value> {
    request(project, "/v1/sessions", None)
}

pub fn resume(project: &Path, body: &ResumeRequest) -> Result<Value> {
    let token = owner_token(project)?;
    post(project, "/v1/resume", &token, body)
}

pub fn pty_read(project: &Path, dispatch: &str, offset: u64, wait_ms: u64) -> Result<Value> {
    if !crate::runtime::valid_dispatch(dispatch) {
        return Err(MpwError::InvalidInput("invalid dispatch id".into()));
    }
    request(
        project,
        &format!("/v1/pty/{dispatch}?offset={offset}&wait_ms={wait_ms}"),
        None,
    )
}

pub fn pty_input(project: &Path, body: &PtyInputRequest) -> Result<Value> {
    let token = owner_token(project)?;
    post(project, "/v1/pty/input", &token, body)
}

pub fn pty_resize(project: &Path, body: &PtyResizeRequest) -> Result<Value> {
    let token = owner_token(project)?;
    post(project, "/v1/pty/resize", &token, body)
}

pub fn pty_close(project: &Path, body: &PtyCloseRequest) -> Result<Value> {
    let token = owner_token(project)?;
    post(project, "/v1/pty/close", &token, body)
}

fn post(project: &Path, route: &str, token: &str, body: &impl serde::Serialize) -> Result<Value> {
    let body = serde_json::to_vec(body).map_err(unavailable)?;
    if body.len() > MAX_BODY_BYTES {
        return Err(MpwError::InvalidInput("daemon request is too large".into()));
    }
    request(project, route, Some((token, &body)))
}

fn request(project: &Path, route: &str, post: Option<(&str, &[u8])>) -> Result<Value> {
    let address = endpoint(project)?;
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(3)).map_err(unavailable)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(unavailable)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(unavailable)?;
    if let Some((token, body)) = post {
        write!(stream, "POST {route} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).map_err(unavailable)?;
        stream.write_all(body).map_err(unavailable)?;
    } else {
        write!(
            stream,
            "GET {route} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )
        .map_err(unavailable)?;
    }
    let response = read_bounded(&mut stream, 5 * 1024 * 1024)?;
    let end = response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .ok_or_else(|| MpwError::Unavailable("invalid daemon response".into()))?;
    let head = std::str::from_utf8(&response[..end]).map_err(unavailable)?;
    let value: Value = decode(&response[end + 4..])?;
    if head.starts_with("HTTP/1.1 200 ") {
        return Ok(value);
    }
    let message = value["error"]["message"]
        .as_str()
        .unwrap_or("daemon request failed");
    let message = message
        .split_once(": ")
        .map_or(message, |(_, reason)| reason)
        .to_owned();
    Err(match value["error"]["code"].as_str() {
        Some("MPW_ACCEPTANCE_PENDING") => MpwError::AcceptancePending(message),
        Some("MPW_NOT_CLAIMABLE") => MpwError::NotClaimable(message),
        Some("MPW_STALE_DISPATCH") => MpwError::StaleDispatch(message),
        Some("MPW_ILLEGAL_TRANSITION") => MpwError::IllegalTransition(message),
        Some("MPW_INVALID_INPUT") => MpwError::InvalidInput(message),
        Some("MPW_CONTRACT_VIOLATION") => MpwError::ContractViolation(message),
        _ => MpwError::Unavailable(message),
    })
}
