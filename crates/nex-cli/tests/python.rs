//! From a table to the callers of a Python service. Nothing here needs Python, .NET or a server.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const SCRIPT: &str = "CREATE TABLE orders (id integer PRIMARY KEY, total numeric);

CREATE FUNCTION save_order(p_id integer, p_total numeric) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO orders (id, total) VALUES (p_id, p_total);
END;
$$;
";

const SERVICE: &str = "import psycopg


class OrderService:
    def __init__(self, conn: psycopg.Connection):
        self.conn = conn

    def save(self, order_id, total):
        with self.conn.cursor() as cur:
            cur.execute(
                \"SELECT save_order(%s, %s)\",
                (order_id, total),
            )

    def report(self, column):
        self.conn.execute(f\"SELECT {column} FROM orders\")
";

const CHECKOUT: &str = "from shop.services import OrderService


def submit(conn, order_id):
    OrderService(conn).save(order_id, 10)
";

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    fn empty() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let sandbox = Self(env::temp_dir().join(format!("nex-py-cli-{}-{id}", process::id())));
        fs::create_dir_all(sandbox.0.join("web")).unwrap();
        sandbox.ok(&["init"]);
        sandbox
    }

    /// The workspace is `web`, whose code calls a package of `server`, which uses `db`.
    fn new() -> Self {
        let sandbox = Self::empty();
        sandbox.write("web/checkout.py", CHECKOUT);
        sandbox.write("server/src/shop/__init__.py", "");
        sandbox.write(
            "server/src/shop/services/__init__.py",
            "from .orders import OrderService\n",
        );
        sandbox.write("server/src/shop/services/orders.py", SERVICE);
        sandbox.write("db/orders.sql", SCRIPT);
        sandbox.ok(&["add", "../server", "--as", "server", "--allow-external"]);
        let add = "add ../db --as db --database postgresql --allow-external";
        sandbox.ok(&add.split(' ').collect::<Vec<_>>());
        sandbox.ok(&["bind", "server", "db"]);
        sandbox
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nex"))
            .env_remove("NEX_SQL_WORKER")
            .env_remove("NEX_CSHARP_WORKER")
            .current_dir(self.0.join("web"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }

    /// `<distance> <user> <relation> <used> <place>` without what is the same everywhere.
    fn relations(&self, args: &[&str]) -> Vec<String> {
        let short = |id: &str| id.rsplit(':').next().unwrap().to_owned();
        let line = |line: &str| {
            let parts: Vec<_> = line.split('\t').collect();
            let (from, to) = (short(parts[1]), short(parts[3]));
            format!("{} {from} {} {to} {}", parts[0], parts[2], parts[4])
        };
        self.ok(args).lines().map(line).collect()
    }

    fn gaps(&self) -> Vec<String> {
        let report = self.json(&["scan", "--json"]);
        let gap = |g: &Value| {
            let text = |key: &str| g[key].as_str().unwrap().to_owned();
            let (file, code, detail) = (text("file"), text("code"), text("detail"));
            format!("{file}:{} {code}: {detail}", g["line"])
        };
        report["gaps"].as_array().unwrap().iter().map(gap).collect()
    }
}

#[test]
fn a_table_leads_to_the_function_the_python_service_and_its_caller() {
    let sandbox = Sandbox::new();
    assert_eq!(
        sandbox.gaps(),
        ["src/shop/services/orders.py:16 dynamic_sql: the text of execute is not constant"]
    );
    let save = "src.shop.services.orders.OrderService.save";
    let chain = [
        "1 save_order(integer,numeric) WRITES orders orders.sql:6".to_owned(),
        format!("2 {save} EXECUTES save_order(integer,numeric) src/shop/services/orders.py:11"),
        format!("3 checkout.submit CALLS {save} checkout.py:5"),
    ];
    assert_eq!(
        sandbox.relations(&["refs", "db::orders", "--depth", "3"]),
        chain
    );
    // The end of a name is enough, and both ends of the way are found.
    assert_eq!(
        sandbox.relations(&["refs", "OrderService.save"]),
        [chain[2].replace("3 ", "1 ")]
    );
    let path = sandbox.relations(&["path", "checkout.submit", "db::orders"]);
    assert_eq!(path.len(), 3);
    let path = sandbox.ok(&["explain", "checkout.submit", "db::orders"]);
    assert!(path.contains("local:python:function::::checkout.submit"));
}

#[test]
fn mapped_models_use_the_binding_of_the_python_service() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "server/src/shop/models.py",
        r#"from django.db import models
from sqlalchemy.orm import DeclarativeBase

class Purchase(models.Model):
    class Meta:
        db_table = "orders"

class Base(DeclarativeBase): pass
class Order(Base):
    __tablename__ = "orders"
"#,
    );
    sandbox.write(
        "server/src/shop/orm.py",
        r#"from .models import Order, Purchase
from sqlalchemy import select
from sqlalchemy.orm import Session

def recent(s: Session):
    return s.scalars(select(Order)).all()

def store():
    Purchase.objects.create(total=10)

def uncertain(s: Session, entity):
    return s.get(entity, 1)
"#,
    );
    let gaps = sandbox.gaps();
    assert!(
        gaps.iter()
            .any(|gap| gap.starts_with("src/shop/orm.py:12 unsupported_database_call:")),
        "{gaps:?}"
    );
    let refs = sandbox.relations(&["refs", "db::orders"]);
    for expected in [
        "1 src.shop.orm.recent READS orders src/shop/orm.py:6",
        "1 src.shop.orm.store WRITES orders src/shop/orm.py:9",
    ] {
        assert!(refs.iter().any(|line| line == expected), "{refs:?}");
    }
}

#[test]
fn a_second_scan_uses_the_analysis_again_and_finds_the_same() {
    let sandbox = Sandbox::new();
    let strip = |mut report: Value| {
        let all = report.as_object_mut().unwrap();
        all.remove("analyzers");
        all.remove("snapshot");
        report
    };
    let used = |report: &Value| {
        let all = report["analyzers"].as_array().unwrap();
        let python = all.iter().find(|a| a["language"] == "python").unwrap();
        (python["analyzed"].as_u64(), python["reused"].as_u64())
    };
    let first = sandbox.json(&["scan", "--json"]);
    assert_eq!(used(&first), (Some(4), Some(0)));
    let second = sandbox.json(&["scan", "--json"]);
    assert_eq!(used(&second), (Some(0), Some(4)));
    assert_eq!(strip(first), strip(second));

    // A constant in one file changes what another one runs.
    sandbox.write("server/src/shop/sql.py", "CLOSE = 'DELETE FROM orders'\n");
    let close = "from shop.sql import CLOSE\nimport psycopg\n\ndef close(conn: psycopg.Connection):\n    conn.execute(CLOSE)\n";
    sandbox.write("server/src/shop/close.py", close);
    sandbox.ok(&["scan"]);
    sandbox.write("server/src/shop/sql.py", "CLOSE = 'SELECT 1'\n");
    let quick = sandbox.json(&["scan", "--json"]);
    let refs = sandbox.ok(&["refs", "db::orders", "--depth", "9"]);
    assert!(!refs.contains("close"), "{refs}");
    let full = sandbox.json(&["scan", "--full", "--json"]);
    assert_eq!(strip(quick), strip(full));
    assert_eq!(sandbox.ok(&["refs", "db::orders", "--depth", "9"]), refs);
}

#[test]
fn a_change_of_the_binding_changes_which_sql_an_unknown_engine_runs() {
    let sandbox = Sandbox::new();
    let text = "from sqlalchemy import text\nfrom sqlalchemy.orm import Session\n\ndef close(db: Session):\n    db.execute(text('DELETE FROM orders WHERE id = :id'), {'id': 1})\n";
    sandbox.write("server/src/shop/close.py", text);
    sandbox.ok(&["scan"]);
    let refs = sandbox.relations(&["refs", "db::orders"]);
    let close = "1 src.shop.close.close WRITES orders src/shop/close.py:5";
    assert!(refs.contains(&close.to_owned()), "{refs:?}");

    // The kind of the bound database is what tells it.
    sandbox.ok(&["database", "db", "sqlserver"]);
    let gap = "src/shop/close.py:5 unknown_database_kind: the program does not show which database runs this SQL";
    assert!(sandbox.gaps().contains(&gap.to_owned()));
    sandbox.ok(&["database", "db", "postgresql"]);
    sandbox.ok(&["scan"]);
    assert_eq!(sandbox.relations(&["refs", "db::orders"]), refs);
}

#[test]
fn impact_and_status_know_python() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["scan"]);
    assert!(sandbox.ok(&["status"]).contains("current"));

    // Comments and empty lines are no change.
    let moved = SERVICE.replace("    def save", "\n    # Stores it.\n    def save");
    sandbox.write("server/src/shop/services/orders.py", &moved);
    assert!(sandbox
        .ok(&["status"])
        .contains("modified  src/shop/services/orders.py"));
    let report = sandbox.json(&["impact", "--json"]);
    assert_eq!(report["changes"], Value::Array(vec![]), "{report}");

    let changed = SERVICE.replace("(order_id, total),", "(order_id, total + 1),");
    sandbox.write("server/src/shop/services/orders.py", &changed);
    let report = sandbox.json(&["impact", "--json"]);
    let changes = report["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{report}");
    assert_eq!(
        (&changes[0]["name"], &changes[0]["change"]),
        (
            &"server::src.shop.services.orders.OrderService.save".into(),
            &"modified".into()
        )
    );
    assert_eq!(report["dependents"][0]["name"], "local::checkout.submit");

    // The caller of a method that is gone comes from the snapshot.
    sandbox.write(
        "server/src/shop/services/orders.py",
        &SERVICE.replace("def save", "def store"),
    );
    let shown = sandbox.ok(&["impact"]);
    assert!(
        shown.contains("deleted  server::src.shop.services.orders.OrderService.save"),
        "{shown}"
    );
    assert!(shown.contains("old  local::checkout.submit  CALLS"));
    // A file that cannot be analyzed deletes nothing.
    sandbox.write("server/src/shop/services/orders.py", "def save(:\n");
    let report = sandbox.json(&["impact", "--json"]);
    let changes = report["changes"].as_array().unwrap();
    assert!(!changes.is_empty());
    assert!(
        changes.iter().all(|c| c["change"] == "unconfirmed"),
        "{report}"
    );
}

#[test]
fn a_project_without_python_has_the_same_report_as_before() {
    let sandbox = Sandbox::empty();
    sandbox.ok(&["database", "local", "postgresql"]);
    sandbox.write("web/orders.sql", SCRIPT);
    let report = sandbox.json(&["scan", "--json"]);
    let all = report["analyzers"].as_array().unwrap();
    let languages: Vec<_> = all
        .iter()
        .map(|a| a["language"].as_str().unwrap())
        .collect();
    assert_eq!(languages, ["tsql", "pgsql", "csharp"]);
    let status = sandbox.ok(&["status"]);
    assert!(status.contains("current"), "{status}");
}

#[test]
fn installed_packages_are_not_part_of_the_project() {
    let sandbox = Sandbox::empty();
    sandbox.write("web/app.py", "def run():\n    pass\n");
    let library = "import psycopg\npsycopg.connect().execute('DELETE FROM orders')\n";
    sandbox.write("web/my env/pyvenv.cfg", "home = /usr/bin\n");
    sandbox.write("web/my env/lib/python3.12/a.py", library);
    sandbox.write("web/lib/python3.12/site-packages/b.py", library);
    sandbox.write("web/.tox/c.py", library);
    // Its name alone does not make a folder an environment.
    sandbox.write("web/venv/d.py", "def run():\n    pass\n");
    // Other languages keep what they had.
    sandbox.write("web/my env/tables.sql", "SELECT 1");
    let report = sandbox.json(&["scan", "--json"]);
    assert_eq!(report["sources"][0]["files"], 2, "{report}");
    assert_eq!(report["skipped"][".py"], 3);
    let gaps = report["gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["code"], "no_analyzer");
    let status = sandbox.ok(&["status"]);
    assert!(status.contains("current"), "{status}");
}

#[test]
fn an_environment_that_is_a_source_itself_is_analyzed() {
    let sandbox = Sandbox::empty();
    sandbox.write("web/pyvenv.cfg", "home = /usr/bin\n");
    sandbox.write("web/tool.py", "def run():\n    pass\n");
    // The installed packages in it still belong to somebody else.
    sandbox.write("web/lib/python3.12/site-packages/b.py", "x = 1\n");
    let report = sandbox.json(&["scan", "--json"]);
    assert_eq!(report["sources"][0]["files"], 1, "{report}");
    assert_eq!(report["skipped"][".py"], 1);
}
