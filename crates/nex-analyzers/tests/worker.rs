//! How a scan reacts to a worker that misbehaves. No .NET is needed: this program starts
//! itself as the worker. It has its own `main` because the usual test harness writes to
//! stdout, which belongs to the protocol.

use nex_analyzers::worker::Worker;
use nex_analyzers::{sql_server, Jobs, SqlServer};
use nex_core::analysis::{line_count, Registry, SourceAnalyzer, Unit};
use nex_core::scan::{scan, scan_full, ScanReport};
use nex_core::workspace::Workspace;
use nex_core::{contract, init, latest_graph};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

const MODE: &str = "NEX_TEST_WORKER_MODE";
const STARTED: &str = "NEX_TEST_WORKER_STARTED";
const RELEASE: &str = "NEX_TEST_WORKER_RELEASE";
const UPDATED: &str = "NEX_TEST_WORKER_UPDATED";
/// A file that exists as long as a worker runs. Each one adds a line with its jobs to
/// another file of that name, which ends with `log`.
const ALONE: &str = "NEX_TEST_WORKER_ALONE";

fn main() {
    if let Ok(mode) = env::var(MODE) {
        return behave(&mode);
    }
    let tests: [(&str, fn()); 14] = [
        ("healthy_worker_passes_the_contract", healthy),
        ("large_batches_do_not_block_the_pipes", large_batches),
        ("failures_keep_the_last_snapshot", failures),
        ("unchanged_files_start_no_worker", unchanged_files),
        ("projects_come_with_their_places", projects),
        ("silent_worker_is_stopped", silent_worker_is_stopped),
        ("program_that_cannot_start_fails_the_scan", cannot_start),
        ("worker_of_another_release_is_rejected", other_release),
        (
            "worker_that_changes_meanwhile_fails_the_scan",
            changing_worker,
        ),
        ("installed_worker_is_kept_while_it_is_in_use", kept_in_use),
        ("only_the_dotnet_of_a_worker_counts", own_runtime),
        ("abort_names_what_the_system_needs", abort_hint),
        ("workers_run_one_at_a_time_with_all_jobs", one_at_a_time),
        ("order_of_the_results_does_not_matter", any_order),
    ];
    for (name, test) in tests {
        test();
        println!("test {name} ... ok");
    }
}

fn worker(mode: &str, patience: Duration) -> Worker {
    let program = env::current_exe().unwrap();
    Worker::new(program, "tsql", &[".sql"], Some(&SqlServer), patience).env(MODE, mode)
}

const LONG: Duration = Duration::from_secs(60);

/// Understands `table <name>`, `reads <name>` and nothing else.
fn answer(request: &Value) -> Value {
    let (mut definitions, mut references, mut findings) = (vec![], vec![], vec![]);
    for (line, text) in (1..).zip(request["text"].as_str().unwrap().lines()) {
        match text.split_once(' ') {
            _ if text.is_empty() => {}
            Some(("table", name)) => definitions.push(json!({
                "from": null, "kind": "table", "database": null, "schema": null, "name": name,
                "line": line, "partial": false
            })),
            Some(("reads", name)) => references.push(json!({
                "uncertain": false, "from": null, "kind": "READS", "targets": ["table"], "database": null,
                "schemas": ["dbo"], "name": name, "line": line
            })),
            _ => findings.push(json!({
                "from": null, "code": "parse_error", "detail": "synthetic", "line": line
            })),
        }
    }
    json!({
        "type": "result", "id": request["id"], "language": "tsql",
        "database_kind": "sqlserver", "definitions": definitions,
        "references": references, "findings": findings, "fragments": []
    })
}

fn behave(mode: &str) {
    if let Some(path) = env::var_os(STARTED) {
        fs::write(path, process::id().to_string()).unwrap();
    }
    let mut out = io::stdout().lock();
    let mut say = |line: &str| {
        writeln!(out, "{line}").unwrap();
        out.flush().unwrap();
    };
    let offered = if mode == "other_analyzer" {
        "plsql"
    } else {
        "tsql"
    };
    let protocol = if mode == "other_version" { 3 } else { 2 };
    match mode {
        "no_hello" => say(r#"{"type":"end","count":0}"#),
        "banner" => say("Welcome to a program that is not a worker"),
        "exit_at_once" => process::exit(3),
        _ => say(&json!({
            "type": "hello", "protocol": protocol, "version": env::var(RELEASE).ok(),
            "analyzers": [{"language": offered, "database_kind": "sqlserver"}]
        })
        .to_string()),
    }
    if mode == "silent" {
        thread::sleep(LONG * 5);
    }
    let alone = env::var_os(ALONE).map(PathBuf::from);
    if let Some(alone) = &alone {
        // Fails when another worker still runs.
        fs::File::create_new(alone).unwrap();
    }
    let mut count = 0;
    let mut jobs = 0;
    let mut kept = Vec::new();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if request["type"] == "end" {
            assert_eq!(request["count"], count);
            break;
        }
        if request["type"] != "analyze" {
            assert_eq!(request["protocol"], 2);
            jobs = request["jobs"].as_u64().unwrap() as usize;
            if let Some(alone) = &alone {
                let log = alone.with_extension("log");
                let mut log = fs::File::options().create(true).append(true).open(log);
                writeln!(log.as_mut().unwrap(), "{jobs}").unwrap();
            }
            continue;
        }
        count += 1;
        let mut result = answer(&request);
        if mode == "projects" {
            let path = PathBuf::from(request["path"].as_str().unwrap());
            assert!(path.is_absolute() && request["source"] != "");
            let (file, text) = (&request["file"], &request["text"]);
            let size = fs::read(path).unwrap().len();
            result["references"] = json!([]);
            result["definitions"] = json!([{
                "from": null, "kind": "table", "database": null, "schema": null, "line": 1,
                "name": format!("{file} {text} {size}"), "partial": false
            }]);
        } else {
            // Nothing to misuse for the others.
            assert!(request["path"].is_null() && request["source"].is_null());
        }
        match mode {
            "crash" => process::abort(),
            "early_success" => process::exit(0),
            "half_line" => {
                print!("{}", &result.to_string()[..40]);
                io::stdout().flush().unwrap();
                process::exit(0);
            }
            "wrong_id" => result["id"] = json!(99),
            "wrong_database" => result["database_kind"] = json!("postgresql"),
            "wrong_line" => result["definitions"][0]["line"] = json!(1000),
            "missing_field" => {
                result.as_object_mut().unwrap().remove("findings");
            }
            "parser_type" => {
                result["definitions"][0]["kind"] = json!("CreateTableStatement");
            }
            "repeated" => say(&result.to_string()),
            "left_out" => continue,
            "chatty" => eprintln!("{}", "diagnostic ".repeat(50)),
            // As when several threads finish in another order.
            "mixed" => {
                kept.push(result);
                continue;
            }
            _ => {}
        }
        say(&result.to_string());
    }
    let turn = jobs.min(kept.len());
    kept.rotate_left(turn);
    kept.iter()
        .rev()
        .for_each(|result| say(&result.to_string()));
    if let Some(alone) = &alone {
        fs::remove_file(alone).unwrap();
    }
    // What an update or removal does to the files of a running worker.
    if let Some(library) = env::var_os(UPDATED) {
        match mode {
            "replaced" => fs::write(library, "new").unwrap(),
            "removed" => fs::remove_file(library).unwrap(),
            _ => {}
        }
    }
    if mode == "wrong_count" {
        count += 1;
    }
    if mode != "no_end" {
        say(&json!({"type": "end", "count": count}).to_string());
    }
    match mode {
        "after_end" => say(r#"{"type":"end","count":2}"#),
        "bad_exit" => process::exit(4),
        "never_exits" => {
            // Close the pipe but stay alive, as a hanging shutdown does.
            #[cfg(unix)]
            unsafe {
                extern "C" {
                    fn close(fd: i32) -> i32;
                }
                close(1);
            }
            thread::sleep(LONG * 5);
        }
        _ => {}
    }
}

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let sandbox = Self(env::temp_dir().join(format!("nex-{name}-{}", process::id())));
        fs::create_dir(&sandbox.0).unwrap();
        init(&sandbox.0, &[]).unwrap();
        fs::write(sandbox.0.join("a.sql"), "table Orders\nreads Orders\n").unwrap();
        fs::write(sandbox.0.join("b.sql"), "table Items\n").unwrap();
        sandbox
    }

    fn scan(&self, worker: Worker) -> nex_core::error::Result<ScanReport> {
        let mut registry = Registry::default();
        registry.register(Box::new(worker)).unwrap();
        scan(&Workspace::open(&self.0).unwrap(), &registry)
    }
}

fn healthy() {
    let samples = contract::Samples {
        valid: "table a\nreads a",
        broken: "??? nex_contract_secret",
    };
    contract::check(&worker("healthy", LONG), &samples);
}

/// Requests and answers are both far larger than any pipe buffer.
fn large_batches() {
    let units: Vec<_> = (0..400)
        .map(|i| Unit {
            file: format!("{i}.sql"),
            text: "reads some_table\r\n".repeat(400) + "table é\u{2028}\t\"'\\",
            ..Unit::default()
        })
        .collect();
    let results = worker("chatty", LONG).analyze(&units).unwrap();
    assert_eq!(results.len(), 400);
    for (unit, result) in units.iter().zip(&results) {
        assert_eq!(result.references.len(), 400);
        assert_eq!(result.definitions[0].name, "é\u{2028}\t\"'\\");
        assert_eq!(result.definitions[0].line, line_count(&unit.text));
    }
}

fn failures() {
    let sandbox = Sandbox::new("failures");
    let report = sandbox.scan(worker("healthy", LONG)).unwrap();
    assert_eq!((report.objects, report.edges), (3, 1));
    let before = latest_graph(&sandbox.0).unwrap();
    for (mode, reason) in [
        ("other_version", "uses protocol 3 but this nex needs 2"),
        ("other_analyzer", "does not offer"),
        ("no_hello", "did not start with hello"),
        ("banner", "invalid line"),
        ("exit_at_once", "stopped before it was finished"),
        ("crash", "stopped before it was finished"),
        ("early_success", "stopped before it was finished"),
        ("half_line", "could not be read"),
        ("wrong_id", "unexpected result 99"),
        ("repeated", "unexpected result 0"),
        ("left_out", "left out a result"),
        ("missing_field", "missing field"),
        ("no_end", "stopped before it was finished"),
        ("wrong_count", "lost count"),
        ("after_end", "continued after the end"),
        ("bad_exit", "failed at the end"),
        ("wrong_database", "result is for tsql/postgresql"),
        ("wrong_line", "line 1000 of 3"),
        ("parser_type", "not a valid kind"),
    ] {
        let error = sandbox.scan(worker(mode, LONG)).unwrap_err();
        assert!(error.message.contains(reason), "{mode}: {error}");
        let after = latest_graph(&sandbox.0).unwrap();
        assert_eq!(after, before, "{mode} changed the snapshot");
    }
    // The next healthy scan works as usual.
    fs::write(sandbox.0.join("b.sql"), "reads Orders\n").unwrap();
    let next = sandbox.scan(worker("healthy", LONG)).unwrap();
    assert_eq!((next.snapshot, next.edges), (report.snapshot + 1, 2));
}

fn unchanged_files() {
    let sandbox = Sandbox::new("unchanged");
    let started = sandbox.0.join("started");
    let program = sandbox
        .0
        .join(format!("program{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe().unwrap(), &program).unwrap();
    let scan = || {
        let _ = fs::remove_file(&started);
        let worker = Worker::new(program.clone(), "tsql", &[".sql"], Some(&SqlServer), LONG);
        let worker = worker.env(MODE, "healthy").env(STARTED, &started);
        let report = sandbox.scan(worker).unwrap();
        let usage = (report.analyzers[0].analyzed, report.analyzers[0].reused);
        assert_eq!((usage.0 > 0, report.objects), (started.exists(), 3));
        usage
    };
    assert_eq!(scan(), (2, 0));
    assert_eq!(scan(), (0, 2));
    fs::write(sandbox.0.join("b.sql"), "table Items\n\n").unwrap();
    assert_eq!(scan(), (1, 1));
    // Another version of the worker, of a library next to it, or of its settings.
    let parts = ["parser.dll", "worker.runtimeconfig.json"];
    for content in ["1", "2"] {
        for part in parts {
            fs::write(sandbox.0.join(part), content).unwrap();
            assert_eq!(scan(), (2, 0), "{part}");
            assert_eq!(scan(), (0, 2), "{part}");
        }
    }
    let mut changed = fs::read(&program).unwrap();
    changed.push(0);
    fs::write(&program, changed).unwrap();
    assert_eq!(scan(), (2, 0));
    // Not a part of it.
    fs::write(sandbox.0.join("notes.txt"), "text").unwrap();
    assert_eq!(scan(), (0, 2));
}

/// One process gets the files of all sources, and reads what is not text on its own.
fn projects() {
    let sandbox = Sandbox::new("projects");
    fs::remove_file(sandbox.0.join("b.sql")).unwrap();
    fs::write(sandbox.0.join("c.bin"), b"\xFF\0\xFE").unwrap();
    let program = env::current_exe().unwrap();
    let extensions = &[".sql", ".bin"];
    let worker = Worker::new(program, "tsql", extensions, Some(&SqlServer), LONG)
        .projects(&[".bin"])
        .env(MODE, "projects");
    let report = sandbox.scan(worker).unwrap();
    assert!(report.gaps.is_empty(), "{:?}", report.gaps);
    let graph = latest_graph(&sandbox.0).unwrap();
    let names = format!("{graph:?}");
    for name in [
        r#""a.sql" "table Orders\nreads Orders\n" 26"#,
        r#""c.bin" "" 3"#,
    ] {
        let name = format!("{:?}", name.to_lowercase());
        assert!(
            names.contains(name.trim_matches('"')),
            "{name} not in {names}"
        );
    }
    let folder = sandbox.0.file_name().unwrap().to_str().unwrap();
    assert!(!names.contains(folder), "{names}");
}

fn silent_worker_is_stopped() {
    let sandbox = Sandbox::new("silent");
    let started = sandbox.0.join("started");
    let modes: &[(&str, &str)] = if cfg!(unix) {
        &[
            ("silent", "did not answer"),
            ("never_exits", "did not exit"),
        ]
    } else {
        &[("silent", "did not answer")]
    };
    for (mode, reason) in modes {
        let begin = Instant::now();
        // Long enough to start the process on a busy machine, short for a test.
        let hanging = worker(mode, Duration::from_secs(5)).env(STARTED, &started);
        let error = sandbox.scan(hanging).unwrap_err();
        assert!(error.message.contains(reason), "{mode}: {error}");
        assert!(begin.elapsed() < LONG, "{mode}");
        assert!(latest_graph(&sandbox.0).is_err(), "{mode} was published");
        let id = fs::read_to_string(&started).unwrap();
        assert!(!is_running(&id), "{mode}: process {id} is still running");
    }
}

#[cfg(target_os = "linux")]
fn is_running(id: &str) -> bool {
    std::path::Path::new("/proc").join(id).exists()
}

#[cfg(windows)]
fn is_running(id: &str) -> bool {
    let filter = format!("PID eq {id}");
    let list = process::Command::new("tasklist")
        .args(["/FI", &filter, "/FO", "CSV", "/NH"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&list.stdout).contains(&format!("\"{id}\""))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn is_running(_: &str) -> bool {
    false
}

fn cannot_start() {
    let sandbox = Sandbox::new("start");
    let program = sandbox.0.join("a.sql");
    let error = sandbox.scan(sql_server(program)).unwrap_err();
    assert_eq!(error.code, "worker_failed");
    assert!(error.message.contains("could not start"), "{error}");
    assert!(latest_graph(&sandbox.0).is_err());
}

/// The protocol can stay the same while the meaning of the results changes.
fn other_release() {
    let sandbox = Sandbox::new("release");
    let mine = || worker("healthy", LONG).release("1.2.3");
    let report = sandbox.scan(mine().env(RELEASE, "1.2.3")).unwrap();
    let before = latest_graph(&sandbox.0).unwrap();
    fs::write(sandbox.0.join("b.sql"), "reads Orders\n").unwrap();
    for (worker, reason) in [
        (mine().env(RELEASE, "1.2.4"), "is version 1.2.4"),
        (mine(), "does not tell its version"),
    ] {
        let error = sandbox.scan(worker).unwrap_err();
        assert_eq!(error.code, "worker_failed");
        assert!(error.message.contains(reason), "{error}");
        assert!(error.message.contains("nex 1.2.3"), "{error}");
        assert_eq!(latest_graph(&sandbox.0).unwrap(), before);
    }
    let next = sandbox.scan(mine().env(RELEASE, "1.2.3")).unwrap();
    assert_eq!((next.snapshot, next.edges), (report.snapshot + 1, 2));
}

/// The worker notices nothing and reports success.
fn changing_worker() {
    let sandbox = Sandbox::new("changing");
    let folder = sandbox.0.join("worker");
    fs::create_dir(&folder).unwrap();
    let program = folder.join(format!("program{}", env::consts::EXE_SUFFIX));
    fs::copy(env::current_exe().unwrap(), &program).unwrap();
    let library = folder.join("parser.dll");
    fs::write(&library, "old").unwrap();
    let scan = |mode: &str| {
        let worker = Worker::new(program.clone(), "tsql", &[".sql"], Some(&SqlServer), LONG);
        sandbox.scan(worker.env(MODE, mode).env(UPDATED, &library))
    };
    let first = scan("healthy").unwrap();
    let before = latest_graph(&sandbox.0).unwrap();
    for mode in ["replaced", "removed"] {
        fs::write(&library, "old").unwrap();
        for _ in 0..2 {
            let error = scan(mode).unwrap_err();
            assert_eq!(error.code, "analyzer_changed", "{mode}: {error}");
            assert_eq!(latest_graph(&sandbox.0).unwrap(), before, "{mode}");
            fs::write(&library, "old").unwrap();
        }
    }
    // Neither did they leave anything for the next scan.
    let next = scan("healthy").unwrap();
    assert_eq!(next.snapshot, first.snapshot + 1);
    assert_eq!(
        (next.analyzers[0].analyzed, next.analyzers[0].reused),
        (0, 2)
    );
}

fn kept_in_use() {
    let sandbox = Sandbox::new("in-use");
    let program = sandbox.0.join("program");
    let version = sandbox.0.join("VERSION");
    fs::write(&version, "1").unwrap();
    let can_remove = || fs::File::open(&version).unwrap().try_lock().is_ok();
    assert!(can_remove());
    let new = || sql_server(program.clone());
    let workers = [new(), new()];
    assert!(!can_remove());
    drop(workers);
    assert!(can_remove());
}

/// Installing another .NET must not cause a new analysis where the worker never uses it.
fn own_runtime() {
    let sandbox = Sandbox::new("runtime");
    let dotnet = sandbox.0.join("dotnet");
    fs::create_dir_all(dotnet.join("shared/Microsoft.NETCore.App/99.0.0")).unwrap();
    let program = sandbox.0.join("program");
    fs::write(&program, "").unwrap();
    let saved = env::var_os("DOTNET_ROOT");
    let identities = || {
        env::remove_var("DOTNET_ROOT");
        let before = sql_server(program.clone()).identity().unwrap();
        env::set_var("DOTNET_ROOT", &dotnet);
        (before, sql_server(program.clone()).identity().unwrap())
    };
    let (before, after) = identities();
    assert_ne!(before, after);
    for runtime in ["coreclr.dll", "libcoreclr.so"] {
        fs::write(sandbox.0.join(runtime), "").unwrap();
        let (before, after) = identities();
        assert_eq!(before, after, "{runtime}");
        fs::remove_file(sandbox.0.join(runtime)).unwrap();
    }
    match saved {
        Some(value) => env::set_var("DOTNET_ROOT", value),
        None => env::remove_var("DOTNET_ROOT"),
    }
}

/// .NET aborts when it does not find OpenSSL.
fn abort_hint() {
    let sandbox = Sandbox::new("abort");
    let message = |mode| sandbox.scan(worker(mode, LONG)).unwrap_err().message;
    assert_eq!(
        message("crash").contains("libssl"),
        cfg!(target_os = "linux")
    );
    assert!(!message("exit_at_once").contains("libssl"));
}

/// `--jobs` limits the whole scan only because no second worker runs at the same time.
fn one_at_a_time() {
    let sandbox = Sandbox::new("jobs");
    // Together more than the core hands over at once.
    let text = "table Large\n".to_owned() + &"\n".repeat(9 * 1024 * 1024);
    for file in ["c.sql", "d.sql", "e.sql"] {
        fs::write(sandbox.0.join(file), &text).unwrap();
    }
    let alone = sandbox.0.join("alone");
    let new = |mode| worker(mode, LONG).env(ALONE, &alone).jobs(jobs(3));
    sandbox.scan(new("healthy")).unwrap();
    let log = fs::read_to_string(alone.with_extension("log")).unwrap();
    assert_eq!(log, "3\n3\n");

    // After a failure no other worker starts.
    let before = latest_graph(&sandbox.0).unwrap();
    fs::write(sandbox.0.join("b.sql"), "table New\n").unwrap();
    fs::write(sandbox.0.join("a.other"), "").unwrap();
    let started = sandbox.0.join("started");
    let other = Worker::new(
        env::current_exe().unwrap(),
        "other",
        &[".other"],
        None,
        LONG,
    );
    let mut registry = Registry::default();
    registry.register(Box::new(new("crash"))).unwrap();
    let other = other.env(MODE, "healthy").env(STARTED, &started);
    registry.register(Box::new(other)).unwrap();
    let error = scan(&Workspace::open(&sandbox.0).unwrap(), &registry).unwrap_err();
    assert_eq!(error.code, "worker_failed");
    assert!(!started.exists());
    assert_eq!(latest_graph(&sandbox.0).unwrap(), before);
}

fn jobs(count: usize) -> Jobs {
    count.to_string().parse().unwrap()
}

fn any_order() {
    let sandbox = Sandbox::new("order");
    for i in 0..9 {
        let text = format!("table T{i}\nreads Orders\nreads Missing{i}\n");
        fs::write(sandbox.0.join(format!("{i}.sql")), text).unwrap();
    }
    let scan = |mode, count| {
        let mut registry = Registry::default();
        let worker = worker(mode, LONG).jobs(jobs(count));
        registry.register(Box::new(worker)).unwrap();
        let mut report = scan_full(&Workspace::open(&sandbox.0).unwrap(), &registry).unwrap();
        report.snapshot = 0;
        let report = serde_json::to_value(report).unwrap();
        (report, latest_graph(&sandbox.0).unwrap())
    };
    let expected = scan("healthy", 1);
    assert_eq!(expected.0["gaps"].as_array().unwrap().len(), 9);
    for count in [1, 2, 4] {
        assert_eq!(scan("mixed", count), expected, "{count} jobs");
    }
}
