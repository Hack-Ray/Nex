use nex_core::{init, publish, Edge, Gap, Graph, Object};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{self, Command, Stdio},
};

struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Project {
    fn new(label: &str) -> Self {
        let root = env::temp_dir().join(format!("nex-mcp-{label}-{}", process::id()));
        fs::create_dir(&root).unwrap();
        init(&root, &[]).unwrap();
        Self(root)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nex"));
        cmd.env_remove("NEX_SQL_WORKER")
            .env_remove("NEX_CSHARP_WORKER");
        cmd
    }

    fn cli(&self, args: &[&str]) -> String {
        let result = self
            .command()
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        String::from_utf8(result.stdout).unwrap()
    }

    fn exchange(&self, requests: &[Value]) -> Vec<Value> {
        let mut child = self
            .command()
            .args(["mcp", "--stdio", "--workspace"])
            .arg(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for request in requests {
            writeln!(input, "{request}").unwrap();
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let lines = String::from_utf8(output.stdout).unwrap();
        lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn calls(&self, calls: &[(&str, Value)]) -> Vec<Value> {
        let mut requests = vec![
            json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}),
        ];
        for (i, (name, args)) in calls.iter().enumerate() {
            let request = json!({"jsonrpc":"2.0","id":i+1,"method":"tools/call","params":{"name":name,"arguments":args}});
            requests.push(request);
        }
        let mut replies = self.exchange(&requests);
        assert_eq!(replies.len(), calls.len() + 2);
        assert_eq!(replies[0]["id"], "init");
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "nex_status",
                "nex_find",
                "nex_deps",
                "nex_refs",
                "nex_path",
                "nex_explain",
                "nex_impact",
                "nex_gaps"
            ]
        );
        for tool in tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
        }
        for (i, r) in replies[1..].iter().enumerate() {
            assert_eq!(r["id"], i);
        }
        replies.split_off(2)
    }
}

#[test]
fn given_a_new_session_when_initialization_is_invalid_then_queries_stay_disabled() {
    let p = Project::new("handshake");
    let replies = p.exchange(&[
        json!({"jsonrpc":"2.0","id":null,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
    ]);
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["error"]["code"], -32600);
    assert_eq!(replies[1]["error"]["code"], -32002);
    assert_eq!(replies[2]["result"], json!({}));
}

#[test]
fn published_evidence_matches_cli_and_invalid_calls_are_isolated() {
    let p = Project::new("query");
    let a = Object::code("local", "cs", "method", "Start");
    let b = Object::code("local", "cs", "method", "End");
    let graph = Graph {
        edges: vec![Edge {
            from: a.id(),
            to: b.id(),
            kind: "CALLS".into(),
            file: "Sample.cs".into(),
            line: 7,
        }],
        gaps: vec![Gap {
            from: a.id(),
            reference: "unresolved_call: unknown".into(),
            file: "Sample.cs".into(),
            line: 8,
            candidates: vec![],
        }],
        objects: vec![a, b],
    };
    let id = publish(&p.0, &graph, || false).unwrap().unwrap();
    let replies = p.calls(&[
        ("nex_find", json!({"query":"start"})),
        ("nex_deps", json!({"object":"Start"})),
        ("nex_refs", json!({"object":"End"})),
        ("nex_path", json!({"from":"Start","to":"End"})),
        ("nex_explain", json!({"from":"Start","to":"End"})),
        ("nex_status", json!({"workspace":"../elsewhere"})),
        ("nex_find", json!({"query":"Start","sql":"SELECT 1"})),
        ("nex_refs", json!({"object":"End","depth":-1})),
        ("nex_scan", json!({})),
        ("nex_deps", json!({"object":"missing"})),
        ("nex_gaps", json!({})),
    ]);
    let data = |i: usize| &replies[i]["result"]["structuredContent"]["data"];
    assert_eq!(data(0)[0]["name"], "Start");
    for (i, args) in [
        vec!["deps", "Start"],
        vec!["refs", "End"],
        vec!["path", "Start", "End"],
        vec!["explain", "Start", "End"],
    ]
    .iter()
    .enumerate()
    {
        let edge = &data(i + 1)[0];
        assert_eq!(
            p.cli(args),
            format!(
                "{}\t{}\t{}\t{}\t{}:{}\n",
                edge["depth"],
                edge["from"].as_str().unwrap(),
                edge["kind"].as_str().unwrap(),
                edge["to"].as_str().unwrap(),
                edge["file"].as_str().unwrap(),
                edge["line"]
            )
        );
    }
    for r in &replies[5..9] {
        assert_eq!(r["error"]["code"], -32602);
    }
    assert_eq!(replies[9]["result"]["isError"], true);
    assert_eq!(data(10)[0]["line"], 8);
    assert_eq!(
        replies[10]["result"]["structuredContent"]["snapshot"]["id"],
        id
    );
}

/// The call names no database, and only one of the two has the procedure.
#[test]
fn users_that_nothing_confirms_are_listed_apart() {
    let p = Project::new("possible");
    let object = |kind: &str, name: &str| Object::code("local", "cs", kind, name);
    let (submit, save, log) = (
        object("method", "Submit"),
        object("table", "Save"),
        object("table", "Log"),
    );
    let night = object("method", "Night");
    let edge = |from: &Object, to: &Object, line| Edge {
        from: from.id(),
        to: to.id(),
        kind: "CALLS".into(),
        file: "Sample.cs".into(),
        line,
    };
    let gap = |line, candidates| Gap {
        from: submit.id(),
        reference: "ambiguous: Save may be ...".into(),
        file: "Sample.cs".into(),
        line,
        candidates,
    };
    let graph = Graph {
        edges: vec![edge(&night, &submit, 3), edge(&night, &save, 4)],
        gaps: vec![
            gap(7, vec![save.id()]),
            gap(8, vec![log.id(), save.id()]),
            gap(9, vec![]),
        ],
        objects: vec![submit.clone(), save.clone(), log.clone(), night.clone()],
    };
    publish(&p.0, &graph, || false).unwrap().unwrap();
    let replies = p.calls(&[
        ("nex_refs", json!({"object":"Save","depth":9})),
        ("nex_refs", json!({"object":"Submit"})),
        ("nex_refs", json!({"object":"Save","depth":0})),
        ("nex_deps", json!({"object":"Submit"})),
        ("nex_path", json!({"from":"Submit","to":"Save"})),
    ]);
    let result = |i: usize| &replies[i]["result"]["structuredContent"];
    // The confirmed part is as before and does not go on to what uses Submit.
    assert_eq!(result(0)["data"].as_array().unwrap().len(), 1);
    assert_eq!(result(0)["data"][0]["line"], 4);
    let possible = |line, candidates| {
        json!({"from":submit.id(),"reference":"ambiguous: Save may be ...","file":"Sample.cs",
            "line":line,"candidates":candidates})
    };
    assert_eq!(
        result(0)["possible_users"],
        json!([possible(7, 1), possible(8, 2)])
    );
    for reply in &replies[1..4] {
        let result = &reply["result"]["structuredContent"];
        assert!(result.get("possible_users").is_none(), "{reply}");
    }
    assert_eq!(result(3)["data"], json!([]));
    assert_eq!(replies[4]["result"]["isError"], true);

    let (from, to) = (submit.id(), save.id());
    assert_eq!(
        p.cli(&["refs", "Save"]),
        format!(
            "1\t{}\tCALLS\t{to}\tSample.cs:4\n?\t{from}\tPOSSIBLE\t{to}\tSample.cs:7\t1\n?\t{from}\tPOSSIBLE\t{to}\tSample.cs:8\t2\n",
            night.id()
        )
    );
}

#[test]
fn live_edits_only_mark_the_published_comparison_stale() {
    let p = Project::new("status");
    assert_eq!(
        p.calls(&[("nex_gaps", json!({}))])[0]["result"]["isError"],
        true
    );
    assert!(!p.0.join(".nex/index.db").exists());
    fs::write(p.0.join("Extra.sql"), "CREATE TABLE U (id int)").unwrap();
    p.cli(&["scan"]);
    let status = || serde_json::from_str::<Value>(&p.cli(&["status", "--json"])).unwrap();
    let base = status()["snapshot"]["id"].clone();
    fs::remove_file(p.0.join("Extra.sql")).unwrap();
    fs::write(p.0.join("Example.sql"), "CREATE TABLE T (id int)").unwrap();
    p.cli(&["scan"]);
    let cli_impact: Value =
        serde_json::from_str(&p.cli(&["impact", "--base", &base.to_string(), "--json"])).unwrap();
    let queries = [
        ("nex_status", json!({})),
        ("nex_impact", json!({"base":base})),
    ];
    let before = p.calls(&queries);
    let comparison = &before[1]["result"]["structuredContent"];
    assert_eq!(comparison["data"]["base"]["id"], base);
    assert_eq!(comparison["stale"], false);
    assert_eq!(comparison["data"], cli_impact);
    fs::write(p.0.join("Extra.sql"), "CREATE TABLE U (id int)").unwrap();
    let after = p.calls(&queries);
    assert_eq!(after[0]["result"]["structuredContent"]["data"], status());
    let stale = &after[1]["result"]["structuredContent"];
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["snapshot"], comparison["snapshot"]);
    assert_eq!(stale["data"], comparison["data"]);
}

#[cfg(unix)]
#[test]
fn given_a_read_only_wal_directory_when_sidecars_are_missing_then_explain_recovery() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new("wal");
    let id = publish(&p.0, &Graph::default(), || false).unwrap().unwrap();
    let dir = p.0.join(".nex");
    assert!(!dir.join("index.db-wal").exists());
    assert!(!dir.join("index.db-shm").exists());
    let original = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    // A privileged test process may still be able to create sidecars.
    let writable = fs::File::create(dir.join("probe")).is_ok();
    let replies = p.calls(&[("nex_status", json!({}))]);
    fs::set_permissions(&dir, original).unwrap();
    let result = &replies[0]["result"];
    if writable {
        assert_eq!(result["structuredContent"]["snapshot"]["id"], id);
    } else {
        assert_eq!(result["isError"], true);
        let text = result["content"][0]["text"].as_str().unwrap();
        for hint in ["readonly_index", "index.db-wal", "index.db-shm", "backup"] {
            assert!(text.contains(hint), "{text}");
        }
    }
    let retry = p.calls(&[("nex_status", json!({}))]);
    assert_eq!(
        retry[0]["result"]["structuredContent"]["snapshot"]["id"],
        id
    );
}

#[test]
fn given_live_settings_changes_then_default_impact_still_compares_published_sources() {
    let p = Project::new("settings");
    fs::write(p.0.join("sample.py"), "def sample():\n    return 1\n").unwrap();
    p.cli(&["scan"]);
    fs::write(p.0.join("sample.py"), "def sample():\n    return 2\n").unwrap();
    p.cli(&["scan"]);
    let queries = [("nex_status", json!({})), ("nex_impact", json!({}))];
    let first = p.calls(&queries);
    let comparison = &first[1]["result"]["structuredContent"];
    assert_eq!(comparison["stale"], false);
    assert_eq!(comparison["data"]["base"]["id"], 1);
    assert_eq!(comparison["snapshot"]["id"], 2);
    assert_eq!(comparison["data"]["changes"][0]["change"], "modified");

    p.cli(&["database", "local", "postgresql"]);
    fs::create_dir(p.0.join("unpublished")).unwrap();
    p.cli(&["add", "unpublished", "--as", "added"]);
    let after = p.calls(&queries);
    let status = &after[0]["result"]["structuredContent"];
    assert_eq!(status["data"]["reasons"], json!(["settings_changed"]));
    let stale = &after[1]["result"]["structuredContent"];
    assert_eq!(stale["stale"], true, "{}", after[1]);
    assert_eq!(stale["snapshot"], comparison["snapshot"]);
    assert_eq!(stale["data"], comparison["data"]);
}

#[test]
fn given_a_new_nested_source_then_published_impact_does_not_claim_a_deletion() {
    let p = Project::new("nested");
    fs::create_dir(p.0.join("src")).unwrap();
    let sample = p.0.join("src/sample.py");
    fs::write(&sample, "def sample():\n    return 1\n").unwrap();
    p.cli(&["scan"]);
    p.cli(&["add", "src", "--as", "nested"]);
    p.cli(&["scan"]);
    let cli: Value = serde_json::from_str(&p.cli(&["impact", "--base", "1", "--json"])).unwrap();
    let query = [("nex_impact", json!({}))];
    let first = p.calls(&query);
    let impact = &first[0]["result"]["structuredContent"]["data"];
    for report in [&cli, impact] {
        assert_eq!(report["changes"][0]["change"], "unconfirmed", "{report}");
        assert_eq!(report["changes"][0]["reason"], "moved_source");
        assert_eq!(report["sources"][0]["files"], json!([]));
    }
    p.cli(&["remove", "nested"]);
    fs::remove_file(sample).unwrap();
    let after = p.calls(&query);
    let stale = &after[0]["result"]["structuredContent"];
    assert_eq!(stale["stale"], true);
    assert_eq!(&stale["data"], impact);
}

#[test]
fn a_scanned_file_without_gaps_is_known() {
    let p = Project::new("clean");
    fs::create_dir_all(p.0.join("src")).unwrap();
    fs::write(p.0.join("src/clean.py"), "def save():\n    pass\n").unwrap();
    fs::write(p.0.join("empty.py"), "").unwrap();
    fs::write(p.0.join("notes.txt"), "text").unwrap();
    p.cli(&["scan"]);
    // What nobody scanned since then is not known either.
    fs::write(p.0.join("late.py"), "").unwrap();
    let files = ["src/clean.py", "clean.py", "local::empty.py"];
    let unknown = ["notes.txt", "late.py", "ean.py", "other::clean.py"];
    let calls = files.iter().chain(&unknown);
    let calls: Vec<_> = calls
        .map(|file| ("nex_gaps", json!({ "file": file })))
        .collect();
    let replies = p.calls(&calls);
    for (i, reply) in replies.iter().enumerate() {
        let result = &reply["result"];
        if i < files.len() {
            assert_eq!(result["structuredContent"]["data"], json!([]), "{reply}");
        } else {
            assert_eq!(result["isError"], true, "{reply}");
        }
    }
}

#[test]
fn gaps_are_filtered_by_file_code_and_object() {
    let p = Project::new("gaps");
    let submit = Object::code("local", "cs", "method", "Submit");
    let save = Object::code("local", "cs", "method", "Save");
    let gap = |reference: &str, file: &str, line, candidates: Vec<String>| Gap {
        from: submit.id(),
        reference: reference.into(),
        file: file.into(),
        line,
        candidates,
    };
    let graph = Graph {
        gaps: vec![
            gap("ambiguous: Save", "Web/Order.cs", 1, vec![save.id()]),
            gap("dynamic_sql: Save", "Web/Order.cs", 2, vec![]),
            gap("ambiguous: Save", "Web/Report.cs", 3, vec![save.id()]),
            gap("ambiguous: Load", "Old/Report.cs", 4, vec![submit.id()]),
        ],
        edges: vec![],
        objects: vec![submit.clone(), save.clone()],
    };
    publish(&p.0, &graph, || false).unwrap().unwrap();
    let cases = [
        (json!({}), vec![1, 2, 3, 4]),
        (json!({"file":"Web/Order.cs"}), vec![1, 2]),
        (json!({"file":"Report.cs"}), vec![3, 4]),
        (json!({"file":"Web\\Report.cs"}), vec![3]),
        (json!({"file":"local::Order.cs"}), vec![1, 2]),
        (json!({"code":"dynamic_sql"}), vec![2]),
        (json!({"object":"Save"}), vec![1, 3]),
        (json!({"object":save.id()}), vec![1, 3]),
        (
            json!({"object":"Save","file":"Web/Report.cs","code":"ambiguous"}),
            vec![3],
        ),
        // Everything exists, but no gap has all of it.
        (json!({"object":"Save","code":"dynamic_sql"}), vec![]),
        (json!({"file":"./Web/Report.cs"}), vec![3]),
    ];
    let calls: Vec<_> = cases
        .iter()
        .map(|(args, _)| ("nex_gaps", args.clone()))
        .collect();
    let replies = p.calls(&calls);
    for ((args, expected), reply) in cases.iter().zip(&replies) {
        let rows = reply["result"]["structuredContent"]["data"]
            .as_array()
            .unwrap();
        let mut lines: Vec<_> = rows
            .iter()
            .map(|row| row["line"].as_u64().unwrap())
            .collect();
        lines.sort_unstable();
        assert_eq!(lines, *expected, "{args}");
        assert!(rows.iter().all(|row| row.as_object().unwrap().len() == 4));
    }

    let unknown = [
        (json!({"file":"rder.cs"}), "unknown file"),
        (json!({"file":"other::Order.cs"}), "unknown file"),
        (json!({"code":"dynamic"}), "codes: ambiguous, dynamic_sql"),
        (json!({"object":"Missing"}), "unknown object"),
        (
            json!({"object":"Missing","file":"Web/Order.cs"}),
            "unknown object",
        ),
    ];
    let calls: Vec<_> = unknown
        .iter()
        .map(|(args, _)| ("nex_gaps", args.clone()))
        .collect();
    for ((args, message), reply) in unknown.iter().zip(p.calls(&calls)) {
        assert_eq!(reply["result"]["isError"], true, "{args}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(message), "{args}: {text}");
    }
    let wrong = [json!({"file":""}), json!({"code":7}), json!({"line":7})];
    let calls: Vec<_> = wrong
        .iter()
        .map(|args| ("nex_gaps", args.clone()))
        .collect();
    for reply in p.calls(&calls) {
        assert_eq!(reply["error"]["code"], -32602);
    }
}

/// One process, while its user edits files and scans elsewhere.
#[test]
fn queries_of_one_process_see_every_change_and_new_snapshot() {
    let p = Project::new("live");
    // More than one thread reads them.
    let file = |i: usize| p.0.join(format!("T{i:02}.sql"));
    let table = |i: usize, column: &str| format!("CREATE TABLE T{i:02} ({column} int)");
    for i in 0..100 {
        fs::write(file(i), table(i, "a")).unwrap();
    }
    p.cli(&["database", "local", "postgresql"]);
    p.cli(&["scan"]);
    let mut child = p
        .command()
        .args(["mcp", "--stdio", "--workspace"])
        .arg(&p.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    output.read_line(&mut String::new()).unwrap();
    let mut ask = |name: &str, args: Value| -> Value {
        let params = json!({"name":name,"arguments":args});
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
        writeln!(input, "{request}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        reply["result"]["structuredContent"].clone()
    };
    let mut find = |name: &str| {
        let answer = ask("nex_find", json!({"query":name}));
        let count = answer["data"].as_array().unwrap().len();
        let id = answer["snapshot"]["id"].as_i64().unwrap();
        // All tools agree.
        assert_eq!(ask("nex_status", json!({}))["stale"], answer["stale"]);
        assert_eq!(ask("nex_gaps", json!({}))["stale"], answer["stale"]);
        assert_eq!(ask("nex_impact", json!({}))["stale"], answer["stale"]);
        (id, answer["stale"].as_bool().unwrap(), count)
    };
    assert_eq!(find("t42"), (1, false, 1));

    // The same size and time, in the first, a middle and the last file.
    for i in [0, 42, 99] {
        let time = fs::metadata(file(i)).unwrap().modified().unwrap();
        let write = |column| {
            fs::write(file(i), table(i, column)).unwrap();
            let open = fs::File::options().write(true).open(file(i)).unwrap();
            open.set_modified(time).unwrap();
        };
        write("b");
        assert_eq!(find("t42"), (1, true, 1), "{i}");
        write("a");
        assert_eq!(find("t42"), (1, false, 1), "{i}");
    }

    let config = p.0.join(".nex/config.toml");
    let usual = fs::read_to_string(&config).unwrap();
    p.cli(&["database", "local", "sqlserver"]);
    assert_eq!(find("t42"), (1, true, 1));
    fs::write(&config, usual).unwrap();
    assert_eq!(find("t42"), (1, false, 1));

    fs::write(p.0.join("New.sql"), "CREATE TABLE t42_new (a int)").unwrap();
    assert_eq!(find("t42"), (1, true, 1));
    p.cli(&["scan"]);
    assert_eq!(find("t42"), (2, false, 2));
    fs::remove_file(file(42)).unwrap();
    p.cli(&["scan"]);
    assert_eq!(find("t42"), (3, false, 1));

    drop(input);
    assert!(child.wait().unwrap().success());
}
