use serde_json::Value;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const WORKER: &str = "NEX_SQL_WORKER";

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
        command.env_remove(WORKER).envs(worker.map(|w| (WORKER, w)));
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
    let missing = sandbox.0.join("nowhere");
    let report = sandbox.ok(&["scan", "--json"], missing.to_str());
    // Neither the report nor the snapshot may contain local paths.
    assert!(!report.contains("nowhere"), "{report}");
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
fn given_program_that_is_no_worker_then_scan_fails_without_a_snapshot() {
    let sandbox = Sandbox::new();
    // nex itself starts, but does not speak the protocol.
    let out = sandbox.run(&["scan", "--json"], Some(env!("CARGO_BIN_EXE_nex")));
    assert!(!out.status.success());
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(error["error"], "worker_failed");
    assert!(!sandbox.0.join("Client/.nex/index.db").exists());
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
