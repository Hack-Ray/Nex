//! Which files changed between a snapshot and now. `status` and `impact` share it.

use crate::analysis::Registry;
use crate::config::LOCAL;
use crate::scan::{claim, Claim, Listed, UNAVAILABLE};
use crate::{files, fingerprint};
use nex_store::{FileVersion, Version};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Added,
    Modified,
    Deleted,
    /// It cannot be read now, so nobody knows whether it changed.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    /// Relative to the source.
    pub file: String,
    pub change: FileState,
}

/// A source had files and is an empty folder now, for example because it is not mounted.
/// The workspace itself is there, since its settings are.
pub(crate) fn emptied(base: &Version, now: &Listed) -> bool {
    now.id != LOCAL
        && now.entries.is_empty()
        && now.root.join(".git").symlink_metadata().is_err()
        && base.files.iter().any(|f| f.source == now.id)
}

/// Read the files that a scan would analyze, but only their hashes.
pub(crate) fn inventory(registry: &Registry, listed: &Listed) -> Vec<FileVersion> {
    let version = |entry: &files::Entry| {
        let (language, claim) = claim(registry, entry);
        let problem = match claim {
            Claim::Skipped(_) => return None,
            Claim::Problem(code, _) => Some(code.to_owned()),
            Claim::Unclear(_) | Claim::One(..) => None,
        };
        let hash = fingerprint::of_file(&entry.path);
        Some(FileVersion {
            source: listed.id.clone(),
            file: entry.file.clone(),
            language,
            hash: hash.ok().filter(|_| problem.is_none()),
            surroundings: None,
            problem,
        })
    };
    listed.entries.iter().filter_map(version).collect()
}

/// The paths of everything that was found in each source, also of types that nobody reads.
pub(crate) type Paths = HashMap<String, HashSet<String>>;

pub(crate) fn paths<'a>(listed: impl IntoIterator<Item = &'a Listed>) -> Paths {
    let files = |l: &Listed| l.entries.iter().map(|e| e.file.clone()).collect();
    listed
        .into_iter()
        .map(|l| (l.id.clone(), files(l)))
        .collect()
}

/// Folders and links that could not be entered, and what is known about each file.
pub(crate) struct Files<'a> {
    all: BTreeMap<(&'a str, &'a str), &'a FileVersion>,
    closed: Vec<&'a FileVersion>,
}

impl<'a> Files<'a> {
    pub fn new(files: &'a [FileVersion]) -> Self {
        let key = |f: &'a FileVersion| ((&*f.source, &*f.file), f);
        let closed = files.iter().filter(|f| f.hash.is_none());
        Self {
            all: files.iter().map(key).collect(),
            closed: closed.collect(),
        }
    }

    pub fn get(&self, source: &str, file: &str) -> Option<&'a FileVersion> {
        self.all.get(&(source, file)).copied()
    }

    /// The folder around a file that could not be read.
    pub fn closed_around(&self, source: &str, file: &str) -> Option<&'a FileVersion> {
        let around = |f: &&&FileVersion| {
            let rest = file.strip_prefix(&*f.file);
            f.source == source && rest.is_some_and(|rest| rest.starts_with('/'))
        };
        self.closed.iter().find(around).copied()
    }
}

/// File types of a snapshot. An analyzer that could not run may have declared fewer of them,
/// so a file of another type was not necessarily missing.
pub(crate) struct Types<'a> {
    base: &'a Version,
    known: HashSet<Option<String>>,
}

fn ending(file: &str) -> Option<String> {
    file.rsplit_once('.').map(|(_, e)| e.to_lowercase())
}

impl<'a> Types<'a> {
    pub fn new(base: &'a Version) -> Self {
        let known = base.files.iter().map(|f| ending(&f.file)).collect();
        Self { base, known }
    }

    /// Whether the snapshot would have the file if it had existed.
    pub fn had(&self, file: &FileVersion) -> bool {
        let identity = self.base.analyzers.get(&file.language);
        identity.is_none_or(|i| i != UNAVAILABLE) || self.known.contains(&ending(&file.file))
    }
}

/// The changed files of one source, in order.
pub(crate) fn changes(
    source: &str,
    base: &Version,
    now: &[FileVersion],
    paths: &Paths,
) -> Vec<FileChange> {
    let (before, after) = (Files::new(&base.files), Files::new(now));
    let mut found = Vec::new();
    let mut add = |file: &str, change| {
        let file = file.to_owned();
        found.push(FileChange { file, change });
    };
    for old in base.files.iter().filter(|f| f.source == source) {
        let exists = || paths.get(source).is_some_and(|all| all.contains(&old.file));
        match after.get(source, &old.file) {
            Some(new) if new.hash.is_none() && old.hash.is_none() => {}
            Some(new) if new.hash.is_none() => add(&old.file, FileState::Unreadable),
            Some(new) if new.hash != old.hash => add(&old.file, FileState::Modified),
            Some(_) => {}
            // An analyzer that cannot run may declare fewer types.
            None if exists() || old.hash.is_none() => {}
            None if after.closed_around(source, &old.file).is_some() => {
                add(&old.file, FileState::Unreadable)
            }
            None => add(&old.file, FileState::Deleted),
        }
    }
    let types = Types::new(base);
    for new in now.iter().filter(|f| f.source == source) {
        if before.get(source, &new.file).is_some() || !types.had(new) {
            continue;
        }
        let state = match new.hash {
            None => FileState::Unreadable,
            Some(_) => FileState::Added,
        };
        add(&new.file, state);
    }
    found.sort_by(|a, b| a.file.cmp(&b.file));
    found
}
