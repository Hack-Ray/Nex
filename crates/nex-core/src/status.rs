//! Compare the last snapshot with the sources as they are now. Nothing is analyzed or
//! stored.

use crate::analysis::Registry;
use crate::compare::{self, FileChange, Paths};
use crate::error::{Error, Result};
use crate::repository::Revision;
use crate::scan::{current_analyzers, source_version, split_calls, Listed, REPAIR};
use crate::timing::step;
use crate::workspace::Workspace;
use nex_store::{SourceVersion, Version};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A scan now would find the same.
    Current,
    Outdated,
    /// The folder cannot be read, or is empty although it had files.
    Offline,
    /// No snapshot tells what the source was.
    NotScanned,
}

#[derive(Debug, Serialize)]
pub struct StatusReport {
    pub index: State,
    /// The last snapshot.
    pub snapshot: Option<SnapshotEntry>,
    /// All snapshots that `impact` can start from, oldest first.
    pub snapshots: Vec<SnapshotEntry>,
    /// Why the index is outdated, besides changed files: `settings_changed`,
    /// `analyzer_changed`, or `old_snapshot` when it does not tell what it was made from.
    pub reasons: Vec<&'static str>,
    pub sources: Vec<SourceStatus>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotEntry {
    pub id: i64,
    pub created: Option<String>,
}

impl From<&nex_store::SnapshotInfo> for SnapshotEntry {
    fn from(info: &nex_store::SnapshotInfo) -> Self {
        Self {
            id: info.id,
            created: info.created.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SourceStatus {
    pub alias: String,
    /// Which SQL its `.sql` files have.
    pub database_kind: String,
    pub state: State,
    /// Why the source is offline.
    pub problem: Option<&'static str>,
    /// At the last snapshot.
    pub scanned: Option<ScannedRevision>,
    /// `None` when the source is offline, and from [`freshness`].
    pub now: Option<Revision>,
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Serialize)]
pub struct ScannedRevision {
    pub repository: String,
    pub commit: Option<String>,
    /// Number of changed and untracked files.
    pub uncommitted: Option<usize>,
}

impl From<&SourceVersion> for ScannedRevision {
    fn from(source: &SourceVersion) -> Self {
        Self {
            repository: source.repository.clone(),
            commit: source.commit.clone(),
            uncommitted: source.uncommitted,
        }
    }
}

pub(crate) const CLOSED: &str = "the folder cannot be opened";
pub(crate) const EMPTY: &str = "the folder is empty but had files; it may not be mounted";

pub(crate) fn unreadable(error: nex_store::StoreError) -> Error {
    if nex_store::is_readonly(&error) {
        return Error::new("readonly_index", ".nex/index.db uses SQLite WAL. Ask the workspace owner to allow SQLite to create .nex/index.db-wal and .nex/index.db-shm, or provide a consistent SQLite backup in a writable .nex directory. Do not copy the live database alone.");
    }
    if nex_store::is_damaged(&error) {
        let message = ".nex/index.db is damaged; `nex scan` repairs or replaces it";
        return Error::new("damaged_index", format!("{message}{REPAIR}"));
    }
    let hint = match nex_store::is_temporary(&error) {
        true => "",
        false => REPAIR,
    };
    Error::new("unreadable_index", format!(".nex/index.db: {error}{hint}"))
}

pub fn status(workspace: &Workspace, registry: &Registry) -> Result<StatusReport> {
    check(workspace, registry, true)
}

/// The same without asking Git, which takes long and never decides whether the index is
/// outdated. Only the content of the files does.
pub fn freshness(workspace: &Workspace, registry: &Registry) -> Result<StatusReport> {
    check(workspace, registry, false)
}

fn check(workspace: &Workspace, registry: &Registry, with_git: bool) -> Result<StatusReport> {
    let config = workspace.config()?;
    let (history, version) = step("inputs", || {
        nex_store::history_with_latest(workspace.root())
    })
    .map_err(unreadable)?;
    let last = history.last();
    let base = version.as_ref();
    let mut reasons = BTreeSet::new();
    match base {
        Some(base) => {
            // A language that is new to nex only counts when it has files, see below.
            let now = step("analyzers", || current_analyzers(&config, registry));
            for (language, old) in &base.analyzers {
                let old = split_calls(old);
                let new = now.get(language).map(|new| split_calls(new));
                if new.map(|(identity, _)| identity) != Some(old.0) {
                    reasons.insert("analyzer_changed");
                }
                if new.is_some_and(|(_, calls)| calls != old.1) {
                    reasons.insert("settings_changed");
                }
            }
        }
        None if last.is_some() => {
            reasons.insert("old_snapshot");
        }
        _ => {}
    }

    let reached = workspace.reach(&config);
    let roots = reached.iter().filter_map(|(id, path)| {
        let path = path.as_ref().ok()?;
        Some((id.clone(), path.clone()))
    });
    let roots: Vec<_> = roots.collect();
    let folders: Vec<_> = roots.iter().map(|(_, path)| path.clone()).collect();
    let count = reached.len();
    let list = |(id, path): (String, std::io::Result<PathBuf>)| {
        let listed = path
            .ok()
            .and_then(|root| Listed::new(id.clone(), root, &folders).ok());
        (id, listed)
    };
    let listed: Vec<_> = step("list", || reached.into_iter().map(list).collect());
    let paths = Paths::new(listed.iter().filter_map(|(_, l)| l.as_ref()), &roots);
    let mut sources = Vec::new();
    for (id, listed) in listed {
        let old = base.and_then(|b| b.sources.iter().find(|s| s.id == id));
        let mut source = SourceStatus {
            alias: config.name(&id).to_owned(),
            database_kind: config.database_kind(&id).to_owned(),
            state: State::Offline,
            problem: Some(CLOSED),
            scanned: old.map(ScannedRevision::from),
            now: None,
            changes: Vec::new(),
        };
        if let Some(listed) = listed {
            if base.is_some_and(|base| compare::emptied(base, &listed)) {
                source.problem = Some(EMPTY);
            } else {
                let revision = with_git.then(|| step("git", || Revision::of(&listed.root)));
                let any = revision.clone().unwrap_or_else(Revision::unknown);
                let new = source_version(&config, &listed.id, &listed.root, any);
                let is_same = |old: &SourceVersion| {
                    (&old.alias, &old.location, &old.database)
                        == (&new.alias, &new.location, &new.database)
                };
                if old.is_some_and(|old| !is_same(old)) {
                    reasons.insert("settings_changed");
                }
                source.problem = None;
                source.now = revision;
                source.state = match (base, old) {
                    (Some(base), Some(_)) => {
                        let kind = config.database_kind(&id);
                        source.changes =
                            step("hash", || changes(base, registry, &listed, &paths, kind));
                        if compare::has_new_language(base, registry, &listed, kind) {
                            reasons.insert("analyzer_changed");
                        }
                        match source.changes.is_empty() {
                            true => State::Current,
                            false => State::Outdated,
                        }
                    }
                    _ => State::NotScanned,
                };
            }
        }
        sources.push(source);
    }
    // Every source exists now. One more in the snapshot, or in the settings, is a change.
    if base.is_some_and(|b| b.sources.len() != count) {
        reasons.insert("settings_changed");
    }
    let any = |state| sources.iter().any(|s| s.state == state);
    let index = match () {
        _ if last.is_none() => State::NotScanned,
        _ if any(State::Outdated) || any(State::NotScanned) || !reasons.is_empty() => {
            State::Outdated
        }
        _ if any(State::Offline) => State::Offline,
        _ => State::Current,
    };
    Ok(StatusReport {
        index,
        snapshot: last.map(SnapshotEntry::from),
        snapshots: history.iter().map(SnapshotEntry::from).collect(),
        reasons: reasons.into_iter().collect(),
        sources,
    })
}

fn changes(
    base: &Version,
    registry: &Registry,
    listed: &Listed,
    paths: &Paths,
    kind: &str,
) -> Vec<FileChange> {
    let now = compare::inventory(registry, listed, kind);
    compare::changes(&listed.id, base, &now, paths)
}
