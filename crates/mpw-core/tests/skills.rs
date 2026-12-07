//! `MPW-WP15` acceptance: registry fetch (HTTP + commit-pinned Git), `skills.lock` pinning,
//! diff preview before install/update, trusted labels, per-project install with per-task
//! worktree isolation across agent locations, and skill recommendation with reasons.

use mpw_core::llm::{LlmRequest, LlmResponse};
use mpw_core::op_log;
use mpw_core::record::CnfRecord;
use mpw_core::skills::{
    activate_skill_for_task, deactivate_skill_for_task, install_or_update_skill,
    preview_skill_diff, recommend_skills_heuristic, recommend_skills_with_llm, set_skill_trust,
    sync_task_skills_to_worktree, verify_installed_skill, DiffKind, RegistryIndex, SkillAgent,
    SkillsLock, TrustLabel, SKILLS_DIR, SKILLS_LOCK_FILE,
};
use mpw_core::{LlmClient, PortHealth, PortKind, Result, SqliteStore};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn create_git_skill_repo() -> (TempDir, String, String) {
    let repo = TempDir::new().unwrap();
    git(repo.path(), &["init", "--initial-branch=main"]);
    let skill_dir = repo.path().join("skills/rust-audit");
    fs::create_dir_all(skill_dir.join("refs")).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: rust-audit\n---\nCheck unsafe_code and clippy warnings.\n",
    )
    .unwrap();
    fs::write(skill_dir.join("refs/checklist.md"), "- Check Cargo.lock\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=MPW Test",
            "-c",
            "user.email=mpw@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "v1",
        ],
    );
    let commit_v1 = git(repo.path(), &["rev-parse", "HEAD"]);

    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: rust-audit\n---\nCheck unsafe_code, clippy warnings, and --locked tests.\n",
    )
    .unwrap();
    git(repo.path(), &["add", "."]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=MPW Test",
            "-c",
            "user.email=mpw@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "v2",
        ],
    );
    let commit_v2 = git(repo.path(), &["rev-parse", "HEAD"]);
    (repo, commit_v1, commit_v2)
}

fn serve_json_once(body: String) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    });
    (format!("http://{addr}/registry.json"), handle)
}

fn sample_project() -> (TempDir, SqliteStore) {
    let dir = TempDir::new().unwrap();
    let ev = json!([{
        "src": format!("src:v1:{}", "a".repeat(64)),
        "msg": 0,
        "span": [0, 8],
        "sha": format!("sha256:{}", "b".repeat(64)),
    }]);
    let records: Vec<CnfRecord> = vec![
        serde_json::from_value(json!({
            "op": "upsert",
            "key": "demo/task/rust-audit-task",
            "kind": "task",
            "title": "Audit Rust crates for clippy and unsafe code",
            "summary": "Review Cargo.lock and crate safety rules.",
            "attrs": { "status": "ready", "kind": "rust", "paths": "crates/" },
            "evidence": ev,
            "base_rev": 0
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "op": "upsert",
            "key": "demo/task/sql-task",
            "kind": "task",
            "title": "Optimize SQLite query indexes",
            "summary": "Tune projection SQL queries.",
            "attrs": { "status": "ready", "kind": "sql", "paths": "crates/mpw-core/src/store.rs" },
            "evidence": ev,
            "base_rev": 0
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "op": "upsert",
            "key": "demo/task/plain-task",
            "kind": "task",
            "title": "Update README wording",
            "summary": "Plain docs task with no selected skills.",
            "attrs": { "status": "ready" },
            "evidence": ev,
            "base_rev": 0
        }))
        .unwrap(),
    ];
    op_log::append_records(dir.path(), SESSION, &records).unwrap();
    let mut store = SqliteStore::open_in_memory().unwrap();
    store.rebuild(dir.path()).unwrap();
    (dir, store)
}

#[test]
fn registry_fetch_commit_pin_diff_before_install_update_and_trust_labels() {
    let (repo, commit_v1, commit_v2) = create_git_skill_repo();
    let (project, _) = sample_project();

    let registry_v1_json = json!({
        "schema_version": 1,
        "registry": "open-skills",
        "trusted_publishers": ["anthropics"],
        "skills": [
            {
                "name": "rust-audit",
                "publisher": "anthropics",
                "description": "Audit Rust crates for clippy warnings and unsafe code",
                "tags": ["rust", "clippy", "security"],
                "repo": repo.path().to_str().unwrap(),
                "subpath": "skills/rust-audit",
                "commit": commit_v1,
                "trusted": false
            },
            {
                "name": "sql-tune",
                "publisher": "community-dev",
                "description": "Tune SQLite indexes and query plans",
                "tags": ["sql", "sqlite"],
                "commit": "1".repeat(40),
                "trusted": false,
                "files": [
                    { "path": "SKILL.md", "content": "---\nname: sql-tune\n---\nCheck EXPLAIN QUERY PLAN.\n" }
                ]
            }
        ]
    })
    .to_string();

    // Fetch over real loopback HTTP registry.
    let (url, server) = serve_json_once(registry_v1_json);
    let reg_v1 = RegistryIndex::fetch(&url).unwrap();
    server.join().unwrap();

    // Search respects trusted_only and publisher trust inheritance.
    let trusted_hits = reg_v1.search(None, true);
    assert_eq!(trusted_hits.len(), 1);
    assert_eq!(trusted_hits[0].name, "rust-audit");
    assert_eq!(trusted_hits[0].trust_label, TrustLabel::Trusted);

    // Preview diff before install touches NOTHING on disk.
    let dry = install_or_update_skill(project.path(), &reg_v1, "rust-audit", false).unwrap();
    assert!(!dry.is_update);
    assert!(dry.trusted);
    assert!(dry.has_changes);
    assert!(dry.files.iter().any(|f| f.path == "SKILL.md"
        && f.kind == DiffKind::Added
        && f.unified_diff.contains("+Check unsafe_code")));
    assert!(!project.path().join(SKILLS_DIR).exists());
    assert!(!project.path().join(SKILLS_LOCK_FILE).exists());

    // Apply install -> writes .mindplace/skills/rust-audit and pins commit_v1 in skills.lock.
    let installed = install_or_update_skill(project.path(), &reg_v1, "rust-audit", true).unwrap();
    assert_eq!(installed.target_commit, commit_v1);
    let lock = SkillsLock::load(project.path()).unwrap();
    assert_eq!(lock.skills["rust-audit"].commit, commit_v1);
    assert!(lock.skills["rust-audit"].trusted);
    verify_installed_skill(project.path(), "rust-audit").unwrap();

    // Update registry to commit_v2 and preview diff BEFORE applying update.
    let mut reg_v2 = reg_v1.clone();
    reg_v2.skills[0].commit = commit_v2.clone();
    let (update_preview, _) = preview_skill_diff(project.path(), &reg_v2, "rust-audit").unwrap();
    assert!(update_preview.is_update);
    assert_eq!(
        update_preview.previous_commit.as_deref(),
        Some(commit_v1.as_str())
    );
    assert_eq!(update_preview.target_commit, commit_v2);
    let skill_md = update_preview
        .files
        .iter()
        .find(|f| f.path == "SKILL.md")
        .unwrap();
    assert_eq!(skill_md.kind, DiffKind::Modified);
    assert!(skill_md.unified_diff.contains("--locked tests"));

    // Apply update and verify lockfile now pins commit_v2.
    install_or_update_skill(project.path(), &reg_v2, "rust-audit", true).unwrap();
    let lock = SkillsLock::load(project.path()).unwrap();
    assert_eq!(lock.skills["rust-audit"].commit, commit_v2);

    // Trust label management on community skill + tamper detection.
    install_or_update_skill(project.path(), &reg_v2, "sql-tune", true).unwrap();
    assert_eq!(
        SkillsLock::load(project.path()).unwrap().skills["sql-tune"].trust_label,
        TrustLabel::Community
    );
    let promoted = set_skill_trust(project.path(), "sql-tune", TrustLabel::Trusted).unwrap();
    assert!(promoted.trusted);

    // Tampering with installed file fails verification against skills.lock digest.
    fs::write(
        project.path().join(SKILLS_DIR).join("sql-tune/SKILL.md"),
        "tampered\n",
    )
    .unwrap();
    let err = verify_installed_skill(project.path(), "sql-tune").unwrap_err();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");
}

#[test]
fn installed_skills_are_active_only_in_the_task_worktree_that_selected_them() {
    let (project, _) = sample_project();
    let registry = RegistryIndex::from_json(
        &json!({
            "schema_version": 1,
            "registry": "local-test",
            "trusted_publishers": ["mpw"],
            "skills": [
                {
                    "name": "rust-audit",
                    "publisher": "mpw",
                    "description": "Rust audit",
                    "tags": ["rust"],
                    "commit": "a".repeat(40),
                    "files": [
                        { "path": "SKILL.md", "content": "---\nname: rust-audit\n---\nRust audit.\n" }
                    ]
                },
                {
                    "name": "sql-tune",
                    "publisher": "mpw",
                    "description": "SQL tuning",
                    "tags": ["sql"],
                    "commit": "b".repeat(40),
                    "files": [
                        { "path": "SKILL.md", "content": "---\nname: sql-tune\n---\nSQL tune.\n" }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    // Install BOTH skills per project.
    install_or_update_skill(project.path(), &registry, "rust-audit", true).unwrap();
    install_or_update_skill(project.path(), &registry, "sql-tune", true).unwrap();

    // Activate rust-audit ONLY for task A, sql-tune ONLY for task B, and NONE for task C.
    activate_skill_for_task(project.path(), "demo/task/rust-audit-task", "rust-audit").unwrap();
    activate_skill_for_task(project.path(), "demo/task/sql-task", "sql-tune").unwrap();

    let wt_a = TempDir::new().unwrap();
    let wt_b = TempDir::new().unwrap();
    let wt_c = TempDir::new().unwrap();

    sync_task_skills_to_worktree(
        project.path(),
        wt_a.path(),
        "demo/task/rust-audit-task",
        &[],
        &SkillAgent::ALL,
    )
    .unwrap();
    sync_task_skills_to_worktree(
        project.path(),
        wt_b.path(),
        "demo/task/sql-task",
        &[],
        &SkillAgent::ALL,
    )
    .unwrap();
    sync_task_skills_to_worktree(
        project.path(),
        wt_c.path(),
        "demo/task/plain-task",
        &[],
        &SkillAgent::ALL,
    )
    .unwrap();

    // Worktree A has ONLY rust-audit in both Claude and Codex/agy agent locations.
    assert!(wt_a
        .path()
        .join(".claude/skills/rust-audit/SKILL.md")
        .is_file());
    assert!(wt_a
        .path()
        .join(".agents/skills/rust-audit/SKILL.md")
        .is_file());
    assert!(!wt_a.path().join(".claude/skills/sql-tune").exists());
    assert!(!wt_a.path().join(".agents/skills/sql-tune").exists());

    // Worktree B has ONLY sql-tune.
    assert!(wt_b
        .path()
        .join(".claude/skills/sql-tune/SKILL.md")
        .is_file());
    assert!(wt_b
        .path()
        .join(".agents/skills/sql-tune/SKILL.md")
        .is_file());
    assert!(!wt_b.path().join(".claude/skills/rust-audit").exists());
    assert!(!wt_b.path().join(".agents/skills/rust-audit").exists());

    // Worktree C has NO active skills.
    assert!(!wt_c.path().join(".claude/skills").exists());
    assert!(!wt_c.path().join(".agents/skills").exists());

    // Main project checkout is NEVER polluted with agent skill directories.
    assert!(!project.path().join(".claude/skills").exists());
    assert!(!project.path().join(".agents/skills").exists());

    // Refuses to sync directly into the main checkout.
    let err = sync_task_skills_to_worktree(
        project.path(),
        project.path(),
        "demo/task/rust-audit-task",
        &[],
        &[SkillAgent::Claude],
    )
    .unwrap_err();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");

    // Deactivating removes the skill from that worktree on next sync.
    deactivate_skill_for_task(project.path(), "demo/task/rust-audit-task", "rust-audit").unwrap();
    sync_task_skills_to_worktree(
        project.path(),
        wt_a.path(),
        "demo/task/rust-audit-task",
        &[],
        &SkillAgent::ALL,
    )
    .unwrap();
    assert!(!wt_a.path().join(".claude/skills/rust-audit").exists());
    assert!(!wt_a.path().join(".agents/skills/rust-audit").exists());
}

struct MockRecommender(Value);

impl LlmClient for MockRecommender {
    fn adapter_name(&self) -> &'static str {
        "mock-recommender"
    }

    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::LlmClient, self.adapter_name()))
    }

    fn complete(&self, _request: &LlmRequest) -> Result<LlmResponse> {
        Ok(LlmResponse {
            text: self.0.to_string(),
            model: "haiku-test".into(),
            provider: "mock".into(),
            structured: Some(self.0.clone()),
            usage: None,
        })
    }
}

#[test]
fn skill_recommender_explains_reasons_via_heuristic_and_llm() {
    let (project, store) = sample_project();
    let registry = RegistryIndex::from_json(
        &json!({
            "schema_version": 1,
            "registry": "open-skills",
            "trusted_publishers": ["anthropics"],
            "skills": [
                {
                    "name": "rust-audit",
                    "publisher": "anthropics",
                    "description": "Audit Rust crates for clippy warnings and unsafe code",
                    "tags": ["rust", "clippy", "unsafe"],
                    "commit": "a".repeat(40),
                    "files": [
                        { "path": "SKILL.md", "content": "---\nname: rust-audit\n---\nRust audit.\n" }
                    ]
                },
                {
                    "name": "sql-tune",
                    "publisher": "community",
                    "description": "Tune SQLite indexes and query plans",
                    "tags": ["sql", "sqlite"],
                    "commit": "b".repeat(40),
                    "files": [
                        { "path": "SKILL.md", "content": "---\nname: sql-tune\n---\nSQL tune.\n" }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    install_or_update_skill(project.path(), &registry, "rust-audit", true).unwrap();
    let lock = SkillsLock::load(project.path()).unwrap();
    let rust_task = store.node("demo/task/rust-audit-task").unwrap().unwrap();

    // Heuristic recommender ranks rust-audit first with concrete reasons.
    let heur = recommend_skills_heuristic(&rust_task, &lock, Some(&registry), 3);
    assert_eq!(heur.recommendations[0].name, "rust-audit");
    assert!(heur.recommendations[0].already_installed);
    assert!(heur.recommendations[0].reason.contains("rust"));

    // LLM recommender validates catalog membership and reasons.
    let llm_ok = MockRecommender(json!({
        "recommendations": [
            {
                "name": "rust-audit",
                "reason": "Task audits Rust crates for clippy hygiene and unsafe code.",
                "confidence": 0.94
            }
        ]
    }));
    let report =
        recommend_skills_with_llm(&llm_ok, &rust_task, &lock, Some(&registry), None, 3).unwrap();
    assert_eq!(report.recommendations.len(), 1);
    assert_eq!(report.recommendations[0].name, "rust-audit");
    assert!(report.recommendations[0].reason.contains("clippy"));

    // Hallucinated skill names are rejected.
    let llm_bad = MockRecommender(json!({
        "recommendations": [
            { "name": "nonexistent-skill", "reason": "made up", "confidence": 0.9 }
        ]
    }));
    let err = recommend_skills_with_llm(&llm_bad, &rust_task, &lock, Some(&registry), None, 3)
        .unwrap_err();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");
}
