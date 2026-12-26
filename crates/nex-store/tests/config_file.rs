use nex_store::{initialize, read_config, update_config};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("nex-store-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        initialize(&path).unwrap();
        Self(path)
    }

    fn state(&self, name: &str) -> PathBuf {
        self.0.join(".nex").join(name)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn append(root: &Path, line: &str) -> io::Result<()> {
    update_config(root, |text| Ok((Some(format!("{text}{line}\n")), ())))
}

#[test]
fn given_concurrent_updates_then_none_is_lost_and_readers_never_see_partial_files() {
    let project = Project::new();
    let root = &project.0;
    let gate = std::sync::Barrier::new(9);
    thread::scope(|scope| {
        for worker in 0..8 {
            let gate = &gate;
            scope.spawn(move || {
                gate.wait();
                for step in 0..4 {
                    append(root, &format!("# {worker}-{step}")).unwrap();
                }
            });
        }
        gate.wait();
        for _ in 0..200 {
            let text = read_config(root).unwrap();
            assert!(text.starts_with("version = 1\n") && text.ends_with('\n'));
        }
    });
    assert_eq!(read_config(root).unwrap().lines().count(), 1 + 8 * 4);
    assert!(!project.state("config.toml.tmp").exists());
}

#[test]
fn given_leftover_of_interrupted_save_when_updating_then_old_config_is_used_and_leftover_replaced()
{
    let project = Project::new();
    fs::write(project.state("config.toml.tmp"), "version = 1\n[[sour").unwrap();
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n");
    append(&project.0, "# next").unwrap();
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n# next\n");
    assert!(!project.state("config.toml.tmp").exists());
}

#[test]
fn given_save_fails_then_previous_config_is_intact_and_next_update_works() {
    let project = Project::new();
    let blocker = project.state("config.toml.tmp");
    fs::create_dir(&blocker).unwrap();
    assert!(append(&project.0, "# lost").is_err());
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n");
    fs::remove_dir(&blocker).unwrap();
    append(&project.0, "# kept").unwrap();
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n# kept\n");
}

#[test]
fn given_edit_is_rejected_or_unchanged_then_file_is_not_written() {
    let project = Project::new();
    let before = fs::metadata(project.state("config.toml"))
        .unwrap()
        .modified()
        .unwrap();
    let rejected: io::Result<()> = update_config(&project.0, |_| Err(io::Error::other("no")));
    assert!(rejected.is_err());
    update_config(&project.0, |_| Ok::<_, io::Error>((None, ()))).unwrap();
    let after = fs::metadata(project.state("config.toml"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(before, after);
}

#[test]
fn given_read_only_config_when_updating_then_refuse() {
    let project = Project::new();
    let config = project.state("config.toml");
    let original = fs::metadata(&config).unwrap().permissions();
    let mut locked = original.clone();
    locked.set_readonly(true);
    fs::set_permissions(&config, locked).unwrap();
    let error = append(&project.0, "# no").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    fs::set_permissions(&config, original).unwrap();
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n");
}

#[test]
fn given_missing_or_non_regular_state_then_report_without_creating_files() {
    let project = Project::new();
    fs::remove_file(project.state("config.toml")).unwrap();
    let error = append(&project.0, "# no").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(fs::read_dir(project.0.join(".nex")).unwrap().count(), 0);
    fs::create_dir(project.state("config.toml")).unwrap();
    let error = append(&project.0, "# no").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[cfg(unix)]
#[test]
fn given_links_in_state_when_updating_then_refuse_to_follow_them() {
    use std::os::unix::fs::symlink;
    let project = Project::new();
    let outside = project.0.join("outside");
    fs::write(&outside, "version = 1\n").unwrap();

    symlink(&outside, project.state("config.lock")).unwrap();
    assert!(append(&project.0, "# no").is_err());
    fs::remove_file(project.state("config.lock")).unwrap();

    // A link at the temporary name is replaced, never written through.
    symlink(&outside, project.state("config.toml.tmp")).unwrap();
    append(&project.0, "# yes").unwrap();

    fs::remove_file(project.state("config.toml")).unwrap();
    symlink(&outside, project.state("config.toml")).unwrap();
    assert!(read_config(&project.0).is_err());
    assert!(append(&project.0, "# no").is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "version = 1\n");
}

const HOLDER: &str = "NEX_TEST_LOCK_HOLDER";

/// Not a check by itself: the next test runs it in a child process and kills it.
#[test]
fn lock_holder_child() {
    let Some(root) = env::var_os(HOLDER) else {
        return;
    };
    let root = PathBuf::from(root);
    let _: io::Result<()> = update_config(&root, |_| {
        fs::write(root.join("held"), "").unwrap();
        thread::sleep(Duration::from_secs(120));
        Err(io::Error::other("the parent did not kill this process"))
    });
}

#[test]
fn given_lock_holder_is_killed_then_waiting_update_continues() {
    let project = Project::new();
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "lock_holder_child"])
        .env(HOLDER, &project.0)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !project.0.join("held").exists() {
        assert!(start.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(10));
    }
    thread::scope(|scope| {
        let waiting = scope.spawn(|| append(&project.0, "# after"));
        thread::sleep(Duration::from_millis(200));
        let finished_early = waiting.is_finished();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!finished_early, "the lock did not exclude another process");
        waiting.join().unwrap().unwrap();
    });
    assert_eq!(read_config(&project.0).unwrap(), "version = 1\n# after\n");
}
