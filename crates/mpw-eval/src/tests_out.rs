//! Per-test results read from an oracle's output, for the partial score. Pass/fail of a whole
//! oracle is too coarse for large tasks: one failing test out of eighty is a fail. Knowing
//! which tests passed lets the harness count how many of the tests the PR made pass the agent
//! made pass too.
//!
//! Two formats are read: the Rust test harness (`test name ... ok`) and the Node test runner's
//! spec reporter (`✔ name (1.2ms)` / `✖ name (1.2ms)`). Anything else is ignored, so an oracle
//! in another language simply gives no per-test results.

use std::collections::BTreeMap;
use std::path::Path;

/// Test name → passed, from one oracle's output. A test reported twice (the Node runner
/// repeats failures in a summary) keeps "failed" if any report failed.
pub fn parse(text: &str) -> BTreeMap<String, bool> {
    let mut tests = BTreeMap::new();
    let mut record = |name: &str, passed: bool| {
        let entry = tests.entry(name.to_owned()).or_insert(passed);
        *entry = *entry && passed;
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some((name, passed)) = rust_line(line) {
            record(name, passed);
        } else if let Some((name, passed)) = node_line(line.trim_start()) {
            record(name, passed);
        }
    }
    tests
}

/// `test some::name ... ok` (or `FAILED`). Ignored tests are left out.
fn rust_line(line: &str) -> Option<(&str, bool)> {
    let rest = line.strip_prefix("test ")?;
    let (name, verdict) = rest.rsplit_once(" ... ")?;
    let passed = match verdict.trim() {
        "ok" => true,
        "FAILED" => false,
        _ => return None,
    };
    (!name.is_empty()).then_some((name, passed))
}

/// `✔ name (12.3ms)` or `✖ name (1.2s)`. Lines without a duration (headings such as
/// `✖ failing tests:`) are not tests.
fn node_line(line: &str) -> Option<(&str, bool)> {
    let (passed, rest) = if let Some(rest) = line.strip_prefix("✔ ") {
        (true, rest)
    } else if let Some(rest) = line.strip_prefix("✖ ") {
        (false, rest)
    } else {
        return None;
    };
    let (name, duration) = rest.rsplit_once(" (")?;
    let duration = duration.strip_suffix(')')?;
    let number = duration
        .strip_suffix("ms")
        .or_else(|| duration.strip_suffix('s'))?;
    number.parse::<f64>().ok()?;
    (!name.is_empty()).then_some((name, passed))
}

/// Per-test results of every oracle run logged as `<dir>/<label>-<index>.out`, keyed
/// `<index>:<test name>` so two oracles with a test of the same name stay apart. A missing or
/// unreadable log adds nothing.
pub fn read_runs(dir: &Path, label: &str, count: usize) -> BTreeMap<String, bool> {
    let mut all = BTreeMap::new();
    for index in 0..count {
        let Ok(bytes) = std::fs::read(dir.join(format!("{label}-{index}.out"))) else {
            continue;
        };
        for (name, passed) in parse(&String::from_utf8_lossy(&bytes)) {
            all.insert(format!("{index}:{name}"), passed);
        }
    }
    all
}

/// The tests that fail before the change and pass after it: what the task is about. Tests
/// that already passed before the change are not counted, so the score does not reward work
/// that was already there.
pub fn targets(before: &BTreeMap<String, bool>, after: &BTreeMap<String, bool>) -> Vec<String> {
    after
        .iter()
        .filter(|(name, passed)| **passed && before.get(*name) != Some(&true))
        .map(|(name, _)| name.clone())
        .collect()
}

/// How many of `targets` passed in `runs`.
pub fn passed_targets(targets: &[String], runs: &BTreeMap<String, bool>) -> u32 {
    targets
        .iter()
        .filter(|name| runs.get(*name) == Some(&true))
        .count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = "\
running 3 tests
test plain ... ok
test module::fails ... FAILED
test skipped ... ignored
some test output
test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out
";

    const NODE: &str = "\
✔ draws the home screen (12.5ms)
▶ a suite
  ✔ nested passes (0.9ms)
  ✖ nested fails (1.2ms)
✖ top fails (3s)
ℹ tests 4
✖ failing tests:

test at test\\x.test.ts:1:1
✖ nested fails (1.2ms)
  AssertionError: expected
";

    #[test]
    fn reads_rust_and_node_results_and_skips_everything_else() {
        let cargo = parse(CARGO);
        assert_eq!(cargo.len(), 2);
        assert!(cargo["plain"]);
        assert!(!cargo["module::fails"]);

        let node = parse(NODE);
        assert_eq!(
            node.into_iter().collect::<Vec<_>>(),
            [
                ("draws the home screen".to_owned(), true),
                ("nested fails".to_owned(), false),
                ("nested passes".to_owned(), true),
                ("top fails".to_owned(), false),
            ]
        );
        assert!(parse("cannot compile\nerror[E0599]: nothing here\n").is_empty());
    }

    #[test]
    fn a_test_reported_both_ways_counts_as_failed() {
        let both = parse("✔ flaky (1ms)\n✖ flaky (2ms)\n");
        assert!(!both["flaky"]);
    }

    #[test]
    fn targets_are_the_tests_the_change_made_pass() {
        let before = BTreeMap::from([("0:old".to_owned(), true), ("0:changed".to_owned(), false)]);
        let after = BTreeMap::from([
            ("0:old".to_owned(), true),
            ("0:changed".to_owned(), true),
            ("0:new".to_owned(), true),
            ("0:broken".to_owned(), false),
        ]);
        let targets = targets(&before, &after);
        assert_eq!(targets, ["0:changed", "0:new"]);
        // A trial whose code did not compile reports nothing: no target passed.
        assert_eq!(passed_targets(&targets, &BTreeMap::new()), 0);
        let trial = BTreeMap::from([("0:new".to_owned(), true), ("0:changed".to_owned(), false)]);
        assert_eq!(passed_targets(&targets, &trial), 1);
    }

    #[test]
    fn reads_each_oracle_log_under_its_index() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("oracle-0.out"), "test a ... ok\n").unwrap();
        std::fs::write(dir.path().join("oracle-1.out"), "✖ a (1ms)\n").unwrap();
        let runs = read_runs(dir.path(), "oracle", 3);
        assert!(runs["0:a"]);
        assert!(!runs["1:a"]);
        assert_eq!(runs.len(), 2);
    }
}
