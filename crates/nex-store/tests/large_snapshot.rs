use nex_store::{initialize, latest, publish, read, Edge, Graph, Object, STATE_DIR};
use std::{env, fs, path::Path, process, thread, time::Duration};

const CHILD: &str = "NEX_TEST_SPILL_CHILD";
const ROWS: usize = 32_000;

fn large_graph() -> Graph {
    let obj = Object::code("fixture", "rust", "fn", "visit");
    let edge = Edge {
        from: obj.id(),
        to: obj.id(),
        kind: "CALLS".into(),
        file: "synthetic/".repeat(24),
        line: 1,
    };
    Graph {
        objects: vec![obj],
        edges: vec![edge; ROWS],
        gaps: vec![],
    }
}

fn while_spilling(root: &Path, check: impl Fn()) {
    let graph = large_graph();
    let mut calls = 0;
    let result = publish(root, &graph, || {
        calls += 1;
        if calls != ROWS {
            return false;
        }
        let wal = root.join(STATE_DIR).join("index.db-wal");
        assert!(fs::metadata(wal).unwrap().len() > 2_000_000);
        check();
        true
    });
    assert_eq!(result.unwrap(), None);
}

#[test]
fn large_snapshot_preserves_last_commit() {
    if let Some(dir) = env::var_os(CHILD) {
        let root = Path::new(&dir);
        while_spilling(root, || {
            fs::write(root.join("spilled"), []).unwrap();
            thread::sleep(Duration::from_secs(60));
        });
        return;
    }

    let root = env::temp_dir().join(format!("nex-spill-{}", process::id()));
    fs::create_dir(&root).unwrap();
    initialize(&root).unwrap();
    let old = Graph::default();
    let id = publish(&root, &old, || false).unwrap().unwrap();
    let check = || {
        assert_eq!(latest(&root).unwrap(), (id, Graph::default()));
        assert_eq!(read(&root, id).unwrap(), old);
    };
    while_spilling(&root, || {
        check();
        // With both sidecars present a reader needs no directory writes.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = root.join(STATE_DIR);
            let original = fs::metadata(&dir).unwrap().permissions();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
            check();
            fs::set_permissions(dir, original).unwrap();
        }
    });
    check();

    // Kill a separate writer with dirty pages on disk, bypassing Drop.
    let mut writer = process::Command::new(env::current_exe().unwrap())
        .args(["--exact", "large_snapshot_preserves_last_commit"])
        .env(CHILD, &root)
        .spawn()
        .unwrap();
    let marker = root.join("spilled");
    for _ in 0..1500 {
        if marker.exists() || writer.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    writer.kill().unwrap();
    assert!(!writer.wait().unwrap().success());
    assert!(marker.exists());
    check();
    fs::remove_dir_all(root).unwrap();
}
