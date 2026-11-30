//! Entrypoint for the `mpw` CLI binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    match mpw_cli::execute(std::env::args()) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error [{}]: {err}", err.code());
            ExitCode::FAILURE
        }
    }
}
