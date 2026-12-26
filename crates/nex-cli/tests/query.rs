use nex_core::{init, publish, Edge, Gap, Graph, Object};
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
    let a = Object::code("demo", "cs", "method", "a");
    let b = Object::code("demo", "cs", "method", "b");
    let c = Object::code("demo", "sql", "table", "c");
    let graph = Graph {
        edges: vec![
            Edge {
                from: a.id(),
                to: b.id(),
                kind: "CALLS".into(),
                file: "Demo.cs".into(),
                line: 8,
            },
            Edge {
                from: b.id(),
                to: c.id(),
                kind: "READS".into(),
                file: "Demo.sql".into(),
                line: 5,
            },
        ],
        gaps: vec![Gap {
            from: a.id(),
            reference: "unknown".into(),
            file: "Demo.cs".into(),
            line: 9,
        }],
        objects: vec![a, b, c],
    };
    publish(&root, &graph, || false).unwrap().unwrap();

    let first = "1\tdemo:cs:method::::a\tCALLS\tdemo:cs:method::::b\tDemo.cs:8\n";
    let second = "2\tdemo:cs:method::::b\tREADS\tdemo:sql:table::::c\tDemo.sql:5\n";
    assert_eq!(cli(&["deps", "a"]).stdout, first.as_bytes());
    let refs = cli(&["refs", "c", "--depth", "2"]);
    assert!(refs.status.success());
    let expected = concat!(
        "1\tdemo:cs:method::::b\tREADS\tdemo:sql:table::::c\tDemo.sql:5\n",
        "2\tdemo:cs:method::::a\tCALLS\tdemo:cs:method::::b\tDemo.cs:8\n"
    );
    assert_eq!(refs.stdout, expected.as_bytes());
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

#[test]
fn database_lookup_uses_snapshot_rules_and_workspace_alias() {
    struct Rules(bool);
    impl nex_core::DatabaseRules for Rules {
        fn kind(&self) -> &str {
            "sqlserver"
        }
        fn default_schema(&self) -> &str {
            if self.0 {
                "dbo"
            } else {
                "Sales"
            }
        }
        fn normalize(&self, s: &str) -> String {
            if self.0 {
                s.to_lowercase()
            } else {
                s.into()
            }
        }
    }
    let root = env::temp_dir().join(format!("nex-db-query-{}", process::id()));
    fs::create_dir(&root).unwrap();
    init(&root, &[]).unwrap();
    fs::write(
        root.join(".nex/config.toml"),
        r#"version = 1
[[sources]]
id = "src:1"
alias = "db"
path = "db"
"#,
    )
    .unwrap();
    let graph = Graph {
        objects: vec![
            Object::database("src:1", &Rules(true), "demo", None, "table", "Orders"),
            Object::database("src:1", &Rules(false), "demo", None, "table", "Items"),
            Object::database(
                "src:1",
                &Rules(true),
                "demo",
                Some("other"),
                "table",
                "Orders",
            ),
            Object::database("src:1", &Rules(true), "demo", None, "table", "Order.Lines"),
            Object::database("src:1", &Rules(true), "demo", None, "table", "a::b]c"),
        ],
        ..Graph::default()
    };
    publish(&root, &graph, || false).unwrap().unwrap();
    let found = |key: &str| {
        Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(&root)
            .args(["refs", key])
            .output()
            .unwrap()
            .status
            .success()
    };
    for key in [
        "Orders",
        "orders",
        "dbo.Orders",
        "db::DBO.Orders",
        "src:1::Orders",
        "db::Items",
        "other.Orders",
        "[dbo].[Orders]",
        "db::[DBO].[orders]",
        "[Orders]",
        r#""dbo"."Orders""#,
        "[Order.Lines]",
        "dbo.[Order.Lines]",
        "db::[dbo].[order.lines]",
        "dbo.[a::b]]c]",
    ] {
        assert!(found(key), "{key}");
    }
    for key in [
        "db::items",
        "missing::Orders",
        "dbo.Items",
        "dbo.Order.Lines",
        "[dbo.Orders]",
        "[dbo",
    ] {
        assert!(!found(key), "{key}");
    }
    fs::remove_dir_all(root).unwrap();
}
