//! Find and read the files of a source without leaving it.

use crate::fingerprint;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// Version control, tool data, build output and installed packages.
const SKIPPED: [&str; 6] = [".git", ".nex", ".xscanner", "bin", "obj", "node_modules"];
const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) struct Entry {
    /// Relative to the source, with `/` separators.
    pub file: String,
    pub path: PathBuf,
    /// Why the content cannot be used, as a finding code and detail.
    pub problem: Option<(&'static str, String)>,
}

/// List regular files in a stable order. `roots` holds the real paths of all sources:
/// a source inside another one is listed only for itself. Links are never followed.
/// Those that lead out of all sources are reported, others lead to files listed anyway.
pub(crate) fn walk(root: &Path, roots: &[PathBuf]) -> io::Result<Vec<Entry>> {
    let mut found = Vec::new();
    let mut folders = vec![(root.to_owned(), String::new())];
    while let Some((folder, prefix)) = folders.pop() {
        let listing = fs::read_dir(&folder).and_then(|all| all.collect::<io::Result<Vec<_>>>());
        let mut entries = match listing {
            Ok(entries) => entries,
            Err(error) if prefix.is_empty() => return Err(error),
            Err(error) => {
                found.push(Entry {
                    file: prefix.trim_end_matches('/').to_owned(),
                    path: folder,
                    problem: Some(("unreadable", format!("folder: {}", error.kind()))),
                });
                continue;
            }
        };
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            let path = entry.path();
            let mut add = |problem| {
                found.push(Entry {
                    file: format!("{prefix}{}", name.to_string_lossy()),
                    path: path.clone(),
                    problem,
                })
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(error) => {
                    add(Some(("unreadable", error.kind().to_string())));
                    continue;
                }
            };
            let skipped = || SKIPPED.iter().any(|s| name.eq_ignore_ascii_case(s));
            if kind.is_symlink() {
                let inside = path
                    .canonicalize()
                    .is_ok_and(|real| roots.iter().any(|r| crate::plain(&real).starts_with(r)));
                if !inside && !skipped() {
                    let detail = "the link leaves the source or is broken";
                    add(Some(("link_not_followed", detail.into())));
                }
            } else if kind.is_dir() {
                if name.to_str().is_none() {
                    add(Some(("unreadable", "the name is not valid Unicode".into())));
                } else if !skipped() && !roots.contains(&path) {
                    folders.push((path.clone(), format!("{prefix}{}/", name.to_string_lossy())));
                }
            } else if kind.is_file() {
                let valid = name.to_str().is_some();
                add((!valid).then(|| ("unreadable", "the name is not valid Unicode".into())));
            }
        }
    }
    found.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(found)
}

/// Read text as UTF-8, or as UTF-16 when a byte order mark says so. The first value is the
/// hash of all bytes, also of a file that is not such text.
pub(crate) fn read(path: &Path) -> (Option<String>, Result<String, (&'static str, String)>) {
    let unreadable = |error: io::Error| (None, Err(("unreadable", error.kind().to_string())));
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(error) => return unreadable(error),
    };
    if size > MAX_BYTES {
        let limit = MAX_BYTES / 1024 / 1024;
        let detail = format!("the file is larger than {limit} MiB");
        return (fingerprint::of_file(path).ok(), Err(("too_large", detail)));
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return unreadable(error),
    };
    let hash = fingerprint::of_bytes(&bytes);
    let text = decode(bytes).ok_or_else(|| {
        let detail = "the file is not UTF-8, nor UTF-16 with a byte order mark";
        ("unsupported_encoding", detail.into())
    });
    (Some(hash), text)
}

fn decode(bytes: Vec<u8>) -> Option<String> {
    let wide = |rest: &[u8], join: fn([u8; 2]) -> u16| {
        let (pairs, odd) = rest.as_chunks::<2>();
        let units: Vec<_> = pairs.iter().map(|&pair| join(pair)).collect();
        String::from_utf16(&units).ok().filter(|_| odd.is_empty())
    };
    match bytes.as_slice() {
        [0xEF, 0xBB, 0xBF, rest @ ..] => std::str::from_utf8(rest).ok().map(str::to_owned),
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => String::from_utf8(bytes).ok(),
    }
}
