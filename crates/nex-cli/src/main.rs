mod query;

use nex_core::{Analyzer, InitReport};
use std::{env, io, process::ExitCode};

// Register built-in analyzers here as they become available.
const ANALYZERS: &[&dyn Analyzer] = &[];

fn run(args: &[std::ffi::OsString]) -> io::Result<InitReport> {
    let valid = match args {
        [command] => command == "init",
        [a, b] => (a == "init" && b == "--json") || (a == "--json" && b == "init"),
        _ => false,
    };
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: nex init [--json]",
        ));
    }
    nex_core::init(&env::current_dir()?, ANALYZERS)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(command @ ("deps" | "refs" | "path" | "explain")) =
        args.first().and_then(|arg| arg.to_str())
    {
        return match query::run(command, &args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("nex: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let json = args.iter().any(|arg| arg == "--json");
    match run(&args) {
        Ok(report) => {
            let status = if report.analyzers_run == 0 {
                "unavailable"
            } else {
                "completed"
            };
            if json {
                println!(
                    r#"{{"created":{},"analyzers":"{}","analyzers_run":{}}}"#,
                    report.created, status, report.analyzers_run
                );
            } else {
                let action = if report.created {
                    "Initialized"
                } else {
                    "Reused"
                };
                println!("{action} {}\nAnalyzers: {status}", report.root.display());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!(r#"{{"error":"init_failed"}}"#);
            }
            eprintln!("nex: {error}");
            ExitCode::FAILURE
        }
    }
}
