//! Stands in for `claude -p` when `mpw eval learn` distils: writes down how it was called and
//! prints one lesson in the shape Claude Code uses. No model is involved.

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log = std::env::var("MPW_FIXTURE_CALLS").expect("MPW_FIXTURE_CALLS");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .expect("open the call log");
    // One line per call: the flags, without the prompt, which spans lines.
    let flags: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.contains('\n') && !arg.starts_with('{'))
        .collect();
    writeln!(file, "{}", flags.join(" ")).expect("write the call log");

    println!(
        "{}",
        r#"{"type":"result","is_error":false,"structured_output":{"lessons":[{"title":"Keep notes in the notes file","clause":"R-001","rule_summary":"Write what was done in notes.txt.","rationale":"The change added it.","roles":["developer"],"evidence_indices":[0]}]},"modelUsage":{"fake-distiller":{"inputTokens":3,"outputTokens":4}}}"#
    );
}
