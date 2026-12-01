//! Entrypoint for the `mpw-daemon` binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    match mpw_daemon::run_args(std::env::args()) {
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
