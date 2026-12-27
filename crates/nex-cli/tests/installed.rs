//! Where an installed nex looks for its workers. Windows keeps them in `versions` next to
//! the folder of nex, one folder per version; `scripts/nex/install.ps1` creates it.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{env, fs};

/// Linux does not start a program that is open for writing, and a process that another test
/// starts at that moment has it open too. So these tests run one after the other.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Sandbox(PathBuf, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    /// Spaces and other scripts are common in the names of users.
    fn new(name: &str) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = env::temp_dir().join(format!("nex é 安裝 {name} {}", process::id()));
        let sandbox = Self(folder, turn);
        fs::create_dir_all(sandbox.0.join("Nex/bin")).unwrap();
        fs::create_dir_all(sandbox.0.join("project")).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_nex"), sandbox.nex()).unwrap();
        fs::write(sandbox.0.join("project/a.sql"), "SELECT 1").unwrap();
        assert!(sandbox.run(&sandbox.nex(), "init").status.success());
        sandbox
    }

    fn nex(&self) -> PathBuf {
        self.0
            .join("Nex/bin/nex")
            .with_extension(env::consts::EXE_EXTENSION)
    }

    /// Not a worker, but enough to see which program was started.
    fn place(&self, worker: &str, folder: &str) {
        let folder = self.0.join("Nex").join(folder);
        fs::create_dir_all(&folder).unwrap();
        let name = format!("{worker}{}", env::consts::EXE_SUFFIX);
        fs::copy(env!("CARGO_BIN_EXE_nex"), folder.join(name)).unwrap();
    }

    fn run(&self, nex: &Path, command: &str) -> Output {
        Command::new(nex)
            .args([command, "--json"])
            .current_dir(self.0.join("project"))
            .env_remove("NEX_SQL_WORKER")
            .env_remove("NEX_CSHARP_WORKER")
            .output()
            .unwrap()
    }

    fn fails(&self, nex: &Path, code: &str) -> String {
        let out = self.run(nex, "scan");
        assert!(!out.status.success());
        let error: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(error["error"], code, "{error}");
        assert!(!self.0.join("project/.nex/index.db").exists());
        error["message"].as_str().unwrap().to_owned()
    }
}

#[test]
fn given_workers_of_another_version_then_scan_fails_without_a_snapshot() {
    let sandbox = Sandbox::new("other");
    sandbox.place("nex-sql-worker", "versions/0.0.1");
    sandbox.place("nex-csharp-worker", "versions/0.0.1");
    let message = sandbox.fails(&sandbox.nex(), "worker_not_found");
    assert!(message.contains(env!("CARGO_PKG_VERSION")), "{message}");
}

#[test]
fn given_workers_of_this_version_then_scan_starts_them() {
    let sandbox = Sandbox::new("same");
    let folder = concat!("versions/", env!("CARGO_PKG_VERSION"));
    sandbox.place("nex-sql-worker", folder);
    // An incomplete installation must not publish a snapshot full of gaps.
    let message = sandbox.fails(&sandbox.nex(), "worker_not_found");
    assert!(message.contains("nex-csharp-worker"), "{message}");
    sandbox.place("nex-csharp-worker", folder);
    sandbox.fails(&sandbox.nex(), "worker_failed");
}

/// An update deletes the folder of the old version. A scan that starts at that moment must not
/// take the files for ones that nex has no worker for.
#[test]
fn given_nex_in_a_folder_of_versions_without_workers_then_scan_fails() {
    let sandbox = Sandbox::new("alone");
    let folder = sandbox.0.join("Nex/versions/nex.abc123");
    fs::create_dir_all(&folder).unwrap();
    let nex = folder.join(sandbox.nex().file_name().unwrap());
    fs::copy(sandbox.nex(), &nex).unwrap();
    let message = sandbox.fails(&nex, "worker_not_found");
    assert!(message.contains("nex-sql-worker"), "{message}");
    sandbox.place("nex-sql-worker", "versions/nex.abc123");
    let message = sandbox.fails(&nex, "worker_not_found");
    assert!(message.contains("nex-csharp-worker"), "{message}");
}

/// The Linux installer puts such a link in `~/.local/bin`.
#[cfg(unix)]
#[test]
fn given_link_to_nex_then_the_workers_beside_the_real_program_are_used() {
    let sandbox = Sandbox::new("link");
    sandbox.place("nex-sql-worker", "bin");
    let link = sandbox.0.join("nex");
    std::os::unix::fs::symlink(sandbox.nex(), &link).unwrap();
    sandbox.fails(&link, "worker_failed");
}
