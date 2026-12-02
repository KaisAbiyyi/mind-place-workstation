//! Entrypoint for the `mpw-daemon` binary.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("serve") {
        return match mpw_daemon::http::serve_command(&args[2..]) {
            Ok(never) => match never {},
            Err(err) => {
                eprintln!("error [{}]: {err}", err.code());
                ExitCode::FAILURE
            }
        };
    }
    match mpw_daemon::run_args(&args) {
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
