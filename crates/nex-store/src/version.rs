//! What a snapshot was made from, and analyses that the next scan can use again.
//!
//! These tables were added later. A database without them, or a snapshot that an older nex
//! wrote, simply has no version; its graph stays readable.

use crate::config_file::Lock;
use crate::snapshot::{connect, load};
use crate::{Graph, STATE_DIR};
use rusqlite::{params, Connection, Error, ErrorCode, OpenFlags, OptionalExtension, Result};
use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

/// Different snapshots that are kept. Repeated scans without a change count as one.
pub const KEPT: usize = 10;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Version {
    /// Equal for equal input and results. Commits are left out: they change nothing.
    pub fingerprint: String,
    /// Identity of every analyzer by its language.
    pub analyzers: BTreeMap<String, String>,
    pub sources: Vec<SourceVersion>,
    /// Everything that the analyzers got, or should have got.
    pub files: Vec<FileVersion>,
    pub definitions: Vec<DefinedAt>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceVersion {
    pub id: String,
    pub alias: String,
    /// Changes with the path of the source, which itself is not stored.
    pub location: String,
    /// ID of the source that is bound as its database.
    pub database: Option<String>,
    /// `git`, `none` or `unknown`.
    pub repository: String,
    pub commit: Option<String>,
    pub uncommitted: Option<usize>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileVersion {
    pub source: String,
    pub file: String,
    pub language: String,
    /// Of all bytes. `None` when they could not be read.
    pub hash: Option<String>,
    /// Of the code outside of all definitions, when the analyzer tells it.
    pub surroundings: Option<String>,
    /// Code of the gap because of which definitions can be missing.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct DefinedAt {
    pub object: String,
    pub source: String,
    pub file: String,
    pub line: u32,
    /// Of the definition alone, when the analyzer tells it.
    pub content: Option<String>,
    /// The text only changes an object that is defined elsewhere.
    pub partial: bool,
}

/// An analysis that can be used again for the same key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Saved {
    pub key: String,
    /// Lets the reader recognize a damaged value.
    pub digest: String,
    pub value: String,
}

pub struct Publication<'a> {
    pub graph: &'a Graph,
    pub version: Option<&'a Version>,
    /// Keys of saved analyses that this graph used again. All others are removed.
    pub reused: &'a [String],
    pub analyses: &'a [Saved],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotInfo {
    pub id: i64,
    /// The scans from this one on had the same result.
    pub first: i64,
    /// In UTC. `None` for snapshots of an older nex.
    pub created: Option<String>,
}

#[derive(Debug)]
pub struct Snapshot {
    pub info: SnapshotInfo,
    pub version: Option<Version>,
    pub graph: Graph,
}

const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS versions (
        snapshot INTEGER PRIMARY KEY REFERENCES snapshots(id),
        first INTEGER NOT NULL, created TEXT NOT NULL, fingerprint TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS version_analyzers (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        language TEXT NOT NULL, identity TEXT NOT NULL,
        PRIMARY KEY (snapshot, language)
    );
    CREATE TABLE IF NOT EXISTS version_sources (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id), position INTEGER NOT NULL,
        id TEXT NOT NULL, alias TEXT NOT NULL, location TEXT NOT NULL, bound TEXT,
        repository TEXT NOT NULL, revision TEXT, uncommitted INTEGER,
        PRIMARY KEY (snapshot, position)
    );
    CREATE TABLE IF NOT EXISTS version_files (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        source TEXT NOT NULL, file TEXT NOT NULL, language TEXT NOT NULL,
        hash TEXT, surroundings TEXT, problem TEXT
    );
    CREATE INDEX IF NOT EXISTS version_file_snap ON version_files(snapshot);
    CREATE TABLE IF NOT EXISTS version_definitions (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        object TEXT NOT NULL, source TEXT NOT NULL, file TEXT NOT NULL,
        line INTEGER NOT NULL, content TEXT, partial INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS version_definition_snap ON version_definitions(snapshot);
    CREATE TABLE IF NOT EXISTS analyses (
        key TEXT PRIMARY KEY, snapshot INTEGER NOT NULL,
        digest TEXT NOT NULL, value TEXT NOT NULL
    ) WITHOUT ROWID;";

/// Children first: each parent row would otherwise search all rows that refer to it.
const PER_SNAPSHOT: [(&str, &str); 10] = [
    ("version_analyzers", "snapshot"),
    ("version_sources", "snapshot"),
    ("version_files", "snapshot"),
    ("version_definitions", "snapshot"),
    ("versions", "snapshot"),
    ("gaps", "snapshot"),
    ("edges", "snapshot"),
    ("lookup_rules", "snapshot"),
    ("objects", "snapshot"),
    ("snapshots", "id"),
];

pub(crate) fn store(db: &Connection, id: i64, publication: &Publication) -> Result<()> {
    db.execute_batch(TABLES)?;
    if let Some(version) = publication.version {
        // The same result again replaces the last one, so that scans without a change do
        // not push out the snapshots that a comparison needs.
        let last: Option<(i64, i64, String)> = db
            .query_row(
                "SELECT snapshot, first, fingerprint FROM versions
                 WHERE snapshot = (SELECT max(id) FROM snapshots WHERE id < ?)",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let same = last.filter(|(_, _, fingerprint)| *fingerprint == version.fingerprint);
        let first = same.as_ref().map_or(id, |(_, first, _)| *first);
        db.execute(
            "INSERT INTO versions VALUES (?, ?, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), ?)",
            params![id, first, version.fingerprint],
        )?;
        insert(db, id, version)?;
        if let Some((old, ..)) = same {
            remove(db, old)?;
        }
    }
    {
        let mut keep = db.prepare("UPDATE analyses SET snapshot = ? WHERE key = ?")?;
        for key in publication.reused {
            keep.execute(params![id, key])?;
        }
        let mut save = db.prepare("INSERT OR REPLACE INTO analyses VALUES (?, ?, ?, ?)")?;
        for saved in publication.analyses {
            save.execute(params![saved.key, id, saved.digest, saved.value])?;
        }
        db.execute("DELETE FROM analyses WHERE snapshot <> ?", [id])?;
    }
    let old: Vec<i64> = db
        .prepare("SELECT id FROM snapshots ORDER BY id DESC LIMIT -1 OFFSET ?")?
        .query_map([KEPT as i64], |r| r.get(0))?
        .collect::<Result<_>>()?;
    old.into_iter().try_for_each(|id| remove(db, id))
}

fn insert(db: &Connection, id: i64, version: &Version) -> Result<()> {
    let mut add = db.prepare("INSERT INTO version_analyzers VALUES (?, ?, ?)")?;
    for (language, identity) in &version.analyzers {
        add.execute(params![id, language, identity])?;
    }
    let mut add = db.prepare("INSERT INTO version_sources VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    for (position, s) in version.sources.iter().enumerate() {
        let uncommitted = s.uncommitted.map(|n| n as i64);
        add.execute(params![
            id,
            position as i64,
            s.id,
            s.alias,
            s.location,
            s.database,
            s.repository,
            s.commit,
            uncommitted
        ])?;
    }
    let mut add = db.prepare("INSERT INTO version_files VALUES (?, ?, ?, ?, ?, ?, ?)")?;
    for f in &version.files {
        add.execute(params![
            id,
            f.source,
            f.file,
            f.language,
            f.hash,
            f.surroundings,
            f.problem
        ])?;
    }
    let mut add = db.prepare("INSERT INTO version_definitions VALUES (?, ?, ?, ?, ?, ?, ?)")?;
    for d in &version.definitions {
        add.execute(params![
            id, d.object, d.source, d.file, d.line, d.content, d.partial
        ])?;
    }
    Ok(())
}

fn remove(db: &Connection, id: i64) -> Result<()> {
    for (table, column) in PER_SNAPSHOT {
        db.execute(&format!("DELETE FROM {table} WHERE {column} = ?"), [id])?;
    }
    Ok(())
}

fn has_versions(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='versions')",
        [],
        |row| row.get(0),
    )
}

fn read_only(root: &Path) -> Result<Option<Connection>> {
    let index = root.join(STATE_DIR).join("index.db");
    if matches!(index.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Ok(None);
    }
    connect(root, OpenFlags::SQLITE_OPEN_READ_ONLY).map(Some)
}

/// The kept snapshots, oldest first. Empty before the first scan.
pub fn history(root: &Path) -> Result<Vec<SnapshotInfo>> {
    match read_only(root)? {
        Some(db) => list(&*db.unchecked_transaction()?),
        None => Ok(Vec::new()),
    }
}

fn list(db: &Connection) -> Result<Vec<SnapshotInfo>> {
    let sql = if has_versions(db)? {
        "SELECT id, coalesce(first, id), created
         FROM snapshots LEFT JOIN versions ON snapshot = id ORDER BY id"
    } else {
        "SELECT id, id, NULL FROM snapshots ORDER BY id"
    };
    let row = |r: &rusqlite::Row| {
        Ok(SnapshotInfo {
            id: r.get(0)?,
            first: r.get(1)?,
            created: r.get(2)?,
        })
    };
    db.prepare(sql)?.query_map([], row)?.collect()
}

/// The last snapshot, or the one with this ID or that replaced it unchanged.
pub fn snapshot(root: &Path, id: Option<i64>) -> Result<Option<Snapshot>> {
    let Some(db) = read_only(root)? else {
        return Ok(None);
    };
    let db = db.unchecked_transaction()?;
    let mut all = list(&db)?.into_iter().rev();
    let Some(info) = all.find(|s| id.is_none_or(|id| s.first <= id && id <= s.id)) else {
        return Ok(None);
    };
    Ok(Some(Snapshot {
        version: version(&db, info.id)?,
        graph: load(&db, info.id)?,
        info,
    }))
}

/// What the last snapshot was made from, without its graph.
pub fn latest_version(root: &Path) -> Result<Option<(SnapshotInfo, Option<Version>)>> {
    let (mut history, latest) = history_with_latest(root)?;
    Ok(history.pop().map(|info| (info, latest)))
}

/// Retained snapshots and the inputs of the last one, from one SQLite read
/// transaction. A concurrent publication cannot change the previous snapshot
/// between selecting the history and reading the latest version.
pub fn history_with_latest(root: &Path) -> Result<(Vec<SnapshotInfo>, Option<Version>)> {
    let Some(db) = read_only(root)? else {
        return Ok((Vec::new(), None));
    };
    let db = db.unchecked_transaction()?;
    let history = list(&db)?;
    let latest = match history.last() {
        Some(info) => version(&db, info.id)?,
        None => None,
    };
    Ok((history, latest))
}

fn version(db: &Connection, id: i64) -> Result<Option<Version>> {
    if !has_versions(db)? {
        return Ok(None);
    }
    let sql = "SELECT fingerprint FROM versions WHERE snapshot = ?";
    let Some(fingerprint) = db.query_row(sql, [id], |r| r.get(0)).optional()? else {
        return Ok(None);
    };
    let analyzers = db
        .prepare("SELECT language, identity FROM version_analyzers WHERE snapshot = ?")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    let sources = db
        .prepare(
            "SELECT id, alias, location, bound, repository, revision, uncommitted
             FROM version_sources WHERE snapshot = ? ORDER BY position",
        )?
        .query_map([id], |r| {
            Ok(SourceVersion {
                id: r.get(0)?,
                alias: r.get(1)?,
                location: r.get(2)?,
                database: r.get(3)?,
                repository: r.get(4)?,
                commit: r.get(5)?,
                uncommitted: r.get::<_, Option<i64>>(6)?.map(|n| n as usize),
            })
        })?
        .collect::<Result<_>>()?;
    let files = db
        .prepare(
            "SELECT source, file, language, hash, surroundings, problem
             FROM version_files WHERE snapshot = ? ORDER BY rowid",
        )?
        .query_map([id], |r| {
            Ok(FileVersion {
                source: r.get(0)?,
                file: r.get(1)?,
                language: r.get(2)?,
                hash: r.get(3)?,
                surroundings: r.get(4)?,
                problem: r.get(5)?,
            })
        })?
        .collect::<Result<_>>()?;
    let definitions = db
        .prepare(
            "SELECT object, source, file, line, content, partial
             FROM version_definitions WHERE snapshot = ? ORDER BY rowid",
        )?
        .query_map([id], |r| {
            Ok(DefinedAt {
                object: r.get(0)?,
                source: r.get(1)?,
                file: r.get(2)?,
                line: r.get(3)?,
                content: r.get(4)?,
                partial: r.get(5)?,
            })
        })?
        .collect::<Result<_>>()?;
    Ok(Some(Version {
        fingerprint,
        analyzers,
        sources,
        files,
        definitions,
    }))
}

/// Saved analyses. Whatever cannot be read counts as not saved.
pub struct Analyses(Option<Connection>);

impl Analyses {
    pub fn open(root: &Path) -> Self {
        Self(read_only(root).ok().flatten())
    }

    /// Never finds anything.
    pub fn none() -> Self {
        Self(None)
    }

    pub fn get(&self, key: &str) -> Option<Saved> {
        let mut query = self
            .0
            .as_ref()?
            .prepare("SELECT digest, value FROM analyses WHERE key = ?")
            .ok()?;
        let row = |r: &rusqlite::Row| {
            Ok(Saved {
                key: key.to_owned(),
                digest: r.get(0)?,
                value: r.get(1)?,
            })
        };
        query.query_row([key], row).ok()
    }
}

/// Whether the content of the database is broken, so that trying again cannot help. nex
/// only stores what fits together, so a violated constraint comes from earlier rows.
pub fn is_damaged(error: &Error) -> bool {
    let code = error.sqlite_error_code();
    matches!(
        code,
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::ConstraintViolation)
    ) || matches!(
        error,
        Error::FromSqlConversionFailure(..)
            | Error::IntegralValueOutOfRange(..)
            | Error::InvalidColumnType(..)
            | Error::Utf8Error(..)
    )
}

/// Whether the reason is outside of the database: another process uses it, the disk is full,
/// or it may not be read or written.
pub fn is_temporary(error: &Error) -> bool {
    let code = error.sqlite_error_code();
    let unknown = matches!(code, None | Some(ErrorCode::Unknown));
    !unknown && !is_damaged(error)
}

/// Read everything once. The result tells whether all rows are intact and fit together.
fn is_intact(root: &Path) -> Result<bool> {
    let db = connect(root, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let answer: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    Ok(answer == "ok" && !db.prepare("PRAGMA foreign_key_check")?.exists([])?)
}

/// Move a broken database to `.nex/index.db.damaged` and return true. Another process may
/// have done that already, so look again first and leave an intact one alone.
pub fn set_aside(root: &Path) -> io::Result<bool> {
    let state = root.join(STATE_DIR);
    let _lock = Lock::acquire(&state.join("config.lock"))?;
    match is_intact(root) {
        Ok(true) => return Ok(false),
        Err(error) if !is_damaged(&error) => return Err(io::Error::other(error)),
        _ => {}
    }
    for sidecar in ["index.db-wal", "index.db-shm"] {
        match fs::remove_file(state.join(sidecar)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    fs::rename(state.join("index.db"), state.join("index.db.damaged"))?;
    Ok(true)
}
