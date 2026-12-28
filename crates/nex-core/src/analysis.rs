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
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Codes of findings after which definitions of the file can be missing. An object that is
/// not found then may still exist.
pub const INCOMPLETE: [&str; 4] = [
    "parse_error",
    "analysis_failed",
    "conditional_code",
    "not_compiled",
];

/// Those of [`INCOMPLETE`] after which only the code that was left out is not known. What was
/// found, in this file and in all others, is as certain as without them.
pub const LEFT_OUT: [&str; 2] = ["conditional_code", "not_compiled"];

/// Longest detail of a finding, in characters. The core cuts longer ones.
pub const MAX_DETAIL: usize = 300;

pub trait SourceAnalyzer {
    /// For example `tsql` or `csharp`.
    fn language(&self) -> &str;

    /// Lowercase file name endings such as `.sql`. The longest match decides.
    fn extensions(&self) -> &[&str];

    /// Identifier rules of the database. `None` for a programming language.
    fn database(&self) -> Option<&dyn DatabaseRules>;

    /// Whether files explain each other, such as a project and its code. The analyzer
    /// then gets the files of all sources in one call.
    fn needs_all_files(&self) -> bool {
        false
    }

    /// Whether files in folders of installed packages, such as a virtual environment, are not
    /// part of the project. They then count as files that no analyzer declares.
    fn skips_packages(&self) -> bool {
        false
    }

    /// Whether it is a part of nex and can always run. A report then has it only when it was
    /// used, since there is nothing else to tell.
    fn is_built_in(&self) -> bool {
        false
    }

    /// Those of [`Self::extensions`] that are not text. nex does not open such files; the
    /// unit has only a [`Unit::path`].
    fn binaries(&self) -> &[&str] {
        &[]
    }

    /// Everything besides the units that a result depends on, for example the version of a
    /// parser. Results are used again as long as it stays the same. `None` means that this
    /// is not known, and that nothing is used again.
    fn identity(&self) -> Option<String> {
        None
    }

    /// Return one result per unit, in the same order. An error means that the analyzer
    /// itself failed: nothing of the scan is then published. Problems inside a unit
    /// are findings.
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>>;

    /// Whether [`Self::analyze_with`] uses the calls. Other results do not depend on them.
    fn reads_sql_calls(&self) -> bool {
        false
    }

    /// Like [`Self::analyze`], with methods that people declared to run SQL.
    fn analyze_with(&self, units: &[Unit], _calls: &[SqlCall]) -> Result<Vec<Analysis>> {
        self.analyze(units)
    }
}

/// Methods of a class that run the SQL in one of their arguments. The settings declare them,
/// because no source has their code or shows what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlCall {
    /// With or without the namespace.
    pub r#type: String,
    pub methods: Vec<String>,
    /// Position in the declaration of the method, from 0.
    pub sql_argument: u8,
}

/// A whole file or one SQL fragment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unit {
    /// Source ID, set when the analyzer gets files of several sources.
    pub source: String,
    /// Where the file is, set together with `source`. It must not appear in a result.
    pub path: Option<PathBuf>,
    /// Relative to the source, with `/` separators.
    pub file: String,
    pub text: String,
    /// How parameters are written, for example `@name`, `:name`, `%s` or `?`.
    /// Empty when the text has none.
    pub parameters: String,
    /// The database that the text starts in, when the settings tell it.
    pub database: Option<String>,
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
    /// Hash of the code outside of all definitions, which may still change what they mean.
    /// Comments and white space do not count. Without such code it is the SHA-256 of an
    /// empty text. `None` stands for the whole file.
    #[serde(default)]
    pub surroundings: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// For a change: like [`Reference::otherwise`], with at most one schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Vec<String>>,
    /// Name under which other programs import this code, for example an assembly.
    /// Equal names in different packages are different objects.
    #[serde(default)]
    pub package: Option<String>,
    pub name: String,
    pub line: u32,
    /// The text only changes an object that must be defined elsewhere.
    pub partial: bool,
    /// Hash of the definition with its body, without comments and white space. `None`
    /// stands for the whole file.
    #[serde(default)]
    pub content: Option<String>,
    /// For databases where functions with other parameters can share a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overload: Option<Overload>,
}

/// The parameters that a function takes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overload {
    /// Types that tell functions with the same name apart, each always written the same way.
    pub types: Vec<String>,
    /// Every parameter that a call can give, in order. Empty for one without a name.
    pub names: Vec<String>,
    /// How many of them have no default.
    pub required: u32,
    /// The last one takes any number of values.
    pub variadic: bool,
}

impl Overload {
    /// Whether the call can mean this one, by the number and names of its arguments. Types
    /// of arguments are not known.
    pub fn accepts(&self, call: &Arguments) -> bool {
        let count = call.count as usize;
        let most = self.names.len();
        let fits = count <= most || (self.variadic && !call.variadic);
        fits && count >= self.required as usize && call.names.iter().all(|n| self.names.contains(n))
    }
}

/// What a call passes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    pub count: u32,
    /// Of those that are passed by name.
    pub names: Vec<String>,
    /// The last one is a list for a parameter that takes any number of values.
    pub variadic: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The same if the text is run in the other way that is possible, for example without a
    /// transaction around it. The object is only known when both ways lead to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Vec<String>>,
    /// The package that defines the name. Without a `source`, exactly one source must
    /// have that package. Without either, code means its own source.
    #[serde(default)]
    pub package: Option<String>,
    /// ID of the source that defines the name, when a path confirms it.
    #[serde(default)]
    pub source: Option<String>,
    /// The relation leads from the named object to `from`. An interface, for example, may
    /// run the methods that implement it, but only those know about it.
    #[serde(default)]
    pub incoming: bool,
    pub name: String,
    /// The analyzed file of the same source that `line` belongs to, if it is another one.
    #[serde(default)]
    pub file: Option<String>,
    pub line: u32,
    /// For a call. `None` when any function with this name can be meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Arguments>,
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
    /// The program does not show the kind either, but it is this one if a binding connects
    /// the source with such a database.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_bound: bool,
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
    let mut files = HashMap::new();
    let mut sources = HashSet::new();
    if analyzer.needs_all_files() {
        for unit in units {
            files.insert((&*unit.source, &*unit.file), line_count(&unit.text));
            sources.insert(&*unit.source);
        }
    }
    for (unit, result) in units.iter().zip(results) {
        for r in &result.references {
            let lines = r.file.as_ref().map(|f| files.get(&(&*unit.source, &**f)));
            let line = lines.is_none_or(|last| last.is_some_and(|last| r.line <= *last));
            let source = r.source.as_ref().is_none_or(|s| sources.contains(&**s));
            if !line || !source {
                let reason = "a reference is to an unknown file, line or source";
                let file = printable(&unit.file);
                return Err(invalid(analyzer, format!("{file}: {reason}")));
            }
        }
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
        named(&[d.package.as_ref()])?;
        let otherwise = d.otherwise.iter().flatten();
        named(&otherwise.map(Some).collect::<Vec<_>>())?;
    }
    for r in &result.references {
        match r.file {
            Some(_) if r.line > 0 => {}
            _ => line(r.line)?,
        }
        from(r.from)?;
        word(&r.kind, u8::is_ascii_uppercase)?;
        for target in &r.targets {
            word(target, u8::is_ascii_lowercase)?;
        }
        named(&[Some(&r.name), r.database.as_ref(), r.package.as_ref()])?;
        let schemas = r.schemas.iter().chain(r.otherwise.iter().flatten());
        named(&schemas.map(Some).collect::<Vec<_>>())?;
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

    /// The entries that claim a file. Of several ones that for the database `kind` of the
    /// source gets it. Without it, the database of the file is unknown.
    pub(crate) fn for_file(&self, name: &str, kind: &str) -> Vec<usize> {
        let name = name.to_lowercase();
        let length = |entry: &Entry| {
            let endings = entry.extensions.iter();
            endings
                .filter(|e| name.ends_with(*e))
                .map(String::len)
                .max()
        };
        let longest = self.entries.iter().filter_map(length).max();
        let claims = |&i: &usize| longest.is_some() && length(&self.entries[i]) == longest;
        let all: Vec<_> = (0..self.entries.len()).filter(claims).collect();
        let is_kind = |i: &&usize| self.entries[**i].database_kind == kind;
        match all.iter().find(is_kind) {
            Some(&one) if all.len() > 1 => vec![one],
            _ => all,
        }
    }

    pub(crate) fn for_database(&self, kind: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| !kind.is_empty() && e.database_kind == kind)
    }
}
