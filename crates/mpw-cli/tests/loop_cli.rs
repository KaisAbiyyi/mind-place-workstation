use mpw_cli::execute;
use serde_json::Value;
use std::fs;

const HEAD_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn init_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".mindplace/log")).unwrap();
    fs::write(
        dir.path().join(".mindplace/reviewers.json"),
        r#"{
            "schema_version": 1,
            "profiles": [
                {
                    "model": "future-model-2027-pro",
                    "effort": "ultra",
                    "tier": "at_or_above_baseline",
                    "qualification": {
                        "kind": "vendor_tier",
                        "detail": "Above Sonnet 5.5 High"
                    },
                    "merge_authorized": true
                },
                {
                    "model": "cheap-mini-1",
                    "tier": "below_baseline",
                    "qualification": {
                        "kind": "vendor_tier",
                        "detail": "Below Sonnet class"
                    },
                    "merge_authorized": false
                }
            ]
        }"#,
    )
    .unwrap();
    dir
}

#[test]
fn mpw_loop_help_and_reviewers_list_work() {
    let help = execute(["mpw", "loop", "--help"]).unwrap();
    assert!(help.contains("reviewers"));
    assert!(help.contains("distill"));

    let dir = init_project();
    let root = dir.path().to_str().unwrap();
    let out = execute(["mpw", "loop", "reviewers", "--project", root, "--json"]).unwrap();
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["profiles"].as_array().unwrap().len(), 2);
}

#[test]
fn mpw_loop_review_validates_receipt_and_merge_gate() {
    let dir = init_project();
    let root = dir.path().to_str().unwrap();
    let receipt_path = dir.path().join("receipt.json");
    fs::write(
        &receipt_path,
        format!(
            r#"{{
                "reviewer_actor": "rev-1",
                "model": "future-model-2027-pro",
                "effort": "ultra",
                "head_sha": "{HEAD_SHA}",
                "verdict": "pass",
                "checklist": [{{
                    "item": "Tests pass",
                    "status": "pass",
                    "evidence": "All workspace tests green"
                }}],
                "findings": [],
                "no_commits_in_pr": true
            }}"#
        ),
    )
    .unwrap();

    let out = execute([
        "mpw",
        "loop",
        "review",
        "demo/task/one",
        "--project",
        root,
        "--head",
        HEAD_SHA,
        "--implementor",
        "impl-1",
        "--receipt",
        receipt_path.to_str().unwrap(),
        "--ci",
        "rust=pass,ts=pass",
        "--json",
    ])
    .unwrap();
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["evaluation"]["verdict"], "pass");
    assert_eq!(parsed["merge_decision"]["allowed"], true);
    assert_eq!(parsed["merge_decision"]["pinned_head_sha"], HEAD_SHA);

    // Same receipt fails when reviewer == implementor
    let err = execute([
        "mpw",
        "loop",
        "review",
        "demo/task/one",
        "--project",
        root,
        "--head",
        HEAD_SHA,
        "--implementor",
        "rev-1",
        "--receipt",
        receipt_path.to_str().unwrap(),
    ])
    .unwrap_err();
    assert_eq!(err.code(), "MPW_CONTRACT_VIOLATION");

    // Skipped CI denies merge gate while review itself still evaluates
    let out = execute([
        "mpw",
        "loop",
        "review",
        "demo/task/one",
        "--project",
        root,
        "--head",
        HEAD_SHA,
        "--implementor",
        "impl-1",
        "--receipt",
        receipt_path.to_str().unwrap(),
        "--ci",
        "rust=pass,native=skipped",
        "--json",
    ])
    .unwrap();
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["merge_decision"]["allowed"], false);
}
