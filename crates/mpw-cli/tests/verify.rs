use mpw_core::{
    op_log::append_records,
    record::{key_from_title, CnfRecord, NodeKind},
};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

const SESSION_A: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const SESSION_B: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";

fn evidence() -> Value {
    json!([{"src": format!("src:v1:{}", "a".repeat(64)), "msg": 0,
        "span": [0, 4], "sha": format!("sha256:{}", "b".repeat(64))}])
}

fn upsert(title: &str) -> Value {
    json!({
        "op": "upsert", "key": key_from_title("project", NodeKind::Rule, title).unwrap(),
        "kind": "rule", "title": title, "summary": "A rule from a session.", "evidence": evidence()
    })
}

fn record(value: &Value) -> CnfRecord {
    CnfRecord::from_json_line(value.to_string().as_bytes()).unwrap()
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn setup(root: &Path) {
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "user.email", "mpw@example.test"]);
    git(root, &["config", "user.name", "MPW Test"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(root, &["commit", "--allow-empty", "-m", "Initial"]);
}

fn commit(root: &Path) {
    git(root, &["add", ".mindplace"]);
    git(root, &["commit", "-m", "Append session records"]);
}

fn mpw(root: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_mpw"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    let text = if output.status.success() {
        output.stdout
    } else {
        output.stderr
    };
    (output.status.success(), String::from_utf8(text).unwrap())
}

fn expect_mpw(root: &Path, args: &[&str], success: bool, message: &str) {
    let (ok, output) = mpw(root, args);
    assert_eq!(ok, success, "{output}");
    assert!(
        output.contains(message),
        "expected {message:?} in {output:?}"
    );
}

#[test]
fn verifies_append_but_rejects_stale_view_rewrites_truncation_and_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let first = record(&upsert("First rule"));
    let second = record(&upsert("Second rule"));
    append_records(root, SESSION_A, &[first]).unwrap();
    expect_mpw(root, &["views", "generate"], true, "Generated 1 session");
    commit(root);

    append_records(root, SESSION_A, &[second]).unwrap();
    expect_mpw(root, &["verify", "--base", "HEAD"], false, "out of sync");
    expect_mpw(root, &["views", "generate"], true, "2 records");
    expect_mpw(root, &["verify", "--base", "HEAD"], true, "2 records");
    let path = root.join(format!(".mindplace/log/{SESSION_A}.jsonl"));
    let original = fs::read(&path).unwrap();
    let rewritten = String::from_utf8(original)
        .unwrap()
        .replace("A rule from a session.", "Edited history.");
    fs::write(&path, rewritten).unwrap();
    expect_mpw(
        root,
        &["verify", "--base", "HEAD"],
        false,
        "append-only violation",
    );
    fs::write(&path, []).unwrap();
    expect_mpw(
        root,
        &["verify", "--base", "HEAD"],
        false,
        "append-only violation",
    );
    fs::remove_file(&path).unwrap();
    expect_mpw(root, &["verify", "--base", "HEAD"], false, "was removed");
}

#[test]
fn gate_rejects_missing_parents_and_accepts_a_parent_in_another_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let patch = json!({"op": "patch", "key": "project/rule/parent", "summary": "Revised.", "evidence": evidence(), "base_rev": 1});
    append_records(root, SESSION_A, &[record(&patch)]).unwrap();
    expect_mpw(
        root,
        &["verify", "--base", "HEAD"],
        false,
        "missing or unresolved parent project/rule/parent",
    );
    append_records(root, SESSION_B, &[record(&upsert("Parent"))]).unwrap();
    expect_mpw(root, &["views", "generate"], true, "2 records");
    expect_mpw(root, &["verify", "--base", "HEAD"], true, "2 records");
    let mut missing_revision = patch;
    missing_revision["base_rev"] = json!(4);
    append_records(root, SESSION_B, &[record(&missing_revision)]).unwrap();
    expect_mpw(root, &["verify", "--base", "HEAD"], false, "at revision 4");
}

#[test]
fn independent_session_branches_merge_without_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    setup(&root);
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    git(
        &root,
        &["worktree", "add", "-b", "session-a", a.to_str().unwrap()],
    );
    git(
        &root,
        &["worktree", "add", "-b", "session-b", b.to_str().unwrap()],
    );
    std::thread::scope(|scope| {
        for (path, session, title) in [
            (&a, SESSION_A, "First rule"),
            (&b, SESSION_B, "Second rule"),
        ] {
            scope.spawn(move || {
                append_records(path, session, &[record(&upsert(title))]).unwrap();
                expect_mpw(path, &["views", "generate"], true, "1 record");
                commit(path);
            });
        }
    });
    git(&root, &["merge", "--no-edit", "session-a"]);
    git(&root, &["merge", "--no-edit", "session-b"]);
    expect_mpw(
        &root,
        &["verify", "--base", "HEAD^"],
        true,
        "2 sessions, 2 records",
    );
}

#[test]
fn record_gate_rejects_invalid_wire_shapes_and_limits() {
    let valid = upsert("Rule one");
    assert_eq!(
        key_from_title("project", NodeKind::Rule, "  Rule one ").unwrap(),
        "project/rule/rule-one"
    );
    let non_ascii = key_from_title("project", NodeKind::Rule, "規則").unwrap();
    assert_eq!(
        non_ascii,
        key_from_title("project", NodeKind::Rule, "規則").unwrap()
    );
    assert_ne!(
        non_ascii,
        key_from_title("project", NodeKind::Rule, "作業").unwrap()
    );
    assert!(matches!(record(&valid), CnfRecord::Upsert { .. }));
    for (field, invalid) in [
        ("unexpected", json!(true)),
        ("base_rev", json!(-1)),
        ("key", json!("project/task/wrong-kind")),
        ("kind", json!("unknown")),
        ("evidence", json!([])),
        ("attrs", json!({"nested": {"child": true}})),
        ("body", json!("é".repeat(2049))),
        ("title", json!("t".repeat(121))),
    ] {
        let mut invalid_record = valid.clone();
        invalid_record[field] = invalid;
        assert!(
            CnfRecord::from_json_line(invalid_record.to_string().as_bytes()).is_err(),
            "{field}"
        );
    }
    let mut padded = valid.to_string().into_bytes();
    padded.resize(8193, b' ');
    assert!(CnfRecord::from_json_line(&padded).is_err());
}

#[test]
fn cyclic_supersedes_without_a_parent_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    for (title, parent, session) in [
        ("First", "project/rule/second", SESSION_A),
        ("Second", "project/rule/first", SESSION_B),
    ] {
        let mut item = upsert(title);
        item["op"] = json!("supersede");
        item["supersedes"] = json!(parent);
        append_records(root, session, &[record(&item)]).unwrap();
    }
    expect_mpw(
        root,
        &["verify", "--base", "HEAD"],
        false,
        "missing or unresolved parent",
    );
}
