use crate::{Edge, Gap, Graph, STATE_DIR};
use rusqlite::{params, Connection, Error, OpenFlags, Result};
use std::path::Path;

fn connect(root: &Path, flags: OpenFlags) -> Result<Connection> {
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

/// Append a complete graph. Returning None indicates cancellation and rollback.
pub fn publish(
    root: &Path,
    graph: &Graph,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<i64>> {
    if cancelled() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let mut db = connect(root, flags)?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS snapshots (id INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS edges (
             snapshot INTEGER NOT NULL REFERENCES snapshots(id),
             src TEXT NOT NULL, dst TEXT NOT NULL, kind TEXT NOT NULL,
             file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0)
         );
         CREATE INDEX IF NOT EXISTS edge_snap ON edges(snapshot);
         CREATE TABLE IF NOT EXISTS gaps (
             snapshot INTEGER NOT NULL REFERENCES snapshots(id),
             src TEXT NOT NULL, reference TEXT NOT NULL,
             file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0)
         );
         CREATE INDEX IF NOT EXISTS gap_snap ON gaps(snapshot);
         INSERT INTO snapshots DEFAULT VALUES;",
    )?;
    let id = tx.last_insert_rowid();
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
        for gap in &graph.gaps {
            if cancelled() {
                return Ok(None);
            }
            insert.execute(params![id, gap.from, gap.reference, gap.file, gap.line])?;
        }
    }
    if cancelled() {
        return Ok(None);
    }
    tx.commit()?;
    Ok(Some(id))
}

/// The ID pins both queries to the same committed version, even during publication.
pub fn latest(root: &Path) -> Result<(i64, Graph)> {
    let db = connect(root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let sql = "SELECT id FROM snapshots ORDER BY id DESC LIMIT 1";
    let id = db.query_row(sql, [], |r| r.get(0))?;
    Ok((id, load(&db, id)?))
}

pub fn read(root: &Path, id: i64) -> Result<Graph> {
    let db = connect(root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.query_row("SELECT id FROM snapshots WHERE id = ?", [id], |_| Ok(()))?;
    load(&db, id)
}

fn load(db: &Connection, id: i64) -> Result<Graph> {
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
    let gaps = gaps
        .query_map([id], |r| {
            Ok(Gap {
                from: r.get(0)?,
                reference: r.get(1)?,
                file: r.get(2)?,
                line: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    Ok(Graph { edges, gaps })
}
