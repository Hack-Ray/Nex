use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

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
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&config)
    {
        Ok(mut file) => {
            file.write_all(b"version = 1\n")?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(config)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    ".nex/config.toml must be a regular file",
                ));
            }
            Ok(false)
        }
        Err(e) => Err(e),
    }
}
