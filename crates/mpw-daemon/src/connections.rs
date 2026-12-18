//! Skills and MCP servers of a project (`MPW-WP25` §4.8).
//!
//! Values of `env` and `headers` never leave this module, and neither do secrets written into
//! an argument or a URL. From a provider's login folder only the `mcpServers` part of its
//! settings file is parsed.

use crate::agents::AgentProvider;
use crate::home::{Home, DEFAULT_PROFILE};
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

/// The URL without its user part, query and fragment.
fn mask_url(url: &str) -> String {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let (base, rest) = url.split_at(end);
    let base = match base.split_once("://") {
        Some((scheme, tail)) => {
            let slash = tail.find('/').unwrap_or(tail.len());
            match tail[..slash].rfind('@') {
                Some(at) => format!("{scheme}://{MASK}@{}", &tail[at + 1..]),
                None => base.to_owned(),
            }
        }
        None => base.to_owned(),
    };
    if rest.is_empty() {
        base
    } else {
        format!("{base}{}{MASK}", &rest[..1])
    }
}

fn mask_args(args: &[String]) -> Vec<String> {
    let mut hide_next = false;
    args.iter()
        .map(|arg| {
            if std::mem::take(&mut hide_next) && !arg.starts_with('-') {
                return MASK.to_owned();
            }
            if let Some((name, _)) = arg
                .split_once('=')
                .filter(|(name, _)| !name.contains("://") && secret_name(name))
            {
                return format!("{name}={MASK}");
            }
            if arg.contains("://") {
                return mask_url(arg);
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
        "command": text("command"),
        "args": mask_args(&args),
        "url": text("url").or_else(|| text("serverUrl")).map(|url| mask_url(&url)),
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

pub(crate) fn view(root: &Path, home: Option<&Home>) -> Result<Value> {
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
    if let Some(home) = home {
        let provider = AgentProvider::Claude;
        let source = ".claude.json";
        match servers(
            &home
                .profile(provider.as_str(), DEFAULT_PROFILE)?
                .join(source),
        ) {
            Ok(servers) => found.extend(servers.iter().map(|(name, server)| {
                describe(
                    name,
                    server,
                    "profile",
                    &format!("{} · {DEFAULT_PROFILE} · {source}", provider.as_str()),
                    false,
                )
            })),
            Err(err) => problems.push(json!({ "source": source, "message": err.to_string() })),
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
            if mask_args(&request.args) != request.args {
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
            if mask_url(url) != url {
                return refuse("the address holds a login or a query; MPW does not write secrets");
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
        for kept in ["API", "Authorization", "--api-key", "\"ok\"", "host/x"] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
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
