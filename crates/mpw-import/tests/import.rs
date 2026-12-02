//! `MPW-WP18`: a Notion export becomes a valid op log, with every dependency accounted for.

use mpw_core::lanes::TaskStatus;
use mpw_core::op_log;
use mpw_core::record::Relation;
use mpw_core::SqliteStore;
use mpw_import::{run, Options, Report};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use tempfile::TempDir;

const NOW: u64 = 1_800_000_000_000;

/// A Notion-style export of a small board: quoted titles with commas, relation cells with
/// links, a prerequisite in another repository, importance, dates, and a column to ignore.
const BOARD: &str = "\u{feff}Name,Task ID,Status,Prerequisites,Importance,Created,Completed,Environment,Resource Locks,Claim Owner\r\n\
\"MPW-WP01 · Repo bootstrap, ADR and CI\",MPW-WP01,Done,,,\"November 30, 2026 9:00 AM\",\"December 1, 2026\",Cloud,,Human\r\n\
\"MPW-WP02 · Record format v1\",MPW-WP02,Done,\"MPW-WP01 · Repo bootstrap, ADR and CI (https://www.notion.so/MPW-WP01-abc)\",,2026-11-30,2026-12-01T10:57:00Z,Cloud,mpw-core,Codex\r\n\
\"MPW-WP03 · Store, projection and lane engine\",MPW-WP03,In Progress,\"MPW-WP02 · Record format v1 (https://www.notion.so/MPW-WP02-def)\",P1,2026-11-30,,Cloud,mpw-store,Claude\r\n\
\"MPW-WP04 · Claims\",MPW-WP04,Blocked,\"MPW-WP03 · Store, projection and lane engine (https://www.notion.so/MPW-WP03-ghi), MPW-WP02 · Record format v1 (https://www.notion.so/MPW-WP02-def)\",3,2026-11-30,,Cloud,,\r\n\
\"MPW-WP19 · Mind Place integration\",MPW-WP19,Backlog,\"MPW-WP04 · Claims (https://www.notion.so/MPW-WP04-jkl), MP-R1-WP04 · Curated memory (repo Mind Place) (https://www.notion.so/MP-R1-WP04-mno)\",Low,2026-11-30,,Cloud,,\r\n";

const RULES: &str = "# Projects\n\n## Agent operating rules\n\n\
- **R-001** Claim before editing: check the board first.\n\
- Implementors never merge their own pull request.\n\n## Other\n\n- not a rule\n";

struct Project {
    dir: TempDir,
    csv: std::path::PathBuf,
    rules: std::path::PathBuf,
}

fn project(csv: &str) -> Project {
    let dir = TempDir::new().unwrap();
    let csv_path = dir.path().join("board.csv");
    std::fs::write(&csv_path, csv).unwrap();
    let rules = dir.path().join("rules.md");
    std::fs::write(&rules, RULES).unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    Project {
        dir,
        csv: csv_path,
        rules,
    }
}

fn options(project: &Project, write: bool) -> Options {
    Options {
        root: project.dir.path().join("repo"),
        topic: "mpw".into(),
        topic_title: Some("Mind Place Workstation".into()),
        csv: project.csv.clone(),
        rules: Some(project.rules.clone()),
        rules_heading: None,
        columns: BTreeMap::new(),
        status_map: BTreeMap::new(),
        allow_unresolved: false,
        write,
        now_ms: NOW,
    }
}

fn index_of(root: &Path) -> SqliteStore {
    let mut index = SqliteStore::open_in_memory().unwrap();
    index.rebuild(root).unwrap();
    index
}

fn depends_on(index: &SqliteStore) -> BTreeSet<(String, String)> {
    index
        .edges()
        .unwrap()
        .into_iter()
        .filter(|edge| edge.rel == Relation::DependsOn)
        .map(|edge| (edge.from, edge.to))
        .collect()
}

fn pair(from: &str, to: &str) -> (String, String) {
    (format!("mpw/task/{from}"), format!("mpw/task/{to}"))
}

fn log_files(root: &Path) -> usize {
    std::fs::read_dir(root.join(".mindplace/log"))
        .map(|entries| entries.count())
        .unwrap_or(0)
}

#[test]
fn a_dry_run_reports_everything_and_writes_nothing() {
    let project = project(BOARD);
    let report = run(&options(&project, false)).unwrap();

    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!report.wrote);
    assert_eq!(report.rows, 5);
    assert_eq!(report.tasks_created.len(), 5);
    assert_eq!(report.rules_created.len(), 2);
    assert!(report.topic_created);
    assert_eq!(report.ignored_columns, ["Claim Owner"]);
    assert_eq!(report.columns["prerequisites"], "Prerequisites");
    // Six references: WP02←WP01, WP03←WP02, WP04←WP03, WP04←WP02, WP19←WP04 and
    // WP19←MP-R1-WP04, which is in another repository.
    assert_eq!(report.prerequisite_refs, 6);
    assert_eq!(report.edges_new, 5);
    assert_eq!(
        report.external_prerequisites,
        [("MPW-WP19".to_owned(), "MP-R1-WP04".to_owned())]
    );
    assert!(report.unresolved_prerequisites.is_empty());
    assert_eq!(
        log_files(&project.dir.path().join("repo")),
        0,
        "nothing was written"
    );
    let lines = report.summary(true);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("nothing written; add --write")),
        "{lines:?}"
    );
}

#[test]
fn writing_imports_tasks_dependencies_status_and_rules_without_losing_a_link() {
    let project = project(BOARD);
    let report = run(&options(&project, true)).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    let root = project.dir.path().join("repo");
    assert_eq!(report.records, 1 + 5 + 2 + 5, "topic, tasks, rules, links");
    assert_eq!(report.sessions.len(), 1);

    // The log passes the repository's own checks, and its views were generated.
    let summary = op_log::generate_views(&root).unwrap();
    assert_eq!(summary.records, report.records);
    assert!(root
        .join(format!(".mindplace/views/{}.md", report.sessions[0]))
        .exists());

    let index = index_of(&root);
    let expected: BTreeSet<(String, String)> = [
        pair("mpw-wp02", "mpw-wp01"),
        pair("mpw-wp03", "mpw-wp02"),
        pair("mpw-wp04", "mpw-wp03"),
        pair("mpw-wp04", "mpw-wp02"),
        pair("mpw-wp19", "mpw-wp04"),
    ]
    .into_iter()
    .collect();
    assert_eq!(depends_on(&index), expected);

    let wp19 = index.node("mpw/task/mpw-wp19").unwrap().unwrap();
    assert_eq!(wp19.attrs["external_prerequisites"], "MP-R1-WP04");
    assert_eq!(wp19.attrs["status"], "backlog");
    assert_eq!(wp19.attrs["importance"], 1.0);
    assert_eq!(wp19.attrs["source"], "notion");
    let wp03 = index.node("mpw/task/mpw-wp03").unwrap().unwrap();
    assert_eq!(wp03.title, "MPW-WP03 · Store, projection and lane engine");
    assert_eq!(wp03.attrs["status"], "in_progress");
    assert_eq!(wp03.attrs["importance"], 3.0);
    assert_eq!(wp03.attrs["task_id"], "MPW-WP03");
    assert_eq!(wp03.attrs["resource_locks"], "mpw-store");
    let wp01 = index.node("mpw/task/mpw-wp01").unwrap().unwrap();
    assert_eq!(wp01.attrs["created"], "2026-11-30");
    assert_eq!(wp01.attrs["completed"], "2026-12-01");
    assert_eq!(
        index.node("mpw/topic/mpw").unwrap().unwrap().title,
        "Mind Place Workstation"
    );

    // Rules from the Projects page: written and numbered clauses.
    let r1 = index.node("mpw/rule/r-001").unwrap().unwrap();
    assert_eq!(r1.title, "Claim before editing");
    assert_eq!(r1.attrs["clause"], "R-001");
    assert!(index.node("mpw/rule/r-002").unwrap().is_some());
    let ruleset = index.effective_ruleset("mpw", None).unwrap();
    assert_eq!(ruleset.rules.len(), 2);

    // The board is usable: WP03 is Now, WP04 follows it, WP19 waits in the backlog.
    let (lanes, ignored) = index.lanes("mpw").unwrap();
    assert!(ignored.is_empty());
    assert_eq!(lanes.now, ["mpw/task/mpw-wp03"]);
    assert_eq!(lanes.up_next, ["mpw/task/mpw-wp04"]);
    assert_eq!(lanes.last_done.len(), 2);
}

#[test]
fn every_record_carries_evidence_of_its_row() {
    let project = project(BOARD);
    run(&options(&project, true)).unwrap();
    let root = project.dir.path().join("repo");
    let records = op_log::read_records(&root).unwrap();
    let json: Vec<serde_json::Value> = records
        .iter()
        .map(|logged| serde_json::to_value(&logged.record).unwrap())
        .collect();
    assert!(json.iter().all(|record| {
        let evidence = &record["evidence"][0];
        evidence["src"]
            .as_str()
            .is_some_and(|src| src.starts_with("src:v1:") && src.len() == 71)
            && evidence["sha"]
                .as_str()
                .is_some_and(|sha| sha.starts_with("sha256:"))
    }));
    let task = json
        .iter()
        .find(|r| r["key"] == "mpw/task/mpw-wp02")
        .unwrap();
    // Row 2 of the export (the header is 0), and the hash of its raw text.
    assert_eq!(task["evidence"][0]["msg"], 2);
    let raw = BOARD
        .trim_start_matches('\u{feff}')
        .split("\r\n")
        .nth(2)
        .unwrap();
    assert_eq!(
        task["evidence"][0]["sha"],
        format!("sha256:{:x}", Sha256::digest(raw.as_bytes()))
    );
}

#[test]
fn importing_again_changes_nothing_and_a_changed_row_becomes_a_patch() {
    let project = project(BOARD);
    run(&options(&project, true)).unwrap();
    let root = project.dir.path().join("repo");
    let before = op_log::read_records(&root).unwrap().len();

    let again = run(&options(&project, true)).unwrap();
    assert!(again.errors.is_empty(), "{:?}", again.errors);
    assert_eq!(again.tasks_created.len(), 0);
    assert_eq!(again.tasks_updated.len(), 0);
    assert_eq!(again.tasks_unchanged, 5);
    assert_eq!(again.edges_new, 0);
    assert_eq!(again.edges_existing, 5);
    assert_eq!(again.rules_unchanged, 2);
    assert_eq!(again.records, 0);
    assert_eq!(op_log::read_records(&root).unwrap().len(), before);

    // WP03 is done in Notion now.
    let changed = BOARD.replace("MPW-WP03,In Progress,", "MPW-WP03,Done,");
    std::fs::write(&project.csv, changed).unwrap();
    let report = run(&options(&project, true)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.tasks_updated, ["mpw/task/mpw-wp03"]);
    assert_eq!(report.tasks_unchanged, 4);
    let index = index_of(&root);
    let wp03 = index.node("mpw/task/mpw-wp03").unwrap().unwrap();
    assert_eq!(wp03.attrs["status"], "done");
    assert_eq!(wp03.rev, 2);
    assert_eq!(
        TaskStatus::parse(wp03.attrs["status"].as_str().unwrap()),
        Some(TaskStatus::Done)
    );
}

#[test]
fn a_prerequisite_the_export_does_not_name_stops_the_import() {
    let broken = BOARD.replace(
        "MPW-WP03 · Store, projection and lane engine (https://www.notion.so/MPW-WP03-ghi), MPW-WP02",
        "MPW-WP03 · Store, projection and lane engine (https://www.notion.so/MPW-WP03-ghi), unknown thing without a code, MPW-WP02",
    );
    // With a code column, text without a code cannot be a reference; use a title column export.
    let project = project(&broken);
    let report = run(&options(&project, true)).unwrap();
    // The extra words carry no code, so they are not a reference and nothing is lost.
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // Without a code column, an unknown title is unresolved, and writing is refused.
    let plain = "Name,Status,Prerequisites\nAlpha,Ready,\nBeta,Blocked,\"Alpha, Gamma\"\n";
    let project = project_with(plain);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(!report.wrote);
    assert_eq!(
        report.unresolved_prerequisites,
        [("Beta".to_owned(), "Gamma".to_owned())]
    );
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("--allow-unresolved")),
        "{:?}",
        report.errors
    );
    assert_eq!(log_files(&project.dir.path().join("repo")), 0);

    let mut allowed = without_rules(options(&project, true));
    allowed.allow_unresolved = true;
    let report = run(&allowed).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert!(report.warnings.iter().any(|w| w.contains("not recorded")));
    let index = index_of(&project.dir.path().join("repo"));
    assert_eq!(depends_on(&index).len(), 1);
}

fn project_with(csv: &str) -> Project {
    let mut project = project(csv);
    project.rules = project.dir.path().join("none.md");
    project
}

fn without_rules(mut options: Options) -> Options {
    options.rules = None;
    options
}

#[test]
fn titles_are_matched_when_the_export_has_no_code_column() {
    let csv = "Name,Status,Prerequisites\n\
\"Set up repo, CI and ADR\",Done,\n\
\"Write the format, with tests\",Ready,\"Set up repo, CI and ADR (https://www.notion.so/a)\"\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert!(report
        .warnings
        .iter()
        .any(|w| w.contains("no task id column")));
    let index = index_of(&project.dir.path().join("repo"));
    let edges = depends_on(&index);
    assert_eq!(edges.len(), 1);
    let (from, to) = edges.iter().next().unwrap();
    assert!(
        from.contains("write-the-format") && to.contains("set-up-repo"),
        "{from} {to}"
    );
}

#[test]
fn a_dependency_cycle_is_found_in_the_dry_run() {
    let csv = "Name,Task ID,Status,Prerequisites\nA,X-1,Ready,X-2\nB,X-2,Ready,X-1\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(!report.wrote);
    assert!(
        report.errors.iter().any(|error| error.contains("cycle")),
        "{:?}",
        report.errors
    );
}

#[test]
fn statuses_need_a_meaning_and_a_map_can_give_one() {
    let csv = "Name,Task ID,Status\nA,X-1,Not started\nB,X-2,In review\nC,X-3,Shipped\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(!report.wrote);
    let wrong: Vec<&String> = report
        .errors
        .iter()
        .filter(|e| e.contains("has no meaning"))
        .collect();
    assert_eq!(wrong.len(), 2, "{:?}", report.errors);
    assert!(wrong[0].contains("--status-map"));

    let mut mapped = without_rules(options(&project, true));
    mapped.status_map = [
        ("not started".to_owned(), TaskStatus::Ready),
        ("shipped".to_owned(), TaskStatus::Done),
    ]
    .into_iter()
    .collect();
    let report = run(&mapped).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    let index = index_of(&project.dir.path().join("repo"));
    assert_eq!(
        index.node("mpw/task/x-2").unwrap().unwrap().attrs["status"],
        "review"
    );
    assert_eq!(
        index.node("mpw/task/x-3").unwrap().unwrap().attrs["status"],
        "done"
    );
}

#[test]
fn colliding_codes_and_long_titles_are_handled_and_reported() {
    let long = "T".repeat(150);
    let csv = format!("Name,Task ID,Status\nOne,X-1,Ready\nTwo,X-1,Ready\n{long},X-3,Ready\n");
    let project = project_with(&csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert_eq!(report.tasks_created.len(), 3);
    let unique: BTreeSet<&String> = report.tasks_created.iter().collect();
    assert_eq!(unique.len(), 3, "no two tasks share a key");
    assert!(report.warnings.iter().any(|w| w.contains("same key")));
    assert!(report
        .warnings
        .iter()
        .any(|w| w.contains("a title was longer than 120")));
}

#[test]
fn choosing_columns_by_hand_and_unknown_choices() {
    let csv = "Title,Code,Lane,Needs\nA,X-1,Ready,\nB,X-2,Blocked,X-1\n";
    let project = project_with(csv);
    let mut chosen = without_rules(options(&project, true));
    chosen.columns = [
        ("id".to_owned(), "Code".to_owned()),
        ("status".to_owned(), "Lane".to_owned()),
        ("prerequisites".to_owned(), "Needs".to_owned()),
    ]
    .into_iter()
    .collect();
    let report = run(&chosen).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert_eq!(
        depends_on(&index_of(&project.dir.path().join("repo"))).len(),
        1
    );

    let mut bad = without_rules(options(&project, false));
    bad.columns = [("status".to_owned(), "Nope".to_owned())]
        .into_iter()
        .collect();
    assert_eq!(run(&bad).unwrap_err().code(), "MPW_INVALID_INPUT");
    let mut missing = without_rules(options(&project, false));
    missing.csv = project.dir.path().join("absent.csv");
    assert_eq!(run(&missing).unwrap_err().code(), "MPW_INVALID_INPUT");
    let mut topic = without_rules(options(&project, false));
    topic.topic = "Bad Topic".into();
    assert_eq!(run(&topic).unwrap_err().code(), "MPW_INVALID_INPUT");
    let mut nowhere = without_rules(options(&project, false));
    nowhere.root = project.dir.path().join("no-such-directory");
    assert_eq!(run(&nowhere).unwrap_err().code(), "MPW_INVALID_INPUT");
}

#[test]
fn a_rules_page_without_a_rules_section_is_an_error_and_a_differing_rule_is_left_alone() {
    let project = project(BOARD);
    std::fs::write(&project.rules, "# Projects\n\n- just a list\n").unwrap();
    let report = run(&options(&project, true)).unwrap();
    assert!(!report.wrote);
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("no heading with 'rule'")),
        "{:?}",
        report.errors
    );

    std::fs::write(&project.rules, RULES).unwrap();
    run(&options(&project, true)).unwrap();
    std::fs::write(
        &project.rules,
        RULES.replace("check the board first", "check the board twice"),
    )
    .unwrap();
    let report = run(&options(&project, true)).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.rules_differ, ["mpw/rule/r-001"]);
    let index = index_of(&project.dir.path().join("repo"));
    assert!(index
        .node("mpw/rule/r-001")
        .unwrap()
        .unwrap()
        .summary
        .contains("first"));
}

#[test]
fn text_from_the_export_cannot_break_the_log() {
    let csv = "Name,Task ID,Status,Prerequisites\n\"Line one\nline two \u{1b}[2J \"\"quoted\"\"\",X-1,Ready,\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    let index = index_of(&project.dir.path().join("repo"));
    let task = index.node("mpw/task/x-1").unwrap().unwrap();
    assert_eq!(task.title, "Line one line two [2J \"quoted\"");
    assert!(!task.title.contains('\u{1b}'));
}

#[test]
fn a_big_export_is_split_into_session_files_within_the_limits() {
    let mut csv = String::from("Name,Task ID,Status,Prerequisites\n");
    for number in 0..2_500 {
        let after = if number == 0 {
            String::new()
        } else {
            format!("T-{}", number - 1)
        };
        csv.push_str(&format!("Task {number},T-{number},Ready,{after}\n"));
    }
    let project = project_with(&csv);
    let report: Report = run(&without_rules(options(&project, true))).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert_eq!(report.records, 1 + 2_500 + 2_499);
    assert!(report.sessions.len() >= 3);
    let root = project.dir.path().join("repo");
    assert_eq!(op_log::read_records(&root).unwrap().len(), report.records);
    assert_eq!(depends_on(&index_of(&root)).len(), 2_499);
}

#[test]
fn a_prerequisite_cell_without_a_code_is_matched_by_title_or_reported() {
    // The export has a code column, but these relations name tasks by title only.
    let csv = "Name,Task ID,Status,Prerequisites\n\
Set up the repo,X-1,Done,\n\
Write the format,X-2,Ready,\"Set up the repo (https://www.notion.so/a)\"\n\
Build the store,X-3,Blocked,\"A task nobody exported\"\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(!report.wrote);
    assert_eq!(report.prerequisite_refs, 2);
    assert_eq!(report.edges_new, 1, "the titled relation became a link");
    assert_eq!(
        report.unresolved_prerequisites,
        [("X-3".to_owned(), "A task nobody exported".to_owned())]
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("--allow-unresolved")),
        "{:?}",
        report.errors
    );
}

#[test]
fn titles_whose_lowercase_has_another_length_do_not_break_matching() {
    // `İ` lowercases to two characters and the Kelvin sign to one of a different byte length;
    // matching must neither panic nor lose the link.
    let csv = "Name,Status,Prerequisites\n\
İstanbul plan,Done,\n\
\u{212a}elvin plan,Done,\n\
Next step,Ready,\"İstanbul plan, \u{212a}elvin plan\"\n";
    let project = project_with(csv);
    let report = run(&without_rules(options(&project, true))).unwrap();
    assert!(report.wrote, "{:?}", report.errors);
    assert_eq!(report.edges_new, 2);
    assert!(report.unresolved_prerequisites.is_empty());
    assert_eq!(
        depends_on(&index_of(&project.dir.path().join("repo"))).len(),
        2
    );
}
