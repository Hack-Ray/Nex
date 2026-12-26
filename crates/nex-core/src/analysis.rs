//! What every analyzer accepts and returns, whether it is Rust code or another process.
//!
//! - An analyzer declares its file types, its language and, for SQL, its database.
//! - It returns names as written. The core decides which objects those names mean.
//! - A language analyzer never interprets SQL. It returns [`Fragment`]s, which the core
//!   sends to the analyzer of that database and maps back to lines of the source file.
//! - Whatever cannot be confirmed is a [`Finding`]. It never fails the scan.
//!
//! New languages and databases only need another [`Registry::register`] call.

use crate::error::{Error, Result};
use crate::{printable, DatabaseRules};
use serde::{Deserialize, Serialize};

/// Longest detail of a finding, in characters. The core cuts longer ones.
pub const MAX_DETAIL: usize = 300;

pub trait SourceAnalyzer {
    /// For example `tsql` or `csharp`.
    fn language(&self) -> &str;

    /// Lowercase file name endings such as `.sql`. The longest match decides.
    fn extensions(&self) -> &[&str];

    /// Identifier rules of the database. `None` for a programming language.
    fn database(&self) -> Option<&dyn DatabaseRules>;

    /// Return one result per unit, in the same order. An error means that the analyzer
    /// itself failed: nothing of the scan is then published. Problems inside a unit
    /// are findings.
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>>;
}

/// A whole file or one SQL fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// Relative to the source, with `/` separators.
    pub file: String,
    pub text: String,
    /// How parameters are written, for example `@name`, `:name`, `%s` or `?`.
    /// Empty when the text has none.
    pub parameters: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Analysis {
    /// Repeats the declaration of the analyzer, so a mix-up cannot go unnoticed.
    pub language: String,
    /// Empty for a programming language.
    pub database_kind: String,
    pub definitions: Vec<Definition>,
    pub references: Vec<Reference>,
    pub findings: Vec<Finding>,
    pub fragments: Vec<Fragment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    /// Index of the earlier definition whose code makes this change, for example a
    /// procedure that alters a table. `None` means the file.
    pub from: Option<usize>,
    /// Open vocabulary in lower case, for example `table` or `method`.
    pub kind: String,
    /// The database that the script selected, when it says so.
    pub database: Option<String>,
    pub schema: Option<String>,
    pub name: String,
    pub line: u32,
    /// The text only changes an object that must be defined elsewhere.
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// The text may also mean something that is no object, such as a method of a column.
    /// It never becomes a relation, and a gap only when such an object exists.
    pub uncertain: bool,
    /// Index of the definition that contains the reference. `None` means the file.
    pub from: Option<usize>,
    /// Open vocabulary in upper case, for example `READS`, `WRITES` or `EXECUTES`.
    pub kind: String,
    /// Kinds of objects that can be meant.
    pub targets: Vec<String>,
    pub database: Option<String>,
    /// Schemas in the order in which the database tries them. Empty when unknown.
    pub schemas: Vec<String>,
    pub name: String,
    pub line: u32,
}

/// Something that could not be analyzed or confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub from: Option<usize>,
    /// Stable, in lower case, for example `dynamic_sql`.
    pub code: String,
    /// For people. Never quote the text: it can contain passwords, and snapshots keep this.
    /// Names of objects are fine. See [`MAX_DETAIL`].
    pub detail: String,
    pub line: u32,
}

/// SQL inside a program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fragment {
    pub from: Option<usize>,
    pub text: String,
    /// `None` when the program does not show which database it uses.
    pub database_kind: Option<String>,
    pub parameters: String,
    /// The source line of every line of `text`.
    pub lines: Vec<u32>,
}

/// Lines end with LF, CRLF or a single CR. The end of the text starts no new count.
pub fn line_count(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let ends = (0..bytes.len())
        .filter(|&i| bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n')));
    u32::try_from(ends.count() + 1).unwrap_or(u32::MAX)
}

/// Check a complete answer before any of it is used.
pub fn validate(analyzer: &dyn SourceAnalyzer, units: &[Unit], results: &[Analysis]) -> Result<()> {
    if units.len() != results.len() {
        let (want, got) = (units.len(), results.len());
        return Err(invalid(analyzer, format!("{got} results for {want} files")));
    }
    for (unit, result) in units.iter().zip(results) {
        check(analyzer, unit, result)
            .map_err(|reason| invalid(analyzer, format!("{}: {reason}", printable(&unit.file))))?;
    }
    Ok(())
}

fn check(
    analyzer: &dyn SourceAnalyzer,
    unit: &Unit,
    result: &Analysis,
) -> std::result::Result<(), String> {
    let is_sql = analyzer.database().is_some();
    let kind = analyzer.database().map_or("", |rules| rules.kind());
    if result.language != analyzer.language() || result.database_kind != kind {
        return Err(format!(
            "result is for {}/{}",
            result.language, result.database_kind
        ));
    }
    let last = line_count(&unit.text);
    let line = |line: u32| match line {
        0 => Err("lines start at 1".to_owned()),
        line if line > last => Err(format!("line {line} of {last}")),
        _ => Ok(()),
    };
    let from = |from: Option<usize>| match from {
        Some(index) if index >= result.definitions.len() => {
            Err(format!("definition {index} does not exist"))
        }
        _ => Ok(()),
    };
    // Also keeps type names of a parser library out of the graph.
    let word = |text: &str, letter: fn(&u8) -> bool| {
        let valid = !text.is_empty() && text.bytes().all(|b| letter(&b) || b == b'_');
        valid
            .then_some(())
            .ok_or_else(|| format!("{text:?} is not a valid kind or code"))
    };
    let named = |names: &[Option<&String>]| {
        let empty = names.iter().flatten().any(|name| name.is_empty());
        (!empty)
            .then_some(())
            .ok_or_else(|| "a name is empty".to_owned())
    };
    for (index, d) in result.definitions.iter().enumerate() {
        line(d.line)?;
        if d.from.is_some_and(|from| from >= index) {
            return Err(format!("definition {index} is not inside an earlier one"));
        }
        word(&d.kind, u8::is_ascii_lowercase)?;
        named(&[Some(&d.name), d.schema.as_ref(), d.database.as_ref()])?;
    }
    for r in &result.references {
        line(r.line)?;
        from(r.from)?;
        word(&r.kind, u8::is_ascii_uppercase)?;
        for target in &r.targets {
            word(target, u8::is_ascii_lowercase)?;
        }
        named(&[Some(&r.name), r.database.as_ref()])?;
        named(&r.schemas.iter().map(Some).collect::<Vec<_>>())?;
    }
    for f in &result.findings {
        line(f.line)?;
        from(f.from)?;
        word(&f.code, u8::is_ascii_lowercase)?;
    }
    if is_sql && !result.fragments.is_empty() {
        return Err("a SQL analyzer cannot return SQL fragments".into());
    }
    for f in &result.fragments {
        from(f.from)?;
        for &number in &f.lines {
            line(number)?;
        }
        if f.lines.len() != line_count(&f.text) as usize {
            return Err("a fragment needs one source line per line of SQL".into());
        }
    }
    Ok(())
}

fn invalid(analyzer: &dyn SourceAnalyzer, reason: String) -> Error {
    let language = analyzer.language();
    Error::new(
        "invalid_analysis",
        format!("the {language} analyzer returned an invalid result: {reason}"),
    )
}

/// The analyzers of one scan.
#[derive(Default)]
pub struct Registry {
    pub(crate) entries: Vec<Entry>,
}

pub(crate) struct Entry {
    pub language: String,
    /// Empty for a programming language.
    pub database_kind: String,
    pub extensions: Vec<String>,
    /// The reason when the analyzer cannot run.
    pub analyzer: std::result::Result<Box<dyn SourceAnalyzer>, String>,
}

impl Registry {
    pub fn register(&mut self, analyzer: Box<dyn SourceAnalyzer>) -> Result<()> {
        self.push(Entry {
            language: analyzer.language().to_owned(),
            database_kind: analyzer
                .database()
                .map_or_else(String::new, |rules| rules.kind().to_owned()),
            extensions: analyzer.extensions().iter().map(|&e| e.into()).collect(),
            analyzer: Ok(analyzer),
        })
    }

    /// Declare files that nex knows but cannot analyze here. They become findings
    /// instead of silently missing dependencies.
    pub fn unavailable(
        &mut self,
        language: &str,
        database_kind: &str,
        extensions: &[&str],
        reason: impl Into<String>,
    ) -> Result<()> {
        self.push(Entry {
            language: language.to_owned(),
            database_kind: database_kind.to_owned(),
            extensions: extensions.iter().map(|&e| e.into()).collect(),
            analyzer: Err(reason.into()),
        })
    }

    fn push(&mut self, entry: Entry) -> Result<()> {
        // SQL is routed by database and code by language, so that key must be unique.
        let key = |e: &Entry| match e.database_kind.as_str() {
            "" => (false, e.language.clone()),
            kind => (true, kind.to_owned()),
        };
        if self.entries.iter().any(|e| key(e) == key(&entry)) {
            return Err(Error::new(
                "duplicate_analyzer",
                format!("two analyzers are registered for {}", key(&entry).1),
            ));
        }
        self.entries.push(entry);
        Ok(())
    }

    /// The entries that claim a file. More than one means that its database is unknown.
    pub(crate) fn for_file(&self, name: &str) -> Vec<usize> {
        let name = name.to_lowercase();
        let length = |entry: &Entry| {
            let endings = entry.extensions.iter();
            endings
                .filter(|e| name.ends_with(*e))
                .map(String::len)
                .max()
        };
        let longest = self.entries.iter().filter_map(length).max();
        (0..self.entries.len())
            .filter(|&i| longest.is_some() && length(&self.entries[i]) == longest)
            .collect()
    }

    pub(crate) fn for_database(&self, kind: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| !kind.is_empty() && e.database_kind == kind)
    }
}
