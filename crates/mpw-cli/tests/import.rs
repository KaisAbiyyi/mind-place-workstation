//! `MPW-WP18` through the binary: dry run, write, and work on the imported board.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const BOARD: &str = "Name,Task ID,Status,Prerequisites,Importance\n\
\"Set up the repo, CI and ADR\",DEMO-1,Done,,\n\
\"Write the format\",DEMO-2,Ready,\"Set up the repo, CI and ADR (https://www.notion.so/a) DEMO-1\",2\n\
\"Build the store\",DEMO-3,Not started,\"Write the format DEMO-2\",\n";

const RULES: &str = "## Rules\n\n- **R-001** Check your work: say how.\n";

fn setup() -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(dir.path().join("board.csv"), BOARD).unwrap();
    std::fs::write(dir.path().join("rules.md"), RULES).unwrap();
    (dir, repo)
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mpw"))
        .current_dir(dir)
        .env_remove("MPW_PROJECT")
        .env_remove("MPW_OWNER")
        .args(args)
        .output()
        .expect("spawn mpw")
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "mpw {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn import_args<'a>(dir: &'a Path, extra: &[&'a str]) -> Vec<&'a str> {
    let csv: &str = dir.join("board.csv").to_str().unwrap().to_owned().leak();
    let rules: &str = dir.join("rules.md").to_str().unwrap().to_owned().leak();
    let mut args = vec![
        "import",
        "notion",
        "--csv",
        csv,
        "--topic",
        "demo",
        "--rules",
        rules,
        "--status-map",
        "Not started=blocked",
    ];
    args.extend_from_slice(extra);
    args
}

#[test]
fn a_dry_run_reports_and_writes_nothing_then_a_write_imports() {
    let (dir, repo) = setup();
    let text = ok(&repo, &import_args(dir.path(), &["--verbose"]));
    assert!(
        text.contains("dry run of board.csv: 3 rows, 3 tasks to create"),
        "{text}"
    );
    assert!(
        text.contains("dependencies: 2 references → 2 new links"),
        "{text}"
    );
    assert!(text.contains("nothing written; add --write"), "{text}");
    assert!(!repo.join(".mindplace").exists());

    let mut args = import_args(dir.path(), &["--write"]);
    args.push("--json");
    let report: Value = serde_json::from_str(&ok(&repo, &args)).unwrap();
    assert_eq!(report["mode"], "write");
    assert_eq!(report["dependencies"]["links_new"], 2);
    assert_eq!(report["written"]["records"], 1 + 3 + 1 + 2);
    assert!(repo.join(".mindplace/log").is_dir() && repo.join(".mindplace/views").is_dir());
}

#[test]
fn the_imported_board_is_a_working_board() {
    let (dir, repo) = setup();
    ok(&repo, &import_args(dir.path(), &["--write"]));

    let list = ok(&repo, &["task", "list"]);
    assert!(list.contains("demo/task/demo-2  ready"), "{list}");
    assert!(list.contains("demo/task/demo-3  blocked"), "{list}");
    let lanes: Value = serde_json::from_str(&ok(&repo, &["task", "list", "--json"])).unwrap();
    assert_eq!(lanes["lanes"]["now"]["tasks"][0]["key"], "demo/task/demo-2");
    assert_eq!(lanes["lanes"]["now"]["total"], 1);
    // DEMO-3 waits only for DEMO-2, which is in Now.
    assert_eq!(
        lanes["lanes"]["up-next"]["tasks"][0]["key"],
        "demo/task/demo-3"
    );

    let brief = ok(
        &repo,
        &["task", "claim", "demo/task/demo-2", "--owner", "test"],
    );
    assert!(brief.contains("claimed demo/task/demo-2"), "{brief}");
    assert!(
        brief.contains("R-001  Check your work: say how."),
        "{brief}"
    );
    // The dependency came across: DEMO-3 cannot be claimed before DEMO-2 is done.
    let refused = run(
        &repo,
        &[
            "task",
            "claim",
            "demo/task/demo-3",
            "--owner",
            "test",
            "--json",
        ],
    );
    assert!(!refused.status.success());
    let error: Value = serde_json::from_slice(&refused.stderr).unwrap();
    assert_eq!(error["error"]["code"], "MPW_NOT_CLAIMABLE");
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("demo/task/demo-2"));
}

#[test]
fn problems_are_reported_and_a_write_with_errors_fails() {
    let (dir, repo) = setup();
    // Without the status map, "Not started" has no meaning.
    let csv = dir.path().join("board.csv");
    let rules = dir.path().join("rules.md");
    let base = [
        "import",
        "notion",
        "--csv",
        csv.to_str().unwrap(),
        "--topic",
        "demo",
        "--rules",
        rules.to_str().unwrap(),
    ];
    let dry = ok(&repo, &base);
    assert!(dry.contains("error: row 3"), "{dry}");
    assert!(
        dry.contains("nothing written; fix the errors above first"),
        "{dry}"
    );

    let mut write = base.to_vec();
    write.push("--write");
    let out = run(&repo, &write);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("MPW_CONTRACT_VIOLATION"));
    assert!(!repo.join(".mindplace").exists());

    for invalid in [
        &["import"][..],
        &["import", "jira"],
        &["import", "notion", "--topic", "demo"],
        &["import", "notion", "--csv", "x.csv"],
        &[
            "import",
            "notion",
            "--csv",
            "x.csv",
            "--topic",
            "demo",
            "--columns",
            "status",
        ],
        &[
            "import",
            "notion",
            "--csv",
            "x.csv",
            "--topic",
            "demo",
            "--status-map",
            "a=nonsense",
        ],
    ] {
        let out = run(&repo, invalid);
        if invalid == ["import"] {
            assert!(out.status.success(), "help");
        } else {
            assert!(!out.status.success(), "{invalid:?}");
        }
    }
}
