//! Scans with synthetic analyzers for a language and databases that nex does not know.

use nex_core::analysis::{
    Analysis, Definition, Finding, Fragment, Reference, Registry, SourceAnalyzer, Unit, MAX_DETAIL,
};
use nex_core::error::{Error, Result};
use nex_core::scan::{scan, ScanReport};
use nex_core::workspace::{Approval, Workspace};
use nex_core::{contract, init, latest_graph, DatabaseRules, Graph, Query};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, process};

/// A database whose scripts have one statement per line:
/// `define <kind> <name>`, `change <kind> <name>`, `use <database>` or `<EDGE> <name>`,
/// where `?` after the name makes it uncertain. A change after a routine belongs to it.
struct FakeSql(&'static str);

impl DatabaseRules for FakeSql {
    fn kind(&self) -> &str {
        self.0
    }
    fn default_schema(&self) -> &str {
        "main"
    }
    fn normalize(&self, id: &str) -> String {
        id.to_lowercase()
    }
    fn is_system_procedure(&self, name: &str) -> bool {
        name == "sp_help"
    }
}

impl SourceAnalyzer for FakeSql {
    fn language(&self) -> &str {
        "fakesql"
    }
    fn extensions(&self) -> &[&str] {
        &[".fsql"]
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        Some(self)
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        Ok(units.iter().map(|unit| self.unit(unit)).collect())
    }
}

/// `[database/][schema.]name`
fn parts(text: &str) -> (Option<String>, Option<String>, String) {
    let (database, rest) = match text.split_once('/') {
        Some((database, rest)) => (Some(database.to_owned()), rest),
        None => (None, text),
    };
    match rest.split_once('.') {
        Some((schema, name)) => (database, Some(schema.into()), name.into()),
        None => (database, None, rest.into()),
    }
}

impl FakeSql {
    fn unit(&self, unit: &Unit) -> Analysis {
        let mut result = Analysis {
            language: "fakesql".into(),
            database_kind: self.0.into(),
            ..Analysis::default()
        };
        let mut selected = None;
        let mut from = None;
        let mut routine = None;
        for (line, text) in (1..).zip(unit.text.lines()) {
            let words: Vec<_> = text.split_whitespace().collect();
            match words.as_slice() {
                [] => {}
                ["use", name] => selected = Some((*name).to_owned()),
                [verb @ ("define" | "change"), kind, name] => {
                    let (database, schema, name) = parts(name);
                    let partial = *verb == "change";
                    from = Some(result.definitions.len());
                    if !partial {
                        routine = from.filter(|_| *kind == "routine");
                    }
                    result.definitions.push(Definition {
                        from: routine.filter(|_| partial),
                        kind: (*kind).into(),
                        database: database.or(selected.clone()),
                        schema,
                        name,
                        line,
                        partial,
                        ..Definition::default()
                    });
                }
                [edge, name, rest @ ..] if edge.bytes().all(|b| b.is_ascii_uppercase()) => {
                    let (database, schema, name) = parts(name);
                    result.references.push(Reference {
                        uncertain: rest == ["?"],
                        from,
                        kind: (*edge).into(),
                        targets: vec!["table".into(), "routine".into(), "procedure".into()],
                        database: database.or(selected.clone()),
                        schemas: schema.into_iter().collect(),
                        name,
                        line,
                        ..Reference::default()
                    });
                }
                _ => result.findings.push(Finding {
                    from,
                    code: "parse_error".into(),
                    detail: "synthetic".into(),
                    line,
                }),
            }
        }
        result
    }
}

/// A language with `fn <name>`, `call <name>` and `sql <database or -> <statement>`,
/// where `|` starts another line of SQL on the same source line. Functions after
/// `package <name>` belong to it. `call <package>/<name>` leaves the source open, `own` does
/// not, and `serves` makes the named function the caller.
struct FakeCode;

impl SourceAnalyzer for FakeCode {
    fn language(&self) -> &str {
        "fakecode"
    }
    fn extensions(&self) -> &[&str] {
        &[".fcode"]
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        None
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        Ok(units.iter().map(code_unit).collect())
    }
}

fn code_unit(unit: &Unit) -> Analysis {
    let mut result = Analysis {
        language: "fakecode".into(),
        ..Analysis::default()
    };
    let mut from = None;
    let mut package = None;
    for (line, text) in (1..).zip(unit.text.lines()) {
        let words: Vec<_> = text.splitn(3, ' ').collect();
        match words.as_slice() {
            [""] => {}
            ["package", name] => package = Some((*name).to_owned()),
            ["fn", name] => {
                from = Some(result.definitions.len());
                result.definitions.push(Definition {
                    kind: "function".into(),
                    package: package.clone(),
                    name: (*name).into(),
                    line,
                    ..Definition::default()
                });
            }
            [verb @ ("call" | "own" | "serves"), name] => {
                let (package, _, name) = parts(name);
                result.references.push(Reference {
                    from,
                    kind: if *verb == "serves" {
                        "MAY_CALL".into()
                    } else {
                        "CALLS".into()
                    },
                    targets: vec!["function".into()],
                    package,
                    source: (*verb == "own").then(|| unit.source.clone()),
                    incoming: *verb == "serves",
                    name,
                    line,
                    ..Reference::default()
                });
            }
            ["sql", kind, text] => result.fragments.push(Fragment {
                from,
                text: text.replace('|', "\n"),
                database_kind: (*kind != "-").then(|| (*kind).into()),
                if_bound: false,
                parameters: ":name".into(),
                lines: vec![line; text.split('|').count()],
            }),
            _ => result.findings.push(Finding {
                from,
                code: "parse_error".into(),
                detail: "synthetic".into(),
                line,
            }),
        }
    }
    result
}

/// The same language, but its files explain each other. `.fbin` files are not text.
struct FakeProjects(Behaviour);

impl SourceAnalyzer for FakeProjects {
    fn language(&self) -> &str {
        "fakecode"
    }
    fn extensions(&self) -> &[&str] {
        &[".fcode", ".fbin"]
    }
    fn binaries(&self) -> &[&str] {
        &[".fbin"]
    }
    fn needs_all_files(&self) -> bool {
        true
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        None
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        self.0(units)
    }
}

fn projects(behaviour: Behaviour) -> Registry {
    let mut registry = Registry::default();
    registry
        .register(Box::new(FakeProjects(behaviour)))
        .unwrap();
    registry
}

/// Returns whatever the test wants.
struct Scripted(Behaviour);
type Behaviour = fn(&[Unit]) -> Result<Vec<Analysis>>;

impl SourceAnalyzer for Scripted {
    fn language(&self) -> &str {
        "fakecode"
    }
    fn extensions(&self) -> &[&str] {
        &[".fcode"]
    }
    fn database(&self) -> Option<&dyn DatabaseRules> {
        None
    }
    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        self.0(units)
    }
}

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let sandbox = Self(env::temp_dir().join(format!("nex-scan-{}-{id}", process::id())));
        fs::create_dir_all(sandbox.root()).unwrap();
        init(&sandbox.root(), &[]).unwrap();
        sandbox
    }

    fn root(&self) -> PathBuf {
        self.0.join("app")
    }

    /// `path` is relative to the parent of the workspace.
    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn open(&self) -> Workspace {
        Workspace::open(&self.root()).unwrap()
    }

    fn add(&self, path: &str, alias: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(&path).unwrap();
        self.open()
            .add(&path, alias, &mut |_: &Path| Approval::Granted)
            .unwrap();
    }

    fn scan(&self, registry: &Registry) -> ScanReport {
        scan(&self.open(), registry).unwrap()
    }

    fn graph(&self) -> Graph {
        latest_graph(&self.root()).unwrap()
    }
}

fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register(Box::new(FakeCode)).unwrap();
    registry.register(Box::new(FakeSql("fakedb"))).unwrap();
    registry
}

fn gaps(report: &ScanReport) -> Vec<String> {
    let one = |g: &nex_core::scan::GapInfo| {
        format!(
            "{} {}:{} {}: {}",
            g.source, g.file, g.line, g.code, g.detail
        )
    };
    report.gaps.iter().map(one).collect()
}

/// `from may use candidates` with short names, for each gap that has them.
fn possible(graph: &Graph) -> Vec<String> {
    let name = |id: &String| {
        let object = graph.objects.iter().find(|o| o.id() == *id).unwrap();
        format!("{}/{}/{}", object.source, object.database, object.name)
    };
    let gaps = graph.gaps.iter().filter(|gap| !gap.candidates.is_empty());
    let gaps = gaps.map(|gap| {
        let all: Vec<_> = gap.candidates.iter().map(name).collect();
        format!("{} may use {}", name(&gap.from), all.join(", "))
    });
    let mut gaps: Vec<_> = gaps.collect();
    gaps.sort();
    gaps
}

/// `from EDGE to file:line` with short names.
fn edges(graph: &Graph) -> Vec<String> {
    let name = |id: &str| {
        let object = graph.objects.iter().find(|o| o.id() == id).unwrap();
        match object.database.as_str() {
            "" => object.name.clone(),
            database => format!("{database}/{}", object.name),
        }
    };
    let mut edges: Vec<_> = graph
        .edges
        .iter()
        .map(|e| {
            let (from, to) = (name(&e.from), name(&e.to));
            format!("{from} {} {to} {}:{}", e.kind, e.file, e.line)
        })
        .collect();
    edges.sort();
    edges
}

#[test]
fn every_analyzer_passes_the_same_contract() {
    let samples = |valid, broken| contract::Samples { valid, broken };
    contract::check(
        &FakeSql("fakedb"),
        &samples(
            "define routine save\nWRITES orders",
            "define ('nex_contract_secret'",
        ),
    );
    contract::check(
        &FakeCode,
        &samples(
            "fn save\nsql fakedb WRITES orders|READS items",
            "??? nex_contract_secret",
        ),
    );
}

#[test]
fn given_sql_in_code_then_core_routes_it_and_maps_lines_back() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "db/tables.fsql",
        "define table Orders\ndefine table Items\n",
    );
    sandbox.write(
        "db/save.fsql",
        "define routine Save\n\nWRITES main.orders\nREADS Items",
    );
    sandbox.write(
        "app/src/shop.fcode",
        "fn submit\n\ncall store\nfn store\nsql fakedb EXECUTES save|READS ITEMS\n",
    );
    sandbox.add("db", "db");
    sandbox.open().bind("local", "db").unwrap();
    let report = sandbox.scan(&registry());
    assert_eq!(gaps(&report), [""; 0]);
    let graph = sandbox.graph();
    assert_eq!(
        edges(&graph),
        [
            "save READS items save.fsql:4",
            "save WRITES orders save.fsql:3",
            "store EXECUTES save src/shop.fcode:5",
            "store READS items src/shop.fcode:5",
            "submit CALLS store src/shop.fcode:3",
        ]
    );
    let orders = graph.objects.iter().find(|o| o.name == "orders").unwrap();
    let depths: Vec<_> = Query::new(&graph)
        .refs(&orders.id(), 3)
        .iter()
        .map(|s| s.depth)
        .collect();
    assert_eq!(depths, [1, 2, 3]);
    // The same input gives the same graph.
    sandbox.scan(&registry());
    assert_eq!(sandbox.graph(), graph);
}

#[test]
fn given_no_analyzer_or_unknown_database_then_record_gaps_and_continue() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "app/a.fcode",
        "fn a\nsql - READS orders\nsql otherdb READS orders\nsql brokendb READS orders\n",
    );
    sandbox.write("app/b.other", "anything");
    sandbox.write("app/c.fsql", "define table orders\nREADS orders");
    sandbox.write("app/readme.MD", "text");
    let mut registry = registry();
    registry
        .unavailable("other", "", &[".other"], "not installed")
        .unwrap();
    registry
        .unavailable("brokensql", "brokendb", &[".bsql"], "no worker")
        .unwrap();
    let report = sandbox.scan(&registry);
    assert_eq!(
        gaps(&report),
        [
            "local a.fcode:2 unknown_database_kind: the program does not show which database runs this SQL",
            "local a.fcode:3 no_analyzer: no analyzer for otherdb",
            "local a.fcode:4 no_analyzer: no worker",
            "local b.other:1 no_analyzer: not installed",
        ]
    );
    assert_eq!(report.skipped.get(".md"), Some(&1));
    assert_eq!(report.sources[0].files, 2);
    let graph = sandbox.graph();
    assert_eq!(edges(&graph), ["orders READS orders c.fsql:2"]);
    assert_eq!(graph.gaps.len(), 4);
    let stored = |gap: &nex_core::Gap| gap.reference.starts_with("unknown_database_kind: ");
    assert!(graph.gaps.iter().any(stored));
}

#[test]
fn given_two_databases_for_one_file_type_then_do_not_guess_the_dialect() {
    let sandbox = Sandbox::new();
    sandbox.write("app/a.fsql", "define table orders");
    sandbox.write("app/a.fcode", "fn a\nsql seconddb BAD\nfn b");
    let mut registry = registry();
    registry.register(Box::new(FakeSql("seconddb"))).unwrap();
    let error = registry.register(Box::new(FakeSql("fakedb"))).unwrap_err();
    assert_eq!(error.code, "duplicate_analyzer");
    let report = sandbox.scan(&registry);
    assert_eq!(
        gaps(&report),
        [
            "local a.fcode:2 parse_error: synthetic",
            "local a.fsql:1 unknown_database_kind: the file may be fakesql/fakedb or fakesql/seconddb",
        ]
    );
}

#[test]
fn given_references_that_nothing_confirms_then_only_gaps() {
    let sandbox = Sandbox::new();
    sandbox.write("db/t.fsql", "define table orders\ndefine table x.only");
    sandbox.write("app/q.fsql", "READS orders\nREADS missing");
    sandbox.write(
        "app/q.fcode",
        "fn a\nsql fakedb READS orders|define table t",
    );
    sandbox.add("db", "db");
    let unbound = [
        "local q.fcode:2 ambiguous: orders may be db::main.orders",
        "local q.fcode:2 embedded_definition: the program defines t",
        "local q.fsql:1 ambiguous: orders may be db::main.orders",
        "local q.fsql:2 not_found: missing",
    ];
    assert_eq!(gaps(&sandbox.scan(&registry())), unbound);
    assert!(sandbox.graph().edges.is_empty());

    // Bound: scripts beside the program may mean the database too.
    sandbox.open().bind("local", "db").unwrap();
    let report = sandbox.scan(&registry());
    assert_eq!(gaps(&report), [unbound[1], unbound[3]]);
    assert_eq!(
        edges(&sandbox.graph()),
        ["a READS orders q.fcode:2", "q.fsql READS orders q.fsql:1",]
    );

    // Two definitions in reach, or a schema that is not the default: still not certain.
    sandbox.write("app/own.fsql", "define table orders");
    sandbox.write(
        "app/q.fsql",
        "READS main.orders\nREADS only\nREADS other/main.orders",
    );
    assert_eq!(
        gaps(&sandbox.scan(&registry()))[1..],
        [
            "local q.fsql:1 ambiguous: main.orders may be db::main.orders or local::main.orders",
            "local q.fsql:2 ambiguous: only may be db::x.only",
            "local q.fsql:3 cross_database: other.main.orders; no source confirms that it is this database",
        ]
    );
}

#[test]
fn given_scripts_that_name_their_database_then_separate_objects_only_when_needed() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "app/1.fsql",
        "use Shop\ndefine table orders\nREADS shop/orders",
    );
    sandbox.write(
        "app/2.fsql",
        "use shop\ndefine routine save\nWRITES orders\nREADS SHOP/orders",
    );
    // Statements outside of definitions may leave the only database out.
    sandbox.write("app/4.fsql", "READS orders");
    let one_name = [
        "4.fsql READS orders 4.fsql:1",
        "orders READS orders 1.fsql:3",
        "save READS orders 2.fsql:4",
        "save WRITES orders 2.fsql:3",
    ];
    assert_eq!(gaps(&sandbox.scan(&registry())), [""; 0]);
    assert_eq!(edges(&sandbox.graph()), one_name);

    sandbox.write(
        "app/3.fsql",
        "use Archive\ndefine table orders\nREADS orders",
    );
    let report = sandbox.scan(&registry());
    assert_eq!(
        gaps(&report),
        ["local 4.fsql:1 ambiguous: orders may be local::main.orders in archive or local::main.orders in shop"]
    );
    assert_eq!(
        edges(&sandbox.graph()),
        [
            "archive/orders READS archive/orders 3.fsql:3",
            "shop/orders READS shop/orders 1.fsql:3",
            "shop/save READS shop/orders 2.fsql:4",
            "shop/save WRITES shop/orders 2.fsql:3",
        ]
    );
}

#[test]
fn given_only_some_scripts_that_name_their_database_then_do_not_assume_the_same_one() {
    let sandbox = Sandbox::new();
    sandbox.write("app/1.fsql", "define table orders\ndefine table items");
    sandbox.write("app/2.fsql", "use Archive\ndefine table log\nREADS items");
    sandbox.write(
        "app/3.fsql",
        "define routine save\nWRITES archive/main.orders\nREADS archive/main.log\nREADS main.items\nREADS log",
    );
    let unconfirmed = "no source confirms that it is this database";
    let not_named = format!("local 2.fsql:3 cross_database: Archive..items; {unconfirmed}");
    let same_name = format!("local 3.fsql:2 cross_database: archive.main.orders; {unconfirmed}");
    let one_database = "local 3.fsql:5 ambiguous: log may be local::main.log in archive";
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [not_named.as_str(), &same_name, one_database]
    );
    let sure = [
        "save READS archive/log 3.fsql:3",
        "save READS items 3.fsql:4",
    ];
    assert_eq!(edges(&sandbox.graph()), sure);

    // The same name with and without a database gives two objects.
    sandbox.write(
        "app/2.fsql",
        "use Archive\ndefine table log\ndefine table orders",
    );
    sandbox.write("app/4.fsql", "READS orders");
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            one_database,
            "local 4.fsql:1 ambiguous: orders may be local::main.orders or local::main.orders in archive",
        ]
    );
    let graph = sandbox.graph();
    let orders = graph.objects.iter().filter(|o| o.name == "orders");
    assert_eq!(orders.count(), 2);
    assert_eq!(
        edges(&graph),
        [sure[0], sure[1], "save WRITES archive/orders 3.fsql:2"][..]
    );

    // Without any name there is no proof that this source is the archive.
    sandbox.write("app/2.fsql", "define table log");
    sandbox.write("app/4.fsql", "use archive\nREADS orders");
    let report = sandbox.scan(&registry());
    let codes: Vec<_> = report.gaps.iter().map(|g| (&*g.file, g.line)).collect();
    assert_eq!(codes, [("3.fsql", 2), ("3.fsql", 3), ("4.fsql", 2)]);
    assert!(report.gaps.iter().all(|g| g.code == "cross_database"));
}

#[test]
fn given_bound_source_with_several_databases_then_do_not_pick_the_only_match() {
    let sandbox = Sandbox::new();
    sandbox.write("db/1.fsql", "use Shop\ndefine table orders");
    sandbox.write(
        "app/a.fcode",
        "fn a\nsql fakedb READS orders|READS shop/orders",
    );
    sandbox.write("app/b.fsql", "define routine b\nREADS main.orders");
    sandbox.add("db", "db");
    sandbox.open().bind("local", "db").unwrap();
    assert_eq!(gaps(&sandbox.scan(&registry())), [""; 0]);
    assert_eq!(sandbox.graph().edges.len(), 2 + 1 - 1);

    sandbox.write("db/2.fsql", "use Audit\ndefine table log");
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            "local a.fcode:2 ambiguous: orders may be db::main.orders in shop",
            "local b.fsql:2 ambiguous: main.orders may be db::main.orders in shop",
        ]
    );
    assert_eq!(edges(&sandbox.graph()), ["a READS shop/orders a.fcode:2"]);
    let db = &sandbox
        .open()
        .config()
        .unwrap()
        .id_of("db")
        .unwrap()
        .to_owned();
    assert_eq!(
        possible(&sandbox.graph()),
        [
            format!("local//a may use {db}/shop/orders"),
            format!("local//b may use {db}/shop/orders"),
        ]
    );

    // Several candidates are all kept, and a reference that names its database has none.
    sandbox.write("db/2.fsql", "use Audit\ndefine table orders");
    sandbox.scan(&registry());
    assert_eq!(
        possible(&sandbox.graph()),
        [
            format!("local//a may use {db}/audit/orders, {db}/shop/orders"),
            format!("local//b may use {db}/audit/orders, {db}/shop/orders"),
        ]
    );
}

#[test]
fn given_change_inside_a_routine_then_the_routine_makes_it() {
    let sandbox = Sandbox::new();
    sandbox.write("app/1.fsql", "define table fact\ndefine table other");
    sandbox.write(
        "app/2.fsql",
        "define routine move\nchange table fact\nREFERENCES other",
    );
    sandbox.write("app/3.fsql", "define routine night\nEXECUTES move");
    sandbox.write(
        "app/4.fsql",
        "define routine lost\nchange table gone\nREFERENCES other",
    );
    let report = sandbox.scan(&registry());
    assert_eq!(gaps(&report), ["local 4.fsql:2 not_found: gone"]);
    assert!(report.gaps[0].from.ends_with(":lost"), "{:?}", report.gaps);
    let graph = sandbox.graph();
    assert_eq!(
        edges(&graph),
        [
            "fact REFERENCES other 2.fsql:3",
            "lost REFERENCES other 4.fsql:3",
            "move ALTERS fact 2.fsql:2",
            "night EXECUTES move 3.fsql:2",
        ]
    );
    let fact = graph.objects.iter().find(|o| o.name == "fact").unwrap();
    assert_eq!(Query::new(&graph).refs(&fact.id(), 5).len(), 2);
}

#[test]
fn given_uncertain_reference_then_gap_only_if_the_object_exists() {
    let sandbox = Sandbox::new();
    sandbox.write("app/1.fsql", "define routine x.value\ndefine routine value");
    sandbox.write(
        "app/2.fsql",
        "EXECUTES x.value ?\nEXECUTES c.value ?\nEXECUTES n/c.value ?\nEXECUTES value ?",
    );
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            "local 2.fsql:1 ambiguous: x.value may be local::x.value or no object",
            "local 2.fsql:4 ambiguous: value may be local::main.value or local::x.value",
        ]
    );
    assert_eq!(
        possible(&sandbox.graph()),
        [
            "local//2.fsql may use local//value",
            "local//2.fsql may use local//value, local//value",
        ]
    );
    assert!(sandbox.graph().edges.is_empty());
}

#[test]
fn given_a_system_procedure_then_gap_only_if_a_source_may_define_it() {
    let sandbox = Sandbox::new();
    sandbox.write("app/1.fsql", "define table orders");
    sandbox.write(
        "app/2.fsql",
        "EXECUTES sp_help\nEXECUTES main.SP_HELP\nEXECUTES n/sp_help\nEXECUTES n/main.sp_help\nEXECUTES x.sp_help\nEXECUTES sp_helper",
    );
    let others = [
        "local 2.fsql:5 not_found: x.sp_help",
        "local 2.fsql:6 not_found: sp_helper",
    ];
    assert_eq!(gaps(&sandbox.scan(&registry())), others);
    assert!(sandbox.graph().edges.is_empty());

    // One in another schema can only be meant when the call names no schema.
    sandbox.write("app/1.fsql", "define procedure y.sp_help");
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            "local 2.fsql:1 ambiguous: sp_help may be local::y.sp_help",
            "local 2.fsql:3 ambiguous: n..sp_help may be local::y.sp_help",
            others[0],
            others[1],
        ]
    );

    sandbox.write("app/1.fsql", "define procedure sp_help");
    let unconfirmed = "no source confirms that it is this database";
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            format!("local 2.fsql:3 cross_database: n..sp_help; {unconfirmed}"),
            format!("local 2.fsql:4 cross_database: n.main.sp_help; {unconfirmed}"),
            others[0].into(),
            others[1].into(),
        ]
    );
    assert_eq!(
        edges(&sandbox.graph()),
        [
            "2.fsql EXECUTES sp_help 2.fsql:1",
            "2.fsql EXECUTES sp_help 2.fsql:2",
        ]
    );
}

#[test]
fn given_a_system_procedure_in_an_unbound_source_then_a_call_with_its_database_is_a_gap() {
    let sandbox = Sandbox::new();
    sandbox.write("db/1.fsql", "use shop\ndefine procedure sp_help");
    sandbox.write(
        "app/1.fsql",
        "EXECUTES shop/main.sp_help\nEXECUTES shop/sp_help\nEXECUTES shop/sp_helper\nEXECUTES main.sp_help",
    );
    sandbox.add("db", "db");
    sandbox.add("db2", "db2");
    sandbox.open().bind("local", "db2").unwrap();
    let unconfirmed = "no source confirms that it is this database";
    let unknown = format!("local 1.fsql:3 cross_database: shop..sp_helper; {unconfirmed}");
    assert_eq!(
        gaps(&sandbox.scan(&registry())),
        [
            format!("local 1.fsql:1 cross_database: shop.main.sp_help; {unconfirmed}"),
            format!("local 1.fsql:2 cross_database: shop..sp_help; {unconfirmed}"),
            unknown.clone(),
        ]
    );
    assert!(sandbox.graph().edges.is_empty());

    // The one of another schema or database is not meant.
    sandbox.write(
        "db/1.fsql",
        "use shop\ndefine procedure x.sp_help\nuse audit\ndefine procedure sp_help",
    );
    sandbox.write(
        "app/1.fsql",
        "\n\nEXECUTES shop/sp_helper\nEXECUTES shop/main.sp_help",
    );
    assert_eq!(gaps(&sandbox.scan(&registry())), [unknown]);
}

#[test]
fn given_long_detail_then_cut_it_between_characters() {
    let sandbox = Sandbox::new();
    sandbox.write("app/a.fcode", "fn a\n???");
    let mut registry = Registry::default();
    let long: Behaviour = |units| {
        changed(units, |a| {
            a.findings[0].detail = "密".repeat(MAX_DETAIL + 1);
            let exact = "碼".repeat(MAX_DETAIL);
            let more = Finding {
                detail: exact,
                ..a.findings[0].clone()
            };
            a.findings.push(more);
        })
    };
    registry.register(Box::new(Scripted(long))).unwrap();
    let details = ["密".repeat(MAX_DETAIL - 1) + "…", "碼".repeat(MAX_DETAIL)];
    let report = sandbox.scan(&registry);
    let mut found: Vec<_> = report.gaps.iter().map(|g| g.detail.clone()).collect();
    found.sort_by_key(|d| d.starts_with('碼'));
    assert_eq!(found, details);
    let stored = sandbox.graph().gaps;
    assert!(stored
        .iter()
        .all(|g| g.reference.chars().count() <= MAX_DETAIL + 13));
}

#[test]
fn printable_text_stays_on_one_line_and_moves_no_cursor() {
    let shown = nex_core::printable("a\nb\t\u{1b}[2K\r\u{9b}\u{202e}é 訂單\\");
    assert_eq!(shown, "a\\nb\\t\\u{1b}[2K\\r\\u{9b}\\u{202e}é 訂單\\");
}

#[test]
fn given_partial_definition_then_it_belongs_to_the_object_that_exists() {
    let sandbox = Sandbox::new();
    sandbox.write("app/1.fsql", "define table orders\ndefine table customers");
    sandbox.write("app/2.fsql", "change table Orders\nREFERENCES customers");
    sandbox.write("app/3.fsql", "change table gone\nREFERENCES customers");
    let report = sandbox.scan(&registry());
    assert_eq!(gaps(&report), ["local 3.fsql:1 not_found: gone"]);
    assert_eq!(
        edges(&sandbox.graph()),
        [
            "2.fsql ALTERS orders 2.fsql:1",
            "3.fsql REFERENCES customers 3.fsql:2",
            "orders REFERENCES customers 2.fsql:2",
        ]
    );
}

#[test]
fn given_nested_sources_and_tool_folders_then_read_each_file_once() {
    let sandbox = Sandbox::new();
    let table = "define table orders";
    for path in [
        "app/keep.fsql",
        "app/db/own.fsql",
        "app/.git/x.fsql",
        "app/.nex/x.fsql",
        "app/.xscanner/x.fsql",
        "app/Bin/x.fsql",
        "app/obj/x.fsql",
        "app/web/node_modules/x.fsql",
    ] {
        sandbox.write(path, table);
    }
    sandbox.add("app/db", "db");
    let report = sandbox.scan(&registry());
    let files: Vec<_> = report
        .sources
        .iter()
        .map(|s| (s.alias.as_str(), s.files))
        .collect();
    assert_eq!(files, [("local", 1), ("db", 1)]);
    assert_eq!(report.objects, 2);
}

#[test]
fn given_file_that_cannot_be_read_then_gap_and_the_rest_is_analyzed() {
    let sandbox = Sandbox::new();
    let table = "define table orders";
    let wide = |order: fn(u16) -> [u8; 2]| -> Vec<u8> {
        let units = format!("\u{feff}{table}é");
        units.encode_utf16().flat_map(order).collect()
    };
    sandbox.write("app/1.fsql", [b"\xEF\xBB\xBF", table.as_bytes()].concat());
    sandbox.write("app/2.fsql", wide(u16::to_le_bytes));
    sandbox.write("app/3.fsql", wide(u16::to_be_bytes));
    sandbox.write("app/4.fsql", b"define table \xA4\xA4");
    sandbox.write("app/5.fsql", b"\xFF\xFEa");
    sandbox.write("app/6.fsql", "");
    fs::File::create(sandbox.root().join("7.fsql"))
        .unwrap()
        .set_len(40 * 1024 * 1024)
        .unwrap();
    let report = sandbox.scan(&registry());
    let codes: Vec<_> = report
        .gaps
        .iter()
        .map(|g| (g.file.as_str(), g.code.as_str()))
        .collect();
    assert_eq!(
        codes,
        [
            ("4.fsql", "unsupported_encoding"),
            ("5.fsql", "unsupported_encoding"),
            ("7.fsql", "too_large"),
        ]
    );
    let names = sandbox.graph().objects;
    assert!(names.iter().any(|o| o.name == "orders"));
    assert!(names.iter().any(|o| o.name == "ordersé"));
}

#[cfg(unix)]
#[test]
fn given_links_then_never_leave_the_source() {
    use std::os::unix::fs::symlink;
    let sandbox = Sandbox::new();
    sandbox.write("app/real/a.fsql", "define table orders");
    sandbox.write("outside/secret.fsql", "define table secret");
    let root = sandbox.root();
    symlink(root.join("real"), root.join("again")).unwrap();
    symlink(&root, root.join("real/loop")).unwrap();
    symlink(sandbox.0.join("outside"), root.join("out")).unwrap();
    symlink(sandbox.0.join("outside/secret.fsql"), root.join("s.fsql")).unwrap();
    symlink("nowhere", root.join("notes.txt")).unwrap();
    let report = sandbox.scan(&registry());
    let codes: Vec<_> = report
        .gaps
        .iter()
        .map(|g| (g.file.as_str(), g.code.as_str()))
        .collect();
    assert_eq!(
        codes,
        [
            ("out", "link_not_followed"),
            ("s.fsql", "link_not_followed")
        ]
    );
    let graph = sandbox.graph();
    assert!(graph.objects.iter().all(|o| o.name != "secret"));
    assert_eq!(report.sources[0].files, 1);
}

#[test]
fn given_missing_source_then_fail_and_keep_the_last_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.write("db/t.fsql", "define table orders");
    sandbox.add("db", "db");
    sandbox.scan(&registry());
    let before = sandbox.graph();
    fs::remove_dir_all(sandbox.0.join("db")).unwrap();
    let error = scan(&sandbox.open(), &registry()).unwrap_err();
    assert_eq!(error.code, "missing_path");
    assert!(error.message.contains("nex relocate db"), "{error}");
    assert_eq!(sandbox.graph(), before);
}

#[test]
fn given_failed_or_inconsistent_analyzer_then_publish_nothing() {
    let sandbox = Sandbox::new();
    sandbox.write("app/a.fcode", "fn a\n");
    sandbox.scan(&registry());
    let before = sandbox.graph();
    let cases: [(&str, Behaviour); 10] = [
        ("synthetic", |_| Err(Error::new("synthetic", "stopped"))),
        ("invalid_analysis", |_| Ok(vec![])),
        ("invalid_analysis", |_| Ok(vec![Analysis::default()])),
        ("invalid_analysis", |u| {
            changed(u, |a| a.database_kind = "fakedb".into())
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| a.definitions[0].line = 9)
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| a.definitions[0].line = 0)
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| {
                a.definitions[0].kind = "FunctionDeclarationSyntax".into()
            })
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| a.definitions[0].name.clear())
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| a.definitions[0].from = Some(0))
        }),
        ("invalid_analysis", |u| {
            changed(u, |a| {
                a.fragments.push(Fragment {
                    from: Some(1),
                    text: String::new(),
                    database_kind: None,
                    if_bound: false,
                    parameters: String::new(),
                    lines: vec![1],
                })
            })
        }),
    ];
    for (code, behaviour) in cases {
        let mut registry = Registry::default();
        registry.register(Box::new(Scripted(behaviour))).unwrap();
        let error = scan(&sandbox.open(), &registry).unwrap_err();
        assert_eq!(error.code, code, "{error}");
        assert_eq!(sandbox.graph(), before);
    }
}

#[test]
fn given_code_in_another_source_then_only_its_package_connects_them() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "server/s.fcode",
        "package Shop\nfn save\npackage Tools\nfn save",
    );
    sandbox.write(
        "app/a.fcode",
        "fn submit\ncall Shop/save\ncall save\ncall Shop/gone\ncall Other/x\ncall Other/y\nfn b\ncall Other/x",
    );
    sandbox.add("server", "server");
    let report = sandbox.scan(&registry());
    assert_eq!(
        gaps(&report),
        [
            "local a.fcode:3 not_found: save",
            "local a.fcode:4 not_found: gone in Shop",
            "local a.fcode:5 unknown_package: Other; no source defines it",
            "local a.fcode:8 unknown_package: Other; no source defines it",
        ]
    );
    let graph = sandbox.graph();
    assert_eq!(edges(&graph), ["submit CALLS save a.fcode:2"]);
    assert!(graph.edges[0].to.ends_with(":Shop:save"));

    // Two sources with that package: also not certain when only one has the name.
    sandbox.write("copy/s.fcode", "package Shop\nfn other");
    sandbox.add("copy", "copy");
    let report = sandbox.scan(&registry());
    let expected = "local a.fcode:2 ambiguous: save in Shop may be from copy or server";
    assert_eq!(gaps(&report)[0], expected);
    let graph = sandbox.graph();
    assert!(graph.edges.is_empty());
    let server = sandbox
        .open()
        .config()
        .unwrap()
        .id_of("server")
        .unwrap()
        .to_owned();
    assert_eq!(
        possible(&graph),
        [format!("local//submit may use {server}//save")]
    );
}

#[test]
fn given_analyzer_that_needs_all_files_then_it_gets_every_source_at_once() {
    let sandbox = Sandbox::new();
    sandbox.write("server/s.fcode", "package Shop\nfn save\nserves face");
    sandbox.write(
        "app/a.fcode",
        "package Shop\nfn save\nfn submit\nown Shop/save\nfn face\ncall face",
    );
    sandbox.write("app/b.fbin", b"\xFF\x00");
    sandbox.add("server", "server");
    let report = sandbox.scan(&projects(|units| {
        assert_eq!(units.len(), 3);
        for unit in units {
            let path = unit.path.as_ref().unwrap();
            assert!(path.is_absolute() && path.ends_with(&unit.file));
            assert!(!unit.source.is_empty());
            assert_eq!(unit.text.is_empty(), unit.file == "b.fbin");
        }
        Ok(units.iter().map(code_unit).collect())
    }));
    assert_eq!(report.sources[0].files, 1);
    // `own` names the source, so the other one with this package does not matter.
    assert_eq!(edges(&sandbox.graph()), ["submit CALLS save a.fcode:4"]);

    sandbox.write("app/a.fcode", "fn submit\ncall face\nfn face");
    sandbox.write("app/i.fcode", "fn save\nserves face");
    sandbox.scan(&registry());
    let graph = sandbox.graph();
    assert_eq!(
        edges(&graph),
        [
            "face MAY_CALL save i.fcode:2",
            "submit CALLS face a.fcode:2"
        ]
    );
}

#[test]
fn given_evidence_in_another_file_then_check_and_show_it() {
    let sandbox = Sandbox::new();
    sandbox.write("app/a.fcode", "fn a\ncall a");
    sandbox.write("app/z.fcode", "\n\n\n\n");
    let report = sandbox.scan(&projects(|units| {
        changed(units, |a| {
            a.references[0].file = Some("z.fcode".into());
            a.references[0].line = 5;
        })
    }));
    assert!(report.gaps.is_empty());
    assert_eq!(edges(&sandbox.graph()), ["a CALLS a z.fcode:5"]);
    let before = sandbox.graph();
    let wrong: [Behaviour; 4] = [
        |u| changed(u, |a| a.references[0].file = Some("gone.fcode".into())),
        |u| {
            changed(u, |a| {
                a.references[0].file = Some("z.fcode".into());
                a.references[0].line = 6;
            })
        },
        |u| {
            changed(u, |a| {
                a.references[0].file = Some("z.fcode".into());
                a.references[0].line = 0;
            })
        },
        |u| changed(u, |a| a.references[0].source = Some("nowhere".into())),
    ];
    for behaviour in wrong {
        let error = scan(&sandbox.open(), &projects(behaviour)).unwrap_err();
        assert_eq!(error.code, "invalid_analysis");
        assert_eq!(sandbox.graph(), before);
    }
}

fn changed(units: &[Unit], change: fn(&mut Analysis)) -> Result<Vec<Analysis>> {
    let mut results: Vec<_> = units.iter().map(code_unit).collect();
    change(&mut results[0]);
    Ok(results)
}

/// Two sources may have the interface. The one that implements it is not its user.
#[test]
fn given_unclear_interface_then_its_implementation_is_no_possible_user() {
    let sandbox = Sandbox::new();
    for source in ["one", "two"] {
        sandbox.write(&format!("{source}/s.fcode"), "package Shop\nfn face");
        sandbox.add(source, source);
    }
    sandbox.write(
        "app/a.fcode",
        "fn save\nserves Shop/face\nfn click\ncall Shop/face",
    );
    let report = sandbox.scan(&registry());
    let unclear = "ambiguous: face in Shop may be from one or two";
    assert_eq!(
        gaps(&report),
        [
            format!("local a.fcode:2 {unclear}"),
            format!("local a.fcode:4 {unclear}")
        ]
    );
    let possible = possible(&sandbox.graph());
    assert_eq!(possible.len(), 1, "{possible:?}");
    assert!(
        possible[0].starts_with("local//click may use "),
        "{possible:?}"
    );
}
