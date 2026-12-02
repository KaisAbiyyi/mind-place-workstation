//! `MPW-WP07`: compiled context is written to a worktree without touching files that MPW
//! did not write.

use mpw_core::compiler::{FileMode, GeneratedFile};
use mpw_core::materialize::{clean, collect_assets, materialize};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn file(path: &str, content: &str) -> GeneratedFile {
    GeneratedFile {
        path: path.to_owned(),
        content: content.as_bytes().to_vec(),
        mode: FileMode::Whole,
    }
}

fn block(content: &str) -> GeneratedFile {
    GeneratedFile {
        path: "AGENTS.md".to_owned(),
        content: format!("<!-- mpw:begin v1 -->\n{content}\n<!-- mpw:end -->\n").into_bytes(),
        mode: FileMode::Block,
    }
}

fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

fn code<T: std::fmt::Debug>(result: mpw_core::Result<T>) -> &'static str {
    result.expect_err("expected an error").code()
}

#[test]
fn files_are_written_once_and_left_alone_when_nothing_changed() {
    let dir = TempDir::new().unwrap();
    let files = [
        file(".claude/rules/mpw.md", "one\n"),
        file("a/b/two.md", "two\n"),
    ];
    let first = materialize(dir.path(), &files).unwrap();
    assert_eq!(first.written.len(), 2);
    assert_eq!(read(dir.path(), ".claude/rules/mpw.md"), "one\n");

    let again = materialize(dir.path(), &files).unwrap();
    assert!(again.written.is_empty());
    assert_eq!(again.unchanged.len(), 2);

    let changed = materialize(
        dir.path(),
        &[file(".claude/rules/mpw.md", "uno\n"), files[1].clone()],
    )
    .unwrap();
    assert_eq!(changed.written, [".claude/rules/mpw.md"]);
    assert_eq!(read(dir.path(), ".claude/rules/mpw.md"), "uno\n");
}

#[test]
fn a_file_mpw_did_not_write_is_never_overwritten() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), ".mcp.json", "{\"mine\": true}\n");
    let err = materialize(
        dir.path(),
        &[file("fresh.md", "x\n"), file(".mcp.json", "{}\n")],
    )
    .unwrap_err();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");
    assert!(err.to_string().contains(".mcp.json"), "{err}");
    // Nothing was written, not even the file that had no conflict.
    assert!(!dir.path().join("fresh.md").exists());
    assert_eq!(read(dir.path(), ".mcp.json"), "{\"mine\": true}\n");

    // The same content is not a conflict.
    write(dir.path(), "same.md", "x\n");
    materialize(dir.path(), &[file("same.md", "x\n")]).unwrap();
}

#[test]
fn an_edited_generated_file_is_kept_and_blocks_regeneration() {
    let dir = TempDir::new().unwrap();
    materialize(dir.path(), &[file("g.md", "v1\n"), file("h.md", "v1\n")]).unwrap();
    write(dir.path(), "g.md", "my edit\n");

    let err = materialize(dir.path(), &[file("g.md", "v2\n"), file("h.md", "v2\n")]).unwrap_err();
    assert!(err.to_string().contains("g.md"), "{err}");
    assert_eq!(read(dir.path(), "h.md"), "v1\n");

    // Dropping it from the output leaves the edited file in place.
    let report = materialize(dir.path(), &[file("h.md", "v2\n")]).unwrap();
    assert_eq!(report.kept_edited, ["g.md"]);
    assert_eq!(read(dir.path(), "g.md"), "my edit\n");
}

#[test]
fn files_that_are_no_longer_generated_are_removed_with_their_empty_folders() {
    let dir = TempDir::new().unwrap();
    materialize(
        dir.path(),
        &[
            file(".claude/skills/s/SKILL.md", "s\n"),
            file("keep.md", "k\n"),
        ],
    )
    .unwrap();
    let report = materialize(dir.path(), &[file("keep.md", "k\n")]).unwrap();
    assert_eq!(report.removed, [".claude/skills/s/SKILL.md"]);
    assert!(!dir.path().join(".claude").exists());
    assert!(dir.path().join("keep.md").exists());

    let report = clean(dir.path()).unwrap();
    assert_eq!(report.removed, ["keep.md"]);
    assert!(!dir.path().join("keep.md").exists());
}

#[test]
fn only_the_marked_block_of_a_shared_file_belongs_to_mpw() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "AGENTS.md", "# Project rules\n\nBe kind.\n");
    materialize(dir.path(), &[block("first")]).unwrap();
    let text = read(dir.path(), "AGENTS.md");
    assert!(text.starts_with("# Project rules\n\nBe kind.\n\n<!-- mpw:begin"));
    assert!(text.contains("first"));

    materialize(dir.path(), &[block("second")]).unwrap();
    let text = read(dir.path(), "AGENTS.md");
    assert!(text.contains("second") && !text.contains("first"));
    assert_eq!(text.matches("mpw:begin").count(), 1);

    let again = materialize(dir.path(), &[block("second")]).unwrap();
    assert_eq!(again.unchanged, ["AGENTS.md"]);

    // The user's text around the block stays, even when they edit it.
    write(
        dir.path(),
        "AGENTS.md",
        &text.replace("Be kind.", "Be very kind."),
    );
    clean(dir.path()).unwrap();
    assert_eq!(
        read(dir.path(), "AGENTS.md"),
        "# Project rules\n\nBe very kind.\n"
    );
}

#[test]
fn a_file_made_only_for_the_block_is_removed_with_it() {
    let dir = TempDir::new().unwrap();
    materialize(dir.path(), &[block("only")]).unwrap();
    assert!(dir.path().join("AGENTS.md").exists());
    clean(dir.path()).unwrap();
    assert!(!dir.path().join("AGENTS.md").exists());
}

#[test]
fn a_block_edited_by_hand_is_not_removed() {
    let dir = TempDir::new().unwrap();
    materialize(dir.path(), &[block("only")]).unwrap();
    write(
        dir.path(),
        "AGENTS.md",
        &read(dir.path(), "AGENTS.md").replace("only", "changed by a person"),
    );
    let report = clean(dir.path()).unwrap();
    assert_eq!(report.kept_edited, ["AGENTS.md"]);
    assert!(read(dir.path(), "AGENTS.md").contains("changed by a person"));
}

#[test]
fn broken_markers_are_refused() {
    let dir = TempDir::new().unwrap();
    write(dir.path(), "AGENTS.md", "<!-- mpw:begin v1 -->\nno end\n");
    assert_eq!(
        code(materialize(dir.path(), &[block("x")])),
        "MPW_CONTRACT_VIOLATION"
    );
    write(
        dir.path(),
        "AGENTS.md",
        "<!-- mpw:begin v1 -->\na\n<!-- mpw:end -->\n<!-- mpw:begin v1 -->\nb\n<!-- mpw:end -->\n",
    );
    assert_eq!(
        code(materialize(dir.path(), &[block("x")])),
        "MPW_CONTRACT_VIOLATION"
    );
}

#[test]
fn unsafe_paths_are_refused() {
    let dir = TempDir::new().unwrap();
    for path in [
        "../escape.md",
        "/abs.md",
        "a/../../b.md",
        "",
        "a\\b.md",
        "c:/x.md",
        "a//b.md/..",
    ] {
        assert_eq!(
            code(materialize(dir.path(), &[file(path, "x")])),
            "MPW_CONTRACT_VIOLATION",
            "{path:?}"
        );
    }
    assert_eq!(
        code(materialize(
            dir.path(),
            &[file("a.md", "1"), file("a.md", "2")]
        )),
        "MPW_CONTRACT_VIOLATION"
    );
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_in_the_way_is_refused() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join(".claude")).unwrap();
    assert_eq!(
        code(materialize(
            dir.path(),
            &[file(".claude/rules/mpw.md", "x")]
        )),
        "MPW_CONTRACT_VIOLATION"
    );
    assert!(!outside.path().join("rules").exists());
}

fn skills_root() -> TempDir {
    let root = TempDir::new().unwrap();
    write(
        root.path(),
        ".mindplace/skills/rust-style/SKILL.md",
        "---\nname: rust-style\n---\nBody\n",
    );
    write(
        root.path(),
        ".mindplace/skills/rust-style/refs/more.md",
        "more\n",
    );
    write(
        root.path(),
        ".mindplace/skills/empty/notes.md",
        "no skill file\n",
    );
    write(
        root.path(),
        ".mindplace/mcp/files.json",
        "{\"command\": \"files-server\"}",
    );
    write(
        root.path(),
        ".mindplace/mcp/db.json",
        "{\"command\": \"db-server\"}",
    );
    write(root.path(), ".mindplace/mcp/bad.json", "[1]");
    root
}

#[test]
fn skills_and_servers_are_copied_for_the_agent_that_reads_them() {
    let root = skills_root();
    let names = |files: &[GeneratedFile]| -> Vec<String> {
        files.iter().map(|file| file.path.clone()).collect()
    };
    let claude = collect_assets(
        root.path(),
        true,
        &["rust-style".to_owned()],
        &["files".to_owned(), "db".to_owned()],
    )
    .unwrap();
    assert_eq!(
        names(&claude),
        [
            ".claude/skills/rust-style/SKILL.md",
            ".claude/skills/rust-style/refs/more.md",
            ".mcp.json"
        ]
    );
    let servers: serde_json::Value = serde_json::from_slice(&claude[2].content).unwrap();
    assert_eq!(servers["mcpServers"]["db"]["command"], "db-server");
    assert_eq!(servers["mcpServers"]["files"]["command"], "files-server");

    let codex = collect_assets(
        root.path(),
        false,
        &["rust-style".to_owned()],
        &["files".to_owned()],
    )
    .unwrap();
    assert_eq!(names(&codex)[0], ".agents/skills/rust-style/SKILL.md");
    assert_eq!(codex.len(), 2, "no MCP file for Codex in v1");

    let out = TempDir::new().unwrap();
    materialize(out.path(), &claude).unwrap();
    assert_eq!(
        read(out.path(), ".claude/skills/rust-style/refs/more.md"),
        "more\n"
    );
}

#[test]
fn missing_or_malformed_assets_are_refused() {
    let root = skills_root();
    for (skills, servers, wanted) in [
        (vec!["nope"], vec![], "InvalidInput"),
        (vec!["empty"], vec![], "InvalidInput"),
        (vec!["../x"], vec![], "InvalidInput"),
        (vec![], vec!["nope"], "InvalidInput"),
        (vec![], vec!["bad"], "ContractViolation"),
    ] {
        let skills: Vec<String> = skills.into_iter().map(str::to_owned).collect();
        let servers: Vec<String> = servers.into_iter().map(str::to_owned).collect();
        let err = collect_assets(root.path(), true, &skills, &servers).unwrap_err();
        assert!(
            format!("{err:?}").starts_with(wanted),
            "{skills:?} {servers:?}: {err:?}"
        );
    }
}
