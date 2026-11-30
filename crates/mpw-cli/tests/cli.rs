use std::process::Command;

#[test]
fn mpw_binary_version_and_health_json_succeed() {
    let bin = env!("CARGO_BIN_EXE_mpw");

    let version_out = Command::new(bin)
        .args(["version", "--json"])
        .output()
        .expect("spawn mpw version --json");
    assert!(version_out.status.success());
    let version_json: serde_json::Value =
        serde_json::from_slice(&version_out.stdout).expect("valid version JSON");
    assert_eq!(version_json["format_pin"]["spec_version"], "cnf-v1");

    let health_out = Command::new(bin)
        .args(["health", "--json"])
        .output()
        .expect("spawn mpw health --json");
    assert!(health_out.status.success());
    let health_json: serde_json::Value =
        serde_json::from_slice(&health_out.stdout).expect("valid health JSON");
    assert_eq!(health_json["mode"], "daemon-first");
}

#[test]
fn mpw_binary_returns_failure_for_unknown_subcommand() {
    let bin = env!("CARGO_BIN_EXE_mpw");
    let out = Command::new(bin)
        .args(["does-not-exist"])
        .output()
        .expect("spawn mpw unknown command");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("MPW_INVALID_INPUT"));
}
