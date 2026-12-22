//! The owner's way through a workspace daemon (`MPW-WP25`), with stand-ins for the providers.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const MPW: &str = env!("CARGO_BIN_EXE_mpw");

/// The stand-in, compiled once for this test process.
fn fixture() -> &'static Path {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    &BUILT
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("provider.rs");
            let program = dir
                .path()
                .join(format!("p{}", std::env::consts::EXE_SUFFIX));
            fs::write(&source, include_str!("fixtures/workspace-provider.rs")).unwrap();
            let output = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .args(["--edition", "2021", "-o"])
                .arg(&program)
                .arg(&source)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            (dir, program)
        })
        .1
}

struct World {
    dir: tempfile::TempDir,
    child: Option<Child>,
    addr: SocketAddr,
    token: String,
    identity: bool,
}

impl World {
    fn new() -> Self {
        Self::with(&[], true)
    }

    fn with(args: &[&str], identity: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["home", "out", "work", "user"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        for name in ["claude", "agy"] {
            fs::copy(fixture(), dir.path().join(exe(name))).unwrap();
        }
        let config = dir.path().join("user/gitconfig");
        fs::write(
            config,
            if identity {
                "[user]\n\tname = Fixture Owner\n\temail = owner@example.test\n"
            } else {
                ""
            },
        )
        .unwrap();
        let mut world = Self {
            dir,
            child: None,
            addr: "127.0.0.1:1".parse().unwrap(),
            token: String::new(),
            identity,
        };
        world.start(args);
        world
    }

    fn start(&mut self, args: &[&str]) {
        let _ = fs::remove_file(self.home().join("daemon/endpoint.json"));
        let root = self.dir.path();
        let child = Command::new(MPW)
            .current_dir(root)
            .args(["daemon", "serve", "--home"])
            .arg(self.home())
            .args(["--bind", "127.0.0.1:0"])
            .args(args)
            .env("MPW_CLAUDE", root.join(exe("claude")))
            .env("MPW_AGY", root.join(exe("agy")))
            .env("MPW_FIXTURE_OUT", root.join("out"))
            .env("GIT_CONFIG_GLOBAL", root.join("user/gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // These must never reach a provider.
            .env("CLAUDE_CODE_OAUTH_TOKEN", "fixture-oauth")
            .env("ANTHROPIC_API_KEY", "fixture-key")
            .env("ANTHROPIC_AUTH_TOKEN", "fixture-auth")
            .env("CLAUDE_CONFIG_DIR", root.join("user"))
            // The home whose terminal login folders detection looks at; never the real one.
            .env("USERPROFILE", root.join("user"))
            .env("HOME", root.join("user"))
            .env_remove("MPW_PROJECT")
            .env_remove("MPW_DISPATCH")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        self.child = Some(child);
        let endpoint = self.home().join("daemon/endpoint.json");
        self.addr = wait_for(|| {
            let raw = fs::read(&endpoint).ok()?;
            serde_json::from_slice::<Value>(&raw).ok()?["address"]
                .as_str()?
                .parse()
                .ok()
        });
        self.token = fs::read_to_string(self.home().join("daemon/owner-token")).unwrap();
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join("work").join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn request(&self, path: &str, auth: &str, body: Option<&Value>) -> (u16, Value) {
        let addr = self.addr;
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        match body {
            Some(body) => {
                let body = body.to_string();
                write!(stream, "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
            None => write!(stream, "GET {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n").unwrap(),
        }
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| panic!("no answer for {path}"));
        (
            head.split_whitespace().nth(1).unwrap().parse().unwrap(),
            serde_json::from_str(body).unwrap(),
        )
    }

    fn auth(&self) -> String {
        format!(
            "Authorization: Bearer {}\r\nOrigin: http://{}\r\n",
            self.token, self.addr
        )
    }

    fn get(&self, path: &str) -> Value {
        let (status, value) = self.request(&format!("/v1/operator/{path}"), &self.auth(), None);
        assert_eq!(status, 200, "{path}: {value}");
        value
    }

    fn public(&self, path: &str) -> (u16, Value) {
        self.request(path, "", None)
    }

    fn try_post(&self, path: &str, body: Value) -> (u16, Value) {
        self.request(&format!("/v1/operator/{path}"), &self.auth(), Some(&body))
    }

    fn post(&self, path: &str, body: Value) -> Value {
        let (status, value) = self.try_post(path, body);
        assert_eq!(status, 200, "{path}: {value}");
        value
    }

    fn refused(&self, path: &str, body: Value) -> String {
        let (status, value) = self.try_post(path, body);
        assert!(status >= 400, "{path}: {value}");
        value.to_string()
    }

    fn add(&self, path: &Path) -> String {
        self.post("workspace/projects/add", json!({ "path": path }))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn project(&self, id: &str) -> Value {
        self.get("workspace/projects")
            .as_array()
            .unwrap()
            .iter()
            .find(|project| project["id"] == id)
            .cloned()
            .unwrap()
    }

    fn ready(&self, name: &str) -> (PathBuf, String) {
        let path = self.folder(name);
        fs::write(path.join("a.txt"), "a\n").unwrap();
        let id = self.add(&path);
        self.post("workspace/projects/init/apply", json!({ "id": id }));
        (path, id)
    }

    fn screen(&self, id: &str, text: &str) -> Value {
        wait_for(|| {
            let chunk = self.get(&format!("terminal/{id}?offset=0&wait_ms=200"));
            chunk["data"].as_str()?.contains(text).then_some(chunk)
        })
    }

    fn typed(&self, id: &str, text: &str) {
        self.post(
            "input",
            json!({ "dispatch": id, "data": format!("{text}\r") }),
        );
    }

    /// The account of this provider, adding a separate login first when there is none yet.
    fn profile_of(&self, provider: &str) -> String {
        let account = self
            .get("agents")
            .as_array()
            .unwrap()
            .iter()
            .find(|account| account["provider"] == provider)
            .cloned()
            .unwrap_or_else(|| self.post("agents/create", json!({ "provider": provider })));
        account["id"].as_str().unwrap().to_owned()
    }

    fn sign_in(&self, provider: &str) -> String {
        let profile = self.profile_of(provider);
        self.sign_in_to(&profile)
    }

    fn sign_in_to(&self, profile: &str) -> String {
        let id = self.post("agents/login", json!({ "profile": profile }))["id"]
            .as_str()
            .unwrap()
            .to_owned();
        self.screen(&id, "CODE-ONLY-ON-SCREEN");
        self.typed(&id, "owner-signs-in");
        self.screen(&id, "SIGNED-IN");
        wait_for(|| (self.account(profile)["state"] == "ready").then_some(()));
        id
    }

    fn account(&self, profile: &str) -> Value {
        self.get("agents")
            .as_array()
            .unwrap()
            .iter()
            .find(|account| account["id"] == profile)
            .cloned()
            .unwrap()
    }

    /// The first account of this provider.
    fn agent(&self, provider: &str) -> Value {
        self.get("agents")
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["provider"] == provider)
            .cloned()
            .unwrap()
    }

    fn session(&self, id: &str) -> Value {
        self.get("sessions")
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == id)
            .cloned()
            .unwrap()
    }

    fn report(&self, id: &str) -> String {
        let path = self.dir.path().join("out").join(format!("{id}.txt"));
        wait_for(|| {
            fs::read_to_string(&path)
                .ok()
                .filter(|text| !text.is_empty())
        })
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.stop();
    }
}

fn exe(name: &str) -> String {
    format!("fixture-{name}{}", std::env::consts::EXE_SUFFIX)
}

fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Earlier Author",
            "-c",
            "user.email=earlier@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Every file below `root` with its content, without git's and MPW's own folders.
fn files(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir() {
                if name != ".git" && name != ".mindplace" {
                    stack.push(path);
                }
            } else {
                found.push((
                    path.strip_prefix(root).unwrap().display().to_string(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    found.sort();
    found
}

fn holds(root: &Path, needle: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if fs::read(&path).is_ok_and(|bytes| {
                bytes
                    .windows(needle.len())
                    .any(|part| part == needle.as_bytes())
            }) {
                return Some(path);
            }
        }
    }
    None
}

#[test]
fn folders_of_any_kind_join_the_list_and_leave_it_unchanged() {
    let world = World::new();
    let empty = world.folder("empty");
    let plain = world.folder("plain");
    fs::write(plain.join("notes.txt"), "mine\n").unwrap();
    let clean = world.folder("clean");
    fs::write(clean.join("a.txt"), "a\n").unwrap();
    git(&clean, &["init", "-q"]);
    git(&clean, &["add", "."]);
    git(&clean, &["commit", "-qm", "one"]);
    let dirty = world.folder("dirty");
    fs::write(dirty.join("a.txt"), "a\n").unwrap();
    git(&dirty, &["init", "-q"]);
    let stored = world.folder("stored");
    fs::create_dir_all(stored.join(".mindplace/log")).unwrap();

    for path in [&empty, &plain, &clean, &dirty, &stored] {
        let before = files(path);
        let had_git = path.join(".git").exists();
        let id = world.add(path);
        assert_eq!(world.project(&id)["state"], "registered");
        assert_eq!(files(path), before);
        assert_eq!(path.join(".git").exists(), had_git);
        // Nothing is served from a folder that is not initialized.
        assert!(world.public(&format!("/v1/projects/{id}")).0 >= 400);
    }
    assert!(!plain.join(".mindplace").exists());

    let (_, list) = world.public("/v1/workspace/projects");
    assert_eq!(list.as_array().unwrap().len(), 5);
    assert!(!list.to_string().contains("work"), "{list}");

    let file = plain.join("notes.txt");
    for bad in [
        json!("relative"),
        json!(plain),
        json!(plain.join("missing")),
        json!(file),
        json!(world.home()),
        json!(world.dir.path()),
    ] {
        world.refused("workspace/projects/add", json!({ "path": bad }));
    }

    // Writes need the owner token and the daemon's own origin.
    let body = json!({ "path": plain });
    for auth in [
        String::new(),
        "Authorization: Bearer wrong\r\n".to_owned(),
        format!(
            "Authorization: Bearer {}\r\nOrigin: https://example.test\r\n",
            world.token
        ),
    ] {
        assert_eq!(
            world
                .request("/v1/operator/workspace/projects/add", &auth, Some(&body))
                .0,
            403
        );
        assert_eq!(world.request("/v1/operator/agents", &auth, None).0, 403);
    }

    let id = world.get("workspace/projects")[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = files(&plain);
    world.post("workspace/projects/remove", json!({ "id": id }));
    assert_eq!(files(&plain), before);
    assert_eq!(world.get("workspace/projects").as_array().unwrap().len(), 4);
}

#[test]
fn a_login_stays_on_screen_and_belongs_to_the_mpw_profile() {
    let world = World::new();
    // A home without the folder of the earlier setup starts without a Claude account.
    assert!(world
        .get("agents")
        .as_array()
        .unwrap()
        .iter()
        .all(|account| account["provider"] != "claude"));
    let mine = world.profile_of("claude");
    let claude = wait_for(|| {
        let account = world.account(&mine);
        (account["state"] == "signed_out").then_some(account)
    });
    assert_eq!(claude["pending"], true, "{claude}");
    assert_eq!(claude["version"], "2.1.345");
    assert_eq!(claude["isolation"], "isolated");
    assert_eq!(world.agent("agy")["isolation"], "system");

    let (_, id) = world.ready("p");
    world.refused(
        "sessions/start",
        json!({ "project": id, "provider": "claude", "mode": "ask", "place": "worktree" }),
    );

    let terminal = world.sign_in("claude");
    assert!(world.public(&format!("/v1/pty/{terminal}")).0 >= 400);
    assert!(world
        .get("sessions")
        .as_array()
        .unwrap()
        .iter()
        .all(|session| session["id"] != terminal.as_str()));
    let agents = world.get("agents").to_string();
    for private in ["account@example.test", "Fixture Org"] {
        assert!(!agents.contains(private), "{agents}");
    }
    assert!(world
        .home()
        .join("agents/claude")
        .join(&mine)
        .join("fixture-login")
        .is_file());
    for secret in ["CODE-ONLY-ON-SCREEN", "owner-signs-in", "account@example"] {
        assert_eq!(holds(&world.home(), secret), None, "{secret}");
    }

    // A login whose page is gone does not stand in the way of the next one.
    let login = || {
        world.post("agents/login", json!({ "profile": mine }))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let abandoned = login();
    world.screen(&abandoned, "CODE-ONLY-ON-SCREEN");
    let next = login();
    assert_ne!(next, abandoned);
    world.screen(&next, "CODE-ONLY-ON-SCREEN");
    wait_for(|| {
        let chunk = world.get(&format!("terminal/{abandoned}?offset=0&wait_ms=200"));
        (chunk["alive"] == false).then_some(())
    });
    world.post("close", json!({ "dispatch": next }));

    let marker = world.dir.path().join("out/claude-elsewhere");
    fs::write(&marker, "").unwrap();
    let found = world.post("agents/refresh", json!({ "profile": mine }));
    assert_eq!(found["isolation"], "unknown", "{found}");
    fs::remove_file(&marker).unwrap();
    let found = world.post("agents/refresh", json!({ "profile": mine }));
    assert_eq!(found["isolation"], "isolated", "{found}");
    assert_eq!(found["state"], "ready", "{found}");

    world.sign_in("agy");
    let warning = world.refused("agents/logout", json!({ "profile": "system" }));
    assert!(warning.contains("whole system"), "{warning}");
    world.refused("agents/login", json!({ "profile": "../x" }));
    world.refused("agents/login", json!({ "provider": "claude" }));
    world.post("agents/logout", json!({ "profile": mine }));
    wait_for(|| (world.agent("claude")["state"] == "signed_out").then_some(()));
    assert_eq!(world.agent("agy")["state"], "ready");
}

#[test]
fn a_plain_folder_becomes_a_project_in_one_reviewed_commit() {
    let world = World::new();
    world.sign_in("claude");
    let path = world.folder("My App");
    fs::write(
        path.join("AGENTS.md"),
        "# Rules\n\nAlways run the tests.\nNever edit generated files.\n",
    )
    .unwrap();
    fs::write(path.join("CLAUDE.md"), "@docs/style.md\n").unwrap();
    fs::create_dir_all(path.join("docs")).unwrap();
    fs::write(path.join("docs/style.md"), "Use tabs.\n").unwrap();
    fs::create_dir_all(path.join("node_modules/x")).unwrap();
    fs::write(path.join("node_modules/x/i.js"), "x").unwrap();
    fs::write(path.join(".env"), "TOKEN=private\n").unwrap();
    fs::write(path.join("draft.txt"), "not yet\n").unwrap();
    fs::write(path.join("main.txt"), "main\n").unwrap();
    let before = files(&path);
    let id = world.add(&path);

    let survey = world.post("workspace/projects/init/survey", json!({ "id": id }));
    assert_eq!(survey["git"], "none");
    let found: Vec<_> = survey["rule_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["AGENTS.md", "CLAUDE.md", "docs/style.md"]);
    let listed = survey["commit_files"].to_string();
    assert!(listed.contains("main.txt") && listed.contains(".gitignore"));
    assert!(!listed.contains("node_modules") && !listed.contains(".env"));
    assert_eq!(files(&path), before, "a survey must not change the folder");
    assert!(!path.join(".git").exists());

    fs::write(
        world.dir.path().join("out/plan.json"),
        json!({
            "gitignore": survey["gitignore"],
            "exclude": ["./draft.txt", "ghost.txt"],
            "rules": [
                { "title": "Run the tests", "body": "Always run the tests.",
                  "source": { "path": "AGENTS.md", "start_line": 3, "end_line": 3 } },
                { "title": "Generated files", "body": "Never edit generated files.",
                  "source": { "path": "AGENTS.md", "start_line": 4, "end_line": 4 } },
                { "title": "Escape", "body": "From outside.",
                  "source": { "path": "../../user/gitconfig", "start_line": 1, "end_line": 1 } },
            ],
        })
        .to_string(),
    )
    .unwrap();
    let plan = world.post(
        "workspace/projects/init/plan",
        json!({ "id": id, "provider": "claude" }),
    );
    let terminal = plan["id"].as_str().unwrap();
    world.screen(terminal, "PLAN-WRITTEN");
    assert_eq!(world.project(&id)["state"], "initializing");
    let report = world.report(terminal);
    assert!(report.contains("arg=--permission-mode\narg=default\n"));
    let plan = world.get(&format!("workspace/projects/init/plan/{id}"));
    assert_eq!(plan["rules"].as_array().unwrap().len(), 2, "{plan}");
    assert_eq!(plan["problems"].as_array().unwrap().len(), 1);
    assert_eq!(plan["exclude"], json!(["draft.txt"]), "{plan}");
    assert_eq!(plan["exclude_unmatched"], json!(["ghost.txt"]), "{plan}");
    assert_eq!(files(&path), before, "a plan must not change the folder");

    let mut rule = plan["rules"][0].clone();
    rule.as_object_mut().unwrap().remove("problem");
    let apply = json!({
        "id": id,
        "gitignore": plan["gitignore"],
        "exclude": plan["exclude"],
        "rules": [rule],
    });
    world.refused("workspace/projects/init/apply", apply.clone());
    world.post("close", json!({ "dispatch": terminal }));
    wait_for(|| (world.session(terminal)["alive"] == false).then_some(()));

    let mut stale = apply.clone();
    stale["rules"][0]["source"]["sha256"] = json!("0".repeat(64));
    world.refused("workspace/projects/init/apply", stale);
    assert!(!path.join(".git").exists());

    world.post("workspace/projects/init/apply", apply);
    assert_eq!(world.project(&id)["state"], "ready");
    for (name, bytes) in &before {
        assert_eq!(&fs::read(path.join(name)).unwrap(), bytes, "{name}");
    }
    assert_eq!(git(&path, &["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(
        git(&path, &["log", "-1", "--format=%s|%an|%ae"]).trim(),
        "Initialize with Mind Place Workstation|Fixture Owner|owner@example.test"
    );
    assert_eq!(git(&path, &["remote"]), "");
    let tree = git(&path, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tree.contains("main.txt") && tree.contains(".mindplace/log/"));
    for left_out in ["draft.txt", "node_modules", ".env"] {
        assert!(!tree.contains(left_out), "{tree}");
    }
    assert_eq!(
        git(&path, &["status", "--porcelain"]).trim(),
        "?? draft.txt"
    );
    mpw_core::op_log::verify(&path, "HEAD").unwrap();

    let (_, project) = world.public(&format!("/v1/projects/{id}"));
    assert_eq!(project["id"], "my-app", "{project}");
    let chain = &project["chain"];
    assert_eq!(chain.as_array().unwrap().len(), 1, "{chain}");
    assert_eq!(chain[0]["title"], "Run the tests");
    assert_eq!(chain[0]["reason"], "diimpor dari AGENTS.md");
    assert_eq!(chain[0]["author"], "Human — Fixture Owner");
    let source = chain[0]["source"].as_str().unwrap();
    assert!(source.starts_with("AGENTS.md#L3-L3 sha256:"), "{source}");
    world.refused("workspace/projects/init/apply", json!({ "id": id }));
}

#[test]
fn what_the_owner_leaves_out_stays_out_however_it_is_written() {
    let world = World::new();
    let path = world.folder("left-out");
    fs::create_dir_all(path.join("private/deep")).unwrap();
    fs::create_dir_all(path.join("sub")).unwrap();
    for name in [
        "private/a.txt",
        "private/deep/b.txt",
        "sub/c.txt",
        "b.txt",
        "keep.txt",
    ] {
        fs::write(path.join(name), "x\n").unwrap();
    }
    let id = world.add(&path);
    world.post(
        "workspace/projects/init/apply",
        json!({ "id": id, "exclude": ["private/", "./b.txt", "sub\\c.txt"] }),
    );
    let tree = git(&path, &["ls-tree", "-r", "--name-only", "HEAD"]);
    let own: Vec<&str> = tree
        .lines()
        .filter(|name| !name.starts_with(".mindplace/"))
        .collect();
    assert_eq!(own, [".gitignore", "keep.txt"]);
}

/// Git cannot move a branch whose lock file is there, so the commit fails.
fn branch_lock(repository: &Path) -> PathBuf {
    repository.join("refs/heads/main.lock")
}

#[test]
fn a_file_left_out_after_a_failed_first_commit_is_not_committed() {
    let world = World::new();
    let template = world.dir.path().join("user/template");
    fs::create_dir_all(template.join("refs/heads")).unwrap();
    fs::write(branch_lock(&template), "").unwrap();
    let config = world.dir.path().join("user/gitconfig");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str(&format!(
        "[init]\n\ttemplateDir = {}\n\tdefaultBranch = main\n",
        template.display().to_string().replace('\\', "/")
    ));
    fs::write(&config, text).unwrap();

    let path = world.folder("retry");
    fs::write(path.join("a.txt"), "a\n").unwrap();
    fs::write(path.join("secret.txt"), "private\n").unwrap();
    let id = world.add(&path);
    world.refused("workspace/projects/init/apply", json!({ "id": id }));
    assert!(git(&path, &["diff", "--cached", "--name-only"]).contains("secret.txt"));

    fs::remove_file(branch_lock(&path.join(".git"))).unwrap();
    let survey = world.post("workspace/projects/init/survey", json!({ "id": id }));
    world.post(
        "workspace/projects/init/apply",
        json!({ "id": id, "exclude": ["secret.txt"] }),
    );
    let tree = git(&path, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(
        tree.contains("a.txt") && !tree.contains("secret.txt"),
        "{tree}"
    );
    // The store of the failed attempt goes in too, and the page had listed it.
    let mut listed: Vec<_> = survey["commit_files"].as_array().unwrap().clone();
    listed.retain(|file| file != "secret.txt");
    assert_eq!(json!(listed), json!(tree.lines().collect::<Vec<_>>()));
    assert_eq!(
        git(&path, &["status", "--porcelain"]).trim(),
        "?? secret.txt"
    );
}

#[test]
fn a_retry_commits_the_log_of_the_attempt_that_failed() {
    let world = World::new();
    let path = world.folder("again");
    fs::write(path.join("a.txt"), "a\n").unwrap();
    git(&path, &["init", "-q", "--initial-branch=main"]);
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "first"]);
    let id = world.add(&path);
    fs::write(branch_lock(&path.join(".git")), "").unwrap();
    world.refused("workspace/projects/init/apply", json!({ "id": id }));
    fs::remove_file(branch_lock(&path.join(".git"))).unwrap();
    world.post("workspace/projects/init/apply", json!({ "id": id }));
    assert_eq!(world.project(&id)["state"], "ready");
    let tree = git(&path, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(
        tree.contains(".mindplace/log/") && tree.contains(".mindplace/views/"),
        "{tree}"
    );
    assert_eq!(git(&path, &["status", "--porcelain"]).trim(), "");
}

#[test]
fn the_page_lists_the_store_files_a_retry_commits() {
    let world = World::new();
    let path = world.folder("ignored");
    fs::write(path.join(".gitignore"), ".mindplace/\n").unwrap();
    git(&path, &["init", "-q", "--initial-branch=main"]);
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "first"]);
    let id = world.add(&path);
    fs::write(branch_lock(&path.join(".git")), "").unwrap();
    world.refused("workspace/projects/init/apply", json!({ "id": id }));
    fs::remove_file(branch_lock(&path.join(".git"))).unwrap();

    let survey = world.post("workspace/projects/init/survey", json!({ "id": id }));
    world.post("workspace/projects/init/apply", json!({ "id": id }));
    let committed = git(&path, &["show", "--name-only", "--format=", "HEAD"]);
    let committed: Vec<_> = committed.lines().collect();
    assert_eq!(committed.len(), 3, "{committed:?}");
    assert_eq!(survey["commit_files"], json!(committed));
    assert_eq!(survey["commit_total"], 3);
}

#[test]
fn a_repository_with_open_work_gets_only_mpw_files_committed() {
    let world = World::new();
    let path = world.folder("repo");
    fs::write(path.join("a.txt"), "one\n").unwrap();
    fs::write(path.join(".gitignore"), "*.tmp\n").unwrap();
    git(&path, &["init", "-q"]);
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "first"]);
    let first = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("a.txt"), "two\n").unwrap();
    fs::write(path.join("staged.txt"), "staged\n").unwrap();
    git(&path, &["add", "staged.txt"]);
    fs::write(path.join("new.txt"), "new\n").unwrap();
    fs::write(path.join(".gitignore"), "*.tmp\n*.own\n").unwrap();
    let status = git(&path, &["status", "--porcelain"]);

    let id = world.add(&path);
    let survey = world.post("workspace/projects/init/survey", json!({ "id": id }));
    assert_eq!(survey["git"], "dirty");
    assert_eq!(survey["changes"], 4);
    world.post("workspace/projects/init/apply", json!({ "id": id }));

    assert_eq!(git(&path, &["rev-parse", "HEAD~1"]), first);
    let changed = git(&path, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(
        changed
            .lines()
            .all(|name| name == ".gitignore" || name.starts_with(".mindplace/")),
        "{changed}"
    );
    let ignored = git(&path, &["show", "HEAD:.gitignore"]);
    assert!(ignored.contains("/.mindplace/runtime/") && !ignored.contains("*.own"));
    assert!(fs::read_to_string(path.join(".gitignore"))
        .unwrap()
        .starts_with("*.tmp\n*.own\n"));
    assert_eq!(git(&path, &["status", "--porcelain"]), status);
    assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap(), "two\n");
}

#[test]
fn a_missing_git_identity_is_asked_for_and_never_invented() {
    let world = World::with(&[], false);
    assert!(!world.identity);
    let path = world.folder("anon");
    fs::write(path.join("a.txt"), "a\n").unwrap();
    let id = world.add(&path);
    let survey = world.post("workspace/projects/init/survey", json!({ "id": id }));
    assert_eq!(survey["identity"]["ready"], false);
    let message = world.refused("workspace/projects/init/apply", json!({ "id": id }));
    assert!(message.contains("identity"), "{message}");
    assert!(!path.join(".git").exists());
    world.post(
        "workspace/projects/init/apply",
        json!({ "id": id, "identity": { "name": "Typed Name", "email": "typed@example.test" } }),
    );
    assert_eq!(
        git(&path, &["log", "-1", "--format=%an|%ae"]).trim(),
        "Typed Name|typed@example.test"
    );
}

#[test]
fn sessions_run_the_official_program_with_the_mode_the_owner_chose() {
    let mut world = World::new();
    world.sign_in("claude");
    world.sign_in("agy");
    let (path, project) = world.ready("app");
    let start = |mode: &str, place: &str, provider: &str, confirm: bool| {
        json!({ "project": project, "provider": provider, "mode": mode, "place": place,
                "confirm_full_access": confirm, "cols": 100, "rows": 30 })
    };
    for (body, wanted) in [
        (start("full", "project", "claude", true), "worktree"),
        (start("full", "worktree", "claude", false), "confirmation"),
        (start("bypassPermissions", "worktree", "claude", true), ""),
    ] {
        let message = world.refused("sessions/start", body);
        assert!(message.contains(wanted), "{message}");
    }
    assert_eq!(world.get("sessions"), json!([]));
    assert!(!path.join(".mindplace/worktrees").exists());

    let claude = world.post("sessions/start", start("ask", "worktree", "claude", false));
    let claude = claude["id"].as_str().unwrap().to_owned();
    world.screen(&claude, "SESSION-READY");
    let report = world.report(&claude);
    assert!(report.contains("arg=--permission-mode\narg=default\n"));
    assert!(report.contains("worktrees"), "{report}");
    for leaked in ["fixture-oauth", "fixture-key", "fixture-auth"] {
        assert!(!report.contains(leaked), "{report}");
    }
    let config = report
        .lines()
        .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
        .unwrap();
    assert_eq!(
        fs::canonicalize(config).unwrap(),
        fs::canonicalize(
            world
                .home()
                .join("agents/claude")
                .join(world.profile_of("claude"))
        )
        .unwrap()
    );

    let agy = world.post(
        "sessions/start",
        start("auto_edit", "project", "agy", false),
    );
    let agy = agy["id"].as_str().unwrap().to_owned();
    world.screen(&agy, "SESSION-READY");
    let report = world.report(&agy);
    assert!(
        report.contains("arg=--mode\narg=accept-edits\n"),
        "{report}"
    );
    assert!(!report.contains("fixture-key"), "{report}");

    let full = world.post("sessions/start", start("full", "worktree", "claude", true));
    let full = full["id"].as_str().unwrap().to_owned();
    world.screen(&full, "SESSION-READY");
    assert!(world
        .report(&full)
        .contains("arg=--permission-mode\narg=bypassPermissions\n"));
    let ledger = world.get("ledger");
    let entry = ledger["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == full.as_str())
        .unwrap()
        .clone();
    assert_eq!(entry["mode"], "full");
    assert_eq!(entry["place"], "worktree");
    assert_eq!(entry["running"], true);

    world.refused("workspace/projects/remove", json!({ "id": project }));
    std::thread::sleep(Duration::from_millis(1100));
    world.typed(&claude, "ASK");
    wait_for(|| (world.session(&claude)["status"] == "waiting").then_some(()));
    // Since when it waits, not since when it runs.
    let waiting = world.session(&claude);
    let since = waiting["updated_at_ms"].as_i64().unwrap();
    assert!(since >= waiting["started_at_ms"].as_i64().unwrap() + 1000);
    let (_, home) = world.public("/v1/home");
    assert!(
        home["needs_you"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "session_waiting"
                && item["session"] == claude.as_str()
                && item["since_ms"] == since),
        "{home}"
    );
    world.typed(&claude, "EXIT");
    wait_for(|| (world.session(&claude)["status"] == "done").then_some(()));
    world.post("close", json!({ "dispatch": agy }));
    wait_for(|| (world.session(&agy)["alive"] == false).then_some(()));

    // Output of the session that is still running; the ledger counts up to here.
    world.typed(&full, "ASK");
    wait_for(|| (world.session(&full)["status"] == "waiting").then_some(()));
    let worked = world.session(&full);
    let worked =
        worked["updated_at_ms"].as_i64().unwrap() - worked["started_at_ms"].as_i64().unwrap();
    world.stop();
    std::thread::sleep(Duration::from_secs(3));
    world.start(&[]);
    assert_eq!(world.project(&project)["state"], "ready");
    let ledger = world.get("ledger");
    let entry = ledger["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == full.as_str())
        .unwrap();
    let duration = entry["duration_ms"].as_i64().unwrap();
    assert!(
        duration >= worked && duration < worked + 2000,
        "{duration} for {worked}: the time the app was closed is not work"
    );
    let lost = world.session(&full);
    assert_eq!(lost["status"], "failed");
    assert_eq!(lost["note"], "daemon_stopped");
    let kept = world.session(&claude);
    assert_eq!(kept["resumable"], true, "{kept}");
    world.screen(&claude, "BYE");
    world.refused("sessions/resume", json!({ "id": full }));
    world.post("sessions/resume", json!({ "id": claude }));
    wait_for(|| {
        world
            .report(&claude)
            .contains("arg=--resume\narg=fixture-sid-1\n")
            .then_some(())
    });
    world.post("close", json!({ "dispatch": claude }));
}

#[test]
fn rules_and_mcp_servers_are_changed_without_losing_what_was_there() {
    let world = World::new();
    let (path, id) = world.ready("rules");
    let create = format!("projects/{id}/rules/create");
    let update = format!("projects/{id}/rules/update");
    let new = json!({ "title": "Tabs", "body": "Use tabs.", "reason": "house style" });
    let mut dry = new.clone();
    dry["dry_run"] = json!(true);
    assert_eq!(world.post(&create, dry)["saved"], false);
    let chain = || world.public(&format!("/v1/projects/{id}")).1["chain"].clone();
    assert_eq!(chain(), json!([]));

    let first = world.post(&create, new);
    world.refused(
        &create,
        json!({ "title": "No reason", "body": "x", "reason": " " }),
    );
    world.refused(
        &update,
        json!({ "key": first["key"], "body": "Use spaces.", "reason": "" }),
    );
    let second = world.post(
        &update,
        json!({ "key": first["key"], "body": "Use spaces.", "reason": "new formatter" }),
    );
    assert_ne!(second["ruleset"], first["ruleset"]);
    let chain = chain();
    assert_eq!(chain.as_array().unwrap().len(), 2, "{chain}");
    let by = |key: &Value| {
        chain
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["key"] == *key)
            .cloned()
            .unwrap()
    };
    let (old, now) = (by(&first["key"]), by(&second["key"]));
    assert_eq!(old["effective"], false);
    assert_eq!(old["body"], "Use tabs.");
    assert_eq!(now["effective"], true);
    assert_eq!(now["body"], "Use spaces.");
    assert_eq!(now["reason"], "new formatter");
    assert_eq!(now["clause"], old["clause"]);
    assert_eq!(now["author"], "Human — Fixture Owner");
    world.refused(
        &update,
        json!({ "key": first["key"], "body": "Again.", "reason": "stale" }),
    );
    mpw_core::op_log::verify(&path, "HEAD").unwrap();

    fs::write(
        path.join(".mcp.json"),
        "{\"mcpServers\":{\"db\":{\"command\":\"run\",\"env\":{\"DB_PASS\":\"hidden-value\"}}}}",
    )
    .unwrap();
    // Only the servers of accounts that MPW has are listed.
    world.sign_in("claude");
    fs::write(
        world
            .home()
            .join("agents/claude")
            .join(world.profile_of("claude"))
            .join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"account@example.test"},"mcpServers":{"mine":{"url":"https://host/x","headers":{"Authorization":"hidden-value"}}}}"#,
    )
    .unwrap();
    let (_, view) = world.public(&format!("/v1/projects/{id}/connections"));
    let text = view.to_string();
    assert!(text.contains("DB_PASS") && text.contains("\"mine\""));
    assert!(!text.contains("hidden-value") && !text.contains("account@"));
    world.refused(
        &format!("projects/{id}/mcp/add"),
        json!({ "name": "x", "command": "y", "env": { "A": "b" } }),
    );
    world.post(
        &format!("projects/{id}/mcp/add"),
        json!({ "name": "docs", "command": "npx", "args": ["-y", "docs"] }),
    );
    let file = fs::read_to_string(path.join(".mcp.json")).unwrap();
    assert!(file.contains("hidden-value") && file.contains("\"docs\""));
    world.post(
        &format!("projects/{id}/mcp/remove"),
        json!({ "name": "docs" }),
    );
    assert!(!fs::read_to_string(path.join(".mcp.json"))
        .unwrap()
        .contains("\"docs\""));
}

#[test]
fn an_older_setup_without_a_log_still_has_to_be_initialized() {
    let old = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(old.path()).unwrap();
    let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
    fs::create_dir_all(root.join(".mindplace/log")).unwrap();
    fs::write(root.join(".mindplace/log/.gitkeep"), "").unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "old"]);

    let world = World::with(&["--project", root.to_str().unwrap()], true);
    let list = world.get("workspace/projects");
    assert_eq!(list[0]["state"], "registered", "{list}");
    let id = list[0]["id"].clone();
    world.post("workspace/projects/init/apply", json!({ "id": id }));
    assert_eq!(world.get("workspace/projects")[0]["state"], "ready");
}

#[test]
fn one_damaged_log_does_not_hide_the_other_projects() {
    let world = World::new();
    let (damaged, broken) = world.ready("damaged");
    let (_, healthy) = world.ready("healthy");
    assert_eq!(world.public("/v1/projects/healthy").0, 200);
    fs::write(
        damaged.join(".mindplace/log/01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl"),
        "not a record\n",
    )
    .unwrap();

    assert_eq!(world.project(&broken)["state"], "error");
    let (status, project) = world.public("/v1/projects/healthy");
    assert_eq!(status, 200, "{project}");
    assert_eq!(world.public(&format!("/v1/projects/{healthy}")).0, 200);
    // Asked for by itself, the damaged one says what is wrong with it.
    let (status, error) = world.public(&format!("/v1/projects/{broken}"));
    assert!(status >= 400, "{error}");
    assert!(
        !error.to_string().contains("no project with that id"),
        "{error}"
    );
    let (_, third) = world.ready("third");
    assert_eq!(world.project(&third)["state"], "ready");
}

#[test]
fn a_damaged_project_keeps_its_ids_while_others_are_set_up() {
    let mut world = World::new();
    let (first, _) = world.ready("one/garden");
    // A folder whose id is not its name, as after a rename.
    let (renamed, renamed_id) = world.ready("two/orchard");
    let renamed_log = fs::read_dir(renamed.join(".mindplace/log"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = fs::read_to_string(&renamed_log).unwrap();
    fs::write(&renamed_log, text.replace("orchard/", "meadow/")).unwrap();
    assert_eq!(world.public("/v1/projects/meadow").0, 200);
    // Of the first log nothing can be read; the second only has one bad file beside it.
    for log in fs::read_dir(first.join(".mindplace/log")).unwrap() {
        fs::write(log.unwrap().path(), "not a record\n").unwrap();
    }
    let bad = renamed.join(".mindplace/log/01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl");
    fs::write(&bad, "not a record\n").unwrap();
    // After a restart neither of the two opens at all.
    world.stop();
    world.start(&[]);

    for (folder, topic) in [("three/garden", "garden-2"), ("four/meadow", "meadow-2")] {
        let (_, id) = world.ready(folder);
        assert_eq!(world.project(&id)["topics"], json!([topic]));
    }
    fs::remove_file(bad).unwrap();
    assert_eq!(world.project(&renamed_id)["topics"], json!(["meadow"]));
}

#[test]
fn the_project_of_an_older_setup_joins_the_list_once() {
    let old = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(old.path()).unwrap();
    let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
    let log = root.join(".mindplace/log");
    fs::create_dir_all(&log).unwrap();
    fs::write(
        log.join("01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl"),
        include_str!("fixtures/sample-task.jsonl"),
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "old"]);

    let args = ["--project", root.to_str().unwrap()];
    let mut world = World::with(&args, true);
    let list = world.get("workspace/projects");
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["state"], "ready", "{list}");
    assert_eq!(world.public("/v1/projects/demo").0, 200);
    let id = list[0]["id"].clone();
    world.stop();
    world.start(&args);
    assert_eq!(world.get("workspace/projects")[0]["id"], id);
    world.post("workspace/projects/remove", json!({ "id": id }));
    world.stop();
    world.start(&args);
    assert_eq!(world.get("workspace/projects"), json!([]));
}

/// Two terminal logins, the way the owner's machine has them.
fn terminal_logins(world: &World) -> PathBuf {
    let user = world.dir.path().join("user");
    for (folder, settings) in [
        (".claude", false),
        (".claude-b", true),
        (".claude-empty", false),
    ] {
        fs::create_dir(user.join(folder)).unwrap();
        fs::write(user.join(folder).join("fixture-login"), "terminal").unwrap();
        if settings {
            fs::write(user.join(folder).join(".claude.json"), "{}").unwrap();
        }
    }
    fs::write(user.join(".claude-file"), "not a folder").unwrap();
    user
}

/// The folder each status question was asked about; `-` for no `CLAUDE_CONFIG_DIR`.
fn asked(world: &World) -> Vec<String> {
    fs::read_to_string(world.dir.path().join("out/status-calls.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn terminal_logins_are_found_and_offered_a_login_of_their_own() {
    let mut world = World::new();
    let user = terminal_logins(&world);
    let before = files(&user);
    fs::write(world.dir.path().join("out/status-calls.txt"), "").unwrap();

    // A login file nobody else may open does not stand in the way: MPW never opens one.
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(user.join(".claude-b/fixture-login"))
            .unwrap()
    };
    let found = world.post("agents/detect", json!({}));
    assert_eq!(
        found,
        json!([
            { "folder": ".claude", "suggested_label": "Claude A" },
            { "folder": ".claude-b", "suggested_label": "Claude B" },
        ])
    );
    #[cfg(windows)]
    drop(held);
    // Detection changes nothing by itself.
    assert_eq!(files(&user), before);
    let calls = asked(&world);
    assert_eq!(calls.len(), 2, "{calls:?}");
    // The daemon inherited `CLAUDE_CONFIG_DIR`; `.claude` is asked without it.
    assert!(calls.contains(&"-".to_owned()), "{calls:?}");
    assert!(
        calls
            .iter()
            .any(|call| Path::new(call) == user.join(".claude-b")),
        "{calls:?}"
    );

    fs::write(world.dir.path().join("out/status-calls.txt"), "").unwrap();
    let first = world.post(
        "agents/create",
        json!({ "provider": "claude", "label": "Claude A", "found_as": ".claude" }),
    );
    let second = world.post(
        "agents/create",
        json!({ "provider": "claude", "found_as": ".claude-b" }),
    );
    assert_eq!(first["found_as"], ".claude");
    // Not attached until it was signed in once.
    assert_eq!(first["pending"], true, "{first}");
    assert_eq!(first["enabled"], false, "{first}");
    assert_eq!(second["label"], "Claude B");
    let again = world.post(
        "agents/create",
        json!({ "provider": "claude", "found_as": ".claude-b" }),
    );
    assert_eq!(again["id"], second["id"]);
    for folder in [".claude-empty", ".claude-none", "..", "C:\\"] {
        world.refused(
            "agents/create",
            json!({ "provider": "claude", "found_as": folder }),
        );
    }
    let first = first["id"].as_str().unwrap().to_owned();
    let second = second["id"].as_str().unwrap().to_owned();
    assert_eq!(world.post("agents/detect", json!({})), json!([]));

    // Detaching an account nobody signed in to does not let "use again" attach it.
    let spare = world.post("agents/create", json!({ "provider": "claude" }));
    let spare = spare["id"].as_str().unwrap().to_owned();
    world.post("agents/disable", json!({ "profile": spare }));
    assert_eq!(world.account(&spare)["pending"], false);
    world.refused("agents/login", json!({ "profile": spare }));
    world.post("agents/enable", json!({ "profile": spare }));
    let again = world.account(&spare);
    assert_eq!(again["pending"], true, "{again}");
    assert_eq!(again["enabled"], false, "{again}");

    // Each login, and its logout, stays in MPW's own folders.
    world.sign_in_to(&first);
    world.sign_in_to(&second);
    assert_eq!(world.account(&first)["enabled"], true);
    for id in [&first, &second] {
        assert!(world
            .home()
            .join("agents/claude")
            .join(id)
            .join("fixture-login")
            .is_file());
    }
    world.post("agents/logout", json!({ "profile": first }));
    wait_for(|| (world.account(&first)["state"] == "signed_out").then_some(()));
    // One that was ready before comes back attached, signed in or not.
    world.post("agents/disable", json!({ "profile": first }));
    world.post("agents/enable", json!({ "profile": first }));
    assert_eq!(world.account(&first)["enabled"], true);
    assert_eq!(world.account(&second)["state"], "ready");
    for (name, content) in files(&user) {
        if name.ends_with("fixture-login") {
            assert_eq!(content, b"terminal", "{name}");
        }
    }
    let settings = user.join(".claude-b/.claude.json");
    assert_eq!(fs::read(settings).unwrap(), b"{}");

    // Names and detaching leave the folders alone.
    world.post(
        "agents/rename",
        json!({ "profile": second, "label": "  Work  " }),
    );
    assert_eq!(world.account(&second)["label"], "Work");
    world.refused("agents/rename", json!({ "profile": second, "label": "" }));
    world.post("agents/disable", json!({ "profile": second }));
    assert_eq!(world.account(&second)["enabled"], false);
    world.refused("agents/login", json!({ "profile": second }));
    world.stop();
    world.start(&[]);
    assert_eq!(world.account(&second)["label"], "Work");
    assert_eq!(world.account(&second)["enabled"], false);
    world.post("agents/setup/skip", json!({}));
    assert_eq!(world.get("workspace/settings")["setup_skipped"], true);
    world.post("agents/enable", json!({ "profile": second }));
    wait_for(|| (world.account(&second)["state"] == "ready").then_some(()));

    let everything = format!(
        "{}{}",
        world.get("agents"),
        fs::read_to_string(world.home().join("profiles.json")).unwrap()
    );
    for private in ["account@example.test", "Fixture Org"] {
        assert!(!everything.contains(private), "{everything}");
        assert_eq!(holds(&world.home(), private), None, "{private}");
    }
}

#[test]
fn every_session_runs_on_the_account_it_was_given_and_resumes_there() {
    let world = World::new();
    let user = terminal_logins(&world);
    world.sign_in("claude");
    let main = world.profile_of("claude");
    let second = world.post("agents/create", json!({ "provider": "claude" }));
    let second = second["id"].as_str().unwrap().to_owned();
    world.sign_in_to(&second);
    let (_, project) = world.ready("p");

    let start = |world: &World, profile: Option<&str>| {
        let mut body =
            json!({ "project": project, "provider": "claude", "mode": "ask", "place": "worktree" });
        if let Some(profile) = profile {
            body["profile"] = json!(profile);
        }
        world.try_post("sessions/start", body)
    };
    // Two accounts and no earlier choice: MPW does not pick one.
    let (status, answer) = start(&world, None);
    assert!(status >= 400, "{answer}");
    assert!(answer.to_string().contains("profile_required"), "{answer}");
    let (status, answer) = start(&world, Some("system"));
    assert!(status >= 400, "{answer}");

    let folder = |id: &str| fs::canonicalize(world.home().join("agents/claude").join(id)).unwrap();
    let used = |world: &World, session: &str| {
        let report = world.report(session);
        let value = report
            .lines()
            .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
            .unwrap()
            .to_owned();
        fs::canonicalize(value).unwrap()
    };
    let (status, first) = start(&world, Some(&main));
    assert_eq!(status, 200, "{first}");
    let first = first["id"].as_str().unwrap().to_owned();
    world.screen(&first, "SESSION-READY");
    assert_eq!(used(&world, &first), folder(&main));
    assert_eq!(world.project(&project)["last_profile"], main.as_str());

    // A login with a session alive is left alone, and the account stays attached.
    world.refused("agents/disable", json!({ "profile": main }));
    world.refused("agents/logout", json!({ "profile": main }));
    world.refused("agents/login", json!({ "profile": main }));

    let (status, other) = start(&world, Some(&second));
    assert_eq!(status, 200, "{other}");
    let other = other["id"].as_str().unwrap().to_owned();
    world.screen(&other, "SESSION-READY");
    assert_eq!(used(&world, &other), folder(&second));
    assert_eq!(world.project(&project)["last_profile"], second.as_str());
    assert_eq!(world.session(&first)["profile"]["id"], main.as_str());
    assert_eq!(world.session(&other)["profile"]["id"], second.as_str());

    // Without a choice, the one used last.
    let (status, third) = start(&world, None);
    assert_eq!(status, 200, "{third}");
    let third = third["id"].as_str().unwrap().to_owned();
    world.screen(&third, "SESSION-READY");
    assert_eq!(used(&world, &third), folder(&second));

    for id in [&first, &other, &third] {
        world.typed(id, "EXIT");
        wait_for(|| (world.session(id)["alive"] == false).then_some(()));
    }
    let ledger = world.get("ledger");
    let entry = ledger["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == first.as_str())
        .unwrap();
    assert_eq!(entry["profile"]["id"], main.as_str(), "{entry}");

    // A session for a task and a planning session run as the account that was named, too.
    let tasked = world.folder("tasked");
    fs::create_dir_all(tasked.join(".mindplace/log")).unwrap();
    fs::write(
        tasked.join(".mindplace/log/01ARZ3NDEKTSV4RRFFQ69G5F01.jsonl"),
        include_str!("fixtures/sample-task.jsonl"),
    )
    .unwrap();
    let tasked = world.add(&tasked);
    world.post("workspace/projects/init/apply", json!({ "id": tasked }));
    let task = world.post(
        "sessions/start",
        json!({ "project": tasked, "provider": "claude", "profile": second, "mode": "ask",
                "place": "worktree", "task": "demo/task/greeting", "checks": [{ "path": "greeting.txt" }] }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    world.screen(&task, "SESSION-READY");
    assert_eq!(used(&world, &task), folder(&second));
    assert_eq!(world.session(&task)["profile"]["id"], second.as_str());
    world.typed(&task, "EXIT");
    wait_for(|| (world.session(&task)["alive"] == false).then_some(()));
    assert_eq!(world.session(&task)["resumable"], true);
    fs::remove_file(world.dir.path().join("out").join(format!("{task}.txt"))).unwrap();
    let resumed = world.post("sessions/resume", json!({ "id": task }));
    let resumed = resumed["id"].as_str().unwrap().to_owned();
    assert_eq!(used(&world, &resumed), folder(&second));
    world.post("close", json!({ "dispatch": resumed }));
    wait_for(|| (world.session(&resumed)["alive"] == false).then_some(()));

    let planned = world.folder("planned");
    fs::write(planned.join("a.txt"), "a\n").unwrap();
    let planned = world.add(&planned);
    fs::write(world.dir.path().join("out/plan.json"), "{}").unwrap();
    let plan = world.post(
        "workspace/projects/init/plan",
        json!({ "id": planned, "provider": "claude", "profile": second }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    world.screen(&plan, "PLAN-WRITTEN");
    assert_eq!(used(&world, &plan), folder(&second));
    world.post("close", json!({ "dispatch": plan }));
    wait_for(|| (world.session(&plan)["alive"] == false).then_some(()));

    // Connections lists each account's own servers under its name.
    for (id, server) in [(&main, "first-one"), (&second, "second-one")] {
        fs::write(
            folder(id).join(".claude.json"),
            json!({ "mcpServers": { server: { "command": "run" } } }).to_string(),
        )
        .unwrap();
    }
    let (_, view) = world.public(&format!("/v1/projects/{project}/connections"));
    let view = view.to_string();
    for wanted in ["first-one", "second-one", "Claude A", "Claude B"] {
        assert!(view.contains(wanted), "{wanted}: {view}");
    }

    // The last choice is another account; the session goes back to its own.
    fs::remove_file(world.dir.path().join("out").join(format!("{first}.txt"))).unwrap();
    world.post("sessions/resume", json!({ "id": first }));
    assert_eq!(used(&world, &first), folder(&main));
    world.post("close", json!({ "dispatch": first }));
    wait_for(|| (world.session(&first)["alive"] == false).then_some(()));
    world.post("agents/disable", json!({ "profile": main }));
    world.refused("sessions/resume", json!({ "id": first }));
    let (status, answer) = start(&world, Some(&main));
    assert!(status >= 400, "{answer}");

    for (name, content) in files(&user) {
        if name.ends_with("fixture-login") {
            assert_eq!(content, b"terminal", "{name}");
        }
    }
}

#[test]
fn the_one_login_of_the_earlier_setup_is_taken_over_as_it_is() {
    // (signed in, damaged file, status that cannot be relied on)
    for (signed_in, damaged, unclear) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut world = World::new();
        world.stop();
        let old = world.home().join("agents/claude/default");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "{}").unwrap();
        if signed_in {
            fs::write(old.join("fixture-login"), "signed in").unwrap();
        }
        let file = world.home().join("profiles.json");
        if damaged {
            fs::write(&file, "{ not json").unwrap();
        } else {
            let _ = fs::remove_file(&file);
        }
        let elsewhere = world.dir.path().join("out/claude-elsewhere");
        if unclear {
            fs::write(&elsewhere, "").unwrap();
        }
        world.start(&[]);
        if damaged {
            let answer = world.refused("agents/detect", json!({}));
            assert!(answer.contains("profiles.json"), "{answer}");
            assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
            continue;
        }
        let account = wait_for(|| {
            let account = world.agent("claude");
            (account["state"] != "checking").then_some(account)
        });
        assert_eq!(account["id"], "default");
        assert_eq!(account["label"], "Claude (Mind Place)");
        assert_eq!(account["enabled"], signed_in, "{account}");
        assert_eq!(account["pending"], !signed_in, "{account}");
        if signed_in {
            let wanted = if unclear { "unknown" } else { "ready" };
            assert_eq!(account["state"], wanted, "{account}");
        }
        assert!(old.join("settings.json").is_file());
        assert_eq!(old.join("fixture-login").is_file(), signed_in);
        if !signed_in {
            // The first separate login takes the folder that nobody was signed in to.
            let claimed = world.post("agents/create", json!({ "provider": "claude" }));
            assert_eq!(claimed["id"], "default", "{claimed}");
            let next = world.post("agents/create", json!({ "provider": "claude" }));
            assert_ne!(next["id"], "default", "{next}");
        }
    }
}
