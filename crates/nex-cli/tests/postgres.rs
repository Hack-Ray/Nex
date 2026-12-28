//! From scripts to answers for a PostgreSQL source. Nothing here needs .NET or a server.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const TABLES: &str = "CREATE TABLE orders (id integer PRIMARY KEY, total numeric);
CREATE TABLE \"Orders\" (id integer);
CREATE VIEW open_orders AS
  SELECT id FROM orders;
";

const SAVE_ORDER: &str = "CREATE FUNCTION order_tax(total numeric) RETURNS numeric
LANGUAGE sql AS $$ SELECT round(total * 0.05, 2) $$;

CREATE FUNCTION save_order(p_id integer, p_total numeric) RETURNS void
LANGUAGE plpgsql AS $body$
BEGIN
  -- INSERT INTO nothing
  INSERT INTO Orders (id, total)
  VALUES (p_id, p_total + order_tax(p_total));
END;
$body$;

CREATE PROCEDURE submit_order(p_id integer)
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM save_order(p_id, 10);
  CALL archive_order(p_id);
  EXECUTE 'DELETE FROM ' || quote_ident(p_id::text);
END;
$$;
";

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    /// `app` is the workspace, and `db` a source next to it.
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let sandbox = Self(env::temp_dir().join(format!("nex-pg-cli-{}-{id}", process::id())));
        fs::create_dir_all(sandbox.0.join("app")).unwrap();
        fs::create_dir_all(sandbox.0.join("db")).unwrap();
        sandbox.write("db/tables.sql", TABLES);
        sandbox.write("db/save_order.sql", SAVE_ORDER);
        sandbox.ok(&["init"]);
        sandbox
    }

    fn postgres() -> Self {
        let sandbox = Self::new();
        let add = "add ../db --as db --database postgres --allow-external";
        sandbox.ok(&add.split(' ').collect::<Vec<_>>());
        sandbox
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nex"))
            .env_remove("NEX_SQL_WORKER")
            .env_remove("NEX_CSHARP_WORKER")
            .current_dir(self.0.join("app"))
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

    fn error(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8(out.stderr).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }

    /// `<user> <relation> <used> <place>` without what is the same everywhere.
    fn relations(&self, args: &[&str]) -> Vec<String> {
        let short = |id: &str| {
            let parts: Vec<_> = id.split(':').collect();
            format!("{}.{}", parts[5], parts[6])
        };
        let line = |line: &str| {
            let parts: Vec<_> = line.split('\t').collect();
            let (from, to) = (short(parts[1]), short(parts[3]));
            format!("{from} {} {to} {}", parts[2], parts[4])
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
fn a_table_leads_to_the_line_of_the_function_that_writes_it() {
    let sandbox = Sandbox::postgres();
    assert_eq!(
        sandbox.gaps(),
        [
            "save_order.sql:17 not_found: archive_order",
            "save_order.sql:18 dynamic_sql: EXECUTE of a text that is put together at run time",
        ]
    );
    let writes = "public.save_order(integer,numeric) WRITES public.orders save_order.sql:8";
    let reads = "public.open_orders READS public.orders tables.sql:4";
    for name in [
        "orders",
        "ORDERS",
        "db::public.Orders",
        "db::\"public\".orders",
    ] {
        assert_eq!(
            sandbox.relations(&["refs", name]),
            [writes, reads],
            "{name}"
        );
    }
    assert!(sandbox
        .relations(&["refs", "db::public.\"Orders\""])
        .is_empty());
    assert!(sandbox
        .error(&["refs", "\"ORDERS\""])
        .contains("unknown object"));

    let calls = [
        "public.submit_order(integer) EXECUTES public.save_order(integer,numeric) save_order.sql:16",
    ];
    for name in [
        "save_order",
        "db::Save_Order",
        "db::public.save_order(integer,numeric)",
        "public.save_order(integer, numeric)",
        "public.\"save_order\"(integer,numeric)",
    ] {
        assert_eq!(sandbox.relations(&["refs", name]), calls, "{name}");
    }
    assert!(!sandbox
        .run(&["refs", "save_order(integer)"])
        .status
        .success());
    // round() and quote_ident() belong to PostgreSQL.
    assert_eq!(
        sandbox.relations(&["deps", "save_order"]),
        [
            "public.save_order(integer,numeric) EXECUTES public.order_tax(numeric) save_order.sql:9",
            writes
        ]
    );
    assert!(sandbox.ok(&["deps", "order_tax"]).is_empty());
}

#[test]
fn a_source_tells_its_database() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["add", "../db", "--as", "db", "--allow-external"]);
    // As before: without a word about it, scripts are for SQL Server.
    let text = sandbox.ok(&["scan"]);
    assert!(text.contains("tsql  2 not analyzed"), "{text}");
    let config = || fs::read_to_string(sandbox.0.join("app/.nex/config.toml")).unwrap();
    let usual = config();
    assert!(!usual.contains("database_kind"));
    assert!(
        !sandbox.ok(&["sources"]).contains("sql"),
        "only what is unusual"
    );
    assert!(sandbox.ok(&["status"]).contains(": current"));

    let again = ["add", "../db", "--as", "db", "--database", "postgresql"];
    let error = sandbox.error(&again);
    assert!(error.contains("nex database db postgresql"), "{error}");
    let changed = sandbox.ok(&["database", "db", "PostgreSQL"]);
    assert!(changed.starts_with("Changed db  ") && changed.contains("[postgresql]"));
    assert!(sandbox
        .ok(&["database", "db", "postgres"])
        .starts_with("Unchanged db"));
    assert!(sandbox.ok(&again).starts_with("Unchanged db"));
    let status = sandbox.ok(&["status"]);
    assert!(status.contains("db  [postgresql]  current"), "{status}");
    assert!(
        status.contains("The sources or bindings changed"),
        "{status}"
    );
    assert!(sandbox.ok(&["scan"]).contains("db  2 files analyzed"));
    assert!(sandbox.ok(&["status"]).contains(": current"));

    // The project itself, and back again.
    sandbox.write("app/own.sql", "CREATE TABLE own (id int);");
    sandbox.ok(&["database", "local", "postgres"]);
    let list = sandbox.json(&["sources", "--json"]);
    let kinds: Vec<_> = list["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["database_kind"])
        .collect();
    assert_eq!(kinds, ["postgresql", "postgresql"]);
    sandbox.ok(&["scan"]);
    assert!(sandbox.ok(&["refs", "local::own"]).is_empty());
    sandbox.ok(&["database", "local", "sqlserver"]);
    sandbox.ok(&["database", "db", "sqlserver"]);
    assert_eq!(config(), usual);

    for (args, code) in [
        (&["database", "db", "oracle"][..], "sqlserver or postgresql"),
        (&["database", "nope", "postgres"], "no source named"),
        (&["database", "db"], "wrong number of values"),
        (
            &["scan", "--database", "postgres"],
            "does not apply to scan",
        ),
        (
            &["add", "../db", "--as", "x", "--database"],
            "--database needs a kind",
        ),
    ] {
        let error = sandbox.error(args);
        assert!(error.contains(code), "{error}");
    }
    sandbox.write(
        "app/.nex/config.toml",
        "version = 1\ndatabase_kind = \"oracle\"\n",
    );
    assert!(sandbox
        .error(&["sources"])
        .contains("\"oracle\" is not known"));
}

#[test]
fn unclear_names_list_what_they_can_mean() {
    let sandbox = Sandbox::postgres();
    sandbox.write("db/save_order.sql", "");
    sandbox.write("db/tables.sql", "");
    sandbox.write(
        "db/a.sql",
        "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE FUNCTION f(a text) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE FUNCTION f(a int, b int) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE FUNCTION app.g(a int) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE FUNCTION g(a int) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE FUNCTION lower(a app.word) RETURNS int LANGUAGE sql AS 'SELECT 1';
CREATE TABLE app.t (id int);
CREATE TABLE \"Weird Name\".t (id int);
CREATE TABLE u (id int);
CREATE TABLE app.u (id int);
CREATE OR REPLACE FUNCTION public.f(a INT4 = 1) RETURNS int LANGUAGE sql AS 'SELECT 2';
",
    );
    sandbox.write(
        "db/b.sql",
        "SELECT f(1);
SELECT f(1, 2);
SELECT f(1, 2, 3);
SELECT g(1);
SELECT lower('A'), upper('A');
TABLE t;
TABLE u;
SET search_path = app, public;
SELECT g(1);
TABLE t;
TABLE u;
",
    );
    assert_eq!(
        sandbox.gaps(),
        [
            "b.sql:1 ambiguous: f may be db::public.f(integer) or db::public.f(text)",
            "b.sql:3 not_found: f; none of that name takes these 3 arguments",
            "b.sql:4 ambiguous: g may be db::app.g(integer) or db::public.g(integer)",
            "b.sql:5 ambiguous: lower may be db::public.lower(app.word) or no object",
            "b.sql:6 ambiguous: t may be db::\"Weird Name\".t or db::app.t",
            "b.sql:7 ambiguous: u may be db::app.u or db::public.u",
        ]
    );
    for (name, line, unclear) in [
        ("public.f(integer,integer)", "b.sql:2", [].as_slice()),
        ("app.g", "b.sql:9", &["b.sql:4\t2"]),
        ("app.t", "b.sql:10", &["b.sql:6\t2"]),
        ("app.u", "b.sql:11", &["b.sql:7\t2"]),
    ] {
        let text = sandbox.ok(&["refs", name]);
        let (confirmed, possible) = split(&text);
        assert!(confirmed.last().unwrap().ends_with(line), "{name}: {text}");
        assert_eq!(possible, unclear, "{name}");
    }
    let text = sandbox.ok(&["refs", "db::\"Weird Name\".t"]);
    assert_eq!(split(&text), (vec![], vec!["b.sql:6\t2"]));
    let error = sandbox.error(&["refs", "f"]);
    assert!(error.contains("ambiguous object") && error.contains("f(integer,integer)"));
}

/// Splits what `nex refs` prints into the confirmed lines and the places of possible users.
fn split(text: &str) -> (Vec<&str>, Vec<&str>) {
    let (possible, confirmed): (Vec<_>, _) = text.lines().partition(|l| l.starts_with("?\t"));
    let place = |line: &'_ str| -> usize { line.match_indices('\t').nth(3).unwrap().0 + 1 };
    let places = possible.into_iter().map(|line| &line[place(line)..]);
    (confirmed, places.collect())
}

#[test]
fn a_table_is_no_temporary_one_after_the_transaction() {
    let sandbox = Sandbox::postgres();
    sandbox.write(
        "db/a.sql",
        "BEGIN;\nCREATE TEMP TABLE orders ON COMMIT DROP AS SELECT 1;\nDELETE FROM orders;\nCOMMIT;\nDELETE FROM orders;\nCREATE FUNCTION g(b boolean) RETURNS void LANGUAGE plpgsql AS $$ BEGIN\n  IF b THEN CREATE TEMP TABLE orders (id int); END IF;\n  DELETE FROM orders;\nEND $$;",
    );
    let gaps = sandbox.gaps();
    let gaps: Vec<_> = gaps.iter().filter(|g| g.starts_with("a.sql")).collect();
    assert_eq!(
        gaps,
        ["a.sql:8 ambiguous: orders may be db::public.orders or no object"]
    );
    let text = sandbox.ok(&["refs", "db::orders"]);
    let (mut writers, possible) = split(&text);
    assert_eq!(possible, ["a.sql:8\t1"]);
    writers.retain(|l| l.contains("a.sql"));
    assert!(
        writers.len() == 1 && writers[0].contains("a.sql:5"),
        "{writers:?}"
    );
}

#[test]
fn set_local_without_begin_is_a_gap_only_if_it_matters() {
    let sandbox = Sandbox::postgres();
    sandbox.write("db/save_order.sql", "");
    sandbox.write("db/tables.sql", "CREATE TABLE orders (id int, total int);\nCREATE TABLE customers (id int);\nCREATE TABLE other.customers (id int);\nCREATE TABLE app.items (id int);\nCREATE TABLE app.lines (id int);\nCREATE TABLE old.lines (id int);\n");
    let script = |schemas: &str| {
        format!("SET LOCAL search_path = {schemas};\nDELETE FROM orders;\nDELETE FROM customers;\nDELETE FROM items;\nDELETE FROM lines;\nDELETE FROM nowhere;\n")
    };
    sandbox.write("db/a.sql", &script("other, public"));
    sandbox.write("db/b.sql", &script("other"));
    sandbox.write("db/c.sql", &script("app, public"));
    sandbox.write("db/d.sql", &format!("BEGIN; {}", script("app, public")));
    sandbox.write(
        "db/e.sql",
        "SET LOCAL search_path = app;\nCREATE TABLE made (id int);\nDELETE FROM made;\nALTER TABLE items ADD x int REFERENCES public.orders;\n",
    );
    sandbox.write("db/f.sql", "SET LOCAL search_path = other;\nALTER TABLE customers ADD x int;\nSET search_path = app;\nSET LOCAL search_path TO DEFAULT;\nDELETE FROM items;\n");
    let gaps = sandbox.gaps();
    assert_eq!(
        gaps,
        sandbox.gaps(),
        "a second scan uses what the first one saved"
    );
    let of = |file: &str| -> Vec<_> {
        let all = gaps.iter().filter_map(|g| g.strip_prefix(file));
        all.map(str::to_owned).collect()
    };
    let customers = ":3 ambiguous: customers may be db::other.customers or db::public.customers";
    let lost = "or an object that is not known";
    let a = of("a.sql");
    assert_eq!(a[0], customers, "{a:?}");
    assert!(!a.iter().any(|g| g.starts_with(":2 ")), "{a:?}");
    let b = of("b.sql");
    assert_eq!(
        b[0],
        format!(":2 ambiguous: orders may be db::public.orders {lost}")
    );
    assert_eq!(b[1], customers);
    let c = of("c.sql");
    assert_eq!(c.len(), 2, "{c:?}");
    assert_eq!(
        c[0],
        ":5 ambiguous: lines may be db::app.lines or db::old.lines"
    );
    assert!(c[1].starts_with(":6 not_found: "), "{c:?}");
    let d = of("d.sql");
    assert_eq!(d.len(), 1, "{d:?}");
    let e = of("e.sql");
    assert!(
        e.len() == 1 && e[0].starts_with(":2 unknown_schema: made "),
        "{e:?}"
    );
    assert_eq!(of("f.sql"), [customers.replace(":3", ":2")]);

    let users = |name: &str, is_possible: bool| -> Vec<_> {
        let all = sandbox.relations(&["refs", name]).into_iter();
        let all = all.filter(|l| l.contains(" POSSIBLE ") == is_possible);
        all.map(|l| l.rsplit(' ').next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(users("db::orders", true), ["b.sql:2"]);
    for (name, expected) in [
        (
            "db::orders",
            ["a.sql:2", "c.sql:2", "d.sql:2", "e.sql:4"].as_slice(),
        ),
        ("db::public.customers", &["c.sql:3", "d.sql:3"]),
        ("db::other.customers", &[]),
        (
            "db::app.items",
            &["c.sql:4", "d.sql:4", "e.sql:4", "f.sql:5"],
        ),
        ("db::app.made", &["e.sql:3"]),
    ] {
        let found = users(name, false);
        for place in expected {
            assert!(found.contains(&(*place).to_owned()), "{name}: {found:?}");
        }
        assert!(
            !found.iter().any(|p| p.starts_with('b')),
            "{name}: {found:?}"
        );
        assert!(
            !expected.is_empty() || found.is_empty(),
            "{name}: {found:?}"
        );
        let confirmed = |place: &String| found.contains(place);
        assert!(!users(name, true).iter().any(confirmed), "{name}");
    }
}

#[test]
fn incremental_and_complete_scans_agree() {
    let sandbox = Sandbox::postgres();
    sandbox.ok(&["scan"]);
    sandbox.write("db/more.sql", "CREATE FUNCTION archive_order(a int) RETURNS void LANGUAGE sql AS 'DELETE FROM orders';\nCREATE PROCEDURE archive_order(a int, b int = 0) LANGUAGE sql AS 'TRUNCATE orders';");
    let mut quick = sandbox.json(&["scan", "--json"]);
    assert_eq!(quick["analyzers"][1]["reused"], 2);
    let quick_refs = sandbox.ok(&["refs", "orders", "--depth", "9"]);
    let mut full = sandbox.json(&["scan", "--full", "--json"]);
    assert_eq!(full["analyzers"][1]["analyzed"], 3);
    assert_eq!(sandbox.ok(&["refs", "orders", "--depth", "9"]), quick_refs);
    assert!(quick_refs.contains("save_order.sql:17"), "{quick_refs}");
    for report in [&mut quick, &mut full] {
        report.as_object_mut().unwrap().remove("analyzers");
        report["snapshot"] = Value::Null;
    }
    assert_eq!(quick, full);
}

#[test]
fn impact_shows_who_uses_what_changed() {
    let sandbox = Sandbox::postgres();
    sandbox.ok(&["scan"]);
    // Comments and white space are no change, also in a body.
    let same = SAVE_ORDER.replace("-- INSERT INTO nothing", "/* x */\n\n");
    sandbox.write("db/save_order.sql", &same);
    let impact = || sandbox.json(&["impact", "--json"]);
    let changes = |report: &Value| -> Vec<String> {
        let change = |c: &Value| {
            let part = |key: &str| c[key].as_str().unwrap_or_default().to_owned();
            format!("{} {}", part("change"), part("name"))
        };
        let changes = report["changes"].as_array().unwrap();
        changes.iter().map(change).collect()
    };
    let report = impact();
    assert_eq!(changes(&report), Vec::<String>::new(), "{report}");
    assert_eq!(report["complete"], true);

    let changed = SAVE_ORDER.replace("p_total + order_tax(p_total)", "p_total")
        + "CREATE FUNCTION save_order(p_id bigint) RETURNS void LANGUAGE sql AS '';\n";
    sandbox.write("db/save_order.sql", &changed);
    sandbox.write(
        "db/tables.sql",
        &TABLES.replace("VIEW open_orders", "VIEW all_orders"),
    );
    let report = impact();
    assert_eq!(
        changes(&report),
        [
            "deleted db::public.open_orders",
            "modified db::public.save_order(integer,numeric)",
            "added db::public.all_orders",
            "added db::public.save_order(bigint)",
        ]
    );
    let text = sandbox.ok(&["impact"]);
    assert!(
        text.contains(
            "db::public.submit_order(integer)  EXECUTES db::public.save_order(integer,numeric)"
        ),
        "{text}"
    );
    sandbox.ok(&["scan"]);

    // Another kind of database is a change of the settings, not of all objects.
    sandbox.ok(&["database", "db", "sqlserver"]);
    let report = impact();
    assert_eq!(changes(&report), Vec::<String>::new(), "{report}");
    assert_eq!(report["complete"], false);
    let codes: Vec<_> = report["unconfirmed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"database_kind_changed"), "{codes:?}");
}

#[test]
fn a_dump_with_mistakes_still_gives_the_rest_and_no_secret() {
    let sandbox = Sandbox::postgres();
    sandbox.write("db/tables.sql", "\u{feff}\\restrict k\r\nSELECT pg_catalog.set_config('search_path', '', false);\r\nCREATE ROLE x PASSWORD 'secret-1' SUPER DUPER;\r\nCREATE TABLE public.orders (id integer);\r\nCOPY public.orders (id) FROM stdin;\r\n1\r\n\\.\r\nALTER TABLE public.orders OWNER TO x;\r\n");
    let gaps = sandbox.gaps();
    assert_eq!(
        gaps.last().unwrap(),
        "tables.sql:3 parse_error: syntax error; this statement is not analyzed"
    );
    assert_eq!(gaps.len(), 3);
    let refs = sandbox.relations(&["refs", "orders"]);
    assert!(refs[0].ends_with("save_order.sql:8"), "{refs:?}");
    for file in fs::read_dir(sandbox.0.join("app/.nex")).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(8).any(|w| w == b"secret-1"));
    }
}

#[test]
fn set_local_compares_candidates_in_the_connected_database() {
    let sandbox = Sandbox::postgres();
    sandbox.write("db/save_order.sql", "");
    sandbox.write(
        "db/shop.sql",
        "\\connect shop\nCREATE TABLE app.cc(id int);\nSET LOCAL search_path = app, public;\nDELETE FROM cc;\n",
    );
    assert_eq!(sandbox.gaps(), Vec::<String>::new());
    let writers = sandbox.ok(&["refs", "db::app.cc"]);
    assert!(
        writers.contains("WRITES") && writers.contains("shop.sql:4"),
        "{writers}"
    );

    // With two tables the readings really do differ, even within one database.
    sandbox.write(
        "db/other.sql",
        "\\connect shop\nCREATE TABLE public.cc(id int);\n",
    );
    assert_eq!(
        sandbox.gaps(),
        ["shop.sql:4 ambiguous: shop..cc may be db::app.cc in shop or db::public.cc in shop"]
    );
    let text = sandbox.ok(&["refs", "db::app.cc"]);
    assert_eq!(split(&text), (vec![], vec!["shop.sql:4\t2"]));
}

#[test]
fn set_local_leaves_trigger_and_rule_schemas_to_their_table() {
    let sandbox = Sandbox::postgres();
    sandbox.write("db/tables.sql", "CREATE TABLE public.orders(id int);");
    sandbox.write(
        "db/save_order.sql",
        "SET LOCAL search_path = app, public;\nCREATE TRIGGER t AFTER INSERT ON orders EXECUTE FUNCTION public.audit();\nCREATE RULE r AS ON DELETE TO orders DO NOTHING;",
    );
    sandbox.write(
        "db/audit.sql",
        "CREATE FUNCTION audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$;",
    );
    assert_eq!(sandbox.gaps(), Vec::<String>::new());
    let relations = sandbox.relations(&["refs", "db::public.orders"]);
    for expected in [
        "public.t on orders FIRES_ON public.orders save_order.sql:2",
        "public.r on orders FIRES_ON public.orders save_order.sql:3",
    ] {
        assert!(relations.iter().any(|r| r == expected), "{relations:?}");
    }

    sandbox.write("db/other.sql", "CREATE TABLE app.orders(id int);");
    let detail = "ambiguous: orders may be db::app.orders or db::public.orders";
    assert_eq!(
        sandbox.gaps(),
        [
            format!("save_order.sql:2 {detail}"),
            format!("save_order.sql:3 {detail}"),
        ]
    );
}

/// Their details are cut at the same place, so nobody can tell the two calls apart.
#[test]
fn gaps_that_read_the_same_are_one_with_all_candidates() {
    let sandbox = Sandbox::postgres();
    let name = "recalculate_every_monthly_customer_balance_total";
    let optional = ["bigint", "boolean", "date", "inet"].map(|t| format!("a {t}, b int DEFAULT 0"));
    let others = ["a uuid", "a uuid, b text", "a uuid, b xml"].map(str::to_owned);
    let one = |parameters: String| {
        format!(
            "CREATE FUNCTION {name}({parameters}) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;\n"
        )
    };
    let functions: String = optional.into_iter().chain(others).map(one).collect();
    sandbox.write("db/functions.sql", &functions);
    let call = format!("SELECT {name}(a), {name}(a, b) FROM (SELECT 1) z;");
    sandbox.write("db/calls.sql", &call);
    let gaps = sandbox.gaps();
    let calls: Vec<_> = gaps.iter().filter(|g| g.starts_with("calls.sql")).collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    // One fits only the first call, and two only the second.
    for parameters in ["bigint,integer", "uuid", "uuid,text", "uuid,xml"] {
        let text = sandbox.ok(&["refs", &format!("db::{name}({parameters})")]);
        assert_eq!(split(&text), (vec![], vec!["calls.sql:1\t7"]), "{text}");
    }
}
