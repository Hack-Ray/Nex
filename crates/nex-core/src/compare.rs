//! Which files changed between a snapshot and now. `status` and `impact` share it.

use crate::analysis::Registry;
use crate::config::LOCAL;
use crate::scan::{claim, Claim, Listed, UNAVAILABLE};
use crate::{files, fingerprint};
use nex_store::{FileVersion, Version};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::Builder;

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
/// `kind` is the database kind of the source.
pub(crate) fn inventory(registry: &Registry, listed: &Listed, kind: &str) -> Vec<FileVersion> {
    let hashes = hashes(&listed.entries, |entry| {
        !matches!(claim(registry, entry, kind).1, Claim::Skipped(_))
    });
    let version = |(entry, hash): (&files::Entry, Option<String>)| {
        let (language, claim) = claim(registry, entry, kind);
        let problem = match claim {
            Claim::Skipped(_) => return None,
            Claim::Problem(code, _) => Some(code.to_owned()),
            Claim::Unclear(_) | Claim::One(..) => None,
        };
        Some(FileVersion {
            source: listed.id.clone(),
            file: entry.file.clone(),
            language,
            hash: hash.filter(|_| problem.is_none()),
            surroundings: None,
            problem,
        })
    };
    let entries = listed.entries.iter().zip(hashes);
    entries.filter_map(version).collect()
}

/// More hardly helps, since the disk and virus scanners take most of the time.
const MAX_READERS: usize = 8;
/// Starting a thread takes about as long as reading a few files.
const FILES_FOR_EACH: usize = 32;

/// The hash of every wanted file that can be read, in the same order. Several at a time.
fn hashes(
    entries: &[files::Entry],
    is_wanted: impl Fn(&files::Entry) -> bool,
) -> Vec<Option<String>> {
    let wanted: Vec<_> = entries
        .iter()
        .map(|e| is_wanted(e).then_some(&*e.path))
        .collect();
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let readers = wanted
        .len()
        .div_ceil(FILES_FOR_EACH)
        .min(cores)
        .clamp(1, MAX_READERS);
    read_all(&wanted, readers, Builder::new)
}

/// The hash of each file. If the system cannot start more threads, those that run read all.
fn read_all(
    wanted: &[Option<&Path>],
    readers: usize,
    thread: impl Fn() -> Builder,
) -> Vec<Option<String>> {
    let next = AtomicUsize::new(0);
    let read = || {
        let mut found = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = wanted.get(index) else {
                return found;
            };
            if let Some(hash) = path.and_then(|path| fingerprint::of_file(path).ok()) {
                found.push((index, hash));
            }
        }
    };
    let mut hashes = vec![None; wanted.len()];
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..readers)
            .map_while(|_| thread().spawn_scoped(scope, read).ok())
            .collect();
        let own = read();
        let others = others
            .into_iter()
            .flat_map(|one| one.join().expect("reading does not panic"));
        for (index, hash) in own.into_iter().chain(others) {
            hashes[index] = Some(hash);
        }
    });
    hashes
}

/// Everything that was found in each source, also files of types that nobody reads.
pub(crate) struct Paths {
    files: HashMap<String, HashSet<String>>,
    /// Sources inside of another one, by the ID of that one: their folders and IDs.
    nested: HashMap<String, Vec<(String, String)>>,
    /// Added or relocated sources whose roots the snapshot does not expose.
    possible_inner: Vec<String>,
}

pub(crate) enum Reassignment<'a> {
    Known(&'a str),
    Possible,
}

impl Paths {
    /// `roots` also has the sources that could not be listed.
    pub fn new<'a>(
        listed: impl IntoIterator<Item = &'a Listed>,
        roots: &[(String, PathBuf)],
    ) -> Self {
        let files = |l: &Listed| l.entries.iter().map(|e| e.file.clone()).collect();
        let files = listed.into_iter().map(|l| (l.id.clone(), files(l)));
        let mut nested: HashMap<_, Vec<_>> = HashMap::new();
        for (outer, root) in roots {
            for (inner, path) in roots.iter().filter(|(_, path)| path != root) {
                if let Ok(folder) = path.strip_prefix(root) {
                    let parts = folder.iter().map(|part| part.to_string_lossy());
                    let folder = parts.fold(String::new(), |all, part| all + &part + "/");
                    let inside = nested.entry(outer.clone()).or_default();
                    inside.push((folder, inner.clone()));
                }
            }
        }
        // The innermost one has the file.
        let length = |(folder, _): &(String, String)| std::cmp::Reverse(folder.len());
        nested.values_mut().for_each(|all| all.sort_by_key(length));
        Self {
            files: files.collect(),
            nested,
            possible_inner: Vec::new(),
        }
    }

    /// Snapshots record relative file names, not the source roots. Never infer
    /// historical moves from today's workspace layout.
    pub fn at_version(before: &Version, version: &Version) -> Self {
        let possible_inner = version
            .sources
            .iter()
            .filter(|source| {
                !before
                    .sources
                    .iter()
                    .any(|old| old.id == source.id && old.location == source.location)
            })
            .map(|source| source.id.clone())
            .collect();
        let mut files: HashMap<String, HashSet<String>> = HashMap::new();
        for file in &version.files {
            files
                .entry(file.source.clone())
                .or_default()
                .insert(file.file.clone());
        }
        Self {
            files,
            nested: HashMap::new(),
            possible_inner,
        }
    }

    pub fn has(&self, source: &str, file: &str) -> bool {
        self.files.get(source).is_some_and(|all| all.contains(file))
    }

    /// The source inside of this one that has the file now, or may have it.
    pub fn moved(&self, source: &str, file: &str) -> Option<Reassignment<'_>> {
        // For example, src/sample.py could now be sample.py in the new
        // source. A matching suffix cannot prove which folder it came from.
        for inner in &self.possible_inner {
            if inner != source
                && file
                    .match_indices('/')
                    .any(|(i, _)| self.has(inner, &file[i + 1..]))
            {
                return Some(Reassignment::Possible);
            }
        }
        let mut nested = self.nested.get(source)?.iter();
        let (rest, id) =
            nested.find_map(|(folder, id)| Some((file.strip_prefix(&**folder)?, id)))?;
        let known = self.files.get(id);
        known
            .is_none_or(|all| all.contains(rest))
            .then_some(Reassignment::Known(id))
    }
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

/// Whether an analyzer for the language could run. A former nex may not have had one.
fn analyzed(base: &Version, language: &str) -> bool {
    let identity = base.analyzers.get(language);
    identity.is_some_and(|identity| identity != UNAVAILABLE)
}

/// Whether the source has files of a language that the nex of the snapshot did not know.
pub(crate) fn has_new_language(
    base: &Version,
    registry: &Registry,
    listed: &Listed,
    kind: &str,
) -> bool {
    listed.entries.iter().any(|entry| {
        let (language, claim) = claim(registry, entry, kind);
        matches!(claim, Claim::One(..)) && !base.analyzers.contains_key(&language)
    })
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
        let is_known = file.language.is_empty() || analyzed(self.base, &file.language);
        is_known || self.known.contains(&ending(&file.file))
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
        let exists = || paths.has(source, &old.file) || paths.moved(source, &old.file).is_some();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_files_are_read_without_more_threads() {
        // No system has room for such a stack.
        let too_large = || Builder::new().stack_size(usize::MAX / 8);
        assert!(too_large().spawn(|| ()).is_err());

        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = [
            folder.join("compare.rs"),
            folder.join("lib.rs"),
            folder.join("missing.rs"),
        ];
        let known = files.each_ref().map(|f| fingerprint::of_file(f).ok());
        assert!(known[0].is_some() && known[1].is_some() && known[2].is_none());
        let wanted: Vec<_> = (0..100).map(|i| files.get(i % 4).map(|f| &**f)).collect();
        let expected: Vec<_> = (0..100)
            .map(|i| known.get(i % 4).cloned().flatten())
            .collect();
        assert_eq!(read_all(&wanted, 8, too_large), expected);
        assert_eq!(read_all(&wanted, 8, Builder::new), expected);
    }
}
