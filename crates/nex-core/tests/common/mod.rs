//! Analyzers and a workspace for tests about changes. The languages are invented, but tell
//! nex the same as the real ones: hashes of their definitions and an identity.

use nex_core::analysis::{Analysis, Definition, Finding, Fragment, Reference, Registry};
use nex_core::analysis::{SourceAnalyzer, Unit};
use nex_core::error::Result;
use nex_core::fingerprint::of_bytes;
use nex_core::scan::{scan, scan_full, ScanReport};
use nex_core::workspace::{Approval, Workspace};
use nex_core::{init, latest_graph, DatabaseRules, Graph};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, process};

/// Files that the analyzers got, so an empty list means that none of them ran.
pub type Log = Rc<RefCell<Vec<String>>>;

struct Rules;

impl DatabaseRules for Rules {
    fn kind(&self) -> &str {
        "demo"
    }
    fn default_schema(&self) -> &str {
        "dbo"
    }
    fn normalize(&self, id: &str) -> String {
        id.to_lowercase()
    }
}

/// `table <name>` and `proc <name>` start a definition, `uses <name>` is in it. `use <name>`
/// selects a database, `#` starts a comment, `end` ends a definition and `???` is an error.
struct Sql {
    identity: Option<String>,
    log: Log,
}

/// `fn <name>` starts a function, `call [package/]<name>` and `sql <name>` are in it.
/// `let <name> <value>` is a constant for all files of the source, used as `sql $<name>`.
/// `run <text>` is any other SQL. What is between `off` and `on` is not analyzed. A `.project` file has the name of the
/// package of its source. `.bin` files are not text.
struct Code {
    identity: Option<String>,
    log: Log,
}

fn text(parts: &[&str]) -> String {
    match parts {
        [] => of_bytes(b""),
        parts => of_bytes(parts.join("\n").as_bytes()),
    }
}

/// Splits lines into those of each definition and the others.
fn hashes(source: &str, starts: &[&str]) -> (Vec<String>, String) {
    let (mut inside, mut outside) = (Vec::<Vec<&str>>::new(), Vec::new());
    let mut open = false;
    for line in source.lines().map(str::trim) {
        let word = line.split(' ').next().unwrap_or_default();
        if starts.contains(&word) {
            inside.push(Vec::new());
            open = true;
        }
        match line {
            "" => {}
            _ if line.starts_with('#') => {}
            "end" => open = false,
            _ if open => inside.last_mut().unwrap().push(line),
            _ => outside.push(line),
        }
    }
    (inside.iter().map(|d| text(d)).collect(), text(&outside))
}

fn finding(code: &str, detail: String, line: u32) -> Finding {
    Finding {
        from: None,
        code: code.into(),
        detail,
        line,
    }
}

impl SourceAnalyzer for Sql {
    fn language(&self) -> &str {
        "demosql"
    }
    fn extensions(&self) -> &[&str] {
        &[".sql"]
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        Some(&Rules)
    }
    fn identity(&self) -> Option<String> {
        self.identity.clone()
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        let files = units.iter().map(|u| u.file.clone());
        self.log.borrow_mut().extend(files);
        Ok(units.iter().map(sql).collect())
    }
}

fn sql(unit: &Unit) -> Analysis {
    let (contents, outside) = hashes(&unit.text, &["table", "proc"]);
    let mut result = Analysis {
        language: "demosql".into(),
        database_kind: "demo".into(),
        surroundings: Some(outside),
        ..Analysis::default()
    };
    let mut database = None;
    let mut from = None;
    for (line, text) in (1..).zip(unit.text.lines().map(str::trim)) {
        match text.split_once(' ') {
            Some(("use", name)) => database = Some(name.to_owned()),
            Some((kind @ ("table" | "proc"), name)) => {
                from = Some(result.definitions.len());
                result.definitions.push(Definition {
                    kind: kind.into(),
                    database: database.clone(),
                    schema: Some("dbo".into()),
                    name: name.into(),
                    line,
                    content: Some(contents[result.definitions.len()].clone()),
                    ..Definition::default()
                });
            }
            Some(("uses", name)) => result.references.push(Reference {
                from,
                kind: "USES".into(),
                targets: vec!["table".into(), "proc".into()],
                schemas: vec!["dbo".into()],
                name: name.into(),
                line,
                ..Reference::default()
            }),
            _ if text == "end" => from = None,
            _ if text == "???" => {
                let error = finding("parse_error", "synthetic".into(), line);
                result.findings.push(error);
            }
            _ => {}
        }
    }
    result
}

impl SourceAnalyzer for Code {
    fn language(&self) -> &str {
        "democode"
    }
    fn extensions(&self) -> &[&str] {
        &[".code", ".project", ".bin"]
    }
    fn binaries(&self) -> &[&str] {
        &[".bin"]
    }
    fn needs_all_files(&self) -> bool {
        true
    }
    fn reads_sql_calls(&self) -> bool {
        true
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        None
    }
    fn identity(&self) -> Option<String> {
        self.identity.clone()
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        let files = units.iter().map(|u| u.file.clone());
        self.log.borrow_mut().extend(files);
        Ok(units.iter().map(|unit| code(unit, units)).collect())
    }
}

fn code(unit: &Unit, all: &[Unit]) -> Analysis {
    let mut result = Analysis {
        language: "democode".into(),
        ..Analysis::default()
    };
    if unit.file.ends_with(".bin") {
        // Read like a real library: at the time of the analysis.
        let size = fs::read(unit.path.as_ref().unwrap()).unwrap().len();
        let library = finding("library", format!("{size} bytes"), 1);
        result.findings.push(library);
        result.definitions.push(Definition {
            kind: "library".into(),
            name: unit.file.clone(),
            line: 1,
            ..Definition::default()
        });
        return result;
    }
    if unit.file.ends_with(".project") {
        return result;
    }
    let mut projects = all.iter().filter(|u| u.source == unit.source);
    let project = projects.find(|u| u.file.ends_with(".project"));
    let package = project.map(|p| p.text.trim().to_owned());
    if unit.text.contains("???") {
        let error = finding("parse_error", "synthetic".into(), 1);
        result.findings.push(error);
        return result;
    }
    let mut off = false;
    let mut mark = |line: &str| {
        off = line.trim() == "off" || (off && line.trim() != "on");
        if off {
            format!("off {line}")
        } else {
            line.to_owned()
        }
    };
    let lines: Vec<_> = unit.text.lines().map(&mut mark).collect();
    let (contents, outside) = hashes(&lines.join("\n"), &["fn"]);
    result.surroundings = Some(outside);
    let constant = |name: &str| {
        let files = all.iter().filter(|u| u.source == unit.source);
        let mut lines = files.flat_map(|u| u.text.lines());
        let value = lines.find_map(|l| l.trim().strip_prefix("let ")?.split_once(' '));
        value.filter(|(n, _)| *n == name).map(|(_, value)| value)
    };
    let mut from = None;
    for (line, text) in (1..).zip(lines.iter().map(|line| line.trim())) {
        match text.split_once(' ') {
            Some(("off", "off")) => {
                let gap = finding("conditional_code", "synthetic".into(), line);
                result.findings.push(gap);
            }
            Some(("fn", name)) => {
                from = Some(result.definitions.len());
                result.definitions.push(Definition {
                    kind: "function".into(),
                    package: package.clone(),
                    name: name.into(),
                    line,
                    content: Some(contents[result.definitions.len()].clone()),
                    ..Definition::default()
                });
            }
            Some(("call", name)) => {
                let (other, name) = match name.split_once('/') {
                    Some((other, name)) => (Some(other.to_owned()), name),
                    None => (package.clone(), name),
                };
                result.references.push(Reference {
                    from,
                    kind: "CALLS".into(),
                    targets: vec!["function".into()],
                    package: other,
                    name: name.into(),
                    line,
                    ..Reference::default()
                });
            }
            Some(("sql", name)) => result.fragments.push(Fragment {
                from,
                text: match name.strip_prefix('$') {
                    Some(name) => format!("uses {}", constant(name).unwrap_or("Unknown")),
                    None => format!("uses {name}"),
                },
                database_kind: Some("demo".into()),
                if_bound: false,
                parameters: String::new(),
                lines: vec![line],
            }),
            Some(("run", text)) => result.fragments.push(Fragment {
                from,
                text: text.replace(';', "\n"),
                database_kind: Some("demo".into()),
                if_bound: false,
                parameters: String::new(),
                lines: vec![line; text.split(';').count()],
            }),
            _ if text == "end" => from = None,
            _ => {}
        }
    }
    result
}

pub struct Sandbox {
    pub folder: PathBuf,
    pub log: Log,
    pub sql: Option<&'static str>,
    pub code: Option<&'static str>,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

#[allow(dead_code)] // Not every test file needs all of it.
impl Sandbox {
    /// A workspace in `app`.
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!("nex-{name}-{}-{id}", process::id()));
        fs::create_dir_all(folder.join("app")).unwrap();
        init(&folder.join("app"), &[]).unwrap();
        Self {
            folder,
            log: Log::default(),
            sql: Some("1"),
            code: Some("1"),
        }
    }

    /// The sources `server`, whose code is the package `Shop`, and `db`. `app` calls the
    /// server, and the server runs procedures of the database.
    pub fn shop(name: &str) -> Self {
        let sandbox = Self::new(name);
        sandbox.write("db/tables.sql", "table Orders\nend\ntable Audit\nend\n");
        sandbox.write("db/save.sql", "proc Save\nuses Orders\n");
        sandbox.write("db/close.sql", "proc Close\nuses Orders\n");
        sandbox.write("server/shop.project", "Shop");
        sandbox.write(
            "server/orders.code",
            "fn Save\nsql Save\nend\nfn Close\nsql Close\nend\n",
        );
        sandbox.write("server/lib.bin", "one");
        sandbox.write("app/app.project", "App");
        sandbox.write(
            "app/main.code",
            "fn Submit\ncall Shop/Save\nend\nfn Cancel\ncall Shop/Close\nend\n",
        );
        sandbox.add("server", "server");
        sandbox.add("db", "db");
        sandbox.open().bind("server", "db").unwrap();
        sandbox
    }

    pub fn root(&self) -> PathBuf {
        self.folder.join("app")
    }

    /// `path` is relative to the parent of the workspace.
    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn delete(&self, path: &str) {
        fs::remove_file(self.folder.join(path)).unwrap();
    }

    pub fn rename(&self, from: &str, to: &str) {
        let to = self.folder.join(to);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(self.folder.join(from), to).unwrap();
    }

    pub fn open(&self) -> Workspace {
        Workspace::open(&self.root()).unwrap()
    }

    pub fn add(&self, path: &str, alias: &str) {
        let path = self.folder.join(path);
        self.open()
            .add(&path, alias, &mut |_: &Path| Approval::Granted)
            .unwrap();
    }

    pub fn registry(&self) -> Registry {
        let mut registry = Registry::default();
        match self.sql {
            Some(identity) => registry.register(Box::new(Sql {
                identity: Some(identity.to_owned()),
                log: self.log.clone(),
            })),
            None => registry.unavailable("demosql", "demo", &[".sql"], "synthetic".to_owned()),
        }
        .unwrap();
        match self.code {
            Some(identity) => registry.register(Box::new(Code {
                identity: Some(identity.to_owned()),
                log: self.log.clone(),
            })),
            // Like the real one: not all of its file types.
            None => registry.unavailable("democode", "", &[".code"], "synthetic".to_owned()),
        }
        .unwrap();
        registry
    }

    /// Unknown identities, so that nothing may be used again.
    pub fn forgetful(&self) -> Registry {
        let mut registry = Registry::default();
        let (identity, log) = (None, self.log.clone());
        registry.register(Box::new(Sql { identity, log })).unwrap();
        let (identity, log) = (None, self.log.clone());
        registry.register(Box::new(Code { identity, log })).unwrap();
        registry
    }

    /// Like a nex that did not know the second language at all.
    pub fn older(&self) -> Registry {
        let mut registry = Registry::default();
        let (identity, log) = (Some("1".to_owned()), self.log.clone());
        registry.register(Box::new(Sql { identity, log })).unwrap();
        registry
    }

    pub fn scan(&self) -> ScanReport {
        scan(&self.open(), &self.registry()).unwrap()
    }

    pub fn scan_full(&self) -> ScanReport {
        scan_full(&self.open(), &self.registry()).unwrap()
    }

    pub fn graph(&self) -> Graph {
        latest_graph(&self.root()).unwrap()
    }

    /// The files that were analyzed since the last call.
    pub fn analyzed(&self) -> Vec<String> {
        let mut files = self.log.take();
        files.sort();
        files
    }

    /// Every value of every table of the index that contains the text. Searching the file
    /// is not enough: long values are split over its pages.
    pub fn stored(&self, text: &str) -> Vec<String> {
        let db = rusqlite::Connection::open(self.root().join(".nex/index.db")).unwrap();
        let list = |sql: &str| -> Vec<String> {
            let mut query = db.prepare(sql).unwrap();
            let rows = query.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        let mut found = Vec::new();
        let tables = list("SELECT name FROM sqlite_master WHERE type = 'table'");
        assert!(tables.contains(&"analyses".to_owned()));
        for table in tables {
            for column in list(&format!("SELECT name FROM pragma_table_info('{table}')")) {
                let sql = format!("SELECT count(*) FROM {table} WHERE instr(CAST({column} AS BLOB), CAST(? AS BLOB))");
                let count: i64 = db.query_row(&sql, [text], |r| r.get(0)).unwrap();
                if count > 0 {
                    found.push(format!("{table}.{column}"));
                }
            }
        }
        found
    }
}
