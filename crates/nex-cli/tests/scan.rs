use serde_json::Value;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const WORKER: &str = "NEX_SQL_WORKER";
const CSHARP_WORKER: &str = "NEX_CSHARP_WORKER";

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
        let sandbox = Self(env::temp_dir().join(format!("nex-scan-cli-{}-{id}", process::id())));
        fs::create_dir_all(sandbox.0.join("Client")).unwrap();
        fs::create_dir_all(sandbox.0.join("Database/procs")).unwrap();
        sandbox.write("Database/tables.sql", TABLES);
        sandbox.write("Database/procs/SaveOrder.sql", SAVE_ORDER);
        sandbox.ok(&["init"], None);
        let add = ["add", "../Database", "--as", "db", "--allow-external"];
        sandbox.ok(&add, None);
        sandbox
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    fn run(&self, args: &[&str], worker: Option<&str>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nex"));
        command.env_remove(CSHARP_WORKER).env_remove(WORKER);
        command.envs(worker.map(|w| (WORKER, w)));
        command
            .current_dir(self.0.join("Client"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str], worker: Option<&str>) -> String {
        let out = self.run(args, worker);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    }
}

const TABLES: &str = "CREATE TABLE dbo.Orders (Id int, Total money)
GO
CREATE TABLE dbo.Audit (Id int)
GO
CREATE VIEW dbo.OpenOrders AS
SELECT Id FROM dbo.Orders
";

const SAVE_ORDER: &str = "CREATE PROCEDURE dbo.SaveOrder @sql nvarchar(max) AS
BEGIN
  SELECT Id FROM dbo.OpenOrders
  UPDATE o SET Total = 1
  FROM dbo.Orders o
  INSERT INTO [dbo].[Audit] (Id) SELECT Id FROM #recent
  EXEC (@sql)
  EXEC dbo.Missing
END
GO
CREATE PROCEDURE dbo.SubmitOrder AS
EXEC SaveOrder N''
";

#[test]
fn given_no_worker_then_scan_reports_gaps_and_succeeds() {
    let sandbox = Sandbox::new();
    sandbox.write("Client/Shop.cs", "class Shop { }");
    sandbox.write("Client/notes.txt", "text");
    let text = sandbox.ok(&["scan"], None);
    assert!(text.contains("db  0 files analyzed"), "{text}");
    assert!(text.contains("tsql  2 not analyzed: "), "{text}");
    assert!(!text.contains("tables.sql"), "{text}");
    // An empty value is like none.
    let report = sandbox.ok(&["scan", "--json"], Some(""));
    let report: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["snapshot"], 2);
    assert_eq!(report["skipped"][".txt"], 1);
    let gaps = report["gaps"].as_array().unwrap();
    let files: Vec<_> = gaps.iter().map(|g| g["file"].as_str().unwrap()).collect();
    assert_eq!(files, ["procs/SaveOrder.sql", "tables.sql", "Shop.cs"]);
    assert!(gaps.iter().all(|g| g["code"] == "no_analyzer"));
    assert!(!sandbox.run(&["scan", "extra"], None).status.success());
}

#[test]
fn given_wrong_worker_path_then_scan_fails_and_keeps_the_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["scan"], None);
    let index = sandbox.0.join("Client/.nex/index.db");
    let before = fs::read(&index).unwrap();
    // A file that does not exist, and a folder.
    let paths = [sandbox.0.join("nowhere"), sandbox.0.clone()];
    for (path, variable) in paths.iter().flat_map(|p| [(p, WORKER), (p, CSHARP_WORKER)]) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nex"));
        command.env_remove(CSHARP_WORKER).env_remove(WORKER);
        let out = command
            .current_dir(sandbox.0.join("Client"))
            .args(["scan", "--json"])
            .env(variable, path)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let error: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(error["error"], "worker_not_found");
        assert!(error["message"].as_str().unwrap().contains(variable));
        assert_eq!(fs::read(&index).unwrap(), before);
    }
}

/// Windows does not allow such file names.
#[cfg(unix)]
#[test]
fn given_control_characters_in_names_then_only_json_keeps_them() {
    let sandbox = Sandbox::new();
    let name = "Client/a\nb\u{1b}[2K.sql";
    fs::write(sandbox.0.join(name), b"\xFF").unwrap();
    let link = sandbox.0.join("Client/x\nlocal  y\u{1b}[2K.sql");
    std::os::unix::fs::symlink("nowhere", link).unwrap();
    let json = sandbox.ok(&["scan", "--json"], None);
    let report: Value = serde_json::from_str(&json).unwrap();
    let gaps = report["gaps"].as_array().unwrap();
    assert!(gaps.iter().any(|g| g["file"] == "a\nb\u{1b}[2K.sql"));
    let text = sandbox.ok(&["scan"], None);
    assert!(
        !text.contains(|c: char| c.is_control() && c != '\n'),
        "{text:?}"
    );
    let gap = r"  local  x\nlocal  y\u{1b}[2K.sql:1  link_not_followed: ";
    assert!(text.lines().any(|line| line.starts_with(gap)), "{text}");
}

#[test]
fn given_a_wrong_number_of_jobs_then_nothing_is_scanned() {
    let sandbox = Sandbox::new();
    let run = |args: &[&str]| {
        let out = sandbox.run(&[&["scan", "--json"], args].concat(), None);
        assert!(!out.status.success(), "{args:?}");
        let error: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(error["error"], "usage", "{args:?}");
        assert!(!sandbox.0.join("Client/.nex/index.db").exists(), "{args:?}");
        error["message"].as_str().unwrap().to_owned()
    };
    let wrong = ["0", "-1", "65", "99999999999999999999999", "two", "1.5", ""];
    for value in wrong {
        let message = run(&["--jobs", value]);
        let expected = "--jobs needs a number from 1 to 64\n";
        assert!(message.starts_with(expected), "{value}: {message}");
    }
    assert!(run(&["--jobs"]).starts_with("--jobs needs a number from 1 to 64\n"));
    assert!(run(&["--jobs", "1", "--jobs", "2"]).starts_with("--jobs can be used only once\n"));
    let other = sandbox.run(&["status", "--jobs", "2"], None);
    assert!(String::from_utf8_lossy(&other.stderr).contains("an option does not apply to status"));
    for value in ["1", "64"] {
        sandbox.ok(&["scan", "--jobs", value], None);
    }
}

/// Only shell scripts are simple enough to stand in for a worker here.
#[cfg(unix)]
#[test]
fn given_jobs_then_the_worker_is_told_and_two_is_the_default() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    let program = sandbox.0.join("worker");
    let hello = sandbox.0.join("hello");
    let script = format!("#!/bin/sh\nhead -n 1 >'{}'\nexit 1\n", hello.display());
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    for (args, jobs) in [
        (&["scan"][..], 2),
        (&["scan", "--jobs", "1"], 1),
        (&["scan", "--full", "--jobs", "4"], 4),
    ] {
        assert!(!sandbox.run(args, program.to_str()).status.success());
        let hello: Value = serde_json::from_slice(&fs::read(&hello).unwrap()).unwrap();
        assert_eq!(hello["jobs"], jobs, "{args:?}");
    }
}

#[test]
fn given_program_that_is_no_worker_then_scan_fails_without_a_snapshot() {
    let sandbox = Sandbox::new();
    // nex itself starts, but does not speak the protocol.
    let out = sandbox.run(&["scan", "--json"], Some(env!("CARGO_BIN_EXE_nex")));
    assert!(!out.status.success());
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(error["error"], "worker_failed");
    assert!(!sandbox.0.join("Client/.nex/index.db").exists());
}

#[test]
fn folders_name_databases_only_when_the_settings_say_so() {
    let sandbox = Sandbox::new();
    let config = || fs::read_to_string(sandbox.0.join("Client/.nex/config.toml")).unwrap();
    let usual = config();
    let error = |args: &[&str]| {
        let out = sandbox.run(args, None);
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    sandbox.ok(&["bind", "local", "db"], None);
    let bound = config();
    sandbox.ok(&["scan"], None);

    let flag = "--database-from-folder";
    let add = ["add", "../Database", "--as", "db", flag];
    let advice = "nex database db sqlserver --database-from-folder";
    assert!(error(&add).contains(advice));
    assert_eq!(config(), bound);

    let set = ["database", "db", "sqlserver", flag];
    let changed = sandbox.ok(&set, None);
    assert!(changed.starts_with("Changed db  "), "{changed}");
    assert!(changed.contains("[database from folder]"), "{changed}");
    assert!(sandbox.ok(&set, None).starts_with("Unchanged db"));
    assert!(sandbox.ok(&add, None).starts_with("Unchanged db"));
    let list: Value = serde_json::from_str(&sandbox.ok(&["sources", "--json"], None)).unwrap();
    assert_eq!(list["sources"][0]["database"], "db");
    assert_eq!(list["sources"][0]["database_from_folder"], false);
    assert_eq!(list["sources"][1]["database_from_folder"], true);
    let status = sandbox.ok(&["status"], None);
    assert!(
        status.contains("The sources or bindings changed"),
        "{status}"
    );

    sandbox.ok(&["database", "db", "sqlserver"], None);
    assert_eq!(config(), bound);
    sandbox.ok(&["database", "local", "sqlserver", flag], None);
    assert!(config().contains("database_from_folder = true"));
    sandbox.ok(&["database", "local", "sqlserver"], None);
    assert_eq!(config(), bound);
    sandbox.ok(&["remove", "db"], None);
    let mut add = add.to_vec();
    add.push("--allow-external");
    assert!(sandbox.ok(&add, None).contains("[database from folder]"));
    assert_ne!(config(), usual);

    // Nothing is stored for a database that cannot use it.
    let before = config();
    let refused = "only for sqlserver, not for postgresql";
    assert!(error(&["database", "db", "postgresql", flag]).contains(refused));
    let postgres = ["add", "..", "--as", "x", "--database", "postgresql", flag];
    assert!(error(&postgres).contains(refused));
    assert!(error(&["scan", flag]).contains("does not apply to scan"));
    assert_eq!(config(), before);
    sandbox.write(
        "Client/.nex/config.toml",
        "version = 1\ndatabase_kind = \"postgresql\"\ndatabase_from_folder = true\n",
    );
    assert!(error(&["sources"]).contains("database_from_folder is only for sqlserver"));
}

#[test]
#[ignore = "needs the .NET worker"]
fn real_worker_takes_databases_from_folders() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let worker = Some(worker.as_str());
    let sandbox = Sandbox::new();
    for folder in ["Sales", "Users"] {
        fs::create_dir_all(sandbox.0.join("Database").join(folder)).unwrap();
    }
    sandbox.write("Database/procs/SaveOrder.sql", "");
    sandbox.write(
        "Database/tables.sql",
        "CREATE PROCEDURE dbo.Loose AS\nSELECT Id FROM Sales.dbo.Orders\nSELECT Id FROM dbo.Log",
    );
    sandbox.write(
        "Database/Sales/tables.sql",
        "CREATE TABLE dbo.Orders (Id int)\nGO\nCREATE TABLE dbo.Log (Id int)",
    );
    sandbox.write(
        "Database/Users/save.sql",
        "CREATE TABLE dbo.Log (Id int)\nGO\nCREATE PROCEDURE dbo.SaveOrder AS\nINSERT INTO Sales.dbo.Orders (Id) SELECT Id FROM dbo.Log",
    );
    sandbox.write(
        "Database/Users/archive.sql",
        "USE Archive\nGO\nCREATE TABLE dbo.Orders (Id int)",
    );
    let scan = || -> Value {
        let report = sandbox.ok(&["scan", "--json"], worker);
        serde_json::from_str(&report).unwrap()
    };
    let before = scan();
    let codes = |report: &Value| -> Vec<String> {
        let gaps = report["gaps"].as_array().unwrap().iter();
        gaps.map(|g| format!("{}:{} {}", g["file"], g["line"], g["code"]))
            .collect()
    };
    assert_eq!(
        codes(&before),
        [
            r#""Users/save.sql":4 "cross_database""#,
            r#""tables.sql":2 "cross_database""#,
        ]
    );

    let folders = ["database", "db", "sqlserver", "--database-from-folder"];
    sandbox.ok(&folders, None);
    let after = scan();
    // Outside of the folders, a name without a database can mean any of them.
    assert_eq!(codes(&after), [r#""tables.sql":3 "ambiguous""#]);
    // The files outside of all folders are as before; those inside are analyzed again.
    let analyzers = after["analyzers"].as_array().unwrap();
    let sql = analyzers.iter().find(|a| a["language"] == "tsql").unwrap();
    assert_eq!(sql["analyzed"], 4);
    assert_eq!(sql["reused"], 1);
    let deps = sandbox.ok(&["deps", "dbo.SaveOrder"], None);
    for relation in [
        ":users:dbo:saveorder\tWRITES\t",
        ":sales:dbo:orders\tUsers/save.sql:4",
        ":users:dbo:saveorder\tREADS\t",
        ":users:dbo:log\tUsers/save.sql:4",
    ] {
        assert!(deps.contains(relation), "{relation}: {deps}");
    }
    assert_eq!(deps.lines().count(), 2, "{deps}");
    let graph = nex_core::latest_graph(&sandbox.0.join("Client")).unwrap();
    let unclear: Vec<_> = graph.gaps.iter().map(|gap| &gap.candidates).collect();
    let [candidates] = unclear.as_slice() else {
        panic!("{unclear:?}");
    };
    assert_eq!(candidates.len(), 2);
    let refs = sandbox.ok(&["refs", &candidates[0]], None);
    let last = refs.lines().last().unwrap();
    assert!(
        last.starts_with("?\t") && last.ends_with("tables.sql:3\t2"),
        "{refs}"
    );
    assert!(sandbox.ok(&["status"], worker).contains(": current"));

    sandbox.ok(&["database", "db", "sqlserver"], None);
    assert_eq!(codes(&scan()), codes(&before));
}

/// Run with `-- --ignored` after building the worker; see README.md.
#[test]
#[ignore = "needs the .NET worker"]
fn real_worker_finds_the_writer_of_a_table() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let worker = Some(worker.as_str());
    let sandbox = Sandbox::new();
    let report = sandbox.ok(&["scan", "--json"], worker);
    let report: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["sources"][1]["files"], 2);
    let gaps: Vec<_> = report["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| format!("{}:{} {} {}", g["file"], g["line"], g["code"], g["detail"]))
        .collect();
    assert_eq!(
        gaps,
        [
            r#""procs/SaveOrder.sql":7 "dynamic_sql" "EXEC (...)""#,
            r#""procs/SaveOrder.sql":8 "not_found" "dbo.Missing""#,
        ]
    );

    let text = sandbox.ok(&["scan"], worker);
    let gap = "  db  procs/SaveOrder.sql:7  dynamic_sql: EXEC (...)";
    assert!(text.lines().any(|line| line == gap), "{text}");

    // Leave out the random source ID.
    let refs = |args: &[&str]| -> Vec<String> {
        let out = sandbox.ok(args, None);
        let name = |id: &str| id.rsplit(':').next().unwrap().to_owned();
        out.lines()
            .map(|line| {
                let columns: Vec<_> = line.split('\t').collect();
                let (from, to) = (name(columns[1]), name(columns[3]));
                format!("{} {from} {} {to} {}", columns[0], columns[2], columns[4])
            })
            .collect()
    };
    for name in ["Orders", "db::dbo.Orders", "[DBO].[orders]"] {
        assert_eq!(
            refs(&["refs", name, "--depth", "3"]),
            [
                "1 saveorder WRITES orders procs/SaveOrder.sql:4",
                "1 openorders READS orders tables.sql:6",
                "2 submitorder EXECUTES saveorder procs/SaveOrder.sql:12",
            ],
            "{name}"
        );
    }

    // A failing worker keeps the previous answer.
    let failed = sandbox.run(&["scan"], Some(env!("CARGO_BIN_EXE_nex")));
    assert!(!failed.status.success());
    assert_eq!(refs(&["refs", "Audit"]).len(), 1);
}

#[test]
#[ignore = "needs the .NET worker"]
fn given_a_failed_use_then_scan_reports_a_gap_instead_of_a_false_read() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let sandbox = Sandbox::new();
    sandbox.write(
        "Client/a.sql",
        "USE Shop\nGO\nCREATE TABLE dbo.Orders(i int)\nGO\nUSE $(Arch)\nGO\nCREATE TABLE dbo.Log(i int)",
    );
    sandbox.write(
        "Client/p.sql",
        "USE Shop\nGO\nCREATE PROC dbo.P AS SELECT * FROM Shop.dbo.Log",
    );
    let json = sandbox.ok(&["scan", "--json"], Some(&worker));
    assert!(!json.contains("Arch"));
    let report: Value = serde_json::from_str(&json).unwrap();
    let gaps = report["gaps"].as_array().unwrap();
    let gap = |file: &str, line: u32, code: &str| {
        gaps.iter()
            .any(|g| g["file"] == file && g["line"] == line && g["code"] == code)
    };
    assert!(gap("a.sql", 5, "parse_error"));
    assert!(gap("a.sql", 7, "unknown_database"));
    assert!(gap("p.sql", 3, "not_found"));
    assert!(sandbox.ok(&["deps", "dbo.P"], None).is_empty());
    let refs = sandbox.run(&["refs", "dbo.Log"], None);
    assert!(!refs.status.success());
    assert!(String::from_utf8_lossy(&refs.stderr).contains("unknown object"));
}

/// Scripts that once gave wrong relations or stopped the scan.
#[test]
#[ignore = "needs the .NET worker"]
fn real_worker_keeps_databases_schemas_and_modules_apart() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let sandbox = Sandbox::new();
    let write = |name: &str, text: &str| sandbox.write(&format!("Client/{name}.sql"), text);
    write("empty", "SELECT Demo..Tax(1)");
    write("main", "CREATE TABLE dbo.Bills(i int)");
    write("arch", "USE Archive\nGO\nCREATE TABLE dbo.Log(i int)");
    write(
        "p",
        "CREATE PROC dbo.ArchiveBills AS\nINSERT INTO Archive.dbo.Bills(i) VALUES (1)\nSELECT * FROM Archive.dbo.Log\nSELECT * FROM dbo.Bills",
    );
    write(
        "schema",
        "CREATE SCHEMA sales CREATE TABLE Offers(i int)\nGO\nSELECT * FROM sales.Offers",
    );
    write(
        "move",
        "CREATE TABLE dbo.Fact(i int)\nGO\nCREATE TABLE dbo.Arch(i int)\nGO\nCREATE PROC dbo.Move AS\nALTER TABLE dbo.Fact SWITCH TO dbo.Arch\nGO\nCREATE PROC dbo.Night AS EXEC dbo.Move",
    );
    write(
        "broken",
        &format!("EXEC p N'password={}", "x".repeat(100_000)),
    );
    write(
        "control",
        "CREATE TABLE dbo.[a\n1\tb\u{1b}[2K] (i int)\nGO\nSELECT * FROM dbo.[a\n1\tb\u{1b}[2K]\nSELECT * FROM dbo.[c\n\u{1b}]",
    );
    let json = sandbox.ok(&["scan", "--json"], Some(&worker));
    assert!(!json.contains("password"));
    let report: Value = serde_json::from_str(&json).unwrap();
    let gaps: Vec<_> = report["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local")
        .map(|g| {
            let text = |key: &str| g[key].as_str().unwrap().to_owned();
            (text("file"), text("code"), text("detail"))
        })
        .collect();
    let expected = [
        (
            "broken.sql",
            "parse_error",
            "syntax error 46030; this SQL input is not analyzed",
        ),
        ("control.sql", "not_found", "dbo.[c\n\u{1b}]"),
        (
            "empty.sql",
            "cross_database",
            "Demo..Tax; no source confirms that it is this database",
        ),
        (
            "p.sql",
            "cross_database",
            "Archive.dbo.Bills; no source confirms that it is this database",
        ),
    ];
    assert_eq!(
        gaps,
        expected.map(|(a, b, c)| (a.into(), b.into(), c.into()))
    );

    let edges = |args: &[&str]| -> Vec<String> {
        let name = |id: &str| id.splitn(5, ':').last().unwrap().to_owned();
        let out = sandbox.ok(args, None);
        let lines = out.lines().map(|line| {
            let columns: Vec<_> = line.split('\t').collect();
            assert_eq!(columns.len(), 5, "{line:?}");
            let (from, to) = (name(columns[1]), name(columns[3]));
            format!("{} {from} {} {to}", columns[0], columns[2])
        });
        lines.collect()
    };
    assert_eq!(
        edges(&["refs", "dbo.Bills"]),
        ["1 :dbo:archivebills READS :dbo:bills"]
    );
    assert_eq!(
        edges(&["refs", "dbo.Log"]),
        ["1 :dbo:archivebills READS archive:dbo:log"]
    );
    assert_eq!(edges(&["refs", "sales.Offers"]).len(), 1);
    assert_eq!(
        edges(&["refs", "dbo.Fact", "--depth", "5"]),
        [
            "1 :dbo:move ALTERS :dbo:fact",
            "2 :dbo:night EXECUTES :dbo:move"
        ]
    );
    let shown = edges(&["refs", "dbo.[a\n1\tb\u{1b}[2K]"]);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].ends_with(r":dbo:a\n1\tb\u{1b}[2k"), "{shown:?}");
    let text = sandbox.ok(&["scan"], Some(&worker));
    assert!(text.contains(r"not_found: dbo.[c\n\u{1b}]"), "{text}");
}

#[test]
#[ignore = "needs the .NET worker"]
fn system_procedures_are_no_gaps_unless_a_source_defines_them() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let sandbox = Sandbox::new();
    sandbox.write(
        "Client/calls.sql",
        "CREATE PROCEDURE dbo.LoadOrders @doc nvarchar(max) AS
BEGIN
  DECLARE @h int
  EXEC sp_xml_preparedocument @h OUTPUT, @doc
  EXEC dbo.SP_XML_RemoveDocument @h
  EXEC sys.sp_addextendedproperty N'a'
  EXEC Shop..sp_addextendedproperty N'a'
  EXEC Shop.dbo.sp_addextendedproperty N'a'
  EXEC Shop.sys.sp_addextendedproperty N'a'
  EXEC sales.sp_addextendedproperty N'a'
  EXEC sp_archive_orders
  EXEC dbo.sp_rename_orders
  EXEC sp_executesql @doc
END
GO
EXEC sp_addextendedproperty N'a'
EXEC [dbo].[sp_addextendedproperty] N'a'
",
    );
    let gaps = || -> Vec<String> {
        let json = sandbox.ok(&["scan", "--json"], Some(&worker));
        let report: Value = serde_json::from_str(&json).unwrap();
        let all = report["gaps"].as_array().unwrap().iter();
        all.filter(|g| g["source"] == "local")
            .map(|g| {
                let text = |key: &str| g[key].as_str().unwrap().to_owned();
                format!("{} {}: {}", g["line"], text("code"), text("detail"))
            })
            .collect()
    };
    let others = [
        "10 not_found: sales.sp_addextendedproperty",
        "11 not_found: dbo.sp_archive_orders",
        "12 not_found: dbo.sp_rename_orders",
        "13 dynamic_sql: EXEC sp_executesql",
    ];
    assert_eq!(gaps(), others);

    sandbox.write(
        "Client/own.sql",
        "CREATE PROCEDURE dbo.sp_addextendedproperty AS SELECT 1",
    );
    let found = gaps();
    let unconfirmed = "no source confirms that it is this database";
    assert_eq!(
        found[..2],
        [
            format!("7 cross_database: Shop..sp_addextendedproperty; {unconfirmed}"),
            format!("8 cross_database: Shop.dbo.sp_addextendedproperty; {unconfirmed}"),
        ]
    );
    assert_eq!(found[2..], others);
    let refs = sandbox.ok(&["refs", "dbo.sp_addextendedproperty"], None);
    let place = |line: &str| line.rsplit('\t').next().map(str::to_owned);
    let places: Vec<_> = refs.lines().filter_map(place).collect();
    assert_eq!(places, ["calls.sql:16", "calls.sql:17"]);
}

/// The database of a call comes from its text or from the folder of the script.
#[test]
#[ignore = "needs the .NET worker"]
fn system_procedures_of_named_databases_can_be_those_of_a_source() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let sandbox = Sandbox::new();
    let gaps = || -> Vec<String> {
        let json = sandbox.ok(&["scan", "--json"], Some(&worker));
        let report: Value = serde_json::from_str(&json).unwrap();
        let all = report["gaps"].as_array().unwrap().iter();
        all.map(|g| {
            let text = |key: &str| g[key].as_str().unwrap().to_owned();
            let place = format!("{}:{}", text("file"), g["line"]);
            format!("{place} {}: {}", text("code"), text("detail"))
        })
        .collect()
    };
    let define = "CREATE PROCEDURE dbo.sp_rename AS SELECT 1";
    sandbox.write("Database/procs/SaveOrder.sql", "");
    sandbox.write("Database/tables.sql", &format!("USE Shop\nGO\n{define}"));
    sandbox.write(
        "Client/calls.sql",
        "EXEC Shop.dbo.sp_rename\nEXEC Shop..sp_rename\nEXEC Shop.dbo.sp_help",
    );
    fs::create_dir_all(sandbox.0.join("Other")).unwrap();
    let add = ["add", "../Other", "--as", "db2", "--allow-external"];
    sandbox.ok(&add, None);
    sandbox.ok(&["bind", "local", "db2"], None);
    let unconfirmed = "no source confirms that it is this database";
    assert_eq!(
        gaps(),
        [
            format!("calls.sql:1 cross_database: Shop.dbo.sp_rename; {unconfirmed}"),
            format!("calls.sql:2 cross_database: Shop..sp_rename; {unconfirmed}"),
        ]
    );
    sandbox.ok(&["bind", "local", "db"], None);
    assert_eq!(gaps(), [""; 0]);
    let refs = sandbox.ok(&["refs", "dbo.sp_rename"], None);
    assert_eq!(refs.lines().count(), 2, "{refs}");

    for folder in ["Sales", "Users"] {
        fs::create_dir_all(sandbox.0.join("Database").join(folder)).unwrap();
    }
    sandbox.write("Client/calls.sql", "");
    sandbox.write("Database/tables.sql", "");
    sandbox.write("Database/Users/own.sql", define);
    sandbox.write(
        "Database/Sales/calls.sql",
        "EXEC sp_addextendedproperty\nEXEC dbo.sp_rename\nEXEC Users.dbo.sp_rename\nEXEC sp_archive_orders\nGO\nCREATE TABLE dbo.Orders (Id int)",
    );
    let folders = ["database", "db", "sqlserver", "--database-from-folder"];
    sandbox.ok(&folders, None);
    // In Sales the name means the system procedure, in Users the one of the source.
    assert_eq!(
        gaps(),
        ["Sales/calls.sql:4 not_found: Sales..sp_archive_orders"]
    );
    let refs = sandbox.ok(&["refs", "dbo.sp_rename"], None);
    assert_eq!(refs.lines().count(), 1, "{refs}");
    assert!(refs.trim_end().ends_with("\tSales/calls.sql:3"), "{refs}");
}

/// Both databases have the same names, and a SQL Server source can also be bound to the
/// PostgreSQL one by mistake.
#[test]
#[ignore = "needs the .NET worker"]
fn sql_server_and_postgresql_do_not_mix() {
    let worker = env::var(WORKER).expect("set NEX_SQL_WORKER to the built worker");
    let worker = Some(worker.as_str());
    let sandbox = Sandbox::new();
    sandbox.ok(&["scan"], worker);
    let refs = |name: &str| sandbox.ok(&["refs", name], worker);
    let deps = |name: &str| sandbox.ok(&["deps", name, "--depth", "9"], worker);
    let before = (refs("db::dbo.Orders"), deps("db::dbo.SubmitOrder"));

    fs::create_dir_all(sandbox.0.join("Pg")).unwrap();
    sandbox.write("Pg/a.sql", "CREATE SCHEMA dbo;\nCREATE TABLE dbo.orders (id int);\nCREATE PROCEDURE dbo.saveorder(a text) LANGUAGE sql\nAS 'DELETE FROM dbo.orders';\nTABLE dbo.audit;");
    let add = "add ../Pg --as pg --database postgresql --allow-external";
    sandbox.ok(&add.split(' ').collect::<Vec<_>>(), worker);
    let report = sandbox.ok(&["scan"], worker);
    // Only the other database has that table.
    assert!(
        report.contains("pg  a.sql:5  not_found: dbo.audit"),
        "{report}"
    );
    assert_eq!(
        (refs("db::dbo.Orders"), deps("db::dbo.SubmitOrder")),
        before
    );
    let postgres = refs("pg::dbo.orders");
    assert!(postgres.contains("\ta.sql:4") && !postgres.contains("SaveOrder.sql"));

    sandbox.write("Client/own.sql", "SELECT Id FROM dbo.Orders");
    sandbox.ok(&["bind", "local", "pg"], worker);
    let report = sandbox.ok(&["scan"], worker);
    // Only the bound source is searched, and it has no SQL Server table.
    let gap = "own.sql:1  not_found: dbo.Orders";
    assert!(report.contains(gap), "{report}");
    assert_eq!(refs("pg::dbo.orders"), postgres);
    sandbox.ok(&["bind", "local", "db"], worker);
    sandbox.ok(&["scan"], worker);
    assert!(refs("db::dbo.Orders").contains("\town.sql:1"));
}
