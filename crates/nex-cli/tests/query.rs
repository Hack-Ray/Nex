use nex_core::{init, publish, Edge, Gap, Graph};
use std::process::{self, Command};
use std::{env, fs};

#[test]
fn given_published_graph_when_querying_from_child_then_show_only_resolved_evidence() {
    let root = env::temp_dir().join(format!("nex-query-{}", process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    let child = root.join("src");
    fs::create_dir(&child).unwrap();
    init(&root, &[]).unwrap();
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(&child)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!cli(&["deps", "a"]).status.success());
    let graph = Graph {
        edges: vec![
            Edge {
                from: "a".into(),
                to: "b".into(),
                kind: "CALLS".into(),
                file: "Demo.cs".into(),
                line: 8,
            },
            Edge {
                from: "b".into(),
                to: "c".into(),
                kind: "READS".into(),
                file: "Demo.sql".into(),
                line: 5,
            },
        ],
        gaps: vec![Gap {
            from: "a".into(),
            reference: "unknown".into(),
            file: "Demo.cs".into(),
            line: 9,
        }],
    };
    publish(&root, &graph, || false).unwrap().unwrap();

    let first = "1\ta\tCALLS\tb\tDemo.cs:8\n";
    let second = "2\tb\tREADS\tc\tDemo.sql:5\n";
    assert_eq!(cli(&["deps", "a"]).stdout, first.as_bytes());
    let refs = cli(&["refs", "c", "--depth", "2"]);
    assert!(refs.status.success());
    assert_eq!(
        refs.stdout,
        b"1\tb\tREADS\tc\tDemo.sql:5\n2\ta\tCALLS\tb\tDemo.cs:8\n"
    );
    for command in ["path", "explain"] {
        assert!(!cli(&[command, "a", "c", "--depth", "1"]).status.success());
        let out = cli(&[command, "a", "c"]);
        assert!(out.status.success());
        assert_eq!(out.stdout, format!("{first}{second}").as_bytes());
    }
    assert!(!cli(&["refs", "c", "--depth", "-1"]).status.success());
    assert!(!cli(&["path", "a", "unknown"]).status.success());
    fs::remove_dir_all(root).unwrap();
}
