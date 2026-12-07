//! Entrypoint for the `mpw` CLI binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match mpw_cli::execute(&args) {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!(
                "{}",
                mpw_cli::error_report(&err, mpw_cli::wants_json(&args))
            );
            if args
                .get(1..4)
                .is_some_and(|command| command == ["daemon", "hook", "claude"])
            {
                // Only a confirmed acceptance refusal may prolong a Claude turn.
                if matches!(err, mpw_core::MpwError::AcceptancePending(_)) {
                    ExitCode::from(2)
                } else {
                    ExitCode::SUCCESS
                }
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
