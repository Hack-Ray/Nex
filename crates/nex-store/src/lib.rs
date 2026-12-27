mod graph;
mod snapshot;
mod version;

pub use graph::{fold_postgresql, DatabaseRules, Edge, Gap, Graph, Object, POSTGRESQL};
pub use rusqlite::Error as StoreError;
pub use snapshot::{latest, publish, publish_version, read};
pub use version::{
    history, history_with_latest, is_damaged, is_temporary, latest_version, set_aside, snapshot,
    Analyses, DefinedAt, FileVersion, Publication, Saved, Snapshot, SnapshotInfo, SourceVersion,
    Version, KEPT,
};

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

mod config_file;

pub use config_file::{read_config, update_config};

pub const STATE_DIR: &str = ".nex";

/// Return true only when this call creates the configuration.
pub fn initialize(root: &Path) -> io::Result<bool> {
    let state = root.join(STATE_DIR);
    if let Err(e) = fs::create_dir(&state) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
        if !fs::symlink_metadata(&state)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                ".nex must be a directory, not a link or file",
            ));
        }
    }

    let config = state.join("config.toml");
    match fs::symlink_metadata(&config) {
        Ok(meta) => return reuse(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    // Only remove a temporary name that this invocation successfully created.
    let (temp, mut file) = loop {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = state.join(format!(".config-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let written = file
        .write_all(b"version = 1\n")
        .and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| {
        // Unlike rename, hard_link cannot replace a concurrent winner.
        match fs::hard_link(&temp, &config) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                reuse(fs::symlink_metadata(&config)?)
            }
            Err(e) => Err(e),
        }
    });
    let _ = fs::remove_file(temp);
    result
}

fn reuse(meta: fs::Metadata) -> io::Result<bool> {
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            ".nex/config.toml must be a regular file",
        ));
    }
    if meta.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            ".nex/config.toml is empty; restore it or remove the empty file and retry init",
        ));
    }
    Ok(false)
}

/// A read-only WAL connection can still need sidecar files.
pub fn is_readonly(error: &StoreError) -> bool {
    error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly)
}
