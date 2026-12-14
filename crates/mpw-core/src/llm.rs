//! `LlmClient` port payloads and adapters (`MPW-WP13`, `docs/design/agentic-loop-and-evaluation.md`).
//!
//! * **Default (P0):** [`HeadlessCliLlmClient`] drives subscription CLIs (`claude -p`,
//!   `codex exec --json`, `agy -p`) without `--bare`, stripping host-session env vars.
//! * **Optional (P1):** [`HttpApiLlmClient`] calls Anthropic Messages or OpenAI-compatible
//!   Chat Completions APIs directly over HTTPS (or loopback HTTP for tests).

use crate::ledger::{self, Provider, Tokens, Usage};
pub use crate::ports::LlmClient;
use crate::{MpwError, PortHealth, PortKind, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use ureq::http::Uri;

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HTTP_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CLI_ERROR_CHARS: usize = 400;
const ANTHROPIC_DEFAULT_BASE: &str = "https://api.anthropic.com";
const OPENAI_DEFAULT_BASE: &str = "https://api.openai.com";
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Logical role invoking an [`LlmClient`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmRole {
    Planner,
    Reviewer,
    Distiller,
    Chat,
}

impl LlmRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Reviewer => "reviewer",
            Self::Distiller => "distiller",
            Self::Chat => "chat",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "planner" => Some(Self::Planner),
            "reviewer" => Some(Self::Reviewer),
            "distiller" => Some(Self::Distiller),
            "chat" => Some(Self::Chat),
            _ => None,
        }
    }
}

/// Request sent to an [`LlmClient`] adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct LlmRequest {
    pub role: LlmRole,
    pub system: String,
    pub prompt: String,
    /// Optional model override; when `None`, the adapter uses its configured default.
    pub model: Option<String>,
    /// Optional JSON Schema requesting structured JSON output.
    pub json_schema: Option<Value>,
}

impl LlmRequest {
    pub fn new(role: LlmRole, system: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            role,
            system: system.into(),
            prompt: prompt.into(),
            model: None,
            json_schema: None,
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_json_schema(mut self, schema: Value) -> Self {
        self.json_schema = Some(schema);
        self
    }
}

/// Response returned by an [`LlmClient`] adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct LlmResponse {
    pub text: String,
    /// Exact model identity reported by the provider, or configured fallback.
    pub model: String,
    pub provider: String,
    /// Parsed structured JSON payload when JSON output was requested or detected.
    pub structured: Option<Value>,
    pub usage: Option<Usage>,
}

impl LlmResponse {
    /// Returns the parsed structured JSON value, or attempts to parse `text` as JSON.
    pub fn structured_json(&self) -> Result<Value> {
        if let Some(value) = &self.structured {
            return Ok(value.clone());
        }
        extract_json_value(&self.text).ok_or_else(|| {
            MpwError::ContractViolation(format!(
                "LLM response from {} did not contain valid JSON",
                self.provider
            ))
        })
    }
}

/// Subscription CLI backend for [`HeadlessCliLlmClient`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CliProvider {
    Claude,
    Codex,
    Agy,
}

impl CliProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            _ => None,
        }
    }

    const fn ledger_provider(self) -> Provider {
        match self {
            Self::Claude => Provider::Claude,
            Self::Codex => Provider::Codex,
            Self::Agy => Provider::Agy,
        }
    }

    const fn binary_and_override(self) -> (&'static str, &'static str) {
        match self {
            Self::Claude => ("claude", "MPW_CLAUDE"),
            Self::Codex => ("codex", "MPW_CODEX"),
            Self::Agy => ("agy", "MPW_AGY"),
        }
    }
}

/// Default `LlmClient` adapter that invokes a local headless CLI using the user's subscription.
///
/// Never passes `--bare` to Claude Code so subscription credentials remain active.
#[derive(Clone, Debug)]
pub struct HeadlessCliLlmClient {
    provider: CliProvider,
    default_model: Option<String>,
    executable: Option<PathBuf>,
    working_dir: Option<PathBuf>,
    extra_args: Vec<String>,
}

impl HeadlessCliLlmClient {
    pub fn new(provider: CliProvider) -> Self {
        Self {
            provider,
            default_model: None,
            executable: None,
            working_dir: None,
            extra_args: Vec::new(),
        }
    }

    /// Flags appended to every Claude Code call, for a caller that needs it isolated from the
    /// machine's settings or kept from some tools. Ignored by the other providers.
    pub fn with_claude_args(mut self, args: &[&str]) -> Self {
        self.extra_args = args.iter().map(|arg| (*arg).to_owned()).collect();
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.default_model = Some(model.into());
        self
    }

    pub fn with_executable(mut self, path: impl Into<PathBuf>) -> Self {
        self.executable = Some(path.into());
        self
    }

    pub fn with_working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    fn resolve_executable(&self) -> Result<PathBuf> {
        if let Some(path) = &self.executable {
            if path.is_file() {
                return Ok(path.clone());
            }
            return Err(MpwError::Unavailable(format!(
                "configured {} executable does not exist: {}",
                self.provider.as_str(),
                path.display()
            )));
        }
        let (name, override_var) = self.provider.binary_and_override();
        resolve_cli_binary(name, Some(override_var))
    }
}

impl LlmClient for HeadlessCliLlmClient {
    fn adapter_name(&self) -> &'static str {
        match self.provider {
            CliProvider::Claude => "headless-cli-claude",
            CliProvider::Codex => "headless-cli-codex",
            CliProvider::Agy => "headless-cli-agy",
        }
    }

    fn health(&self) -> Result<PortHealth> {
        let path = self.resolve_executable()?;
        Ok(PortHealth {
            port: PortKind::LlmClient,
            adapter: self.adapter_name().to_owned(),
            ready: true,
            detail: Some(path.display().to_string()),
        })
    }

    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        if request.prompt.trim().is_empty() {
            return Err(MpwError::InvalidInput(
                "LLM prompt must not be empty".into(),
            ));
        }
        let binary = self.resolve_executable()?;
        let requested_model = request
            .model
            .as_deref()
            .or(self.default_model.as_deref())
            .map(str::trim)
            .filter(|m| !m.is_empty());

        let temp_dir = tempfile::tempdir()
            .map_err(|err| MpwError::Unavailable(format!("cannot create temp dir: {err}")))?;
        let mut command = Command::new(&binary);
        if let Some(dir) = &self.working_dir {
            command.current_dir(dir);
        }
        strip_host_env(&mut command, self.provider);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let codex_last_msg = temp_dir.path().join("last-message.txt");

        match self.provider {
            CliProvider::Claude => {
                // Intentionally never passes `--bare` (subscription login compatibility).
                command.args(["-p", &request.prompt, "--output-format", "json"]);
                if !request.system.trim().is_empty() {
                    command.args(["--system-prompt", &request.system]);
                }
                if let Some(model) = requested_model {
                    command.args(["--model", model]);
                }
                if let Some(schema) = &request.json_schema {
                    let encoded = serde_json::to_string(schema)
                        .map_err(|err| MpwError::InvalidInput(format!("invalid schema: {err}")))?;
                    command.args(["--json-schema", &encoded]);
                }
                command.args(&self.extra_args);
            }
            CliProvider::Codex => {
                command.args(["exec", "--json", "--sandbox", "read-only"]);
                if let Some(model) = requested_model {
                    command.args(["--model", model]);
                }
                if let Some(schema) = &request.json_schema {
                    let schema_path = temp_dir.path().join("output-schema.json");
                    let bytes = serde_json::to_vec_pretty(schema)
                        .map_err(|err| MpwError::InvalidInput(format!("invalid schema: {err}")))?;
                    std::fs::write(&schema_path, bytes).map_err(|err| {
                        MpwError::Unavailable(format!("cannot write output schema: {err}"))
                    })?;
                    command.arg("--output-schema").arg(&schema_path);
                }
                command.arg("--output-last-message").arg(&codex_last_msg);
                let combined = combine_system_and_prompt(&request.system, &request.prompt, None);
                command.arg("--").arg(combined);
            }
            CliProvider::Agy => {
                let combined = combine_system_and_prompt(
                    &request.system,
                    &request.prompt,
                    request.json_schema.as_ref(),
                );
                command.args(["-p", &combined]);
                if let Some(model) = requested_model {
                    command.args(["--model", model]);
                }
            }
        }

        let output = command.output().map_err(|err| {
            MpwError::Unavailable(format!(
                "failed to launch {} CLI: {err}",
                self.provider.as_str()
            ))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let snippet: String = stderr
                .trim()
                .chars()
                .take(MAX_CLI_ERROR_CHARS)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            return Err(MpwError::Unavailable(format!(
                "{} CLI exited with {:?}: {}",
                self.provider.as_str(),
                output.status.code(),
                snippet
            )));
        }

        parse_cli_output(
            self.provider,
            &output.stdout,
            codex_last_msg.is_file().then_some(codex_last_msg.as_path()),
            requested_model,
            request.json_schema.is_some(),
        )
    }
}

/// API wire dialect for [`HttpApiLlmClient`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiDialect {
    AnthropicMessages,
    OpenAiChat,
}

/// Redacted API key wrapper (never exposed in `Debug`).
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let trimmed = value.into().trim().to_owned();
        if trimmed.is_empty() {
            return Err(MpwError::InvalidInput("API key must not be empty".into()));
        }
        Ok(Self(trimmed))
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// Optional direct HTTP API adapter for [`LlmClient`] (P1).
#[derive(Clone, Debug)]
pub struct HttpApiLlmClient {
    dialect: ApiDialect,
    base_url: String,
    default_model: String,
    api_key: ApiKey,
    max_tokens: u32,
    effort: Option<String>,
}

impl HttpApiLlmClient {
    pub fn new(
        dialect: ApiDialect,
        base_url: Option<String>,
        default_model: impl Into<String>,
        api_key: ApiKey,
    ) -> Result<Self> {
        let base = base_url.unwrap_or_else(|| match dialect {
            ApiDialect::AnthropicMessages => ANTHROPIC_DEFAULT_BASE.to_owned(),
            ApiDialect::OpenAiChat => OPENAI_DEFAULT_BASE.to_owned(),
        });
        let base = base.trim_end_matches('/').to_owned();
        validate_api_base_url(&base)?;
        let model = default_model.into().trim().to_owned();
        if model.is_empty() {
            return Err(MpwError::InvalidInput(
                "HTTP API LlmClient requires a default model".into(),
            ));
        }
        Ok(Self {
            dialect,
            base_url: base,
            default_model: model,
            api_key,
            max_tokens: 4096,
            effort: None,
        })
    }

    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens.max(1);
        self
    }

    pub fn with_effort(mut self, effort: Option<String>) -> Self {
        self.effort = effort;
        self
    }

    fn agent(&self) -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(DEFAULT_HTTP_TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into()
    }
}

impl LlmClient for HttpApiLlmClient {
    fn adapter_name(&self) -> &'static str {
        match self.dialect {
            ApiDialect::AnthropicMessages => "http-api-anthropic",
            ApiDialect::OpenAiChat => "http-api-openai",
        }
    }

    fn health(&self) -> Result<PortHealth> {
        validate_api_base_url(&self.base_url)?;
        Ok(PortHealth {
            port: PortKind::LlmClient,
            adapter: self.adapter_name().to_owned(),
            ready: true,
            detail: Some(self.base_url.clone()),
        })
    }

    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        if request.prompt.trim().is_empty() {
            return Err(MpwError::InvalidInput(
                "LLM prompt must not be empty".into(),
            ));
        }
        let model = request
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .unwrap_or(&self.default_model);
        let agent = self.agent();

        let (url, body) = match self.dialect {
            ApiDialect::AnthropicMessages => {
                let prompt = if let Some(schema) = &request.json_schema {
                    format!(
                        "{}\n\nRespond ONLY with valid JSON matching this schema:\n{}",
                        request.prompt,
                        serde_json::to_string(schema).unwrap_or_default()
                    )
                } else {
                    request.prompt.clone()
                };
                let mut payload = json!({
                    "model": model,
                    "max_tokens": self.max_tokens,
                    "messages": [{ "role": "user", "content": prompt }],
                });
                if !request.system.trim().is_empty() {
                    payload["system"] = json!(request.system);
                }
                if let Some(effort) = &self.effort {
                    payload["output_config"] = json!({"effort": effort});
                }
                (format!("{}/v1/messages", self.base_url), payload)
            }
            ApiDialect::OpenAiChat => {
                let mut messages = Vec::new();
                if !request.system.trim().is_empty() {
                    messages.push(json!({ "role": "system", "content": request.system }));
                }
                messages.push(json!({ "role": "user", "content": request.prompt }));
                let mut payload = json!({
                    "model": model,
                    "max_completion_tokens": self.max_tokens,
                    "messages": messages,
                });
                if let Some(effort) = &self.effort {
                    payload["reasoning_effort"] = json!(effort);
                }
                if let Some(schema) = &request.json_schema {
                    payload["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": {
                            "name": format!("mpw_{}", request.role.as_str()),
                            "strict": true,
                            "schema": schema,
                        }
                    });
                }
                (format!("{}/v1/chat/completions", self.base_url), payload)
            }
        };

        let mut req = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        req = match self.dialect {
            ApiDialect::AnthropicMessages => req
                .header("x-api-key", self.api_key.expose())
                .header("anthropic-version", ANTHROPIC_VERSION),
            ApiDialect::OpenAiChat => req.header(
                "Authorization",
                &format!("Bearer {}", self.api_key.expose()),
            ),
        };

        let payload_bytes = serde_json::to_vec(&body).map_err(|err| {
            MpwError::InvalidInput(format!("failed to encode request JSON: {err}"))
        })?;
        let mut response = req
            .send(&payload_bytes[..])
            .map_err(|err| MpwError::Unavailable(format!("HTTP LLM request failed: {err}")))?;
        let status = response.status().as_u16();
        let mut raw = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_HTTP_RESPONSE_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|err| MpwError::Unavailable(format!("HTTP LLM read failed: {err}")))?;
        if raw.len() as u64 > MAX_HTTP_RESPONSE_BYTES {
            return Err(MpwError::ContractViolation(
                "HTTP LLM response exceeded size limit".into(),
            ));
        }
        if !(200..300).contains(&status) {
            return Err(MpwError::Unavailable(format!(
                "HTTP LLM endpoint returned status {status}"
            )));
        }

        let parsed: Value = serde_json::from_slice(&raw)
            .map_err(|err| MpwError::ContractViolation(format!("invalid HTTP LLM JSON: {err}")))?;
        parse_http_api_response(self.dialect, &parsed, model, request.json_schema.is_some())
    }
}

fn validate_api_base_url(base_url: &str) -> Result<()> {
    let uri: Uri = base_url
        .parse()
        .map_err(|err| MpwError::InvalidInput(format!("invalid API base URL: {err}")))?;
    let scheme = uri.scheme_str().unwrap_or("");
    let host = uri.host().unwrap_or("");
    if host.is_empty() {
        return Err(MpwError::InvalidInput("API base URL has no host".into()));
    }
    let loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1");
    if scheme == "https" || (scheme == "http" && loopback) {
        Ok(())
    } else {
        Err(MpwError::InvalidInput(
            "API base URL must use https:// (plain http:// is allowed only on loopback)".into(),
        ))
    }
}

fn parse_http_api_response(
    dialect: ApiDialect,
    root: &Value,
    fallback_model: &str,
    expect_json: bool,
) -> Result<LlmResponse> {
    match dialect {
        ApiDialect::AnthropicMessages => {
            let text = root["content"]
                .as_array()
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter(|b| b["type"].as_str() == Some("text"))
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let model = root["model"].as_str().unwrap_or(fallback_model).to_owned();
            let usage = parse_anthropic_usage(&root["usage"], &model);
            let structured = if expect_json {
                extract_json_value(&text)
            } else {
                None
            };
            Ok(LlmResponse {
                text,
                model,
                provider: "http-api-anthropic".into(),
                structured,
                usage,
            })
        }
        ApiDialect::OpenAiChat => {
            let text = root["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let model = root["model"].as_str().unwrap_or(fallback_model).to_owned();
            let usage = parse_openai_usage(&root["usage"], &model);
            let structured = if expect_json {
                extract_json_value(&text)
            } else {
                None
            };
            Ok(LlmResponse {
                text,
                model,
                provider: "http-api-openai".into(),
                structured,
                usage,
            })
        }
    }
}

fn parse_anthropic_usage(usage: &Value, model: &str) -> Option<Usage> {
    if !usage.is_object() {
        return None;
    }
    let tokens = Tokens {
        input_tokens: usage["input_tokens"].as_u64().unwrap_or(0),
        cached_tokens: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
        cache_creation_tokens: usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
        output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
    };
    let mut by_model = std::collections::BTreeMap::new();
    by_model.insert(model.to_owned(), tokens);
    Some(Usage {
        tokens: Some(tokens),
        turns: 1,
        model: Some(model.to_owned()),
        by_model,
        reported_cost_usd: None,
        duration_ms: None,
    })
}

fn parse_openai_usage(usage: &Value, model: &str) -> Option<Usage> {
    if !usage.is_object() {
        return None;
    }
    let tokens = Tokens {
        input_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
        cached_tokens: usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0),
        cache_creation_tokens: 0,
        output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
    };
    let mut by_model = std::collections::BTreeMap::new();
    by_model.insert(model.to_owned(), tokens);
    Some(Usage {
        tokens: Some(tokens),
        turns: 1,
        model: Some(model.to_owned()),
        by_model,
        reported_cost_usd: None,
        duration_ms: None,
    })
}

fn resolve_cli_binary(name: &str, override_var: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = override_var.and_then(std::env::var_os).map(PathBuf::from) {
        if path.is_absolute()
            && path.is_file()
            && (!cfg!(windows)
                || path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
        {
            return Ok(path);
        }
        return Err(MpwError::Unavailable(format!(
            "{name} override must be an absolute executable path"
        )));
    }
    let mut filename = name.to_owned();
    filename.push_str(std::env::consts::EXE_SUFFIX);
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|path| path.join(&filename))
        .find(|path| path.is_file())
        .ok_or_else(|| MpwError::Unavailable(format!("{filename} was not found on PATH")))
}

fn strip_host_env(command: &mut Command, provider: CliProvider) {
    command
        .env_remove("CODEX_APP_TOOLS_PIPE_PATH")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN");
    match provider {
        CliProvider::Claude => {
            for (key, _) in std::env::vars_os() {
                let name = key.to_string_lossy().to_ascii_uppercase();
                let credentials = matches!(
                    name.as_str(),
                    "CLAUDE_CODE_OAUTH_TOKEN"
                        | "CLAUDE_CODE_OAUTH_TOKEN_FILE"
                        | "CLAUDE_CODE_OAUTH_TOKEN_FD"
                        | "CLAUDE_CODE_API_KEY"
                        | "CLAUDE_CODE_API_KEY_FD"
                        | "CLAUDE_CODE_AUTH_TOKEN"
                        | "CLAUDE_CODE_CONFIG_DIR"
                );
                if name == "CLAUDECODE" || (name.starts_with("CLAUDE_CODE_") && !credentials) {
                    command.env_remove(key);
                }
            }
        }
        CliProvider::Codex => {
            for key in [
                "CODEX_APP_RUNTIME_CLI_PATH",
                "CODEX_WINDOWS_REGISTERED_CORE",
                "CODEX_WINDOWS_SANDBOX_PACKAGE_FAMILY",
                "CODEX_PERMISSION_PROFILE",
                "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
            ] {
                command.env_remove(key);
            }
        }
        CliProvider::Agy => {}
    }
}

fn combine_system_and_prompt(system: &str, prompt: &str, schema: Option<&Value>) -> String {
    let mut parts = Vec::new();
    if !system.trim().is_empty() {
        parts.push(system.trim().to_owned());
    }
    parts.push(prompt.trim().to_owned());
    if let Some(schema) = schema {
        if let Ok(encoded) = serde_json::to_string(schema) {
            parts.push(format!(
                "Respond ONLY with valid JSON matching this schema:\n{encoded}"
            ));
        }
    }
    parts.join("\n\n")
}

fn parse_cli_output(
    provider: CliProvider,
    stdout: &[u8],
    codex_last_msg: Option<&Path>,
    requested_model: Option<&str>,
    expect_json: bool,
) -> Result<LlmResponse> {
    let usage = ledger::parse(provider.ledger_provider(), Cursor::new(stdout));
    let raw = String::from_utf8_lossy(stdout).trim().to_owned();

    let (text, structured, reported_model) = match provider {
        CliProvider::Claude => parse_claude_stdout(&raw, expect_json),
        CliProvider::Codex => parse_codex_stdout(&raw, codex_last_msg, expect_json),
        CliProvider::Agy => {
            let structured = if expect_json {
                extract_json_value(&raw)
            } else {
                None
            };
            (raw, structured, None)
        }
    };

    let model = reported_model
        .or_else(|| usage.model.clone())
        .or_else(|| requested_model.map(str::to_owned))
        .unwrap_or_else(|| format!("{}-default", provider.as_str()));

    Ok(LlmResponse {
        text,
        model,
        provider: format!("headless-cli-{}", provider.as_str()),
        structured,
        usage: Some(usage),
    })
}

fn parse_claude_stdout(raw: &str, expect_json: bool) -> (String, Option<Value>, Option<String>) {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        let model = val["model"].as_str().map(str::to_owned).or_else(|| {
            val["modelUsage"]
                .as_object()
                .and_then(|map| map.keys().next().cloned())
        });
        if let Some(so) = val.get("structured_output").filter(|v| !v.is_null()) {
            let text = serde_json::to_string(so).unwrap_or_default();
            return (text, Some(so.clone()), model);
        }
        if let Some(res) = val["result"].as_str() {
            let structured = if expect_json {
                extract_json_value(res)
            } else {
                None
            };
            return (res.to_owned(), structured, model);
        }
        if expect_json && val.is_object() {
            return (raw.to_owned(), Some(val), model);
        }
    }
    let structured = if expect_json {
        extract_json_value(raw)
    } else {
        None
    };
    (raw.to_owned(), structured, None)
}

fn parse_codex_stdout(
    raw: &str,
    last_msg_path: Option<&Path>,
    expect_json: bool,
) -> (String, Option<Value>, Option<String>) {
    if let Some(path) = last_msg_path {
        if let Ok(text) = std::fs::read_to_string(path) {
            let trimmed = text.trim().to_owned();
            if !trimmed.is_empty() {
                let structured = if expect_json {
                    extract_json_value(&trimmed)
                } else {
                    None
                };
                return (trimmed, structured, None);
            }
        }
    }
    let mut last_text = String::new();
    let mut model = None;
    for line in raw.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(m) = val["model"].as_str() {
            model = Some(m.to_owned());
        }
        if let Some(text) = val["item"]["text"]
            .as_str()
            .or_else(|| val["message"]["content"].as_str())
            .or_else(|| val["text"].as_str())
        {
            last_text = text.to_owned();
        }
    }
    let text = if last_text.is_empty() {
        raw.to_owned()
    } else {
        last_text
    };
    let structured = if expect_json {
        extract_json_value(&text)
    } else {
        None
    };
    (text, structured, model)
}

/// Extracts a JSON object or array from plain text or a markdown fenced code block.
pub fn extract_json_value(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    // Try fenced ```json ... ``` or ``` ... ``` block.
    if let Some(start) = trimmed.find("```") {
        let after_ticks = &trimmed[start + 3..];
        let after_header = after_ticks
            .find('\n')
            .map(|idx| &after_ticks[idx + 1..])
            .unwrap_or(after_ticks);
        if let Some(end) = after_header.find("```") {
            let candidate = after_header[..end].trim();
            if let Ok(value) = serde_json::from_str::<Value>(candidate) {
                return Some(value);
            }
        }
    }
    None
}
