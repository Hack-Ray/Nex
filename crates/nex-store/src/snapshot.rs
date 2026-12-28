use crate::version::{self, Publication};
use crate::{Edge, Gap, Graph, Object, STATE_DIR};
use rusqlite::{params, Connection, Error, OpenFlags, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

/// Another scan can hold the write lock while it stores a large graph.
const PATIENCE: Duration = Duration::from_secs(60);

pub(crate) fn connect(root: &Path, flags: OpenFlags) -> Result<Connection> {
    let root = root
        .canonicalize()
        .map_err(|_| Error::InvalidPath(root.into()))?;
    let state = root.join(STATE_DIR);
    if root
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".xscanner"))
        || !state.symlink_metadata().is_ok_and(|m| m.is_dir())
    {
        return Err(Error::InvalidPath(state));
    }
    Connection::open_with_flags(
        state.join("index.db"),
        flags | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
}

/// One row per ID. Analyzers may disagree about how to look up the same object; then
/// only what all of them confirm is kept, so an unqualified name cannot pick the wrong one.
fn merge(objects: &[Object]) -> BTreeMap<String, (&Object, &str, bool)> {
    let mut merged = BTreeMap::new();
    for object in objects {
        let (_, schema, folds) =
            merged
                .entry(object.id())
                .or_insert((object, object.default_schema.as_str(), true));
        if *schema != object.default_schema {
            *schema = "";
        }
        *folds &= object.folds_case;
    }
    merged
}

/// Append a complete graph. Returning None indicates cancellation and rollback.
pub fn publish(root: &Path, graph: &Graph, cancelled: impl FnMut() -> bool) -> Result<Option<i64>> {
    let publication = Publication {
        graph,
        version: None,
        reused: &[],
        analyses: &[],
    };
    publish_version(root, &publication, cancelled)
}

/// Like [`publish`], with what the graph was made from. All of it, the reusable analyses
/// and the removal of old snapshots become visible in one step.
pub fn publish_version(
    root: &Path,
    publication: &Publication,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<i64>> {
    let graph = publication.graph;
    if cancelled() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let mut db = connect(root, flags)?;
    db.busy_timeout(PATIENCE)?;
    // Overwrite removed rows: an earlier nex may have saved more than this one does.
    db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;")?;
    // Spill uncommitted pages to the WAL, never over the last committed graph.
    // Check the returned mode: SQLite can decline a journal mode change.
    let mode: String = db.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::InvalidQuery);
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS snapshots (id INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS objects (
             snapshot INTEGER NOT NULL REFERENCES snapshots(id),
             id TEXT NOT NULL, source TEXT NOT NULL, language TEXT NOT NULL,
             kind TEXT NOT NULL, database_kind TEXT NOT NULL, db_name TEXT NOT NULL,
             schema_name TEXT NOT NULL, name TEXT NOT NULL,
             PRIMARY KEY (snapshot, id)
         );
         CREATE TABLE IF NOT EXISTS lookup_rules (
             snapshot INTEGER NOT NULL, id TEXT NOT NULL,
             default_schema TEXT NOT NULL, folds_case INTEGER NOT NULL,
             PRIMARY KEY (snapshot, id),
             FOREIGN KEY (snapshot, id) REFERENCES objects(snapshot, id)
         );
         CREATE TABLE IF NOT EXISTS edges (
             snapshot INTEGER NOT NULL REFERENCES snapshots(id),
             src TEXT NOT NULL, dst TEXT NOT NULL, kind TEXT NOT NULL,
             file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0),
             FOREIGN KEY (snapshot, src) REFERENCES objects(snapshot, id),
             FOREIGN KEY (snapshot, dst) REFERENCES objects(snapshot, id)
         );
         CREATE INDEX IF NOT EXISTS edge_snap ON edges(snapshot);
         CREATE TABLE IF NOT EXISTS gaps (
             snapshot INTEGER NOT NULL REFERENCES snapshots(id),
             src TEXT NOT NULL, reference TEXT NOT NULL,
             file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0),
             FOREIGN KEY (snapshot, src) REFERENCES objects(snapshot, id)
         );
         CREATE INDEX IF NOT EXISTS gap_snap ON gaps(snapshot);
         -- An older nex does not know this table, but still removes objects.
         CREATE TABLE IF NOT EXISTS gap_candidates (
             snapshot INTEGER NOT NULL, object TEXT NOT NULL,
             src TEXT NOT NULL, reference TEXT NOT NULL,
             file TEXT NOT NULL, line INTEGER NOT NULL,
             PRIMARY KEY (snapshot, object, src, reference, file, line),
             FOREIGN KEY (snapshot, object) REFERENCES objects(snapshot, id) ON DELETE CASCADE
         ) WITHOUT ROWID;
         INSERT INTO snapshots DEFAULT VALUES;",
    )?;
    let id = tx.last_insert_rowid();
    {
        let sql = "INSERT INTO objects VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)";
        let mut insert = tx.prepare(sql)?;
        let mut rules = tx.prepare("INSERT INTO lookup_rules VALUES (?, ?, ?, ?)")?;
        for (key, (object, default_schema, folds_case)) in merge(&graph.objects) {
            if cancelled() {
                return Ok(None);
            }
            insert.execute(params![
                id,
                key,
                object.source,
                object.language,
                object.kind,
                object.database_kind,
                object.database,
                object.schema,
                object.name,
            ])?;
            if !object.database_kind.is_empty() {
                rules.execute(params![id, key, default_schema, folds_case])?;
            }
        }
    }
    {
        let mut insert = tx.prepare("INSERT INTO edges VALUES (?, ?, ?, ?, ?, ?)")?;
        for e in &graph.edges {
            if cancelled() {
                return Ok(None);
            }
            insert.execute(params![id, e.from, e.to, e.kind, e.file, e.line])?;
        }
    }
    {
        let mut insert = tx.prepare("INSERT INTO gaps VALUES (?, ?, ?, ?, ?)")?;
        let sql = "INSERT OR IGNORE INTO gap_candidates VALUES (?, ?, ?, ?, ?, ?)";
        let mut candidate = tx.prepare(sql)?;
        for gap in &graph.gaps {
            if cancelled() {
                return Ok(None);
            }
            insert.execute(params![id, gap.from, gap.reference, gap.file, gap.line])?;
            for object in &gap.candidates {
                let (from, reference) = (&gap.from, &gap.reference);
                candidate.execute(params![id, object, from, reference, gap.file, gap.line])?;
            }
        }
    }
    version::store(&tx, id, publication)?;
    if cancelled() {
        return Ok(None);
    }
    tx.commit()?;
    Ok(Some(id))
}

/// The ID pins all queries to the same committed version, even during publication.
/// As with read(), SQLite may need to create WAL sidecars. On read-only media
/// keep the matching readable -wal and -shm files with the database.
pub fn latest(root: &Path) -> Result<(i64, Graph)> {
    let db = connect(root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // A scan may remove this snapshot between two statements outside of a transaction.
    let db = db.unchecked_transaction()?;
    let sql = "SELECT id FROM snapshots ORDER BY id DESC LIMIT 1";
    let id = db.query_row(sql, [], |r| r.get(0))?;
    Ok((id, load(&db, id)?))
}

pub fn read(root: &Path, id: i64) -> Result<Graph> {
    let db = connect(root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let db = db.unchecked_transaction()?;
    db.query_row("SELECT id FROM snapshots WHERE id = ?", [id], |_| Ok(()))?;
    load(&db, id)
}

pub(crate) fn has_table(db: &Connection, name: &str) -> Result<bool> {
    let sql = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?)";
    db.query_row(sql, [name], |row| row.get(0))
}

/// The object with the gap, the reference, the file and the line.
type Place = (String, String, String, u32);

/// By gap. Empty for a snapshot of a nex that did not store them.
fn candidates(db: &Connection, id: i64) -> Result<HashMap<Place, Vec<String>>> {
    let mut all: HashMap<Place, Vec<String>> = HashMap::new();
    if !has_table(db, "gap_candidates")? {
        return Ok(all);
    }
    let sql = "SELECT src, reference, file, line, object FROM gap_candidates
               WHERE snapshot = ? ORDER BY object";
    let mut rows = db.prepare(sql)?;
    let mut rows = rows.query([id])?;
    while let Some(r) = rows.next()? {
        let place = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
        all.entry(place).or_default().push(r.get(4)?);
    }
    Ok(all)
}

pub(crate) fn load(db: &Connection, id: i64) -> Result<Graph> {
    // Older snapshots have no persisted lookup rules. Keep exact matching for
    // unknown engines and use the original SQL Server defaults for legacy data.
    let sql = if has_table(db, "lookup_rules")? {
        "SELECT source, language, kind, database_kind, db_name, schema_name, name,
                default_schema, folds_case
         FROM objects LEFT JOIN lookup_rules USING(snapshot, id)
         WHERE snapshot = ? ORDER BY objects.id"
    } else {
        "SELECT source, language, kind, database_kind, db_name, schema_name, name, NULL, NULL
         FROM objects WHERE snapshot = ? ORDER BY id"
    };
    let mut objects = db.prepare(sql)?;
    let objects = objects
        .query_map([id], |r| {
            let database_kind: String = r.get(3)?;
            let legacy_sql = database_kind.eq_ignore_ascii_case("sqlserver");
            Ok(Object {
                source: r.get(0)?,
                language: r.get(1)?,
                kind: r.get(2)?,
                database_kind,
                default_schema: r.get::<_, Option<String>>(7)?.unwrap_or_else(|| {
                    if legacy_sql {
                        "dbo".into()
                    } else {
                        String::new()
                    }
                }),
                folds_case: r.get::<_, Option<bool>>(8)?.unwrap_or(legacy_sql),
                database: r.get(4)?,
                schema: r.get(5)?,
                name: r.get(6)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut edges = db.prepare(
        "SELECT src, dst, kind, file, line FROM edges
         WHERE snapshot = ? ORDER BY src, dst, kind, file, line",
    )?;
    let mut gaps = db.prepare(
        "SELECT src, reference, file, line FROM gaps
         WHERE snapshot = ? ORDER BY src, reference, file, line",
    )?;
    let edges = edges
        .query_map([id], |r| {
            Ok(Edge {
                from: r.get(0)?,
                to: r.get(1)?,
                kind: r.get(2)?,
                file: r.get(3)?,
                line: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut candidates = candidates(db, id)?;
    let gaps = gaps
        .query_map([id], |r| {
            let place: Place = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let candidates = candidates.remove(&place).unwrap_or_default();
            let (from, reference, file, line) = place;
            Ok(Gap {
                from,
                reference,
                file,
                line,
                candidates,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    Ok(Graph {
        objects,
        edges,
        gaps,
    })
}
