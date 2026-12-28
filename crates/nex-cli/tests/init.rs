use nex_core::{init, Analyzer, Graph};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, io};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("nex-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nex"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

/// The text names the workspace and the next command, and says nothing about analyzers.
fn assert_next_step(out: Output, action: &str) {
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{stdout}");
    assert!(lines[0].starts_with(action), "{stdout}");
    assert_eq!(lines[1], "Next: nex scan");
}

#[test]
fn given_worktree_when_initialized_from_child_then_preserve_xscanner() {
    let project = Project::new();
    let root = &project.0;
    fs::write(root.join(".git"), "gitdir: ../synthetic").unwrap();
    fs::create_dir(root.join(".xscanner")).unwrap();
    let legacy = root.join(".xscanner/config.json");
    fs::write(&legacy, "legacy").unwrap();
    let child = root.join("src");
    fs::create_dir(&child).unwrap();

    let out = cli(&child, &["init", "--json"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        r#"{"created":true,"analyzers":"unavailable","analyzers_run":0}"#
    );
    assert!(root.join(".nex/config.toml").is_file());
    assert!(!child.join(".nex").exists());
    assert_eq!(fs::read_to_string(legacy).unwrap(), "legacy");
}

#[test]
fn given_existing_workspace_when_rerun_from_child_then_keep_settings() {
    let project = Project::new();
    let root = &project.0;
    let first = cli(root, &["init"]);
    assert!(first.status.success());
    assert_next_step(first, "Initialized ");
    let config = root.join(".nex/config.toml");
    fs::write(&config, "custom = true").unwrap();
    let child = root.join("a/b");
    fs::create_dir_all(&child).unwrap();

    let out = cli(&child, &["init"]);
    assert!(out.status.success());
    assert_next_step(out, "Reused ");
    let out = cli(&child, &["init", "--json"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        r#"{"created":false,"analyzers":"unavailable","analyzers_run":0}"#
    );
    assert!(!child.join(".nex").exists());
    assert_eq!(fs::read_to_string(config).unwrap(), "custom = true");
}

#[test]
fn given_conflicting_file_when_initializing_then_fail_without_overwrite() {
    let project = Project::new();
    let file = project.0.join(".nex");
    fs::write(&file, "keep").unwrap();
    let out = cli(&project.0, &["--json", "init"]);
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        r#"{"error":"init_failed"}"#
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "keep");
}

#[test]
fn given_registered_analyzers_when_initialized_then_each_runs_after_setup() {
    struct Probe(Cell<usize>);
    impl Analyzer for Probe {
        fn run(&self, root: &Path) -> io::Result<Graph> {
            assert!(root.join(".nex/config.toml").is_file());
            self.0.set(self.0.get() + 1);
            Ok(Graph::default())
        }
    }
    let project = Project::new();
    let probes = [Probe(Cell::new(0)), Probe(Cell::new(0))];
    let report = init(&project.0, &[&probes[0], &probes[1]]).unwrap();
    assert_eq!(report.analyzers_run, 2);
    assert!(probes.iter().all(|probe| probe.0.get() == 1));
}

#[cfg(unix)]
#[test]
fn given_state_link_when_initializing_then_reject_redirect_to_legacy_data() {
    let project = Project::new();
    let legacy = project.0.join(".xscanner");
    fs::create_dir(&legacy).unwrap();
    std::os::unix::fs::symlink(&legacy, project.0.join(".nex")).unwrap();
    assert!(!cli(&project.0, &["init"]).status.success());
    assert!(!legacy.join("config.toml").exists());
}

#[test]
fn given_empty_config_when_retried_then_report_error_without_overwrite() {
    let project = Project::new();
    let state = project.0.join(".nex");
    fs::create_dir(&state).unwrap();
    let config = state.join("config.toml");
    fs::write(&config, []).unwrap();
    let out = cli(&project.0, &["init", "--json"]);
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("is empty"));
    assert_eq!(fs::metadata(config).unwrap().len(), 0);
}

#[test]
fn given_concurrent_initializers_then_only_one_publishes_a_complete_config() {
    let project = Project::new();
    let gate = std::sync::Barrier::new(8);
    let root = &project.0;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    let created = init(root, &[]).unwrap().created;
                    assert_eq!(
                        fs::read(root.join(".nex/config.toml")).unwrap(),
                        b"version = 1\n"
                    );
                    created
                })
            })
            .collect();
        assert_eq!(
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(|created| *created)
                .count(),
            1
        );
    });
    assert_eq!(fs::read_dir(root.join(".nex")).unwrap().count(), 1);
}
