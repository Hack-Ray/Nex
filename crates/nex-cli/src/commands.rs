//! Workspace commands: read arguments, call the settings service, print its report.

use nex_core::error::{Error, Result};
use nex_core::printable;
use nex_core::scan::{scan, AnalyzerInfo, GapInfo, ScanReport};
use nex_core::workspace::{Approval, SourceInfo, Status, Workspace};
use serde_json::to_string as json;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

const USAGE: &str = "Usage:
  nex init [--json]
  nex add <path> --as <alias> [--allow-external] [--json]
  nex sources [--json]
  nex relocate <source> <new-path> [--allow-external] [--json]
  nex remove <source> [--json]
  nex bind <source> <database> [--json]
  nex doctor [--json]
  nex scan [--json]";

/// Lines of gaps in the text output. `--json` has all of them.
const SHOWN_GAPS: usize = 20;

pub struct Report {
    pub json: String,
    pub text: String,
    pub success: bool,
}

/// `--` ends the options, so what follows it is always a value.
pub fn wants_json(args: &[OsString]) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--json")
}

pub fn run(args: &[OsString], cwd: &Path) -> Result<Report> {
    let options = Options::parse(args)?;
    let values: Vec<_> = options.values.iter().map(OsString::as_os_str).collect();
    let command = values.first().and_then(|c| c.to_str()).unwrap_or("");
    // Reject options that the command would otherwise silently ignore.
    let allowed = match command {
        "add" => true,
        "relocate" => options.alias.is_none(),
        _ => options.alias.is_none() && !options.allow_external,
    };
    if !allowed {
        return Err(usage(format!("an option does not apply to {command}")));
    }
    let mut approve = |path: &Path| options.approve(path);
    let open = || Workspace::open(cwd);

    match (command, &values[values.len().min(1)..]) {
        ("add", [path]) => {
            let alias = options
                .alias
                .as_deref()
                .ok_or_else(|| usage("add needs --as <alias>"))?;
            let change = open()?.add(Path::new(path), alias, &mut approve)?;
            let text = describe(change.status, &change.source);
            report(json(&change), text)
        }
        ("relocate", [source, path]) => {
            let change = open()?.relocate(text(source)?, Path::new(path), &mut approve)?;
            let text = describe(change.status, &change.source);
            report(json(&change), text)
        }
        ("sources", []) => {
            let list = open()?.sources()?;
            let lines: Vec<_> = list.sources.iter().map(line).collect();
            report(json(&list), lines.join("\n"))
        }
        ("remove", [source]) => {
            let removal = open()?.remove(text(source)?)?;
            let mut lines = Vec::new();
            if let Some(source) = &removal.source {
                lines.push(format!(
                    "Removed {} (files kept at {})",
                    printable(&source.alias),
                    printable(&source.path)
                ));
            }
            for binding in &removal.removed_bindings {
                lines.push(format!(
                    "Removed binding {} -> {}",
                    printable(&binding.source),
                    printable(&binding.database)
                ));
            }
            report(json(&removal), lines.join("\n"))
        }
        ("bind", [source, database]) => {
            let change = open()?.bind(text(source)?, text(database)?)?;
            let action = match change.status {
                Status::Unchanged => "Already bound",
                _ => "Bound",
            };
            let mut text = format!("{action} {} -> {}", change.source, change.database);
            if let Some(previous) = &change.previous {
                text += &format!(" (was {previous})");
            }
            report(json(&change), text)
        }
        ("doctor", []) => {
            let diagnosis = open()?.doctor()?;
            let mut lines: Vec<_> = diagnosis
                .issues
                .iter()
                .map(|i| {
                    let [source, message, fix] =
                        [&i.source, &i.message, &i.fix].map(|s| printable(s));
                    format!("{source}: {message}\n  fix: {fix}")
                })
                .collect();
            lines.push(match diagnosis.issues.len() {
                0 => "No problems found".to_owned(),
                count => format!("Problems found: {count}"),
            });
            Ok(Report {
                success: diagnosis.ok,
                ..report(json(&diagnosis), lines.join("\n"))?
            })
        }
        ("scan", []) => {
            let result = scan(&open()?, &nex_analyzers::registry()?)?;
            report(json(&result), scanned(&result))
        }
        ("add" | "relocate" | "sources" | "remove" | "bind" | "doctor" | "scan", _) => {
            Err(usage(format!("wrong number of values for {command}")))
        }
        ("", _) => Err(usage("a command is required")),
        _ => Err(usage(format!("unknown command {command:?}"))),
    }
}

#[derive(Default)]
struct Options {
    values: Vec<OsString>,
    alias: Option<String>,
    allow_external: bool,
    json: bool,
}

impl Options {
    fn parse(args: &[OsString]) -> Result<Self> {
        let mut options = Self {
            json: wants_json(args),
            ..Self::default()
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                options.values.extend(args.by_ref().cloned());
            } else if arg == "--as" {
                let alias = args
                    .next()
                    .and_then(|a| a.to_str())
                    .filter(|a| !a.starts_with('-'))
                    .ok_or_else(|| usage("--as needs an alias"))?;
                if options.alias.replace(alias.to_owned()).is_some() {
                    return Err(usage("--as can be used only once"));
                }
            } else if arg == "--allow-external" {
                options.allow_external = true;
            } else if arg.to_string_lossy().starts_with('-') {
                if arg != "--json" {
                    return Err(usage(format!("unknown option {arg:?}")));
                }
            } else {
                options.values.push(arg.clone());
            }
        }
        Ok(options)
    }

    fn approve(&self, path: &Path) -> Approval {
        if self.allow_external {
            return Approval::Granted;
        }
        if self.json || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Approval::Unavailable;
        }
        match confirm(path, &mut io::stdin().lock(), &mut io::stderr()) {
            Ok(true) => Approval::Granted,
            _ => Approval::Denied,
        }
    }
}

fn confirm(path: &Path, input: &mut dyn BufRead, output: &mut dyn Write) -> io::Result<bool> {
    write!(
        output,
        "{} is outside this workspace. Allow nex to use it? [y/N] ",
        printable(&path.display().to_string())
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let answer = answer.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

fn describe(status: Status, source: &SourceInfo) -> String {
    let action = match status {
        Status::Added => "Added",
        Status::Relocated => "Relocated",
        _ => "Unchanged",
    };
    format!("{action} {}", line(source))
}

fn line(source: &SourceInfo) -> String {
    let mut line = format!("{}  {}", printable(&source.alias), printable(&source.path));
    if let Some(database) = &source.database {
        line += &format!("  -> {}", printable(database));
    }
    if source.external {
        line += "  [external]";
    }
    if !source.available {
        line += "  [missing]";
    }
    line
}

fn scanned(report: &ScanReport) -> String {
    let gaps = &report.gaps;
    let mut lines = vec![format!(
        "Snapshot {}: {} objects, {} relations, {} gaps",
        report.snapshot,
        report.objects,
        report.edges,
        gaps.len()
    )];
    for source in &report.sources {
        lines.push(format!("{}  {} files analyzed", source.alias, source.files));
    }
    // One line per missing analyzer instead of one per file.
    let missed = |analyzer: &AnalyzerInfo, gap: &GapInfo| {
        gap.code == "no_analyzer" && analyzer.reason.as_ref() == Some(&gap.detail)
    };
    for analyzer in &report.analyzers {
        let count = gaps.iter().filter(|gap| missed(analyzer, gap)).count();
        if let Some(reason) = analyzer.reason.as_ref().filter(|_| count > 0) {
            lines.push(format!(
                "{}  {count} not analyzed: {reason}",
                analyzer.language
            ));
        }
    }
    let listed: Vec<_> = gaps
        .iter()
        .filter(|gap| !report.analyzers.iter().any(|a| missed(a, gap)))
        .collect();
    if !listed.is_empty() {
        lines.push("Unconfirmed:".into());
    }
    for gap in listed.iter().take(SHOWN_GAPS) {
        lines.push(format!(
            "  {}  {}:{}  {}: {}",
            gap.source,
            printable(&gap.file),
            gap.line,
            gap.code,
            printable(&gap.detail)
        ));
    }
    if listed.len() > SHOWN_GAPS {
        let more = listed.len() - SHOWN_GAPS;
        lines.push(format!("  ... {more} more; use --json to list all"));
    }
    lines.join("\n")
}

fn report(json: serde_json::Result<String>, text: String) -> Result<Report> {
    Ok(Report {
        json: json.map_err(io::Error::from)?,
        text,
        success: true,
    })
}

fn text(value: &std::ffi::OsStr) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| usage(format!("{value:?} is not valid Unicode")))
}

fn usage(problem: impl std::fmt::Display) -> Error {
    Error::new("usage", format!("{problem}\n{USAGE}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_prompt_then_only_an_explicit_yes_approves() {
        for (answer, expected) in [
            ("y\n", true),
            ("YES\r\n", true),
            ("\n", false),
            ("", false),
            ("n\n", false),
            ("yep\n", false),
        ] {
            let mut output = Vec::new();
            let path = Path::new("shared").join("Server");
            let approved = confirm(&path, &mut answer.as_bytes(), &mut output).unwrap();
            assert_eq!(approved, expected, "{answer:?}");
            let prompt = String::from_utf8(output).unwrap();
            assert!(prompt.contains("Server") && prompt.ends_with("[y/N] "));
        }
    }
}
