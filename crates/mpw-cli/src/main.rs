//! Entrypoint for the `mpw` CLI binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match mpw_cli::execute(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!(
                "{}",
                mpw_cli::error_report(&err, mpw_cli::wants_json(&args))
            );
            ExitCode::FAILURE
        }
    }
}
