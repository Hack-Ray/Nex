use crate::{reuse, STATE_DIR};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const LOCK_WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(10);

/// Read the published configuration without locking or writing anything.
/// Updates replace the file atomically, so this always sees a complete version.
pub fn read_config(root: &Path) -> io::Result<String> {
    let state = root.join(STATE_DIR);
    if !fs::symlink_metadata(&state)?.is_dir() {
        return Err(invalid(".nex must be a directory, not a link or file"));
    }
    let config = state.join("config.toml");
    retry_denied(|| {
        reuse(fs::symlink_metadata(&config)?)?;
        fs::read_to_string(&config)
    })
}

/// Read, edit and atomically replace the configuration while holding an
/// exclusive lock. `edit` returns the new text, or `None` to leave the file as is.
pub fn update_config<T, E: From<io::Error>>(
    root: &Path,
    edit: impl FnOnce(&str) -> Result<(Option<String>, T), E>,
) -> Result<T, E> {
    // Reject a missing or unusual workspace before creating the lock file.
    read_config(root)?;
    let state = root.join(STATE_DIR);
    let _lock = Lock::acquire(&state.join("config.lock"))?;
    let (text, result) = edit(&read_config(root)?)?;
    if let Some(text) = text {
        replace(&state, &text)?;
    }
    Ok(result)
}

/// The operating system drops this lock when its process ends, however it ends.
/// The empty lock file stays: deleting it would let two processes lock two files.
pub(crate) struct Lock(File);

impl Lock {
    pub(crate) fn acquire(path: &Path) -> io::Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(meta) if !meta.is_file() => {
                return Err(invalid(".nex/config.lock must be a regular file"))
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(TryLockError::Error(e)) => return Err(e),
                Err(TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                    thread::sleep(RETRY)
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "another nex process is changing this workspace; retry when it finishes",
                    ))
                }
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn replace(state: &Path, text: &str) -> io::Result<()> {
    let config = state.join("config.toml");
    let permissions = fs::metadata(&config)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            ".nex/config.toml is read-only",
        ));
    }
    // The lock makes this name exclusive, so an existing one is an interrupted save.
    let temp = state.join("config.toml.tmp");
    match fs::remove_file(&temp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file
        .set_permissions(permissions)
        .and_then(|_| file.write_all(text.as_bytes()))
        .and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| publish(&temp, &config));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn publish(temp: &Path, config: &Path) -> io::Result<()> {
    retry_denied(|| fs::rename(temp, config))?;
    // Persist the rename itself. The new file is already visible, so this is best effort.
    #[cfg(unix)]
    if let Some(state) = config.parent() {
        let _ = File::open(state).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// Windows refuses access for a moment while a file is being replaced, scanned or edited.
fn retry_denied<T>(action: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    loop {
        match action() {
            Err(e)
                if cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
                    && start.elapsed() < Duration::from_secs(2) =>
            {
                thread::sleep(RETRY)
            }
            result => return result,
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
