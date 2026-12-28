use nex_store::{
    history, initialize, is_damaged, is_temporary, latest, latest_version, publish,
    publish_version, read, set_aside, snapshot, Analyses, DefinedAt, Edge, FileVersion, Gap, Graph,
    Object, Publication, Saved, SourceVersion, Version, KEPT,
};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::{env, fs, process};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn folder(name: &str) -> Folder {
    let folder = Folder(env::temp_dir().join(format!("nex-versions-{name}-{}", process::id())));
    fs::create_dir(&folder.0).unwrap();
    initialize(&folder.0).unwrap();
    folder
}

fn graph(name: &str) -> Graph {
    let object = Object::code("local", "demo", "method", name);
    Graph {
        edges: vec![Edge {
            from: object.id(),
            to: object.id(),
            kind: "CALLS".into(),
            file: "a.demo".into(),
            line: 1,
        }],
        objects: vec![object],
        gaps: vec![],
    }
}

fn version(name: &str) -> Version {
    let hash = Some(name.to_owned());
    Version {
        fingerprint: name.into(),
        analyzers: [("demo".to_owned(), "1".to_owned())].into(),
        sources: vec![SourceVersion {
            id: "local".into(),
            alias: "local".into(),
            location: "x".into(),
            database: None,
            repository: "git".into(),
            commit: hash.clone(),
            uncommitted: Some(2),
        }],
        files: vec![FileVersion {
            source: "local".into(),
            file: "a.demo".into(),
            language: "demo".into(),
            hash: hash.clone(),
            surroundings: None,
            problem: Some("parse_error".into()),
        }],
        definitions: vec![DefinedAt {
            object: "x".into(),
            source: "local".into(),
            file: "a.demo".into(),
            line: 3,
            content: hash,
            partial: true,
        }],
    }
}

fn save(root: &Path, name: &str, reused: &[&str], analyses: &[&str]) -> i64 {
    let reused: Vec<_> = reused.iter().map(|k| (*k).to_owned()).collect();
    let saved = |key: &&str| Saved {
        key: (*key).into(),
        digest: "d".into(),
        value: "v".into(),
    };
    let publication = Publication {
        graph: &graph(name),
        version: Some(&version(name)),
        reused: &reused,
        analyses: &analyses.iter().map(saved).collect::<Vec<_>>(),
    };
    publish_version(root, &publication, || false)
        .unwrap()
        .unwrap()
}

fn rows(root: &Path) -> Vec<(String, i64)> {
    let db = Connection::open(root.join(".nex/index.db")).unwrap();
    let mut names = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    let names: Vec<String> = names
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let count = |name: String| {
        let sql = format!("SELECT count(*) FROM {name}");
        let count = db.query_row(&sql, [], |r| r.get(0)).unwrap();
        (name, count)
    };
    names.into_iter().map(count).collect()
}

#[test]
fn repeated_results_count_once_and_old_snapshots_are_removed() {
    let folder = folder("kept");
    let root = &folder.0;
    assert!(history(root).unwrap().is_empty());
    assert!(snapshot(root, None).unwrap().is_none());
    assert!(latest_version(root).unwrap().is_none());

    for _ in 0..3 {
        save(root, "a", &[], &[]);
    }
    save(root, "b", &[], &[]);
    let kept = history(root).unwrap();
    let ids: Vec<_> = kept.iter().map(|s| (s.first, s.id)).collect();
    assert_eq!(ids, [(1, 3), (4, 4)]);
    assert!(kept[0].created.as_ref().unwrap().ends_with('Z'));
    for id in 1..=3 {
        let found = snapshot(root, Some(id)).unwrap().unwrap();
        assert_eq!((found.info.id, found.version), (3, Some(version("a"))));
        assert_eq!(found.graph, graph("a"));
    }
    assert!(snapshot(root, Some(5)).unwrap().is_none());
    assert!(snapshot(root, Some(0)).unwrap().is_none());

    // The same as an earlier one, but not as the last one, is a snapshot of its own.
    save(root, "a", &[], &[]);
    assert_eq!(history(root).unwrap().len(), 3);

    for i in 0..2 * KEPT {
        save(root, &format!("n{i}"), &[], &[]);
    }
    let before = rows(root);
    assert_eq!(history(root).unwrap().len(), KEPT);
    assert!(read(root, 3).is_err());
    save(root, "last", &[], &[]);
    assert_eq!(rows(root), before, "tables grow");
    assert_eq!(latest(root).unwrap().1, graph("last"));
}

#[test]
fn analyses_stay_as_long_as_the_last_snapshot_uses_them() {
    let folder = folder("analyses");
    let root = &folder.0;
    let found = |keys: &[&str]| -> Vec<bool> {
        let saved = Analyses::open(root);
        keys.iter().map(|key| saved.get(key).is_some()).collect()
    };
    assert_eq!(found(&["a"]), [false]);
    save(root, "a", &[], &["a", "b"]);
    save(root, "b", &["a", "gone"], &["c"]);
    assert_eq!(found(&["a", "b", "c", "gone"]), [true, false, true, false]);

    // A cancelled scan changes nothing, wherever it stops.
    let publication = Publication {
        graph: &graph("x"),
        version: Some(&version("x")),
        reused: &[],
        analyses: &[],
    };
    for step in 1..=4 {
        let mut calls = 0;
        let cancel = || {
            calls += 1;
            calls == step
        };
        assert_eq!(publish_version(root, &publication, cancel).unwrap(), None);
        assert_eq!(found(&["a", "c"]), [true, true]);
        assert_eq!(latest(root).unwrap().0, 2);
    }
}

/// The tables of the first releases of the index, before versions existed.
const OLD_INDEX: &str = "
    CREATE TABLE snapshots (id INTEGER PRIMARY KEY);
    CREATE TABLE objects (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        id TEXT NOT NULL, source TEXT NOT NULL, language TEXT NOT NULL,
        kind TEXT NOT NULL, database_kind TEXT NOT NULL, db_name TEXT NOT NULL,
        schema_name TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (snapshot, id));
    CREATE TABLE edges (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        src TEXT NOT NULL, dst TEXT NOT NULL, kind TEXT NOT NULL,
        file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0),
        FOREIGN KEY (snapshot, src) REFERENCES objects(snapshot, id),
        FOREIGN KEY (snapshot, dst) REFERENCES objects(snapshot, id));
    CREATE TABLE gaps (
        snapshot INTEGER NOT NULL REFERENCES snapshots(id),
        src TEXT NOT NULL, reference TEXT NOT NULL,
        file TEXT NOT NULL, line INTEGER NOT NULL CHECK (line > 0),
        FOREIGN KEY (snapshot, src) REFERENCES objects(snapshot, id));
    INSERT INTO snapshots DEFAULT VALUES;
    INSERT INTO objects VALUES (1, 'local:demo:method::::old', 'local', 'demo', 'method', '', '', '', 'old');
    INSERT INTO gaps VALUES (1, 'local:demo:method::::old', 'ambiguous: a may be b or c', 'a.demo', 2);";

#[test]
fn an_index_of_an_older_nex_is_readable_and_grows() {
    let folder = folder("old");
    let root = &folder.0;
    let db = Connection::open(root.join(".nex/index.db")).unwrap();
    db.execute_batch(OLD_INDEX).unwrap();
    drop(db);
    assert_eq!(latest(root).unwrap().1.objects[0].name, "old");
    let old = snapshot(root, None).unwrap().unwrap();
    // It has no table for them.
    assert_eq!(old.graph.gaps[0].reference, "ambiguous: a may be b or c");
    assert!(old.graph.gaps[0].candidates.is_empty());
    assert!(old.version.is_none() && old.info.created.is_none());
    assert!(latest_version(root).unwrap().unwrap().1.is_none());
    assert!(Analyses::open(root).get("a").is_none());

    assert_eq!(save(root, "a", &[], &["a"]), 2);
    // An older nex can still add its snapshots, which have no version.
    assert_eq!(publish(root, &graph("b"), || false).unwrap(), Some(3));
    assert!(latest_version(root).unwrap().unwrap().1.is_none());
    save(root, "b", &[], &[]);
    let known: Vec<_> = history(root)
        .unwrap()
        .iter()
        .map(|s| s.created.is_some())
        .collect();
    assert_eq!(known, [false, true, false, true]);
    let old = read(root, 1).unwrap();
    assert_eq!(old.objects[0].name, "old");
    assert!(old.gaps[0].candidates.is_empty());
    for i in 0..KEPT {
        save(root, &format!("n{i}"), &[], &[]);
    }
    assert!(read(root, 1).is_err());
}

/// An older nex cleans up every table that it knows, with foreign keys on.
#[test]
fn an_older_nex_can_remove_snapshots_with_candidates() {
    let folder = folder("candidates");
    let root = &folder.0;
    let mut graph = graph("a");
    let id = graph.objects[0].id();
    graph.gaps.push(Gap {
        from: id.clone(),
        reference: "ambiguous: a".into(),
        file: "a.demo".into(),
        line: 1,
        candidates: vec![id],
    });
    publish(root, &graph, || false).unwrap();
    let db = Connection::open(root.join(".nex/index.db")).unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys = ON; DELETE FROM gaps; DELETE FROM edges;
         DELETE FROM lookup_rules; DELETE FROM objects; DELETE FROM snapshots;",
    )
    .unwrap();
    let left = "SELECT count(*) FROM gap_candidates";
    let left: i64 = db.query_row(left, [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

#[test]
fn only_a_broken_index_is_set_aside() {
    let folder = folder("aside");
    let root = &folder.0;
    save(root, "a", &[], &[]);
    // Another process already replaced it.
    assert!(!set_aside(root).unwrap());
    assert_eq!(latest(root).unwrap().1, graph("a"));

    let index = root.join(".nex/index.db");
    fs::write(&index, "not a database, whatever its name says").unwrap();
    assert!(is_damaged(&latest(root).unwrap_err()));
    assert!(set_aside(root).unwrap());
    assert!(!index.exists());
    assert_eq!(save(root, "b", &[], &[]), 1);
}

/// A lock, a full disk or missing rights go away again. The index must survive them.
#[test]
fn only_errors_of_the_content_count_as_damage() {
    use rusqlite::{ffi, Error};
    let error = |code| Error::SqliteFailure(ffi::Error::new(code), None);
    for code in [
        ffi::SQLITE_BUSY,
        ffi::SQLITE_LOCKED,
        ffi::SQLITE_FULL,
        ffi::SQLITE_PERM,
        ffi::SQLITE_READONLY,
        ffi::SQLITE_CANTOPEN,
        ffi::SQLITE_IOERR,
        ffi::SQLITE_NOMEM,
    ] {
        assert!(
            !is_damaged(&error(code)) && is_temporary(&error(code)),
            "{code}"
        );
    }
    for code in [
        ffi::SQLITE_CORRUPT,
        ffi::SQLITE_NOTADB,
        ffi::SQLITE_CONSTRAINT,
    ] {
        assert!(
            is_damaged(&error(code)) && !is_temporary(&error(code)),
            "{code}"
        );
    }
    // Neither is certain, so nex only tells what to do.
    let unknown = error(ffi::SQLITE_ERROR);
    assert!(!is_damaged(&unknown) && !is_temporary(&unknown));

    let folder = folder("locked");
    let root = &folder.0;
    save(root, "a", &[], &[]);
    let other = Connection::open(root.join(".nex/index.db")).unwrap();
    other
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE; PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE",
        )
        .unwrap();
    assert!(is_temporary(&latest(root).unwrap_err()));
    assert!(set_aside(root).is_err());
    drop(other);
    assert_eq!(latest(root).unwrap().1, graph("a"));
}
