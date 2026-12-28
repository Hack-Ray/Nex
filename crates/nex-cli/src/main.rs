mod commands;
mod mcp;
mod query;

use nex_core::{printable, Analyzer, InitReport};
use std::{env, io, process::ExitCode};

// Analyzers of source files belong to `nex scan`; see the nex-analyzers crate.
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

/// Messages have several lines of their own, but can repeat names from a project.
fn complain(error: impl std::fmt::Display) {
    let message = error.to_string();
    let lines: Vec<_> = message.lines().map(printable).collect();
    eprintln!("nex: {}", lines.join("\n"));
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "mcp") {
        return match mcp::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                complain(error);
                ExitCode::FAILURE
            }
        };
    }
    if let Some(command @ ("deps" | "refs" | "path" | "explain")) =
        args.first().and_then(|arg| arg.to_str())
    {
        return match query::run(command, &args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                complain(error);
                ExitCode::FAILURE
            }
        };
    }
    let command = args.iter().find(|arg| *arg != "--json");
    if command.is_some_and(|command| command == "init") {
        init(&args)
    } else {
        workspace(&args)
    }
}

fn workspace(args: &[std::ffi::OsString]) -> ExitCode {
    let json = commands::wants_json(args);
    let result = env::current_dir()
        .map_err(Into::into)
        .and_then(|cwd| commands::run(args, &cwd));
    match result {
        Ok(report) => {
            println!("{}", if json { report.json } else { report.text });
            if report.success {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            if json {
                let body = serde_json::json!({ "error": error.code, "message": error.message });
                println!("{body}");
            }
            complain(error);
            ExitCode::FAILURE
        }
    }
}

fn init(args: &[std::ffi::OsString]) -> ExitCode {
    let json = args.iter().any(|arg| arg == "--json");
    match run(args) {
        Ok(report) => {
            if json {
                // `init` analyzes nothing. "unavailable" stays for scripts that read this field.
                let status = if report.analyzers_run == 0 {
                    "unavailable"
                } else {
                    "completed"
                };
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
                let root = nex_core::plain(&report.root);
                println!(
                    "{action} {}\nNext: nex scan",
                    printable(&root.display().to_string())
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if json {
                println!(r#"{{"error":"init_failed"}}"#);
            }
            complain(error);
            ExitCode::FAILURE
        }
    }
}
