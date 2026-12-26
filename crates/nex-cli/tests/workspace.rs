use nex_analyzers::SqlServer;
use nex_core::resolve::{resolve_with_rules, Candidate, Resolution};
use nex_core::workspace::Workspace;
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("nex-cli-{}-{id}", std::process::id()));
        for dir in ["Client/src", "Server", "Database", "Archive"] {
            fs::create_dir_all(path.join(dir)).unwrap();
        }
        let sandbox = Self(path);
        sandbox.ok(&["init"]);
        sandbox
    }

    fn client(&self) -> PathBuf {
        self.0.join("Client")
    }

    fn run(&self, args: &[&str]) -> Output {
        run(&self.client(), args)
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }

    /// Run a command that must fail and return its JSON error code.
    fn error(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(!out.stderr.is_empty());
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!json["message"].as_str().unwrap().is_empty());
        json["error"].as_str().unwrap().to_owned()
    }

    fn text(&self) -> String {
        fs::read_to_string(self.client().join(".nex/config.toml")).unwrap()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nex"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn given_readme_flow_then_binding_persists_and_decides_resolution() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["add", "../Server", "--as", "server", "--allow-external"]);
    let db = sandbox.json(&[
        "add",
        "../Database",
        "--as",
        "db",
        "--allow-external",
        "--json",
    ]);
    let archive = sandbox.json(&[
        "--json",
        "add",
        "--allow-external",
        "--as",
        "archive",
        "../Archive",
    ]);
    assert_eq!(db["status"], "added");

    let candidates = [&db, &archive].map(|added| Candidate {
        source: added["source"]["id"].as_str().unwrap().to_owned(),
        schema: "dbo".into(),
        name: "SaveOrder".into(),
    });
    let lookup = || {
        let config = Workspace::open(&sandbox.client())
            .unwrap()
            .config()
            .unwrap();
        resolve_with_rules(&config, "server", "dbo.SaveOrder", &candidates, |_| {
            &SqlServer
        })
        .unwrap()
    };
    assert!(matches!(lookup(), Resolution::Ambiguous(all) if all.len() == 2));
    let out = sandbox.ok(&["bind", "server", "db"]);
    assert_eq!(out.trim(), "Bound server -> db");
    assert!(
        matches!(lookup(), Resolution::Resolved(found) if found.qualified == "db::dbo.SaveOrder")
    );

    let list = sandbox.json(&["sources", "--json"]);
    assert_eq!(list["sources"][0]["alias"], "local");
    assert_eq!(list["sources"][1]["database"], "db");
    assert!(sandbox.ok(&["doctor"]).contains("No problems found"));

    fs::rename(sandbox.0.join("Database"), sandbox.0.join("Moved")).unwrap();
    let moved = sandbox.json(&["relocate", "db", "../Moved", "--allow-external", "--json"]);
    assert_eq!(moved["source"]["id"], db["source"]["id"]);
    assert!(matches!(lookup(), Resolution::Resolved(_)));

    let removed = sandbox.ok(&["remove", "db"]);
    assert!(removed.contains("Removed binding server -> db"));
    assert!(sandbox.0.join("Moved").is_dir());
    assert!(matches!(lookup_ids(&sandbox), ids if ids == ["local", "server", "archive"]));
}

fn lookup_ids(sandbox: &Sandbox) -> Vec<String> {
    sandbox.json(&["sources", "--json"])["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["alias"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn given_external_path_and_open_stdin_then_fail_without_waiting() {
    let sandbox = Sandbox::new();
    let before = sandbox.text();
    for args in [
        &["add", "../Server", "--as", "server"][..],
        &["add", "../Server", "--as", "server", "--json"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(sandbox.client())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Keep the write end open: a program that reads would never finish.
        let stdin = child.stdin.take();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(30) {
                child.kill().unwrap();
                panic!("nex waited for input");
            }
            thread::sleep(Duration::from_millis(10));
        };
        drop(stdin);
        assert!(!status.success());
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(stderr.contains("--allow-external"), "{stderr}");
        assert!(!stderr.contains(r"\\?\"));
    }
    assert_eq!(
        sandbox.error(&["add", "../Server", "--as", "server", "--json"]),
        "approval_required"
    );
    assert_eq!(sandbox.text(), before);
}

#[test]
fn given_json_flag_then_every_failure_is_valid_json() {
    let sandbox = Sandbox::new();
    for (args, code) in [
        (
            &["add", "../No\"where\\", "--as", "x", "--json"][..],
            "invalid_path",
        ),
        (&["add", "src", "--as", "a\"b", "--json"], "invalid_alias"),
        (&["remove", "no\"pe", "--json"], "unknown_source"),
        (&["relocate", "nope", "src", "--json"], "unknown_source"),
        (&["bind", "local", "local", "--json"], "self_binding"),
        (&["add", "src", "--json"], "usage"),
        (&["add", "src", "--as", "--json"], "usage"),
        (&["add", "src", "--as", "a", "--as", "b", "--json"], "usage"),
        (&["bind", "local", "--json"], "usage"),
        (&["sources", "extra", "--json"], "usage"),
        (&["sources", "--allow-external", "--json"], "usage"),
        (&["doctor", "--fix", "--json"], "usage"),
        (&["unknown", "--json"], "usage"),
    ] {
        assert_eq!(sandbox.error(args), code, "{args:?}");
    }
    assert_eq!(sandbox.text(), "version = 1\n");
    assert!(!run(&sandbox.client(), &["bind", "local"]).status.success());
}

#[test]
fn given_missing_source_then_doctor_fails_with_repair_command() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["add", "src", "--as", "src"]);
    fs::remove_dir(sandbox.client().join("src")).unwrap();
    let before = sandbox.text();

    let out = sandbox.run(&["doctor"]);
    assert!(!out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("nex relocate src <new-path>"), "{stdout}");

    let out = sandbox.run(&["doctor", "--json"]);
    assert!(!out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["ok"], false);
    assert_eq!(json["issues"][0]["code"], "missing_path");
    assert_eq!(sandbox.text(), before);
    assert!(sandbox.ok(&["sources"]).contains("missing"));
}

#[test]
fn given_child_folder_or_unusual_path_then_resolve_from_current_folder() {
    let sandbox = Sandbox::new();
    let child = sandbox.client().join("src");
    fs::create_dir(child.join("--資料 庫")).unwrap();
    let out = run(
        &child,
        &["add", "--as", "資料", "--json", "--", "--資料 庫"],
    );
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(json["source"]["path"]
        .as_str()
        .unwrap()
        .ends_with("--資料 庫"));
    assert_eq!(json["source"]["external"], false);
    assert!(!child.join(".nex").exists());
}

#[test]
fn given_parallel_processes_then_no_change_is_lost() {
    let sandbox = Sandbox::new();
    thread::scope(|scope| {
        for id in 0..8 {
            let sandbox = &sandbox;
            scope.spawn(move || {
                let name = format!("part{id}");
                fs::create_dir(sandbox.client().join(&name)).unwrap();
                sandbox.ok(&["add", &name, "--as", &name]);
                sandbox.ok(&["bind", &name, "local"]);
            });
        }
    });
    let list = sandbox.json(&["sources", "--json"]);
    let list = list["sources"].as_array().unwrap();
    assert_eq!(list.len(), 9);
    assert!(list[1..].iter().all(|s| s["database"] == "local"));
}

#[test]
fn given_no_workspace_or_newer_settings_then_explain() {
    let sandbox = Sandbox::new();
    let server = sandbox.0.join("Server");
    let out = run(&server, &["sources", "--json"]);
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["error"], "not_initialized");
    assert!(!server.join(".nex").exists());

    fs::write(sandbox.client().join(".nex/config.toml"), "version = 9\n").unwrap();
    assert_eq!(sandbox.error(&["sources", "--json"]), "unsupported_version");
    assert_eq!(sandbox.text(), "version = 9\n");
}
