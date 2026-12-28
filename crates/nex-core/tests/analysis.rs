use nex_core::{init, latest_graph, Analyzer, DatabaseRules, Edge, Gap, Graph, Object, Query};
use std::path::Path;
use std::{env, fs, io, process};

struct Rules {
    engine: &'static str,
    schema: &'static str,
    lowercase: bool,
}

impl DatabaseRules for Rules {
    fn kind(&self) -> &str {
        self.engine
    }

    fn default_schema(&self) -> &str {
        self.schema
    }

    fn normalize(&self, name: &str) -> String {
        if self.lowercase {
            name.to_lowercase()
        } else {
            name.into()
        }
    }
}

#[derive(Clone)]
struct Example {
    caller: Object,
    target: Object,
    file: &'static str,
}

impl Analyzer for Example {
    fn run(&self, _: &Path) -> io::Result<Graph> {
        Ok(Graph {
            objects: vec![self.caller.clone(), self.target.clone()],
            edges: vec![Edge {
                from: self.caller.id(),
                to: self.target.id(),
                kind: "READS".into(),
                file: self.file.into(),
                line: 8,
            }],
            gaps: vec![Gap {
                from: self.caller.id(),
                reference: "dynamic".into(),
                file: self.file.into(),
                line: 9,
                candidates: vec![],
            }],
        })
    }
}

struct Failed;

impl Analyzer for Failed {
    fn run(&self, _: &Path) -> io::Result<Graph> {
        Err(io::Error::other("synthetic failure"))
    }
}

#[test]
fn given_two_languages_and_engines_when_published_then_refs_keep_namespaces_separate() {
    let root = env::temp_dir().join(format!("nex-analysis-{}", process::id()));
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join(".git")).unwrap();
    let strict = Rules {
        engine: "sqlserver",
        schema: "sales",
        lowercase: false,
    };
    let folded = Rules {
        engine: "postgresql",
        schema: "public",
        lowercase: true,
    };
    let table = |rules: &dyn DatabaseRules, schema: Option<&str>, name: &str| {
        Object::database("db", rules, "demo", schema, "table", name)
    };
    let a = table(&strict, None, "orders");
    let b = table(&folded, Some("Sales"), "Orders");
    assert_eq!(a.schema, "sales");
    assert_eq!(b.schema, a.schema);
    assert_eq!(b.name, a.name);
    assert_ne!(a.id(), b.id());
    assert_ne!(a, table(&strict, None, "Orders"));
    assert_eq!(b, table(&folded, Some("sales"), "orders"));
    assert_eq!(table(&folded, None, "Orders").schema, "public");

    let cs = Example {
        caller: Object::code("app", "csharp", "method", "fetch"),
        target: a,
        file: "Demo.cs",
    };
    let py = Example {
        caller: Object::code("app", "python", "function", "fetch"),
        target: b,
        file: "demo.py",
    };
    init(&root, &[&cs, &py]).unwrap();
    let graph = latest_graph(&root).unwrap();
    assert_eq!(graph.objects.len(), 4);
    assert_eq!(graph.gaps.len(), 2);
    let query = Query::new(&graph);
    for example in [&cs, &py] {
        assert!(graph.objects.contains(&example.target));
        let refs = query.refs(&example.target.id(), 3);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].edge.from, example.caller.id());
        assert_eq!(refs[0].edge.file, example.file);
        assert_eq!(refs[0].edge.line, 8);
    }

    // Analyzers that disagree on the default schema still share one object.
    let mut other = Example {
        caller: Object::code("app", "csharp", "method", "other"),
        ..cs.clone()
    };
    let dbo = Rules {
        engine: "sqlserver",
        schema: "dbo",
        lowercase: false,
    };
    other.target = table(&dbo, Some("sales"), "orders");
    init(&root, &[&cs, &other]).unwrap();
    let shared = latest_graph(&root).unwrap();
    assert_eq!(shared.objects.len(), 3);
    assert_eq!(Query::new(&shared).refs(&other.target.id(), 1).len(), 2);

    assert!(init(&root, &[&cs, &Failed]).is_err());
    assert_eq!(latest_graph(&root).unwrap(), shared);
    fs::remove_dir_all(root).unwrap();
}
