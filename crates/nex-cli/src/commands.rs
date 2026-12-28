//! Workspace commands: read arguments, call the settings service, print its report.

use nex_analyzers::{registry, Jobs};
use nex_core::config::DEFAULT_KIND;
use nex_core::error::{Error, Result};
use nex_core::impact::{impact, Change, ImpactReport, Kind, Origin, Place, User};
use nex_core::printable;
use nex_core::scan::{scan, scan_full, AnalyzerInfo, GapInfo, ScanReport};
use nex_core::status::{status, SnapshotEntry, SourceStatus, State, StatusReport};
use nex_core::workspace::{Approval, SourceInfo, Status, Workspace};
use serde_json::to_string as json;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

const USAGE: &str = "Usage:
  nex init [--json]
  nex add <path> --as <alias> [--database <kind>] [--database-from-folder] [--allow-external] [--json]
  nex sources [--json]
  nex relocate <source> <new-path> [--allow-external] [--json]
  nex remove <source> [--json]
  nex bind <source> <database> [--json]
  nex database <source> <sqlserver|postgresql> [--database-from-folder] [--json]
  nex doctor [--json]
  nex scan [--full] [--jobs <n>] [--json]
  nex status [--json]
  nex impact [--base <snapshot>] [--depth <n>] [--json]";

/// Lines of gaps in the text output. `--json` has all of them.
const SHOWN_GAPS: usize = 20;
/// The same for files of a source, changed objects, and dependents of one object.
const SHOWN_FILES: usize = 10;
const SHOWN_CHANGES: usize = 50;
const SHOWN_DEPENDENTS: usize = 20;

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
    let given = [
        (options.alias.is_some(), &["add"][..]),
        (options.database.is_some(), &["add"]),
        (options.database_from_folder, &["add", "database"]),
        (options.allow_external, &["add", "relocate"]),
        (options.full || options.jobs.is_some(), &["scan"]),
        (
            options.base.is_some() || options.depth.is_some(),
            &["impact"],
        ),
    ];
    let allowed = given
        .iter()
        .all(|(is_given, commands)| !is_given || commands.contains(&command));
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
            let kind = options.database.as_deref();
            let from_folder = options.database_from_folder;
            let path = Path::new(path);
            let change = open()?.add_database(path, alias, kind, from_folder, &mut approve)?;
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
        ("database", [source, kind]) => {
            let from_folder = options.database_from_folder;
            let change = open()?.set_database(text(source)?, text(kind)?, from_folder)?;
            let text = describe(change.status, &change.source);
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
            let scan = if options.full { scan_full } else { scan };
            let result = scan(&open()?, &registry(options.jobs.unwrap_or_default())?)?;
            report(json(&result), scanned(&result))
        }
        ("status", []) => {
            let result = status(&open()?, &registry(Jobs::default())?)?;
            report(json(&result), status_text(&result))
        }
        ("impact", []) => {
            let depth = options.depth.unwrap_or(usize::MAX);
            let registry = registry(Jobs::default())?;
            let result = impact(&open()?, &registry, options.base, depth)?;
            report(json(&result), impact_text(&result))
        }
        (
            "add" | "relocate" | "sources" | "remove" | "bind" | "database" | "doctor" | "scan"
            | "status" | "impact",
            _,
        ) => Err(usage(format!("wrong number of values for {command}"))),
        ("", _) => Err(usage("a command is required")),
        _ => Err(usage(format!("unknown command {command:?}"))),
    }
}

#[derive(Default)]
struct Options {
    values: Vec<OsString>,
    alias: Option<String>,
    database: Option<String>,
    database_from_folder: bool,
    allow_external: bool,
    json: bool,
    full: bool,
    base: Option<i64>,
    depth: Option<usize>,
    jobs: Option<Jobs>,
}

/// The value after an option that needs a number and can be used once.
fn number<T: std::str::FromStr>(
    name: &str,
    range: &str,
    slot: &mut Option<T>,
    value: Option<&OsString>,
) -> Result<()> {
    let value = value.and_then(|v| v.to_str()).and_then(|v| v.parse().ok());
    let value = value.ok_or_else(|| usage(format!("{name} needs a number{range}")))?;
    match slot.replace(value) {
        Some(_) => Err(usage(format!("{name} can be used only once"))),
        None => Ok(()),
    }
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
            } else if arg == "--database" {
                let kind = args
                    .next()
                    .and_then(|a| a.to_str())
                    .filter(|a| !a.starts_with('-'))
                    .ok_or_else(|| usage("--database needs a kind, for example postgresql"))?;
                if options.database.replace(kind.to_owned()).is_some() {
                    return Err(usage("--database can be used only once"));
                }
            } else if arg == "--database-from-folder" {
                options.database_from_folder = true;
            } else if arg == "--full" {
                options.full = true;
            } else if arg == "--base" {
                number("--base", "", &mut options.base, args.next())?;
            } else if arg == "--depth" {
                number("--depth", "", &mut options.depth, args.next())?;
            } else if arg == "--jobs" {
                let range = format!(" from 1 to {}", Jobs::MAX);
                number("--jobs", &range, &mut options.jobs, args.next())?;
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
        Status::Changed => "Changed",
        _ => "Unchanged",
    };
    format!("{action} {}", line(source))
}

fn line(source: &SourceInfo) -> String {
    let mut line = format!("{}  {}", printable(&source.alias), printable(&source.path));
    if let Some(database) = &source.database {
        line += &format!("  -> {}", printable(database));
    }
    line += &kind_text(&source.database_kind);
    if source.database_from_folder {
        line += "  [database from folder]";
    }
    if source.external {
        line += "  [external]";
    }
    if !source.available {
        line += "  [missing]";
    }
    line
}

/// Only when it is not the usual one.
fn kind_text(kind: &str) -> String {
    match kind {
        DEFAULT_KIND => String::new(),
        other => format!("  [{other}]"),
    }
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
    if report.rebuilt {
        lines.push("The index was damaged. A new one was made; the old one is .nex/index.db.damaged and its snapshots are gone.".into());
    }
    for analyzer in report.analyzers.iter().filter(|a| a.reused > 0) {
        lines.push(format!(
            "{}  {} analyzed, {} unchanged",
            analyzer.language, analyzer.analyzed, analyzer.reused
        ));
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

fn snapshot_text(snapshot: &SnapshotEntry) -> String {
    match &snapshot.created {
        Some(created) => format!("{} ({created})", snapshot.id),
        None => format!("{} (from an older nex)", snapshot.id),
    }
}

fn revision_text(commit: Option<&str>, uncommitted: Option<usize>) -> String {
    let commit = match commit {
        // Long enough to be unique in practice, like in Git itself.
        Some(id) => format!("commit {}", id.get(..12).unwrap_or(id)),
        None => "no commit yet".into(),
    };
    match uncommitted {
        Some(0) | None => commit,
        Some(count) => format!("{commit}, {count} uncommitted"),
    }
}

/// `lines` and then how many are left out.
fn shorten(
    lines: impl ExactSizeIterator<Item = String>,
    limit: usize,
    indent: &str,
) -> Vec<String> {
    let more = lines.len().saturating_sub(limit);
    let mut shown: Vec<_> = lines.take(limit).collect();
    if more > 0 {
        shown.push(format!("{indent}... {more} more; use --json to list all"));
    }
    shown
}

fn word(value: impl serde::Serialize) -> String {
    let value = serde_json::to_value(value).unwrap_or_default();
    value.as_str().unwrap_or_default().replace('_', " ")
}

fn status_text(report: &StatusReport) -> String {
    let mut lines = vec![match &report.snapshot {
        None => "Not scanned yet; run `nex scan`".to_owned(),
        Some(snapshot) => {
            let advice = match report.index {
                State::Current => "",
                State::Offline => "; some sources are offline",
                _ => "; run `nex scan`",
            };
            let index = word(report.index);
            format!("Snapshot {}: {index}{advice}", snapshot_text(snapshot))
        }
    }];
    for reason in &report.reasons {
        lines.push(match *reason {
            "settings_changed" => {
                "The sources or bindings changed since the snapshot, or the declared SQL calls did"
                    .into()
            }
            "analyzer_changed" => "The snapshot was made with other analyzers".into(),
            _ => "The snapshot is from an older nex; what changed since then is not known".into(),
        });
    }
    for source in &report.sources {
        lines.extend(source_text(source));
    }
    if report.snapshots.len() > 1 {
        let ids: Vec<_> = report.snapshots.iter().map(|s| s.id.to_string()).collect();
        lines.push(format!("Kept snapshots: {}", ids.join(", ")));
    }
    lines.join("\n")
}

fn source_text(source: &SourceStatus) -> Vec<String> {
    let kind = kind_text(&source.database_kind);
    let mut line = format!("{}{kind}  {}", source.alias, word(source.state));
    if let Some(problem) = source.problem {
        line += &format!(": {problem}");
    }
    let scanned = source.scanned.as_ref();
    if let Some(now) = &source.now {
        let text = match now.repository {
            "git" => {
                let count = now.uncommitted.as_ref().map(Vec::len);
                revision_text(now.commit.as_deref(), count)
            }
            "none" => "not in Git".into(),
            _ => format!("version unknown: {}", now.reason.unwrap_or_default()),
        };
        line += &format!("  {text}");
        // Only when it adds something.
        if let Some(before) = scanned.filter(|s| s.commit != now.commit && s.repository == "git") {
            let before = revision_text(before.commit.as_deref(), before.uncommitted);
            line += &format!("  (scanned at {before})");
        }
    } else if let Some(before) = scanned.filter(|s| s.repository == "git") {
        let before = revision_text(before.commit.as_deref(), before.uncommitted);
        line += &format!("  (scanned at {before})");
    }
    let mut lines = vec![line];
    let files = source.changes.iter();
    let files = files.map(|f| format!("  {}  {}", word(f.change), printable(&f.file)));
    lines.extend(shorten(files, SHOWN_FILES, "  "));
    lines
}

fn impact_text(report: &ImpactReport) -> String {
    let mut lines = vec![format!(
        "Compared with snapshot {}",
        snapshot_text(&report.base)
    )];
    let mut any = false;
    for source in report.sources.iter().filter(|s| s.compared) {
        any |= !source.files.is_empty();
        lines.push(match source.files.len() {
            0 => format!("{}  no changed files", source.alias),
            count => format!("{}  {count} changed files", source.alias),
        });
        let files = source.files.iter();
        let files = files.map(|f| format!("  {}  {}", word(f.change), printable(&f.file)));
        lines.extend(shorten(files, SHOWN_FILES, "  "));
    }
    let users = report.users();
    let changes = report.changes.iter();
    let changes = changes.map(|change| change_text(change, &users.of(change)));
    lines.extend(shorten(changes, SHOWN_CHANGES, ""));
    if report.changes.is_empty() {
        lines.push(match report.complete {
            true => "No object changed".into(),
            false => "No changed object was found, but not everything could be compared".into(),
        });
        // Most likely the changes were already scanned.
        if let ([.., earlier], false) = (report.other_bases.as_slice(), any) {
            lines.push(format!(
                "To compare with an earlier snapshot, run `nex impact --base {}`",
                earlier.id
            ));
        }
    }
    if !report.unconfirmed.is_empty() {
        lines.push("Unconfirmed:".into());
    }
    let notes = report.unconfirmed.iter().map(|note| {
        let mut line = "  ".to_owned();
        if let Some(source) = &note.source {
            line += &format!("{source}  ");
        }
        if let Some(file) = &note.file {
            line += &format!("{}  ", printable(file));
        }
        line + &format!("{}: {}", note.code, printable(&note.detail))
    });
    lines.extend(shorten(notes, SHOWN_GAPS, "  "));
    lines.join("\n")
}

fn change_text(change: &Change, users: &[User]) -> String {
    let places = if change.new.is_empty() {
        &change.old
    } else {
        &change.new
    };
    let place = |p: &Place| format!("{}:{}", printable(&p.file), p.line);
    let places: Vec<_> = places.iter().map(place).collect();
    let mut line = word(change.change);
    match change.reason.as_deref() {
        Some("content") | None => {}
        Some(reason) => line += &format!(" ({})", reason.replace('_', " ")),
    }
    line += &format!("  {}  {}", printable(&change.name), places.join(", "));
    if change.change == Kind::Unconfirmed {
        let detail = change.detail.as_deref().unwrap_or_default();
        line += &format!("  {}", printable(detail));
    }
    let mut lines = vec![line];
    let dependents = users.iter().map(user_text);
    lines.extend(shorten(dependents, SHOWN_DEPENDENTS, "  "));
    lines.join("\n")
}

fn user_text(user: &User) -> String {
    let dependent = user.dependent;
    let place = |p: &Place| format!("{}:{}", printable(&p.file), p.line);
    let places: Vec<_> = user.places().iter().map(place).collect();
    let graph = match user.graph() {
        Origin::Old => "old",
        Origin::New => "new",
        Origin::Both => "both",
    };
    format!(
        "  {}  {graph}  {}  {} {}  {}",
        user.distance(),
        printable(&dependent.name),
        dependent.relation,
        printable(&dependent.uses_name),
        places.join(", ")
    )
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
