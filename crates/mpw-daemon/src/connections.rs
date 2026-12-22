//! Skills and MCP servers of a project (`MPW-WP25` §4.8).
//!
//! Values of `env` and `headers` never leave this module, and neither do secrets written into
//! an argument or a URL. From a provider's login folder only the `mcpServers` part of its
//! settings file is parsed.

use crate::agents::AgentProvider;
use crate::home::Home;
use crate::runtime::{read_bounded, save, unavailable};
use mpw_core::skills::SkillsLock;
use mpw_core::{MpwError, Result};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::Path;

const PROJECT_FILE: &str = ".mcp.json";
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MASK: &str = "••••";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpFile {
    #[serde(default)]
    mcp_servers: BTreeMap<String, Value>,
}

/// A server without secrets. `env` and `headers` are not fields here, so a request that
/// carries them is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddServer {
    name: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveServer {
    name: String,
}

fn secret_name(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "bearer",
        "credential",
    ]
    .iter()
    .any(|word| text.contains(word))
}

/// Prefixes of access tokens, with the shortest length a real one has.
const TOKEN_SHAPES: &[(&str, usize)] = &[
    ("ghp_", 10),
    ("gho_", 10),
    ("ghu_", 10),
    ("ghs_", 10),
    ("ghr_", 10),
    ("github_pat_", 16),
    ("glpat-", 12),
    ("sk-", 11),
    ("sk_live_", 14),
    ("sk_test_", 14),
    ("rk_live_", 14),
    ("whsec_", 12),
    ("xoxa-", 11),
    ("xoxb-", 11),
    ("xoxp-", 11),
    ("xoxr-", 11),
    ("xapp-", 11),
    ("AKIA", 20),
    ("ASIA", 20),
    ("AIza", 30),
    ("ya29.", 20),
    ("eyJ", 30),
    ("npm_", 30),
    ("hf_", 30),
    ("sbp_", 30),
    ("pypi-", 30),
];

/// Whether a part of `text` has the shape of a known access token.
fn holds_token(text: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || "_-.".contains(ch)))
        .any(|word| {
            TOKEN_SHAPES
                .iter()
                .any(|(prefix, length)| word.starts_with(prefix) && word.len() >= *length)
        })
}

/// Path words that say what an endpoint is and cannot be a secret.
const PLAIN_SEGMENTS: &[&str] = &["api", "mcp", "sse", "v1", "v2", "v3"];

/// The URL without its user part, query, fragment and token-shaped path segments. With
/// `whole_path`, for what is shown, every other segment of a remote address goes too: some
/// services put the secret there and it has no shape to know it by.
fn mask_url(url: &str, whole_path: bool) -> String {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let (base, rest) = url.split_at(end);
    let base = match base.split_once("://") {
        Some((scheme, tail)) => {
            let slash = tail.find('/').unwrap_or(tail.len());
            let (host, path) = tail.split_at(slash);
            let host = match host.rfind('@') {
                Some(at) => format!("{MASK}@{}", &host[at + 1..]),
                None => host.to_owned(),
            };
            let remote = ["http", "https", "ws", "wss"]
                .iter()
                .any(|known| scheme.ends_with(known));
            let path = path
                .split('/')
                .map(|part| {
                    let hide = holds_token(part)
                        || (whole_path
                            && remote
                            && !part.is_empty()
                            && !PLAIN_SEGMENTS.contains(&part));
                    if hide {
                        MASK
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            format!("{scheme}://{host}{path}")
        }
        // An address with no scheme cannot be taken apart, so none of it is shown.
        None if whole_path => MASK.to_owned(),
        None => base.to_owned(),
    };
    if rest.is_empty() {
        base
    } else {
        format!("{base}{}{MASK}", &rest[..1])
    }
}

/// A flag that takes no value of its own to hide: `-v` or `--long-name`.
fn is_flag(arg: &str) -> bool {
    match arg.strip_prefix("--") {
        Some(name) => {
            let name = name.split('=').next().unwrap_or_default();
            name.starts_with(|ch: char| ch.is_ascii_lowercase())
                && name.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-')
        }
        None => arg.len() == 2 && arg.starts_with('-'),
    }
}

/// The arguments with their secrets masked; `whole_path` as for [`mask_url`].
fn mask_args(args: &[String], whole_path: bool) -> Vec<String> {
    let mut hide_next = false;
    args.iter()
        .map(|arg| {
            if std::mem::take(&mut hide_next) && !is_flag(arg) {
                return MASK.to_owned();
            }
            if let Some((name, value)) = arg
                .split_once('=')
                .filter(|(name, _)| !name.contains("://"))
            {
                if secret_name(name) || (holds_token(value) && !value.contains("://")) {
                    return format!("{name}={MASK}");
                }
                if value.contains("://") {
                    return format!("{name}={}", mask_url(value, whole_path));
                }
            }
            if arg.contains("://") {
                return mask_url(arg, whole_path);
            }
            if holds_token(arg) {
                return MASK.to_owned();
            }
            if arg.starts_with('-') && secret_name(arg) {
                hide_next = true;
            } else if secret_name(arg) && arg.contains([' ', ':']) {
                return MASK.to_owned();
            }
            arg.clone()
        })
        .collect()
}

fn describe(name: &str, server: &Value, scope: &str, source: &str, editable: bool) -> Value {
    let text = |field: &str| server[field].as_str().map(str::to_owned);
    let masked = |field: &str| -> Vec<Value> {
        server[field]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| json!({ "name": name, "value": MASK }))
            .collect()
    };
    let args: Vec<String> = server["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|arg| arg.as_str().map(str::to_owned))
        .collect();
    json!({
        "name": name,
        // A whole command line may be written here; only a known token shape is taken out.
        "command": text("command").map(|line| {
            if holds_token(&line) { MASK.to_owned() } else { line }
        }),
        "args": mask_args(&args, true),
        "url": text("url")
            .or_else(|| text("serverUrl"))
            .map(|url| mask_url(&url, true)),
        "env": masked("env"),
        "headers": masked("headers"),
        "scope": scope,
        "source": source,
        "editable": editable,
    })
}

/// Reads a settings file. Links are not followed and a missing file has no servers.
fn servers(path: &Path) -> Result<BTreeMap<String, Value>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(MpwError::ContractViolation(
                "the MCP file must be a regular file".into(),
            ))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(err) => return Err(unavailable(err)),
    }
    let bytes = read_bounded(File::open(path).map_err(unavailable)?, MAX_BYTES)?;
    serde_json::from_slice::<McpFile>(&bytes)
        .map(|file| file.mcp_servers)
        // The parser's own message could quote a value.
        .map_err(|_| MpwError::InvalidInput("the MCP file is not valid JSON".into()))
}

/// `accounts` are the attached Claude logins of MPW's own, as `(id, name)`.
pub(crate) fn view(root: &Path, home: Option<(&Home, &[(String, String)])>) -> Result<Value> {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    match servers(&root.join(PROJECT_FILE)) {
        Ok(servers) => found.extend(
            servers
                .iter()
                .map(|(name, server)| describe(name, server, "project", PROJECT_FILE, true)),
        ),
        Err(err) => problems.push(json!({ "source": PROJECT_FILE, "message": err.to_string() })),
    }
    if let Some((home, accounts)) = home {
        let provider = AgentProvider::Claude;
        let source = ".claude.json";
        for (id, label) in accounts {
            match servers(&home.profile(provider.as_str(), id)?.join(source)) {
                Ok(servers) => found.extend(servers.iter().map(|(name, server)| {
                    describe(
                        name,
                        server,
                        "profile",
                        &format!("{label} · {source}"),
                        false,
                    )
                })),
                Err(err) => problems.push(
                    json!({ "source": format!("{label} · {source}"), "message": err.to_string() }),
                ),
            }
        }
    }
    let skills = SkillsLock::load(root)?;
    Ok(json!({
        "skills": skills
            .skills
            .values()
            .map(|skill| json!({
                "name": skill.name,
                "description": skill.description,
                "registry": skill.registry,
                "commit": skill.commit,
                "trusted": skill.trusted,
                "trust_label": skill.trust_label,
                "tags": skill.tags,
            }))
            .collect::<Vec<_>>(),
        "mcp": found,
        "problems": problems,
    }))
}

/// A JSON object that keeps the order and the exact text of every value.
struct Ordered(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = Ordered;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Ordered, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(Entries)
    }
}

impl Ordered {
    fn text(&self, indent: &str) -> String {
        if self.0.is_empty() {
            return "{}".into();
        }
        let items: Vec<String> = self
            .0
            .iter()
            .map(|(name, value)| format!("{indent}  {}: {}", json!(name), value.get()))
            .collect();
        format!("{{\n{}\n{indent}}}", items.join(",\n"))
    }
}

/// Rewrites only the `mcpServers` object; every other part keeps its text.
fn edit(root: &Path, change: impl FnOnce(&mut Ordered) -> Result<()>) -> Result<()> {
    let bad = || MpwError::InvalidInput(".mcp.json is not valid JSON; fix it by hand first".into());
    let path = root.join(PROJECT_FILE);
    let mut file = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {
            let bytes = read_bounded(File::open(&path).map_err(unavailable)?, MAX_BYTES)?;
            serde_json::from_slice::<Ordered>(&bytes).map_err(|_| bad())?
        }
        Ok(_) => {
            return Err(MpwError::ContractViolation(
                ".mcp.json must be a regular file".into(),
            ))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ordered(Vec::new()),
        Err(err) => return Err(unavailable(err)),
    };
    let slot = file.0.iter().position(|(name, _)| name == "mcpServers");
    let mut servers = match slot {
        Some(index) => serde_json::from_str::<Ordered>(file.0[index].1.get()).map_err(|_| bad())?,
        None => Ordered(Vec::new()),
    };
    change(&mut servers)?;
    let value = RawValue::from_string(servers.text("  ")).map_err(unavailable)?;
    match slot {
        Some(index) => file.0[index].1 = value,
        None => file.0.push(("mcpServers".into(), value)),
    }
    save(&path, format!("{}\n", file.text("")).as_bytes())
}

pub(crate) fn add(root: &Path, request: &AddServer) -> Result<()> {
    let refuse = |message: &str| Err(MpwError::InvalidInput(message.into()));
    if request.name.is_empty()
        || request.name.len() > 64
        || !request
            .name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    {
        return refuse("a server name has 1 to 64 letters, digits, '-' or '_'");
    }
    let value = match (request.command.as_deref(), request.url.as_deref()) {
        (Some(command), None) => {
            if command.trim().is_empty()
                || command.len() > 1024
                || command.contains(char::is_control)
            {
                return refuse("the command is empty or too long");
            }
            if request.args.len() > 64
                || request
                    .args
                    .iter()
                    .any(|arg| arg.len() > 1024 || arg.contains(char::is_control))
            {
                return refuse("too many or too long arguments");
            }
            if holds_token(command) || mask_args(&request.args, false) != request.args {
                return refuse("an argument looks like a secret; MPW does not write secrets");
            }
            json!({ "command": command.trim(), "args": request.args })
        }
        (None, Some(url)) => {
            if !request.args.is_empty()
                || url.len() > 2048
                || !(url.starts_with("https://") || url.starts_with("http://"))
                || url.contains(|ch: char| ch.is_control() || ch.is_whitespace())
            {
                return refuse("the address must be an http or https URL");
            }
            if mask_url(url, false) != url {
                return refuse(
                    "the address holds a login, a query or a token; MPW does not write secrets",
                );
            }
            json!({ "type": "http", "url": url })
        }
        _ => return refuse("give either a command or an address"),
    };
    edit(root, |servers| {
        if servers.0.iter().any(|(name, _)| *name == request.name) {
            return Err(MpwError::InvalidInput(
                "a server with that name is already there".into(),
            ));
        }
        servers.0.push((
            request.name.clone(),
            RawValue::from_string(value.to_string()).map_err(unavailable)?,
        ));
        Ok(())
    })
}

pub(crate) fn remove(root: &Path, request: &RemoveServer) -> Result<()> {
    edit(root, |servers| {
        let count = servers.0.len();
        servers.0.retain(|(name, _)| *name != request.name);
        if servers.0.len() == count {
            return Err(MpwError::InvalidInput("no server with that name".into()));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(value: Value) -> AddServer {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn secrets_are_masked_wherever_they_sit() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(PROJECT_FILE),
            r#"{"mcpServers":{
                "a":{"command":"run","args":["--api-key","SECRET1","--token=SECRET2","-v","ok",
                     "https://u:SECRET3@host/x?k=SECRET4"],"env":{"API":"SECRET5"}},
                "b":{"url":"https://host/mcp?token=SECRET6","headers":{"Authorization":"Bearer SECRET7"}}
            }}"#,
        )
        .unwrap();
        let text = view(dir.path(), None).unwrap().to_string();
        assert!(!text.contains("SECRET"), "{text}");
        for kept in [
            "API",
            "Authorization",
            "--api-key",
            "\"ok\"",
            "@host/",
            "host/mcp",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
    }

    #[test]
    fn secrets_without_a_name_are_masked_by_where_and_how_they_are_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(PROJECT_FILE),
            r#"{"mcpServers":{
                "a":{"url":"https://mcp.example.test/api/s/SECRETPATH/mcp"},
                "b":{"command":"run","args":["ghp_SECRET0123456789","sk-SECRET-0123456789",
                     "--token","-SECRETDASH","--password","--SECRET99",
                     "--proxy=https://host/k/SECRETPROXY","KEY_FILE=ghp_SECRET0123456789",
                     "--use-auth","--verbose","risk-assessment","sse"]},
                "c":{"command":"npx x ghp_SECRET0123456789","serverUrl":"host/SECRETBARE"}
            }}"#,
        )
        .unwrap();
        let text = view(dir.path(), None).unwrap().to_string();
        assert!(!text.contains("SECRET"), "{text}");
        for kept in [
            "https://mcp.example.test/api/••••/••••/mcp",
            "--verbose",
            "risk-assessment",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
    }

    #[test]
    fn a_plain_path_in_an_address_can_still_be_added() {
        let dir = tempfile::tempdir().unwrap();
        add(
            dir.path(),
            &server(json!({"name": "a", "url": "https://host/team/notes/mcp"})),
        )
        .unwrap();
        add(
            dir.path(),
            &server(json!({"name": "b", "command": "npx", "args": ["https://host/team/sse"]})),
        )
        .unwrap();
    }

    #[test]
    fn adding_and_removing_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PROJECT_FILE);
        let before = "{\n  \"z\": 1.50,\n  \"mcpServers\": {\n    \"old\": {\"command\":\"x\",  \"env\":{\"K\":\"v\"}}\n  },\n  \"a\": [1,   2]\n}\n";
        fs::write(&path, before).unwrap();
        let new = server(json!({"name": "new", "command": "npx", "args": ["-y", "pkg"]}));
        add(dir.path(), &new).unwrap();
        assert!(add(dir.path(), &new).is_err());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"new\": {\"args\":[\"-y\",\"pkg\"],\"command\":\"npx\"}"));
        remove(dir.path(), &RemoveServer { name: "new".into() }).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert!(remove(dir.path(), &RemoveServer { name: "new".into() }).is_err());
    }

    #[test]
    fn a_new_entry_cannot_carry_a_secret() {
        let dir = tempfile::tempdir().unwrap();
        for bad in [
            json!({"name": "a", "command": "x", "args": ["--token", "abc"]}),
            json!({"name": "a", "command": "x", "args": ["--token=abc"]}),
            json!({"name": "a", "url": "https://u:p@host/"}),
            json!({"name": "a", "url": "https://host/?key=1"}),
            json!({"name": "a", "url": "https://host/ghp_0123456789abcdef/mcp"}),
            json!({"name": "a", "command": "x", "args": ["sk-0123456789abcdef"]}),
            json!({"name": "a", "command": "x", "args": ["--token", "-abc"]}),
            json!({"name": "a", "command": "x sk-0123456789abcdef"}),
            json!({"name": "a b", "command": "x"}),
            json!({"name": "a"}),
            json!({"name": "a", "command": "x", "url": "https://host/"}),
        ] {
            assert!(add(dir.path(), &server(bad.clone())).is_err(), "{bad}");
        }
        assert!(serde_json::from_value::<AddServer>(
            json!({"name": "a", "command": "x", "env": {}})
        )
        .is_err());
        assert!(!dir.path().join(PROJECT_FILE).exists());
    }
}
