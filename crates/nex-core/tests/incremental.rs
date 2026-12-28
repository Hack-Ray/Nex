//! A scan that uses earlier analyses must find the same as one that analyzes everything.

mod common;

use common::Sandbox;
use nex_core::scan::{scan, ScanReport};
use nex_core::status::{status, State};
use nex_core::workspace::Workspace;
use nex_store::{latest_version, Snapshot};
use std::fs;

fn last(sandbox: &Sandbox) -> Snapshot {
    nex_store::snapshot(&sandbox.root(), None).unwrap().unwrap()
}

/// Everything of a report that must not depend on how the scan worked.
fn found(report: &ScanReport) -> String {
    let sources = &report.sources;
    format!("{:?} {sources:?} {:?}", report.gaps, report.skipped)
}

/// Scan, then scan everything again. Returns what the first one analyzed.
fn check(sandbox: &Sandbox, name: &str) -> Vec<String> {
    sandbox.analyzed();
    let report = sandbox.scan();
    let analyzed = sandbox.analyzed();
    let (quick, version) = (sandbox.graph(), last(sandbox).version.unwrap());
    let complete = sandbox.scan_full();
    assert!(!sandbox.analyzed().is_empty(), "{name}: not a full scan");
    assert_eq!(quick, sandbox.graph(), "{name}");
    assert_eq!(found(&report), found(&complete), "{name}");
    let again = last(sandbox).version.unwrap();
    assert!(version == again, "{name}:\n{version:?}\n{again:?}");
    analyzed
}

type Step = (&'static str, fn(&mut Sandbox), &'static [&'static str]);

/// All code of all sources, in the order of [`Sandbox::analyzed`].
const CODE: &[&str] = &[
    "app.project",
    "lib.bin",
    "main.code",
    "orders.code",
    "shop.project",
];

#[test]
fn every_kind_of_change_gives_the_result_of_a_full_scan() {
    let mut sandbox = Sandbox::shop("steps");
    check(&sandbox, "first scan");
    let steps: &[Step] = &[
        ("nothing", |_| {}, &[]),
        (
            "same content, another time",
            |s| s.write("db/save.sql", "proc Save\nuses Orders\n"),
            &[],
        ),
        // Only the changed script is analyzed. No code is.
        (
            "changed procedure",
            |s| s.write("db/save.sql", "proc Save\nuses Audit\n"),
            &["save.sql"],
        ),
        (
            "new procedure",
            |s| s.write("db/new.sql", "proc New\nuses Save\n"),
            &["new.sql"],
        ),
        ("deleted procedure", |s| s.delete("db/close.sql"), &[]),
        (
            "procedure is back",
            |s| s.write("db/close.sql", "proc Close\n"),
            &["close.sql"],
        ),
        (
            "moved script",
            |s| s.rename("db/new.sql", "db/procs/new.sql"),
            &["procs/new.sql"],
        ),
        (
            "broken script",
            |s| s.write("db/new.sql", "???"),
            &["new.sql"],
        ),
        (
            "binding",
            |s| drop(s.open().bind("local", "db").unwrap()),
            &[],
        ),
        (
            "no binding of the server",
            |s| drop(s.open().bind("server", "local").unwrap()),
            &[],
        ),
        (
            "the binding is back",
            |s| drop(s.open().bind("server", "db").unwrap()),
            &[],
        ),
        // Files of a language that explain each other are analyzed together.
        ("project", |s| s.write("server/shop.project", "Store"), CODE),
        (
            "project is back",
            |s| s.write("server/shop.project", "Shop"),
            CODE,
        ),
        ("library", |s| s.write("server/lib.bin", "other"), CODE),
        (
            "SQL in code",
            |s| {
                s.write(
                    "server/orders.code",
                    "fn Save\nsql Orders\nend\nfn Close\nsql Close\nend\n",
                )
            },
            // The embedded statement for Orders is new, the one for Close is not.
            &[
                "app.project",
                "lib.bin",
                "main.code",
                "orders.code",
                "orders.code",
                "shop.project",
            ],
        ),
        (
            "unreadable text",
            |s| s.write("db/save.sql", [0xFF, 0]),
            &[],
        ),
        (
            "another SQL analyzer",
            |s| s.sql = Some("2"),
            // Only the code has the text of its statements, so it is analyzed again.
            &[
                "app.project",
                "close.sql",
                "lib.bin",
                "main.code",
                "new.sql",
                "orders.code",
                "orders.code",
                "orders.code",
                "procs/new.sql",
                "shop.project",
                "tables.sql",
            ],
        ),
        ("another code analyzer", |s| s.code = Some("2"), CODE),
        ("no SQL analyzer", |s| s.sql = None, &[]),
    ];
    for (name, change, expected) in steps {
        change(&mut sandbox);
        let mut analyzed = check(&sandbox, name);
        analyzed.sort();
        assert_eq!(analyzed, *expected, "{name}");
    }

    // An analyzer that was missing leaves nothing that could be used as its answer.
    sandbox.sql = Some("2");
    let analyzed = check(&sandbox, "the SQL analyzer is back");
    assert!(analyzed.contains(&"tables.sql".to_owned()), "{analyzed:?}");
}

#[test]
fn moved_and_removed_sources_give_the_result_of_a_full_scan() {
    let sandbox = Sandbox::shop("sources");
    sandbox.scan();
    fs::rename(sandbox.folder.join("server"), sandbox.folder.join("moved")).unwrap();
    let workspace = sandbox.open();
    let mut allow = |_: &std::path::Path| nex_core::workspace::Approval::Granted;
    let to = sandbox.folder.join("moved");
    workspace.relocate("server", &to, &mut allow).unwrap();
    // Projects refer to each other by paths, so these count for code but not for SQL.
    assert_eq!(check(&sandbox, "relocated"), CODE);
    workspace.remove("server").unwrap();
    assert_eq!(check(&sandbox, "removed"), ["app.project", "main.code"]);
}

#[test]
fn analyses_of_an_analyzer_without_identity_are_not_used_again() {
    let sandbox = Sandbox::shop("identity");
    for _ in 0..2 {
        scan(&sandbox.open(), &sandbox.forgetful()).unwrap();
        assert_eq!(sandbox.analyzed().len(), 10);
    }
}

/// Run SQL on the index.
fn sqlite(sandbox: &Sandbox, sql: &str) {
    let path = sandbox.root().join(".nex/index.db");
    rusqlite::Connection::open(path)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

#[test]
fn damaged_analyses_are_made_again() {
    let sandbox = Sandbox::shop("damaged");
    sandbox.scan();
    let expected = sandbox.graph();
    sandbox.analyzed();
    let empty = "UPDATE analyses SET value = replace(value, 'orders', 'other')";
    for damage in [
        empty,
        "UPDATE analyses SET value = substr(value, 1, 20)",
        "UPDATE analyses SET value = '{}'",
        "UPDATE analyses SET digest = ''",
        "UPDATE analyses SET value = x'FF00'",
        "DELETE FROM analyses WHERE key = (SELECT max(key) FROM analyses)",
        "DELETE FROM analyses",
        "DROP TABLE analyses",
    ] {
        sqlite(&sandbox, damage);
        let report = sandbox.scan();
        assert!(!report.rebuilt, "{damage}");
        assert_eq!(sandbox.graph(), expected, "{damage}");
        if damage != empty {
            assert!(!sandbox.analyzed().is_empty(), "{damage}");
        }
        sandbox.scan();
        assert!(sandbox.analyzed().is_empty(), "not saved after {damage}");
    }
}

#[test]
fn a_broken_index_is_replaced_and_kept_aside() {
    let sandbox = Sandbox::shop("broken");
    sandbox.scan();
    let expected = sandbox.graph();
    let index = sandbox.root().join(".nex/index.db");
    let intact = fs::read(&index).unwrap();
    let mut garbage = intact.clone();
    garbage[100..].fill(0xAB);
    for broken in [
        &intact[..intact.len() / 3],
        b"not a database, but long enough",
        &garbage,
    ] {
        for sidecar in ["index.db-wal", "index.db-shm"] {
            let _ = fs::remove_file(index.with_file_name(sidecar));
        }
        fs::write(&index, broken).unwrap();
        let error = status(&sandbox.open(), &sandbox.registry()).unwrap_err();
        assert_eq!(error.code, "damaged_index", "{error}");
        let report = sandbox.scan();
        assert!(report.rebuilt);
        assert_eq!(report.snapshot, 1);
        assert_eq!(sandbox.graph(), expected);
        assert!(index.with_file_name("index.db.damaged").exists());
        assert!(!sandbox.scan().rebuilt);
    }
}

/// Parts of the file are lost, or rows no longer fit together. Reading can still work then,
/// and only storing the next snapshot fails.
#[test]
fn an_index_that_is_partly_broken_is_replaced() {
    let sandbox = Sandbox::shop("partly");
    sandbox.scan();
    sandbox.write("db/new.sql", "proc New\nuses Save\nuses Nothing\n");
    sandbox.scan();
    let expected = sandbox.graph();
    let index = sandbox.root().join(".nex/index.db");
    let restore = |bytes: &[u8]| {
        for name in ["index.db-wal", "index.db-shm", "index.db.damaged"] {
            let _ = fs::remove_file(index.with_file_name(name));
        }
        fs::write(&index, bytes).unwrap();
    };
    let intact = fs::read(&index).unwrap();
    let mut rebuilt = 0;
    let mut check = |name: &str| {
        let report = scan(&sandbox.open(), &sandbox.registry());
        let report = report.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(sandbox.graph(), expected, "{name}");
        let aside = index.with_file_name("index.db.damaged").exists();
        assert_eq!(aside, report.rebuilt, "{name}");
        rebuilt += usize::from(report.rebuilt);
    };
    const PAGE: usize = 4096;
    assert_eq!(intact.len() % PAGE, 0);
    for page in 1..intact.len() / PAGE {
        for source in [None, Some(page - 1)] {
            let mut bytes = intact.clone();
            let place = page * PAGE;
            match source {
                None => bytes[place..place + PAGE].fill(0),
                Some(other) => bytes.copy_within(other * PAGE..(other + 1) * PAGE, place),
            }
            restore(&bytes);
            check(&format!("page {page}, {source:?}"));
        }
    }
    restore(&intact);
    sqlite(
        &sandbox,
        "PRAGMA foreign_keys = OFF; UPDATE versions SET snapshot = 3 WHERE snapshot = 1",
    );
    check("rows that do not fit together");
    assert!(rebuilt > 10, "{rebuilt}");
}

/// The library changes while the analyzer reads it. The hash from before belongs to
/// another file then.
#[test]
fn analyses_of_files_that_change_meanwhile_are_not_saved() {
    use nex_core::analysis::{Analysis, Registry, SourceAnalyzer, Unit};
    struct Racing(common::Log);
    impl SourceAnalyzer for Racing {
        fn language(&self) -> &str {
            "racing"
        }
        fn extensions(&self) -> &[&str] {
            &[".bin"]
        }
        fn binaries(&self) -> &[&str] {
            &[".bin"]
        }
        fn needs_all_files(&self) -> bool {
            true
        }
        fn database(&self) -> Option<&dyn nex_core::DatabaseRules> {
            None
        }
        fn identity(&self) -> Option<String> {
            Some("1".into())
        }
        fn analyze(&self, units: &[Unit]) -> nex_core::error::Result<Vec<Analysis>> {
            let runs = self.0.borrow().len();
            self.0.borrow_mut().push(String::new());
            if runs == 0 {
                fs::write(units[0].path.as_ref().unwrap(), "new").unwrap();
            }
            let language = "racing".to_owned();
            Ok(vec![
                Analysis {
                    language,
                    ..Analysis::default()
                };
                units.len()
            ])
        }
    }
    let sandbox = Sandbox::new("racing");
    sandbox.write("app/a.bin", "old");
    let log = common::Log::default();
    let mut registry = Registry::default();
    registry.register(Box::new(Racing(log.clone()))).unwrap();
    for runs in [1, 2, 2] {
        scan(&sandbox.open(), &registry).unwrap();
        assert_eq!(log.borrow().len(), runs);
        // Back to what the first scan saw before the analysis.
        sandbox.write("app/a.bin", "old");
    }
}

#[test]
fn a_source_that_became_empty_is_only_scanned_on_purpose() {
    let sandbox = Sandbox::shop("empty");
    sandbox.scan();
    let before = sandbox.graph();
    fs::remove_dir_all(sandbox.folder.join("db")).unwrap();
    fs::create_dir(sandbox.folder.join("db")).unwrap();
    let error = scan(&sandbox.open(), &sandbox.registry()).unwrap_err();
    assert_eq!(error.code, "empty_source");
    assert_eq!(sandbox.graph(), before);
    sandbox.scan_full();
    assert_ne!(sandbox.graph(), before);
    // Now it is known to be empty.
    sandbox.scan();
}

#[test]
fn scans_at_the_same_time_leave_a_complete_snapshot() {
    let sandbox = Sandbox::shop("parallel");
    sandbox.scan();
    let expected = sandbox.graph();
    let (root, expected) = (sandbox.root(), &expected);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                // The log of a sandbox stays in its thread.
                let own = Sandbox::new("parallel-registry");
                let workspace = Workspace::open(&root).unwrap();
                for _ in 0..5 {
                    scan(&workspace, &own.registry()).unwrap();
                    let graph = nex_core::latest_graph(&root).unwrap();
                    assert_eq!(&graph, expected);
                }
            });
        }
    });
    let report = status(&sandbox.open(), &sandbox.registry()).unwrap();
    assert_eq!(report.index, State::Current);
    assert_eq!(report.snapshots.len(), 1, "all scans had the same result");
}

#[test]
fn status_tells_what_a_scan_would_find() {
    let mut sandbox = Sandbox::shop("status");
    let state = |sandbox: &Sandbox| {
        let report = status(&sandbox.open(), &sandbox.registry()).unwrap();
        let sources: Vec<_> = report
            .sources
            .iter()
            .map(|s| {
                let files = s
                    .changes
                    .iter()
                    .map(|c| format!("{:?} {}", c.change, c.file));
                format!(
                    "{} {:?} {}",
                    s.alias,
                    s.state,
                    files.collect::<Vec<_>>().join(", ")
                )
            })
            .collect();
        (report.index, report.reasons, sources)
    };
    assert_eq!(state(&sandbox).0, State::NotScanned);
    sandbox.scan();
    sandbox.analyzed();
    let current = ["local Current ", "server Current ", "db Current "].map(str::to_owned);
    assert_eq!(state(&sandbox), (State::Current, vec![], current.to_vec()));

    sandbox.write("db/new.sql", "proc New");
    sandbox.write("db/save.sql", "proc Save # changed");
    sandbox.delete("db/close.sql");
    // Nobody analyzes this one.
    sandbox.write("db/notes.txt", "text");
    let (index, reasons, sources) = state(&sandbox);
    assert_eq!((index, reasons), (State::Outdated, vec![]));
    assert_eq!(
        sources[2],
        "db Outdated Deleted close.sql, Added new.sql, Modified save.sql"
    );
    sandbox.scan();
    assert_eq!(state(&sandbox).0, State::Current);
    sandbox.analyzed();

    sandbox.sql = Some("2");
    assert_eq!(state(&sandbox).1, ["analyzer_changed"]);
    sandbox.sql = Some("1");
    sandbox.open().bind("local", "db").unwrap();
    assert_eq!(state(&sandbox).1, ["settings_changed"]);
    sandbox.scan();

    sandbox.rename("server", "away");
    let (index, _, sources) = state(&sandbox);
    assert_eq!(index, State::Offline);
    assert_eq!(sources[1], "server Offline ");
    sandbox.analyzed();
    let info = latest_version(&sandbox.root()).unwrap().unwrap().0;
    assert_eq!(
        status(&sandbox.open(), &sandbox.registry())
            .unwrap()
            .snapshot
            .unwrap()
            .id,
        info.id
    );
    assert!(sandbox.analyzed().is_empty(), "status analyzes nothing");
}

#[test]
fn a_language_that_is_new_to_nex_makes_the_index_outdated_but_adds_no_files() {
    let sandbox = Sandbox::shop("upgrade");
    scan(&sandbox.open(), &sandbox.older()).unwrap();
    let state = || {
        let report = status(&sandbox.open(), &sandbox.registry()).unwrap();
        let changes = report
            .sources
            .iter()
            .map(|s| s.changes.len())
            .sum::<usize>();
        (report.index, report.reasons, changes)
    };
    assert_eq!(state(), (State::Outdated, vec!["analyzer_changed"], 0));
    sandbox.scan();
    assert_eq!(state(), (State::Current, vec![], 0));

    // Without such files a scan would find the same.
    fs::remove_dir_all(sandbox.folder.join("server")).unwrap();
    sandbox.write("server/x.sql", "proc X");
    sandbox.delete("app/main.code");
    sandbox.delete("app/app.project");
    scan(&sandbox.open(), &sandbox.older()).unwrap();
    assert_eq!(state(), (State::Current, vec![], 0));
}

#[test]
fn the_index_never_has_text_of_the_sources() {
    let sandbox = Sandbox::shop("secret");
    let secret = "hunter2secret";
    sandbox.write(
        "db/login.sql",
        format!("login {secret}\nproc P\nx {secret}\n"),
    );
    let code = |uses: &str| format!("fn Login\nrun login {secret};uses {uses};x {secret}\nend\n");
    sandbox.write("server/login.code", code("Save"));
    let check = |name: &str, expected: &[&str]| {
        assert_eq!(check(&sandbox, name), expected, "{name}");
        assert_eq!(sandbox.stored(secret), [""; 0], "{name}");
        // The search finds what is there.
        assert!(sandbox.stored("login.code").contains(&"edges.file".into()));
        assert!(sandbox.stored("Orders").contains(&"analyses.value".into()));
        let edges = sandbox.graph().edges;
        edges.iter().filter(|e| e.file == "login.code").count()
    };
    sandbox.scan();
    assert_eq!(check("nothing", &[]), 1);
    // What the statement means is found again without its text.
    sandbox.write("db/save.sql", "proc Other\n");
    assert_eq!(check("changed procedure", &["save.sql"]), 0);
    sandbox.write("db/save.sql", "proc Save\n");
    assert_eq!(check("changed back", &["save.sql"]), 1);
    drop(sandbox.open().bind("server", "local").unwrap());
    assert_eq!(check("binding", &[]), 0);
    drop(sandbox.open().bind("server", "db").unwrap());
    assert_eq!(check("binding back", &[]), 1);

    // Without the result of one statement all code is needed, but no other script.
    sqlite(&sandbox, "DELETE FROM analyses WHERE value LIKE '%\"save\"%' COLLATE NOCASE AND value LIKE '%\"references\":[{%'");
    let edges = sandbox.graph();
    sandbox.scan();
    assert!(sandbox.analyzed().contains(&"login.code".into()));
    assert_eq!(sandbox.graph(), edges);
    sandbox.scan();
    assert!(sandbox.analyzed().is_empty());
}

/// Results that an earlier nex saved in another way are neither used nor kept.
#[test]
fn saved_analyses_of_another_format_are_removed() {
    let sandbox = Sandbox::shop("format");
    sandbox.scan();
    sandbox.analyzed();
    sqlite(
        &sandbox,
        "INSERT INTO analyses SELECT 'old' || key, snapshot, digest, 'hunter2secret' FROM analyses",
    );
    assert!(!sandbox.stored("hunter2secret").is_empty());
    sandbox.scan();
    assert_eq!(sandbox.stored("hunter2secret"), [""; 0]);
    assert!(sandbox.analyzed().is_empty());
    let file = fs::read(sandbox.root().join(".nex/index.db")).unwrap();
    let is_left = file.windows(13).any(|part| part == b"hunter2secret");
    assert!(!is_left, "removed values stay in the file");
}

#[test]
fn declared_calls_outdate_the_snapshot_and_the_code_but_no_script() {
    let sandbox = Sandbox::shop("sql-calls");
    let config = sandbox.root().join(".nex/config.toml");
    let usual = fs::read_to_string(&config).unwrap();
    let reasons = |sandbox: &Sandbox| {
        let report = status(&sandbox.open(), &sandbox.registry()).unwrap();
        (report.index, report.reasons)
    };
    let current = (State::Current, vec![]);
    let outdated = (State::Outdated, vec!["settings_changed"]);
    check(&sandbox, "first scan");
    let plain = last(&sandbox).version.unwrap();

    let declare = |method: &str, position: u8| {
        let call = format!("\n# Our helper\n[[sql_calls]]\ntype = \"DbHelper\"\nmethods = [{method:?}]\nsql_argument = {position}\n");
        fs::write(&config, format!("{usual}{call}")).unwrap();
    };
    for (method, position) in [("RunSql", 0), ("RunSql", 1), ("Load", 1)] {
        declare(method, position);
        assert_eq!(reasons(&sandbox), outdated, "{method} {position}");
        assert_eq!(check(&sandbox, method), CODE);
        assert_eq!(reasons(&sandbox), current);
        assert_eq!(check(&sandbox, "nothing"), [""; 0]);
    }
    // Commands that edit the settings keep the declaration and its comment.
    sandbox.open().bind("local", "db").unwrap();
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("# Our helper\n[[sql_calls]]"), "{text}");
    fs::write(&config, &usual).unwrap();
    assert_eq!(reasons(&sandbox), outdated);
    check(&sandbox, "removed");
    // Without a declaration nothing remains of it.
    assert!(last(&sandbox).version.unwrap() == plain);
}
