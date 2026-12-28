use nex_store::{initialize, latest, publish, read, Edge, Gap, Graph, Object};
use std::{env, fs, process};

#[test]
fn readers_only_observe_complete_snapshots() {
    let root = env::temp_dir().join(format!("nex-snapshots-{}", process::id()));
    fs::create_dir(&root).unwrap();
    initialize(&root).unwrap();
    assert!(latest(&root).is_err());
    assert!(!root.join(".nex/index.db").exists());

    let a = Object::code("demo", "cs", "method", "a");
    let b = Object::code("demo", "cs", "method", "b");
    let first = Graph {
        edges: vec![Edge {
            from: a.id(),
            to: b.id(),
            kind: "CALLS".into(),
            file: "Demo.cs".into(),
            line: 2,
        }],
        gaps: vec![Gap {
            from: b.id(),
            reference: "unknown'".into(),
            file: "Demo.cs".into(),
            line: 3,
            candidates: vec![a.id(), b.id()],
        }],
        objects: vec![a, b],
    };
    let old = publish(&root, &first, || false).unwrap().unwrap();
    let mut next = Graph {
        objects: first.objects.clone(),
        edges: first.edges.clone(),
        gaps: vec![],
    };
    next.edges[0].line = 7;

    // The final cancellation check runs after the edge has been staged.
    let mut checks = 0;
    let cancelled = publish(&root, &next, || {
        checks += 1;
        if checks == 5 {
            assert_eq!(latest(&root).unwrap().0, old);
            return true;
        }
        false
    });
    assert_eq!(cancelled.unwrap(), None);
    assert_eq!(latest(&root).unwrap().0, old);

    next.edges[0].line = 0;
    assert!(publish(&root, &next, || false).is_err());
    assert_eq!(latest(&root).unwrap().0, old);

    next.edges[0].line = 7;
    let new = publish(&root, &next, || false).unwrap().unwrap();
    assert!(new > old);
    assert_eq!(latest(&root).unwrap(), (new, next));
    assert_eq!(read(&root, old).unwrap(), first);
    assert!(read(&root, new + 1).is_err());
    assert!(!root.join(".xscanner").exists());
    fs::remove_dir_all(root).unwrap();
}
