//! PostgreSQL needs no worker, so these always run.

use nex_analyzers::PostgreSqlAnalyzer;
use nex_core::analysis::{validate, Analysis, SourceAnalyzer, Unit};
use nex_core::contract;

fn analyze_with(texts: &[&str], parameters: &str) -> Vec<Analysis> {
    let unit = |text: &&str| Unit {
        file: "sample.sql".into(),
        text: (*text).into(),
        parameters: parameters.into(),
        ..Unit::default()
    };
    let units: Vec<_> = texts.iter().map(unit).collect();
    let results = PostgreSqlAnalyzer.analyze(&units).unwrap();
    validate(&PostgreSqlAnalyzer, &units, &results).unwrap();
    results
}

fn analyze(text: &str) -> Analysis {
    analyze_with(&[text], "").remove(0)
}

/// `<line> <owner> <what>`, sorted, where definitions have no owner. Functions show their
/// parameters, and calls the number of arguments. After `or` are the other schemas that are
/// possible.
fn describe(result: &Analysis) -> Vec<String> {
    let join = |database: &Option<String>, schemas: &[String], name: &str| {
        let database = database.iter().map(|d| format!("{d}/")).collect::<String>();
        let schemas = match schemas {
            [] => String::new(),
            all => format!("{}.", all.join("|")),
        };
        format!("{database}{schemas}{name}")
    };
    let owner = |from: Option<usize>| {
        from.map_or("-".into(), |index| result.definitions[index].name.clone())
    };
    let other = |schemas: &Option<Vec<String>>| {
        let schemas = schemas.as_ref().map(|all| all.join("|"));
        schemas.map_or(String::new(), |all| format!(" <or {all}>"))
    };
    let mut lines: Vec<(u32, String)> = Vec::new();
    for d in &result.definitions {
        assert!(d.content.is_some(), "{} has no hash", d.name);
        let schema: Vec<_> = d.schema.iter().cloned().collect();
        let verb = if d.partial { "change" } else { "define" };
        let types = d
            .overload
            .as_ref()
            .map(|o| format!("({})", o.types.join(",")));
        let name = join(&d.database, &schema, &d.name) + &types.unwrap_or_default();
        let inside = d.from.map(|_| owner(d.from) + " ").unwrap_or_default();
        let other = other(&d.otherwise);
        lines.push((d.line, format!("{inside}{verb} {} {name}{other}", d.kind)));
    }
    for r in &result.references {
        let name = join(&r.database, &r.schemas, &r.name);
        let maybe = if r.uncertain { "maybe " } else { "" };
        let count = r.arguments.as_ref().map(|a| format!("/{}", a.count));
        let count = count.unwrap_or_default();
        let other = other(&r.otherwise);
        let text = format!("{} {maybe}{} {name}{count}{other}", owner(r.from), r.kind);
        lines.push((r.line, text));
    }
    for f in &result.findings {
        lines.push((f.line, format!("{} ? {}", owner(f.from), f.code)));
    }
    lines.sort();
    let print = |(line, text)| format!("{line} {text}");
    lines.into_iter().map(print).collect()
}

/// Each case is a script and all that must be found in it.
#[track_caller]
fn expect(cases: &[(&str, &[&str])]) {
    let texts: Vec<_> = cases.iter().map(|(text, _)| *text).collect();
    let mut failed = Vec::new();
    for ((text, expected), result) in cases.iter().zip(analyze_with(&texts, "")) {
        let found = describe(&result);
        if found != *expected {
            failed.push(format!(
                "{text}\n  found {found:#?}\n  expected {expected:#?}"
            ));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// The body of a PL/pgSQL function `f` that starts on line 2.
fn body(text: &str) -> String {
    format!("CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS $$\n{text}\n$$;")
}

/// All that is found in such a body.
#[track_caller]
fn expect_body(cases: &[(&str, &[&str])]) {
    let mut failed = Vec::new();
    for (text, expected) in cases {
        let found = describe(&analyze(&body(text)));
        let found: Vec<_> = found
            .iter()
            .filter(|l| *l != "1 define function f()")
            .collect();
        if found != *expected {
            failed.push(format!(
                "{text}\n  found {found:#?}\n  expected {expected:#?}"
            ));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

#[test]
fn passes_the_contract() {
    contract::check(
        &PostgreSqlAnalyzer,
        &contract::Samples {
            valid: "CREATE FUNCTION save_order(id int) RETURNS void LANGUAGE plpgsql AS $$\nBEGIN\n  UPDATE orders\n  SET total = 1;\n  EXECUTE id;\nEND\n$$;\nSET search_path = a;",
            broken: "SELECT login('nex_contract_secret') FROM WHERE;",
        },
    );
    for broken in [
        "SELECT 'nex_contract_secret",
        "\\connect postgres://u:nex_contract_secret@h/d",
        "DO LANGUAGE plpgsql 'BEGIN x := ''nex_contract_secret'' ''; END'",
    ] {
        contract::check(
            &PostgreSqlAnalyzer,
            &contract::Samples {
                valid: "TABLE a",
                broken,
            },
        );
    }
}

#[test]
fn definitions_of_every_kind() {
    expect(&[
        (
            "CREATE TABLE sales.orders (id int, customer_id int\n REFERENCES customers(id), tax numeric DEFAULT get_tax(1),\n CHECK (is_valid(id)));\nALTER TABLE ONLY orders ADD\n CONSTRAINT fk FOREIGN KEY (id) REFERENCES sales.\"Other Table\" (id);\nALTER TABLE orders OWNER TO me;\nCREATE TABLE copy (LIKE orders);",
            &[
                "1 define table sales.orders",
                "2 orders EXECUTES get_tax/1",
                "2 orders REFERENCES customers",
                "3 orders EXECUTES is_valid/1",
                "4 change table orders",
                "5 orders REFERENCES sales.Other Table",
                "7 copy REFERENCES orders",
                "7 define table copy",
            ],
        ),
        (
            "CREATE VIEW v AS SELECT * FROM a;\nCREATE OR REPLACE VIEW s.v AS SELECT 1;\nCREATE MATERIALIZED VIEW m AS SELECT * FROM b;\nREFRESH MATERIALIZED VIEW m;\nCREATE TABLE t AS SELECT * FROM c;\nSELECT * INTO u FROM d;\nCREATE RECURSIVE VIEW r (n) AS SELECT 1 UNION SELECT n FROM r;",
            &[
                "1 define view v",
                "1 v READS a",
                "2 define view s.v",
                "3 define view m",
                "3 m READS b",
                "4 - WRITES m",
                "5 define table t",
                "5 t READS c",
                "6 - READS d",
                "6 define table u",
                "7 define view r",
            ],
        ),
        (
            "CREATE TABLE m (d date) PARTITION BY RANGE (d);\nCREATE TABLE m1 PARTITION OF m FOR VALUES FROM ('2020-01-01') TO ('2021-01-01');\nCREATE TABLE c () INHERITS (p);\nALTER TABLE m ATTACH PARTITION m2 DEFAULT;\nALTER TABLE x INHERIT y;\nCREATE FOREIGN TABLE f (a int) SERVER s;",
            &[
                "1 define table m",
                "2 define table m1",
                "2 m1 INHERITS m",
                "3 c INHERITS p",
                "3 define table c",
                "4 change table m",
                "4 change table m2",
                "4 m2 INHERITS m",
                "5 change table x",
                "5 x INHERITS y",
                "6 define table f",
            ],
        ),
        (
            "CREATE TRIGGER t AFTER INSERT ON s.orders FOR EACH ROW WHEN (NEW.x > 1)\n EXECUTE FUNCTION audit();\nCREATE RULE r AS ON DELETE TO orders DO ALSO (INSERT INTO log VALUES (1); DELETE FROM old);\nCREATE EVENT TRIGGER e ON ddl_command_end EXECUTE FUNCTION s.audit();\nCREATE AGGREGATE total(int) (SFUNC = add_one, STYPE = int);",
            &[
                "1 define trigger s.t on orders",
                "1 t on orders EXECUTES audit/0",
                "1 t on orders FIRES_ON s.orders",
                "3 define rule r on orders",
                "3 r on orders FIRES_ON orders",
                "3 r on orders WRITES log",
                "3 r on orders WRITES old",
                "4 - EXECUTES s.audit/0",
                "5 define aggregate total(integer)",
                "5 total EXECUTES add_one",
            ],
        ),
        (
            "CREATE SCHEMA sales\n CREATE TABLE orders (id int)\n CREATE VIEW v AS SELECT * FROM orders;\nCREATE SCHEMA AUTHORIZATION joe CREATE TABLE a (b int);",
            &[
                "2 define table sales.orders",
                "3 define view sales.v",
                "3 v READS sales|public.orders",
                "4 define table joe.a",
            ],
        ),
        (
            "ALTER TABLE a RENAME TO b;\nALTER FUNCTION f(int) SET SCHEMA s;\nALTER TABLE a RENAME COLUMN c TO d;\nALTER FUNCTION f(int) SET search_path = s;\nCREATE INDEX i ON a (lower(b), key_of(b));\nDROP TABLE a;\nCOMMENT ON TABLE a IS 'x';\nGRANT SELECT ON a TO joe;",
            &[
                "1 - ? unsupported_statement",
                "2 - ? unsupported_statement",
                "4 - ? unsupported_statement",
                "5 - EXECUTES key_of/1",
                "5 - maybe EXECUTES lower/1",
            ],
        ),
    ]);
}

#[test]
fn every_statement_that_reads_or_writes() {
    expect(&[
        (
            "INSERT INTO a (x) SELECT x FROM b ON CONFLICT (x) DO UPDATE SET x = (SELECT max(x) FROM c) RETURNING f(x);",
            &[
                "1 - EXECUTES f/1",
                "1 - READS b",
                "1 - READS c",
                "1 - WRITES a",
                "1 - maybe EXECUTES max/1",
            ],
        ),
        (
            "UPDATE a SET (x, y) = (SELECT 1, 2 FROM b)\nFROM c JOIN d ON true WHERE EXISTS (SELECT FROM e);\nDELETE FROM a USING b WHERE a.x = b.x;\nTRUNCATE a, b;\nMERGE INTO a USING b ON true WHEN MATCHED THEN UPDATE SET x = f(1);\nTABLE a;",
            &[
                "1 - READS b",
                "1 - WRITES a",
                "2 - READS c",
                "2 - READS d",
                "2 - READS e",
                "3 - READS b",
                "3 - WRITES a",
                "4 - WRITES a",
                "4 - WRITES b",
                "5 - EXECUTES f/1",
                "5 - READS b",
                "5 - WRITES a",
                "6 - READS a",
            ],
        ),
        (
            "COPY a FROM '/x';\nCOPY a TO '/x';\nCOPY (SELECT * FROM b) TO STDOUT;\nEXPLAIN SELECT * FROM c;\nPREPARE p AS SELECT * FROM d;\nEXECUTE p(1);\nEXECUTE q;\nDECLARE k CURSOR FOR SELECT * FROM e;",
            &[
                "1 - WRITES a",
                "2 - READS a",
                "3 - READS b",
                "4 - READS c",
                "5 - READS d",
                "7 - ? dynamic_sql",
                "8 - READS e",
            ],
        ),
        (
            "SELECT * FROM a, LATERAL (SELECT * FROM b WHERE b.x = a.x) q, LATERAL f(a.x) FOR UPDATE OF a;\nSELECT x[g(1):2], ARRAY[h(1)], CASE WHEN i(1) THEN 1 END, j(1)::text, ROW(k(1)), COALESCE(l(1)) FROM ROWS FROM (m(1), n(2)) ORDER BY o(1) LIMIT p(1);\nSELECT sum(x) FILTER (WHERE f(1)) OVER (PARTITION BY g(x) ORDER BY h(x)) FROM a TABLESAMPLE system (1) WINDOW w AS (ORDER BY i(1));\nSELECT * FROM a UNION ALL SELECT * FROM b EXCEPT VALUES (f(1));",
            &[
                "1 - EXECUTES f/1",
                "1 - READS a",
                "1 - READS b",
                "2 - EXECUTES g/1",
                "2 - EXECUTES h/1",
                "2 - EXECUTES i/1",
                "2 - EXECUTES j/1",
                "2 - EXECUTES k/1",
                "2 - EXECUTES l/1",
                "2 - EXECUTES m/1",
                "2 - EXECUTES n/1",
                "2 - EXECUTES o/1",
                "2 - EXECUTES p/1",
                "3 - EXECUTES f/1",
                "3 - EXECUTES g/1",
                "3 - EXECUTES h/1",
                "3 - EXECUTES i/1",
                "3 - READS a",
                "3 - maybe EXECUTES sum/1",
                "4 - EXECUTES f/1",
                "4 - READS a",
                "4 - READS b",
            ],
        ),
        (
            "SELECT * FROM JSON_TABLE(f(1), '$' COLUMNS (a int PATH '$.a' DEFAULT g(1) ON EMPTY));\nSELECT JSON_OBJECT('a': h(1)), JSON_ARRAY(SELECT x FROM b), JSON_VALUE(i(1), '$' PASSING j(1) AS x), JSON_ARRAYAGG(k(1) ORDER BY l(1)), JSON_OBJECTAGG(m(1): n(1)), JSON_EXISTS(o(1), '$'), JSON(p(1)), q(1) IS JSON;\nSELECT xmlelement(name a, f(1)), xmlserialize(content g(1) as text), EXTRACT(year FROM h(1)) FROM XMLTABLE('/a' PASSING i(1) COLUMNS x int DEFAULT j(1));",
            &[
                "1 - EXECUTES f/1",
                "1 - EXECUTES g/1",
                "2 - EXECUTES h/1",
                "2 - EXECUTES i/1",
                "2 - EXECUTES j/1",
                "2 - EXECUTES k/1",
                "2 - EXECUTES l/1",
                "2 - EXECUTES m/1",
                "2 - EXECUTES n/1",
                "2 - EXECUTES o/1",
                "2 - EXECUTES p/1",
                "2 - EXECUTES q/1",
                "2 - READS b",
                "3 - EXECUTES f/1",
                "3 - EXECUTES g/1",
                "3 - EXECUTES h/1",
                "3 - EXECUTES i/1",
                "3 - EXECUTES j/1",
            ],
        ),
        (
            "SELECT * FROM pg_catalog.pg_class, information_schema.tables, pg_stat_statements;\nSELECT pg_catalog.now(), s.now(), other.s.f(1) FROM other.s.t;",
            &[
                "1 - maybe READS pg_stat_statements",
                "2 - EXECUTES other/s.f/1",
                "2 - EXECUTES s.now/0",
                "2 - READS other/s.t",
            ],
        ),
    ]);
}

#[test]
fn queries_with_names_of_their_own() {
    expect(&[
        (
            "WITH a AS (SELECT * FROM a), b AS (SELECT * FROM a JOIN b ON true) SELECT * FROM b, s.a;\nSELECT * FROM a;",
            &["1 - READS a", "1 - READS b", "1 - READS s.a", "2 - READS a"],
        ),
        (
            "WITH RECURSIVE a AS (SELECT 1 UNION SELECT * FROM a JOIN b ON true), b AS (SELECT 1) SELECT * FROM a;",
            &[],
        ),
        (
            "WITH gone AS (DELETE FROM orders RETURNING *) INSERT INTO gone SELECT * FROM gone;",
            &["1 - WRITES gone", "1 - WRITES orders"],
        ),
        (
            "SELECT * FROM (WITH a AS (SELECT 1) SELECT * FROM a) q, a;",
            &["1 - READS a"],
        ),
        (
            "CREATE TEMP TABLE t AS SELECT * FROM a;\nINSERT INTO t SELECT * FROM t;\nALTER TABLE t ADD x int;\nDROP TABLE t;\nSELECT * FROM t;\nSELECT 1 INTO TEMP u;\nSELECT * FROM u, public.u;\nCREATE TEMP VIEW w AS SELECT * FROM b;\nTABLE w;",
            &["1 - READS a", "5 - READS t", "7 - READS public.u", "8 - READS b"],
        ),
    ]);
}

#[test]
fn bodies_of_functions_in_every_notation() {
    expect(&[
        (
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $body$\n  -- 'x\n  INSERT INTO a VALUES (1);\n  SELECT g(1)\n$body$;",
            &["1 define function f()", "3 f WRITES a", "4 f EXECUTES g/1"],
        ),
        (
            "CREATE FUNCTION f() RETURNS int AS '\n  SELECT ''it''''s\n'', x FROM a\n' LANGUAGE 'sql';",
            &["1 define function f()", "3 f READS a"],
        ),
        (
            "CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS E'BEGIN\\n  PERFORM \\'a\\\\nb\\';\\n\n UPDATE a SET x = 1; END';",
            &["1 define function f()", "2 f WRITES a"],
        ),
        (
            "CREATE FUNCTION f(a int) RETURNS int\nBEGIN ATOMIC\n  INSERT INTO b VALUES (CASE WHEN a = 1 THEN 1 ELSE 2 END);\n  SELECT g(a);\nEND;\nCREATE FUNCTION h() RETURNS int RETURN i(1);\nTABLE c;",
            &[
                "1 define function f(integer)",
                "3 f WRITES b",
                "4 f EXECUTES g/1",
                "6 define function h()",
                "6 h EXECUTES i/1",
                "7 - READS c",
            ],
        ),
        (
            "CREATE PROCEDURE p(x int) LANGUAGE plpgsql AS $$ BEGIN\n CALL q(x); END $$;\nCALL s.p(1);\nDO $$ BEGIN\n PERFORM f(1); END $$;\nDO LANGUAGE plpython3u $$ x $$;",
            &[
                "1 define procedure p(integer)",
                "2 p EXECUTES q/1",
                "3 - EXECUTES s.p/1",
                "5 - EXECUTES f/1",
                "6 - ? external_code",
            ],
        ),
        (
            "CREATE FUNCTION f() RETURNS int LANGUAGE plpython3u AS $$ select * from a $$;\nCREATE FUNCTION g(int) RETURNS int AS 'lib', 'sym' LANGUAGE c;\nCREATE FUNCTION h() RETURNS int LANGUAGE sql AS U&'SELECT 1';",
            &[
                "1 define function f()",
                "1 f ? external_code",
                "2 define function g(integer)",
                "2 g ? external_code",
                "3 define function h()",
                "3 h ? analysis_failed",
            ],
        ),
    ]);
}

#[test]
fn every_statement_of_plpgsql() {
    expect_body(&[
        (
            "#variable_conflict use_column\n<<main>>\nDECLARE\n  a int := get_a(1);\n  b CONSTANT text NOT NULL DEFAULT get_b();\n  c orders%ROWTYPE;\n  k CURSOR (n int) FOR SELECT * FROM t WHERE x = n;\n  d ALIAS FOR $1;\nBEGIN\n  a := b;\nEND main",
            &["5 f EXECUTES get_a/1", "6 f EXECUTES get_b/0", "8 f READS t"],
        ),
        (
            "BEGIN\n  IF a(1) THEN\n    UPDATE t1 SET x = 1;\n  ELSIF b(1) THEN\n    DELETE FROM t2;\n  ELSE\n    INSERT INTO t3 VALUES (1) RETURNING id INTO x;\n  END IF;\nEND",
            &[
                "3 f EXECUTES a/1",
                "4 f WRITES t1",
                "5 f EXECUTES b/1",
                "6 f WRITES t2",
                "8 f WRITES t3",
            ],
        ),
        (
            "BEGIN\n  FOR r IN SELECT * FROM t1 LOOP\n    WHILE a(1) LOOP EXIT WHEN b(1); END LOOP;\n  END LOOP;\n  FOR i IN REVERSE c(1)..d(1) BY e(1) LOOP CONTINUE; END LOOP;\n  FOREACH x SLICE 1 IN ARRAY g(1) LOOP NULL; END LOOP;\n  <<l>> LOOP EXIT l; END LOOP l;\nEND",
            &[
                "3 f READS t1",
                "4 f EXECUTES a/1",
                "4 f EXECUTES b/1",
                "6 f EXECUTES c/1",
                "6 f EXECUTES d/1",
                "6 f EXECUTES e/1",
                "7 f EXECUTES g/1",
            ],
        ),
        (
            "BEGIN\n  CASE a(1) WHEN b(1), 2 THEN PERFORM c(1); ELSE NULL; END CASE;\n  CASE WHEN d(1) THEN x := CASE WHEN true THEN e(1) END; END CASE;\nEND;",
            &[
                "3 f EXECUTES a/1",
                "3 f EXECUTES b/1",
                "3 f EXECUTES c/1",
                "4 f EXECUTES d/1",
                "4 f EXECUTES e/1",
            ],
        ),
        (
            "BEGIN\n  RETURN QUERY SELECT * FROM t1;\n  RETURN NEXT a(1);\n  RETURN NEXT;\n  RETURN;\n  RETURN b(1);\nEND",
            &["3 f READS t1", "4 f EXECUTES a/1", "7 f EXECUTES b/1"],
        ),
        (
            "BEGIN\n  SELECT a, b INTO STRICT x.y, z[1] FROM t1;\n  SELECT INTO x count(*) FROM t2;\n  WITH q AS (SELECT 1) INSERT INTO t3 SELECT * FROM q;\n  MERGE INTO t4 USING t5 ON true WHEN MATCHED THEN DELETE;\n  PERFORM a(1), * FROM t6;\n  CALL p(1);\nEND",
            &[
                "3 f READS t1",
                "4 f READS t2",
                "4 f maybe EXECUTES count/0",
                "5 f WRITES t3",
                "6 f READS t5",
                "6 f WRITES t4",
                "7 f EXECUTES a/1",
                "7 f READS t6",
                "8 f EXECUTES p/1",
            ],
        ),
        (
            "DECLARE orders int; first int;\nBEGIN\n  orders := orders + 1;\n  first = 2;\n  NEW.total := a(1);\n  x.y.z[b(1)] := 3;\n  $1 := (SELECT max FROM t1);\n  RETURN orders;\nEND",
            &["6 f EXECUTES a/1", "7 f EXECUTES b/1", "8 f READS t1"],
        ),
        (
            "BEGIN\n  RAISE NOTICE 'a % ; %', a(1), b(1) USING HINT = c(1), ERRCODE = 'x';\n  RAISE unique_violation USING MESSAGE = d(1);\n  RAISE;\n  ASSERT e(1), g(1);\n  GET DIAGNOSTICS n = ROW_COUNT;\nEXCEPTION\n  WHEN unique_violation OR SQLSTATE '22012' THEN\n    INSERT INTO log VALUES (SQLERRM);\n  WHEN OTHERS THEN RAISE;\nEND",
            &[
                "3 f EXECUTES a/1",
                "3 f EXECUTES b/1",
                "3 f EXECUTES c/1",
                "4 f EXECUTES d/1",
                "6 f EXECUTES e/1",
                "6 f EXECUTES g/1",
                "10 f WRITES log",
            ],
        ),
        (
            "DECLARE c1 refcursor; c2 CURSOR (n int) IS SELECT * FROM t1;\nBEGIN\n  OPEN c1 FOR SELECT * FROM t2;\n  OPEN c2(n := a(1));\n  FOR r IN c2(b(1)) LOOP NULL; END LOOP;\n  FETCH NEXT FROM c1 INTO x;\n  UPDATE t3 SET x = 1 WHERE CURRENT OF c1;\n  CLOSE c1;\n  OPEN c1 FOR EXECUTE d USING c(1);\nEND",
            &[
                "2 f READS t1",
                "4 f READS t2",
                "5 f EXECUTES a/1",
                "6 f EXECUTES b/1",
                "8 f WRITES t3",
                "10 f ? dynamic_sql",
                "10 f EXECUTES c/1",
            ],
        ),
        (
            "BEGIN\n  EXECUTE 'UPDATE t1 SET x = $1'\n    || ' FROM t2' USING a(1);\n  EXECUTE 'DELETE FROM ' || b(1) INTO x;\n  EXECUTE format('SELECT 1 FROM %I', t);\n  FOR r IN EXECUTE $q$SELECT\n * FROM t3$q$ LOOP NULL; END LOOP;\n  RETURN QUERY EXECUTE q USING c(1);\nEND",
            &[
                "3 f WRITES t1",
                "4 f EXECUTES a/1",
                "4 f READS t2",
                "5 f ? dynamic_sql",
                "5 f EXECUTES b/1",
                "6 f ? dynamic_sql",
                "6 f maybe EXECUTES format/2",
                "8 f READS t3",
                "9 f ? dynamic_sql",
                "9 f EXECUTES c/1",
            ],
        ),
        (
            "BEGIN\n  CREATE TEMP TABLE t AS SELECT * FROM a;\n  INSERT INTO t SELECT * FROM t;\n  CREATE TABLE made (x int);\n  DROP TABLE IF EXISTS s.gone, t;\n  BEGIN COMMIT; END;\nEND",
            &["3 f READS a", "5 define table made", "5 f WRITES made", "6 f DROPS s.gone"],
        ),
    ]);
}

#[test]
fn mistakes_only_concern_their_statement() {
    expect(&[
        (
            "TABLE a;\nSELECT *\nFROM\n  WHERE x;\r\nTABLE b;\rUPDATE c SET;\nTABLE d;\nSELECT (1",
            &[
                "1 - READS a",
                "4 - ? parse_error",
                "5 - READS b",
                "6 - ? parse_error",
                "7 - READS d",
                "8 - ? parse_error",
            ],
        ),
        (
            "TABLE a;\nTABLE b; SELECT 'é\n;TABLE c;",
            &["1 - READS a", "2 - ? parse_error", "2 - READS b"],
        ),
        ("\u{0};\nTABLE a;", &["1 - ? parse_error", "2 - READS a"]),
        (
            "SELECT é.\"名稱\" FROM \"é\",\n名稱 WHERE '😀' = x;",
            &["1 - READS é", "2 - READS 名稱"],
        ),
    ]);
    expect_body(&[
        (
            "BEGIN\n  UPDATE a SET;\n  UPDATE b SET x = 1;\nEND",
            &["3 f ? parse_error", "4 f WRITES b"],
        ),
        (
            "BEGIN\n  IF x THEN\n  UPDATE b SET x = 1;\nEND",
            &["4 f WRITES b", "5 f ? parse_error"],
        ),
        (
            "BEGIN\n  IF THEN NULL; END IF; TABLE a; END",
            &["3 f ? parse_error", "3 f READS a"],
        ),
        ("BEGIN\n  x := 'a; END", &["3 f ? parse_error"]),
        ("TABLE a", &["2 f ? parse_error", "2 f READS a"]),
    ]);
}

#[test]
fn names_and_search_path() {
    let long = "x".repeat(70);
    let cut = format!("1 - READS {}", "x".repeat(63));
    expect(&[
        (
            "SELECT * FROM Orders, \"Orders\", Sales.\"a\"\"b\";",
            &["1 - READS Orders", "1 - READS orders", "1 - READS sales.a\"b"],
        ),
        (&format!("TABLE {long};"), &[&cut]),
        (
            "SET search_path TO app, public;\nCREATE TABLE a (x int);\nTABLE b;\nALTER TABLE a ADD y int;\nALTER TABLE c ADD y int;\nCREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'TABLE d';\nCREATE FUNCTION g() RETURNS void LANGUAGE sql SET search_path = s, pg_temp AS 'TABLE d';\nCREATE FUNCTION h() RETURNS void LANGUAGE sql SET search_path FROM CURRENT AS 'TABLE d';\nCREATE FUNCTION i() RETURNS void BEGIN ATOMIC TABLE d; END;\nRESET search_path;\nTABLE e;\nCREATE TABLE f (x int);",
            &[
                "2 define table app.a",
                "3 - READS app|public.b",
                "4 change table app.a",
                "5 change table c",
                "6 define function app.f()",
                "6 f READS d",
                "7 define function app.g()",
                "7 g READS s.d",
                "8 define function app.h()",
                "8 h READS app|public.d",
                "9 define function app.i()",
                "9 i READS app|public.d",
                "11 - READS e",
                "12 define table f",
            ],
        ),
        (
            "SET search_path = \"$user\", public;\nTABLE a;\nSET search_path = \"$user\", app;\nTABLE a;\nCREATE TABLE b (x int);\nSET search_path = app;\nBEGIN;\nSET LOCAL search_path = x;\nTABLE a;\nCOMMIT;\nTABLE a;\nSELECT pg_catalog.set_config('search_path', '\"A\", b', false);\nTABLE a;\nSELECT set_config('search_path', '', false);\nTABLE a;\nSELECT set_config('search_path', x, false);\nCREATE TABLE a (x int);",
            &[
                "2 - READS a",
                "4 - READS a",
                "5 - ? unknown_schema",
                "9 - READS x.a",
                "11 - READS app.a",
                "13 - READS A|b.a",
                "14 - maybe EXECUTES set_config/3",
                "15 - READS a",
                "16 - maybe EXECUTES set_config/3",
                "17 - ? unknown_schema",
            ],
        ),
    ]);
    expect_body(&[(
        "BEGIN\n  SET search_path = a;\n  TABLE t;\n  IF x THEN SET search_path = b; END IF;\n  TABLE t;\nEND",
        &["4 f READS a.t", "6 f READS t"],
    )]);
}

#[test]
fn overloads_have_one_notation() {
    expect(&[(
        "CREATE FUNCTION f(a INT4, OUT b int, INOUT c character varying(10), VARIADIC d pg_catalog.text[]) AS '' LANGUAGE sql;\nCREATE FUNCTION f(int, b bool DEFAULT true) RETURNS TABLE (x int) LANGUAGE sql AS '';\nCREATE PROCEDURE p(a timestamptz, OUT b s.kind) LANGUAGE sql AS '';\nCREATE FUNCTION g(timestamp with time zone, decimal(1,2), a.b%TYPE, \"char\", char, public.kind) RETURNS int LANGUAGE sql AS '';\nSELECT f(1, c => 2), f(VARIADIC ARRAY[1]);",
        &[
            "1 define function f(integer,varchar,text[])",
            "2 define function f(integer,boolean)",
            "3 define procedure p(timestamptz)",
            "4 define function g(timestamptz,numeric,a.b%TYPE,char,bpchar,kind)",
            "5 - EXECUTES f/1",
            "5 - EXECUTES f/2",
        ],
    )]);
    let result = analyze("CREATE FUNCTION f(a int, b int = 1, VARIADIC c int[] = '{}') RETURNS int LANGUAGE sql AS '';\nCREATE PROCEDURE p(a int, OUT b int) LANGUAGE sql AS '';\nSELECT f(1), f(), f(1, 2, 3, 4, 5), f(1, b => 2), f(1, x => 2), f(1, 2, 3, VARIADIC d);\nCALL p(1, NULL); CALL p(1);");
    let accepted: Vec<_> = result
        .references
        .iter()
        .map(|r| {
            let of = usize::from(r.targets == ["procedure"]);
            let overload = result.definitions[of].overload.as_ref().unwrap();
            overload.accepts(r.arguments.as_ref().unwrap())
        })
        .collect();
    assert_eq!(
        accepted,
        [true, false, true, true, false, false, true, false]
    );
}

#[test]
fn commands_of_psql_and_dumps() {
    expect(&[
        (
            "\\restrict abc\nSELECT pg_catalog.set_config('search_path', '', false);\nCREATE TABLE public.orders (id int);\nALTER TABLE public.orders OWNER TO me;\nCOPY public.orders (id) FROM stdin;\n1\t'x;\n$$ \\N\n\\.\n\n\nALTER TABLE ONLY public.orders\n    ADD CONSTRAINT pk PRIMARY KEY (id);\n\\unrestrict abc\n",
            &["3 define table public.orders", "5 - WRITES public.orders", "11 change table public.orders"],
        ),
        (
            "\\echo 'it''s\n\\set t orders\nSELECT :'x', :\"col\", a::int, :y FROM b WHERE c[1:2] = '{}' \\g\nTABLE :t;\nTABLE s.:\"t\";\nSET search_path = :s;\nTABLE a;\nCREATE TABLE b (x int);\n\\i other.sql\nSELECT 'TABLE x' \\gexec\nTABLE d",
            &[
                "3 - READS b",
                "4 - ? dynamic_sql",
                "5 - ? dynamic_sql",
                "7 - READS a",
                "8 - ? unknown_schema",
                "9 - ? included_file",
                "10 - ? dynamic_sql",
                "11 - READS d",
            ],
        ),
        (
            "\\copy a from pstdin csv\n1,'\n\\.\n\\copy (select * from b) to /tmp/x.csv csv\n\\copy c(x) from 'f' with csv\n\\copy d from stdin\n'\n\\.\nTABLE e;",
            &["1 - WRITES a", "4 - READS b", "5 - WRITES c", "6 - WRITES d", "9 - READS e"],
        ),
        (
            "\\c shop\nTABLE a;\nCREATE TABLE b (x int);\n\\connect - joe\nTABLE a;\n\\connect \"dbname=x\"\nTABLE a;\nCREATE TABLE c (x int);",
            &[
                "2 - READS shop/a",
                "3 define table shop/b",
                "5 - READS shop/a",
                "6 - ? unknown_database",
                "7 - ? unknown_database",
                "8 - ? unknown_database",
            ],
        ),
    ]);
}

#[test]
fn rows_of_a_trigger_are_no_table() {
    expect(&[(
        "CREATE FUNCTION log_it() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN\n INSERT INTO log SELECT * FROM added JOIN s.added USING (id); RETURN NULL; END $$;\nCREATE TRIGGER t AFTER INSERT ON orders REFERENCING NEW TABLE AS added EXECUTE FUNCTION log_it();",
        &[
            "1 define function log_it()",
            "2 log_it READS s.added",
            "2 log_it WRITES log",
            "3 define trigger t on orders",
            "3 t on orders EXECUTES log_it/0",
            "3 t on orders FIRES_ON orders",
        ],
    )]);
}

/// #12 sends the SQL of Python programs, with these parameters.
#[test]
fn sql_in_programs() {
    let run = |text: &str, parameters: &str| describe(&analyze_with(&[text], parameters)[0]);
    let expected = ["1 - EXECUTES f/1", "1 - READS a"];
    for (parameters, sql) in [
        ("$1", "SELECT f($1) FROM a WHERE x = $2::int"),
        (":name", "SELECT f(:x) FROM a WHERE x = :y::int"),
        ("@name", "SELECT f(@x) FROM a WHERE x @> @y"),
    ] {
        assert_eq!(run(sql, parameters), expected, "{parameters}");
    }
    assert_eq!(run("TABLE :t", ":name"), ["1 - ? dynamic_sql"]);
    assert_eq!(run("SELECT ?", "?"), ["1 - ? unsupported_parameters"]);
    assert_eq!(
        run("TABLE a; \\copy b from c", "$1"),
        ["1 - ? parse_error", "1 - READS a"]
    );
}

#[test]
fn only_code_counts_for_the_hashes() {
    let hashes = |text: &str| {
        let result = analyze(text);
        let contents: Vec<_> = result.definitions.into_iter().map(|d| d.content).collect();
        (contents, result.surroundings)
    };
    let base =
        "CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS $$ BEGIN RETURN 1; END $$; TABLE a;";
    for same in [
        "/* x */ CREATE FUNCTION f()\nRETURNS int LANGUAGE plpgsql AS $x$ BEGIN\r\n -- y\n RETURN 1;; END $x$; TABLE a",
        "CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS ' BEGIN RETURN 1; END '; TABLE a;",
    ] {
        assert_eq!(hashes(same), hashes(base), "{same}");
    }
    let body = hashes(&base.replace("RETURN 1", "RETURN 2"));
    assert!(body.0 != hashes(base).0 && body.1 == hashes(base).1);
    let outside = hashes(&base.replace("TABLE a", "TABLE b"));
    assert!(outside.0 == hashes(base).0 && outside.1 != hashes(base).1);
    // White space is part of a string, and of code in unknown languages.
    let python = |code: &str| {
        hashes(&format!(
            "CREATE FUNCTION f() RETURNS int LANGUAGE plpython3u AS '{code}'"
        ))
    };
    assert_ne!(python("a  b"), python("a b"));
    let data = |row: &str| hashes(&format!("COPY a FROM stdin;\n{row}\n\\.\n"));
    assert_ne!(data("1"), data("2"));
}

/// The parser is C code in this process. None of these may end it.
#[test]
fn unusual_input_is_reported_and_leaves_the_rest() {
    let deep = |open: &str, close: &str, depth: usize| {
        let (open, close) = (open.repeat(depth), close.repeat(depth));
        format!("SELECT {open}1{close};\nTABLE a;")
    };
    for (text, gap) in [
        (deep("(", ")", 1_000), None),
        (deep("(", ")", 100_000), Some("analysis_failed")),
        (deep("f(", ")", 100_000), Some("analysis_failed")),
        (deep("(SELECT ", ")", 50_000), Some("analysis_failed")),
        (deep("NOT ", "", 200_000), Some("analysis_failed")),
        (
            deep("CASE WHEN true THEN ", " END", 50_000),
            Some("analysis_failed"),
        ),
        (deep("(", "", 100_000), Some("parse_error")),
        (deep("1 + ", "", 100_000), Some("analysis_failed")),
    ] {
        let result = analyze(&text);
        let codes: Vec<_> = result.findings.iter().map(|f| f.code.as_str()).collect();
        let start = &text[..40];
        assert!(
            codes == gap.into_iter().collect::<Vec<_>>()
                || (gap == Some("parse_error") && codes == ["analysis_failed"]),
            "{start}: {codes:?}"
        );
        assert!(result.references.iter().any(|r| r.name == "a"), "{start}");
    }
    let nested = "BEGIN ".repeat(20_000) + "NULL; " + &"END; ".repeat(20_000);
    assert_eq!(
        describe(&analyze(&body(&nested))),
        ["1 define function f()"]
    );
    let comment = "/*".repeat(100_000) + &"*/".repeat(100_000) + "TABLE a";
    assert_eq!(describe(&analyze(&comment)), ["1 - READS a"]);
}

#[test]
fn long_scripts_take_little_time_and_memory() {
    let rows = "(1, 'it''s', NULL, -2.5),\n".repeat(200_000);
    let text = format!("INSERT INTO a VALUES\n{rows}(1, '', NULL, f(1));\nTABLE b;");
    let last = 200_002;
    let expected = [
        "1 - WRITES a".to_owned(),
        format!("{last} - EXECUTES f/1"),
        format!("{} - READS b", last + 1),
    ];
    assert_eq!(describe(&analyze(&text)), expected);
    let many = "CREATE TABLE t (id int);\n".repeat(20_000);
    assert_eq!(analyze(&many).definitions.last().unwrap().line, 20_000);
}

/// Statements that name functions or tables in other ways than queries do.
#[test]
fn functions_and_tables_in_other_definitions() {
    expect(&[
        (
            "CREATE DOMAIN d AS int CHECK (fx(VALUE) = 1);\nALTER DOMAIN d ADD CONSTRAINT c CHECK (fx(VALUE) = 1) NOT VALID;\nALTER DOMAIN d SET DEFAULT fx(1);\nALTER DOMAIN d DROP CONSTRAINT c;\nALTER DOMAIN d VALIDATE CONSTRAINT c;\nALTER DOMAIN d DROP DEFAULT;",
            &["1 - EXECUTES fx/1", "2 - EXECUTES fx/1", "3 - EXECUTES fx/1"],
        ),
        (
            "ALTER TABLE a ALTER COLUMN x SET EXPRESSION AS (fx(id));\nALTER TABLE a ADD EXCLUDE USING gist (fy(x) WITH =) WHERE (fz(x));\nALTER TABLE a ALTER x TYPE int USING fx(x);\nALTER TABLE a ALTER x DROP EXPRESSION, ALTER x SET STATISTICS 5, SET (fillfactor = 10), ENABLE TRIGGER t, REPLICA IDENTITY USING INDEX i, NO INHERIT b;",
            &[
                "1 a EXECUTES fx/1",
                "1 change table a",
                "2 a EXECUTES fy/1",
                "2 a EXECUTES fz/1",
                "2 change table a",
                "3 a EXECUTES fx/1",
                "3 change table a",
                "4 change table a",
            ],
        ),
        (
            "CREATE TABLE m1 PARTITION OF m FOR VALUES FROM (fx(1)) TO (fy(2));\nCREATE TABLE m2 PARTITION OF m FOR VALUES IN (fx(1));\nALTER TABLE m ATTACH PARTITION m3 FOR VALUES IN (fx(1));",
            &[
                "1 define table m1",
                "1 m1 EXECUTES fx/1",
                "1 m1 EXECUTES fy/1",
                "1 m1 INHERITS m",
                "2 define table m2",
                "2 m2 EXECUTES fx/1",
                "2 m2 INHERITS m",
                "3 change table m",
                "3 change table m3",
                "3 m3 EXECUTES fx/1",
                "3 m3 INHERITS m",
            ],
        ),
        (
            "CREATE CAST (int AS s.money2) WITH FUNCTION s.fx(int, bool);\nCREATE CAST (int AS money2) WITH FUNCTION fx;\nCREATE CAST (int AS money2) WITHOUT FUNCTION;\nCREATE CONVERSION c FOR 'UTF8' TO 'LATIN1' FROM fx;\nCREATE TRANSFORM FOR t LANGUAGE sql (FROM SQL WITH FUNCTION fx(internal), TO SQL WITH FUNCTION fy(internal));\nCREATE LANGUAGE l HANDLER fx INLINE fy VALIDATOR s.fz;\nCREATE ACCESS METHOD am TYPE INDEX HANDLER fx;",
            &[
                "1 - EXECUTES s.fx/2",
                "2 - EXECUTES fx",
                "4 - EXECUTES fx",
                "5 - EXECUTES fx/1",
                "5 - EXECUTES fy/1",
                "6 - EXECUTES fx",
                "6 - EXECUTES fy",
                "6 - EXECUTES s.fz",
                "7 - EXECUTES fx",
            ],
        ),
        (
            "CREATE OPERATOR CLASS c DEFAULT FOR TYPE t USING btree AS OPERATOR 1 <, FUNCTION 1 fx(t, t), STORAGE int;\nALTER OPERATOR FAMILY f USING btree ADD FUNCTION 1 (t, t) fx(t, t);\nALTER OPERATOR FAMILY f USING btree DROP FUNCTION 1 (t, t);\nCREATE OPERATOR === (PROCEDURE = fx, LEFTARG = t, RESTRICT = fy);\nALTER OPERATOR === (t, t) SET (RESTRICT = fx, JOIN = NONE);",
            &[
                "1 - EXECUTES fx/2",
                "2 - EXECUTES fx/2",
                "4 - EXECUTES fx",
                "4 - EXECUTES fy",
                "5 - EXECUTES fx",
            ],
        ),
        (
            "CREATE TYPE t (INPUT = fx, OUTPUT = 'fy', LIKE = int, CATEGORY = 'x');\nCREATE TYPE r AS RANGE (SUBTYPE = int, SUBTYPE_DIFF = s.fx);\nALTER TYPE t SET (ANALYZE = fx);\nCREATE TEXT SEARCH PARSER p (START = fx, GETTOKEN = fy, END = fz, LEXTYPES = fw);\nCREATE TEXT SEARCH TEMPLATE t (LEXIZE = fx);\nCREATE TEXT SEARCH DICTIONARY d (TEMPLATE = t, START = x);\nCREATE FOREIGN DATA WRAPPER w HANDLER fx VALIDATOR s.fy;\nALTER FOREIGN DATA WRAPPER w NO HANDLER VALIDATOR fx;\nCREATE FUNCTION f() RETURNS int LANGUAGE sql SUPPORT fx AS '';\nALTER FUNCTION f() SUPPORT fx;",
            &[
                "1 - EXECUTES fx",
                "1 - EXECUTES fy",
                "2 - EXECUTES s.fx",
                "3 - EXECUTES fx",
                "4 - EXECUTES fw",
                "4 - EXECUTES fx",
                "4 - EXECUTES fy",
                "4 - EXECUTES fz",
                "5 - EXECUTES fx",
                "7 - EXECUTES fx",
                "7 - EXECUTES s.fy",
                "8 - EXECUTES fx",
                "9 define function f()",
                "9 f EXECUTES fx",
                "10 - EXECUTES fx",
            ],
        ),
        (
            "CREATE STATISTICS s ON (fx(id)), total FROM a;\nCREATE PUBLICATION p FOR TABLE a WHERE (fx(id) > 1), b, TABLES IN SCHEMA s;\nALTER PUBLICATION p ADD TABLE c;\nALTER PUBLICATION p DROP TABLE a;\nIMPORT FOREIGN SCHEMA x FROM SERVER s INTO public;\nALTER TRIGGER t ON a RENAME TO u;\nALTER RULE r ON a RENAME TO q;",
            &[
                "1 - EXECUTES fx/1",
                "2 - EXECUTES fx/1",
                "2 - READS a",
                "2 - READS b",
                "3 - READS c",
                "5 - ? unsupported_statement",
                "6 - ? unsupported_statement",
                "7 - ? unsupported_statement",
            ],
        ),
        // Nothing depends on these, so they are no gaps.
        (
            "GRANT SELECT ON a TO joe; REVOKE ALL ON a FROM joe; ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO joe; CREATE ROLE r; ALTER ROLE r SET work_mem = 1; DROP ROLE r; COMMENT ON TABLE a IS ''; VACUUM a; ANALYZE a; CLUSTER a; REINDEX TABLE a; CHECKPOINT; SHOW x; LOCK a; NOTIFY n; LISTEN n; UNLISTEN n; CREATE SEQUENCE s OWNED BY a.id; ALTER SEQUENCE s RESTART; CREATE TYPE t AS (x int); CREATE TYPE t AS ENUM ('a'); ALTER TYPE t ADD VALUE 'b'; ALTER TYPE t ADD ATTRIBUTE y int; ALTER TYPE t OWNER TO joe; CREATE EXTENSION e; ALTER EXTENSION e UPDATE; ALTER EXTENSION e ADD TABLE a; CREATE SERVER s FOREIGN DATA WRAPPER w; CREATE USER MAPPING FOR joe SERVER s; CREATE SUBSCRIPTION s CONNECTION '' PUBLICATION p; DROP SUBSCRIPTION s; CREATE COLLATION c FROM \"C\"; CREATE TEXT SEARCH CONFIGURATION c (COPY = simple); ALTER TEXT SEARCH CONFIGURATION c ADD MAPPING FOR word WITH simple; ALTER STATISTICS s SET STATISTICS 1; ALTER INDEX i RENAME TO j; ALTER INDEX i SET (fillfactor = 1); ALTER EVENT TRIGGER e DISABLE; SET CONSTRAINTS ALL DEFERRED; DEALLOCATE ALL; CREATE DATABASE x; ALTER DATABASE x SET work_mem = 1; DROP DATABASE x; ALTER SYSTEM SET work_mem = 1; CREATE TABLESPACE t LOCATION 'x'; DROP OWNED BY joe; REASSIGN OWNED BY joe TO me; SECURITY LABEL ON TABLE a IS ''; DISCARD PLANS; DROP INDEX i; DROP FUNCTION f(int); FETCH c; CLOSE c; LOAD 'x'; ALTER FUNCTION f() DEPENDS ON EXTENSION e; COMMIT PREPARED 'x';",
            &[],
        ),
    ]);
}

/// `maybe` when the temporary table may be gone, or was maybe never there.
#[test]
fn temporary_tables_end_with_their_transaction() {
    let cases = [
        ("CREATE TEMP TABLE a (x int); COMMIT;", ""),
        ("BEGIN; CREATE TEMP TABLE a (x int); COMMIT;", ""),
        ("BEGIN; CREATE TEMP TABLE a (x int); END;", ""),
        ("BEGIN; CREATE TEMP TABLE a (x int); ROLLBACK;", "WRITES a"),
        (
            "BEGIN; CREATE TEMP TABLE a ON COMMIT DROP AS SELECT 1;",
            "",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a ON COMMIT DROP AS SELECT 1; COMMIT;",
            "WRITES a",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a (x int) ON COMMIT DROP; COMMIT;",
            "WRITES a",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a (x int) ON COMMIT DELETE ROWS; COMMIT;",
            "",
        ),
        (
            "CREATE TEMP TABLE a (x int); BEGIN; DROP TABLE a; ROLLBACK;",
            "",
        ),
        ("BEGIN; SELECT 1 INTO TEMP a; ABORT;", "WRITES a"),
        ("BEGIN; CREATE TEMP VIEW a AS SELECT 1; ROLLBACK;", "WRITES a"),
        // Savepoints
        (
            "BEGIN; SAVEPOINT s; CREATE TEMP TABLE a (x int); ROLLBACK TO s;",
            "WRITES a",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a (x int); SAVEPOINT s; ROLLBACK TO s; COMMIT;",
            "",
        ),
        (
            "BEGIN; SAVEPOINT s; CREATE TEMP TABLE a (x int); RELEASE s; COMMIT;",
            "",
        ),
        (
            "BEGIN; SAVEPOINT s; SAVEPOINT t; CREATE TEMP TABLE a (x int); RELEASE t; ROLLBACK TO s;",
            "WRITES a",
        ),
        (
            "BEGIN; SAVEPOINT s; SAVEPOINT s; CREATE TEMP TABLE a (x int); RELEASE s; ROLLBACK TO s;",
            "WRITES a",
        ),
        (
            "BEGIN; SAVEPOINT s; CREATE TEMP TABLE a (x int); SAVEPOINT s; RELEASE s; ROLLBACK TO s;",
            "WRITES a",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a (x int); ROLLBACK TO unknown;",
            "maybe WRITES a",
        ),
        // The next transaction starts at once.
        (
            "BEGIN; CREATE TEMP TABLE a (x int); COMMIT AND CHAIN; DROP TABLE a; ROLLBACK;",
            "",
        ),
        // Whatever runs the script may have begun the transaction, or no one has.
        ("CREATE TEMP TABLE a (x int); ROLLBACK;", "maybe WRITES a"),
        (
            "CREATE TEMP TABLE a (x int) ON COMMIT DROP;",
            "maybe WRITES a",
        ),
        (
            "CREATE TEMP TABLE a (x int) ON COMMIT DROP; BEGIN;",
            "maybe WRITES a",
        ),
        (
            "CREATE TEMP TABLE a (x int) ON COMMIT DROP; COMMIT;",
            "WRITES a",
        ),
        // Other ways to end them
        (
            "CREATE TEMP TABLE a (x int); DROP TABLE pg_temp.a;",
            "WRITES a",
        ),
        ("CREATE TEMP TABLE a (x int); DROP TABLE public.a;", ""),
        ("CREATE TEMP VIEW a AS SELECT 1; DROP VIEW a;", "WRITES a"),
        ("CREATE TEMP TABLE a (x int); DISCARD TEMP;", "WRITES a"),
        ("CREATE TEMP TABLE a (x int); DISCARD ALL;", "WRITES a"),
        ("CREATE TEMP TABLE a (x int); DISCARD PLANS;", ""),
        (
            "CREATE TEMP TABLE a (x int);\n\\connect - joe\n",
            "WRITES a",
        ),
        // Blocks of code
        ("DO $$ BEGIN CREATE TEMP TABLE a (x int); END $$;", ""),
        (
            "DO $$ BEGIN CREATE TEMP TABLE a (x int); ROLLBACK; END $$;",
            "WRITES a",
        ),
        (
            "BEGIN; DO $$ BEGIN CREATE TEMP TABLE a (x int) ON COMMIT DROP; END $$; COMMIT;",
            "WRITES a",
        ),
        (
            "CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS $$ BEGIN CREATE TEMP TABLE a (x int); END $$;",
            "WRITES a",
        ),
        // Branches of psql
        (
            "\\if :x\nCREATE TEMP TABLE a (x int);\n\\endif\n",
            "maybe WRITES a",
        ),
        (
            "\\if :x\nCREATE TEMP TABLE a (x int);\n\\else\nCREATE TEMP TABLE a (y int);\n\\endif\n",
            "",
        ),
        (
            "BEGIN; CREATE TEMP TABLE a (x int);\n\\if :x\nROLLBACK;\n\\else\nCOMMIT;\n\\endif\n",
            "maybe WRITES a",
        ),
    ];
    for (before, expected) in cases {
        let found = analyze(&format!("{before} DELETE FROM a;"));
        let found = describe(&found);
        let found: Vec<_> = found.iter().filter(|l| l.contains(" - ")).collect();
        let found: Vec<_> = found
            .iter()
            .map(|l| l.split_once(" - ").unwrap().1)
            .collect();
        let expected: Vec<_> = Some(expected)
            .filter(|e| !e.is_empty())
            .into_iter()
            .collect();
        assert_eq!(found, expected, "{before}");
    }
    expect(&[(
        "CREATE TEMP TABLE a (x int);\nROLLBACK;\nALTER TABLE a ADD y int DEFAULT f(1);\nDROP TABLE a;\nTABLE a;",
        &["3 - EXECUTES f/1", "3 - maybe ALTERS a", "5 - READS a"],
    )]);
}

#[test]
fn temporary_tables_in_branches_of_plpgsql() {
    let temporary = "CREATE TEMP TABLE a (x int);";
    for (code, expected) in [
        ("IF b THEN {t} END IF;", "maybe "),
        ("IF b THEN {t} ELSE {t} END IF;", "none"),
        ("IF b THEN {t} ELSIF c THEN {t} END IF;", "maybe "),
        (
            "IF b THEN {t} ELSIF c THEN NULL; ELSE {t} END IF;",
            "maybe ",
        ),
        ("IF b THEN NULL; ELSE {t} END IF;", "maybe "),
        ("{t} IF b THEN DROP TABLE a; END IF;", "maybe "),
        ("{t} IF b THEN DROP TABLE a; {t} END IF;", "none"),
        ("CASE x WHEN 1 THEN {t} WHEN 2 THEN {t} END CASE;", "none"),
        ("CASE WHEN b THEN {t} ELSE NULL; END CASE;", "maybe "),
        ("WHILE b LOOP {t} END LOOP;", "maybe "),
        ("FOR i IN 1..2 LOOP {t} END LOOP;", "maybe "),
        ("{t} LOOP EXIT WHEN b; END LOOP;", "none"),
        ("LOOP {t} EXIT; DROP TABLE a; END LOOP;", "maybe "),
        (
            "<<l>> LOOP LOOP {t} EXIT l WHEN b; DROP TABLE a; END LOOP; END LOOP;",
            "maybe ",
        ),
        ("BEGIN {t} END;", "none"),
        ("BEGIN {t} EXCEPTION WHEN OTHERS THEN NULL; END;", "maybe "),
        (
            "BEGIN {t} EXCEPTION WHEN x THEN {t} WHEN OTHERS THEN {t} END;",
            "none",
        ),
        (
            "{t} BEGIN NULL; EXCEPTION WHEN x THEN DROP TABLE a; END;",
            "maybe ",
        ),
        ("{t} COMMIT;", "none"),
        ("{t} ROLLBACK;", ""),
        ("{t} COMMIT; ROLLBACK;", "none"),
        ("{t} IF b THEN COMMIT; END IF; ROLLBACK;", "maybe "),
        ("CREATE TEMP TABLE a ON COMMIT DROP AS SELECT 1;", "none"),
        (
            "CREATE TEMP TABLE a ON COMMIT DROP AS SELECT 1; COMMIT;",
            "",
        ),
        ("EXECUTE 'CREATE TEMP TABLE a (x int)';", "none"),
        (
            "DROP TABLE IF EXISTS pg_temp.a; {t} DROP TABLE pg_temp.a;",
            "",
        ),
    ] {
        let code = code.replace("{t}", temporary);
        let found = describe(&analyze(&body(&format!(
            "BEGIN {code}\nDELETE FROM a; END"
        ))));
        let found: Vec<_> = found.iter().filter(|l| l.starts_with("3 ")).collect();
        let expected = match expected {
            "none" => Vec::new(),
            maybe => vec![format!("3 f {maybe}WRITES a")],
        };
        assert_eq!(found, expected.iter().collect::<Vec<_>>(), "{code}");
    }
    expect_body(&[
        (
            "BEGIN\n IF b THEN CREATE TEMP TABLE a (x int); DELETE FROM a;\n ELSE DELETE FROM a; END IF; END",
            &["4 f WRITES a"],
        ),
        // The second round of a loop does not see the table of the first one.
        (
            "BEGIN\n CREATE TEMP TABLE a (x int); LOOP\n DELETE FROM a; DROP TABLE a;\n END LOOP; END",
            &["5 f maybe READS a"],
        ),
        (
            "BEGIN\n CREATE TEMP TABLE a (x int); LOOP\n DELETE FROM a; DROP TABLE a; CREATE TEMP TABLE a (y int);\n END LOOP; END",
            &[],
        ),
        // The handler runs without the table, unless it is from an earlier call.
        (
            "BEGIN\n CREATE TEMP TABLE a (x int);\nEXCEPTION WHEN duplicate_table THEN\n TRUNCATE a; END",
            &["5 f maybe WRITES a"],
        ),
        // The name is for a temporary table of the last call.
        (
            "BEGIN\n DROP TABLE IF EXISTS a; DROP TABLE IF EXISTS b;\n CREATE TEMP TABLE a (x int); DELETE FROM a;\n DROP VIEW v; DROP TABLE a; DROP TABLE a; END",
            &["3 f DROPS b", "3 f maybe DROPS a", "5 f DROPS a", "5 f DROPS v"],
        ),
    ]);
    // Functions do not see the tables of others.
    let own = |name: &str, code: &str| {
        format!("CREATE FUNCTION {name}() RETURNS void LANGUAGE plpgsql AS $$ BEGIN {code} END $$;")
    };
    let script = "CREATE TEMP TABLE a (x int);\n".to_owned() + &own("f", "TABLE a;");
    assert_eq!(
        describe(&analyze(&script)),
        ["2 define function f()", "2 f READS a"]
    );
    let two = own("f", "CREATE TEMP TABLE a (x int); TABLE a;") + "\n" + &own("g", "TABLE a;");
    assert_eq!(
        describe(&analyze(&(two + "\nTABLE a;"))),
        [
            "1 define function f()",
            "2 define function g()",
            "2 g READS a",
            "3 - READS a",
        ]
    );
}

#[test]
fn transactions_and_branches_take_back_the_search_path() {
    expect(&[
        (
            "SET search_path = o;\nBEGIN; SET search_path = s; ROLLBACK;\nTABLE a;\nBEGIN; SET search_path = s; COMMIT;\nTABLE a;\nBEGIN; SAVEPOINT p; SET LOCAL search_path = t; ROLLBACK TO p;\nTABLE a;\nSET LOCAL search_path = u; RELEASE p;\nTABLE a; COMMIT;\nTABLE a;",
            &[
                "3 - READS o.a",
                "5 - READS s.a",
                "7 - READS s.a",
                "9 - READS u.a",
                "10 - READS s.a",
            ],
        ),
        (
            "\\if :x\nSET search_path = s;\nTABLE a;\n\\else\nSET search_path = t;\nTABLE a;\n\\endif\nCREATE TABLE a (x int);",
            &["3 - READS s.a", "6 - READS t.a", "8 - ? unknown_schema"],
        ),
        // Without BEGIN nobody knows what it takes back.
        (
            "SET search_path = s;\nROLLBACK;\nCREATE TABLE a (x int);",
            &["3 - ? unknown_schema"],
        ),
    ]);
    expect_body(&[(
        "BEGIN\n SET search_path = s; IF b THEN SET search_path = t;\n TABLE a; END IF;\n CREATE TABLE a (x int); ROLLBACK;\n TABLE a; END",
        &["4 f READS t.a", "5 f ? unknown_schema",
            "5 f WRITES a", "6 f READS a"],
    )]);
}

#[test]
fn a_query_does_not_see_the_temporary_table_that_it_makes() {
    for (statement, reads) in [
        ("SELECT * INTO TEMP a FROM a", 1),
        ("WITH c AS (TABLE a) SELECT * INTO TEMP a FROM c, a", 2),
        ("SELECT 1 INTO TEMP a UNION ALL SELECT x FROM a", 1),
        (
            "SELECT 1 INTO TEMP a UNION SELECT 2 UNION SELECT x FROM a",
            1,
        ),
        ("SELECT * INTO TEMP a FROM b WHERE x IN (TABLE a)", 1),
        ("CREATE TEMP TABLE a AS TABLE a", 1),
        ("CREATE TEMP TABLE a AS WITH c AS (TABLE a) TABLE c", 1),
        ("CREATE TEMP TABLE IF NOT EXISTS a AS TABLE a", 1),
        ("CREATE TEMP VIEW a AS TABLE a", 1),
        ("EXPLAIN ANALYZE CREATE TEMP TABLE a AS TABLE a", 1),
        ("EXPLAIN (ANALYZE, BUFFERS) SELECT * INTO TEMP a FROM a", 1),
        ("PREPARE p AS TABLE a; CREATE TEMP TABLE a AS EXECUTE p", 1),
        ("DO $$ BEGIN CREATE TEMP TABLE a AS TABLE a; END $$", 1),
        (
            "DO $$ BEGIN EXECUTE 'CREATE TEMP TABLE a AS TABLE a'; END $$",
            1,
        ),
    ] {
        let found = describe(&analyze(&format!("{statement}; DELETE FROM a;")));
        let of_a: Vec<_> = found.iter().filter(|l| l.ends_with(" a")).collect();
        assert_eq!(of_a, vec!["1 - READS a"; reads], "{statement}");
    }
    expect(&[
        (
            "CREATE TEMP TABLE a (LIKE a);\nDELETE FROM a;",
            &["1 - REFERENCES a"],
        ),
        (
            "CREATE TEMP TABLE a () INHERITS (a);\nDELETE FROM a;",
            &["1 - INHERITS a"],
        ),
        // Without ANALYZE nothing is made, and PREPARE makes nothing yet.
        (
            "EXPLAIN SELECT * INTO TEMP a FROM a;\nDELETE FROM a;\nEXPLAIN (ANALYZE off) CREATE TEMP TABLE a AS TABLE a;\nDELETE FROM a;",
            &["1 - READS a", "2 - WRITES a", "3 - READS a", "4 - WRITES a"],
        ),
        (
            "PREPARE p AS SELECT * INTO TEMP a FROM a;\nDELETE FROM a;",
            &["1 - READS a", "2 - maybe WRITES a"],
        ),
        (
            "SELECT * INTO a FROM b UNION TABLE a;",
            &["1 - READS a", "1 - READS b", "1 define table a"],
        ),
    ]);
}

#[test]
fn return_leads_to_the_end_of_a_block() {
    let temporary = "CREATE TEMP TABLE a (x int);";
    let maybe = "maybe WRITES a";
    for (code, expected) in [
        ("IF b THEN RETURN; END IF; {t}", maybe),
        ("{t} IF b THEN RETURN; END IF;", ""),
        ("{t} IF b THEN RETURN; END IF; DROP TABLE a;", maybe),
        ("IF b THEN {t} RETURN; END IF; {t}", ""),
        ("BEGIN IF b THEN RETURN; END IF; END; {t}", maybe),
        (
            "FOR i IN 1..2 LOOP IF b THEN RETURN; END IF; END LOOP; {t}",
            maybe,
        ),
        ("CASE x WHEN 1 THEN RETURN; ELSE NULL; END CASE; {t}", maybe),
        (
            "BEGIN NULL; EXCEPTION WHEN OTHERS THEN RETURN; END; {t}",
            maybe,
        ),
        // RETURN is no error, so the table stays.
        ("BEGIN {t} RETURN; EXCEPTION WHEN OTHERS THEN {t} END;", ""),
        // The path is not known either.
        ("IF b THEN RETURN; END IF; SET search_path = s;", "WRITES a"),
        // These do not end the body.
        ("RETURN NEXT; {t}", ""),
        ("RETURN QUERY SELECT 1; {t}", ""),
        ("LOOP EXIT; END LOOP; {t}", ""),
        ("LOOP CONTINUE WHEN b; END LOOP; {t}", ""),
        ("IF b THEN RAISE EXCEPTION 'x'; END IF; {t}", ""),
        ("EXECUTE $x$DO 'BEGIN RETURN; END'$x$; {t}", ""),
        ("<<l>> BEGIN EXIT l WHEN b; {t} END;", maybe),
        (
            "BEGIN {t} RAISE EXCEPTION 'x'; EXCEPTION WHEN OTHERS THEN NULL; END;",
            maybe,
        ),
    ] {
        let code = code.replace("{t}", temporary);
        let found = analyze(&format!("DO $$ BEGIN {code} END $$;\nDELETE FROM a;"));
        let found = describe(&found);
        let found: Vec<_> = found
            .iter()
            .filter_map(|l| l.strip_prefix("2 - "))
            .collect();
        let expected: Vec<_> = Some(expected)
            .filter(|e| !e.is_empty())
            .into_iter()
            .collect();
        assert_eq!(found, expected, "{code}");
    }
    // The next round of a loop starts from every CONTINUE, but not from EXIT.
    let round = |jump: &str| {
        let text =
            "BEGIN\n {t} LOOP\n DELETE FROM a; DROP TABLE a; {jump} WHEN b; {t}\n END LOOP; END";
        let text = text.replace("{t}", temporary).replace("{jump}", jump);
        let found = describe(&analyze(&body(&text)));
        found.contains(&"5 f maybe READS a".to_owned())
    };
    assert!(round("CONTINUE"));
    assert!(!round("EXIT"));
}

/// Tools that run migrations put a file in a transaction. Without one SET LOCAL does nothing.
#[test]
fn set_local_counts_only_in_a_transaction() {
    let both = "WRITES x.a <or >";
    for (before, expected) in [
        ("SET LOCAL search_path = x;", both),
        ("SELECT set_config('search_path', 'x', true);", both),
        ("DO $$ BEGIN SET LOCAL search_path = x; END $$;", both),
        (
            "DO $$ BEGIN PERFORM set_config('search_path', 'x', true); END $$;",
            both,
        ),
        (
            "SET LOCAL search_path = y; SET LOCAL search_path = x;",
            both,
        ),
        ("SET LOCAL search_path = x; BEGIN;", both),
        ("SET LOCAL search_path = x; DO $$ BEGIN NULL; END $$;", both),
        ("COMMIT; SET LOCAL search_path = x;", both),
        (
            "SET search_path = s; SET LOCAL search_path = x;",
            "WRITES x.a <or s>",
        ),
        (
            "SET search_path = s; SET LOCAL search_path TO DEFAULT;",
            "WRITES a <or s>",
        ),
        // It is known to count, or to be over.
        ("BEGIN; SET LOCAL search_path = x;", "WRITES x.a"),
        (
            "BEGIN; DO $$ BEGIN SET LOCAL search_path = x; END $$;",
            "WRITES x.a",
        ),
        (
            "SET LOCAL search_path = y; BEGIN; SET LOCAL search_path = x;",
            "WRITES x.a",
        ),
        ("BEGIN; SET LOCAL search_path = x; COMMIT;", "WRITES a"),
        ("SET LOCAL search_path = x; COMMIT;", "WRITES a"),
        ("SET LOCAL search_path = x; ROLLBACK;", "WRITES a"),
        ("SET LOCAL search_path = x; BEGIN; COMMIT;", "WRITES a"),
        ("SET LOCAL search_path = x; BEGIN; ROLLBACK;", "WRITES a"),
        (
            "SET LOCAL search_path = y; SET search_path = x;",
            "WRITES x.a",
        ),
        ("SET LOCAL lock_timeout = '5s';", "WRITES a"),
        // Both ways lead to the same schema.
        (
            "SET search_path = x; SET LOCAL search_path = x;",
            "WRITES x.a",
        ),
        ("SET LOCAL search_path = public;", "WRITES public.a"),
    ] {
        let found = describe(&analyze(&format!("{before}\nDELETE FROM a;")));
        assert_eq!(
            found.last().unwrap(),
            &format!("2 - {expected}"),
            "{before}"
        );
    }
    let script = "SET LOCAL search_path = x, public;\nCREATE TABLE a (b int REFERENCES c);\nALTER TABLE a ADD y int;\nALTER TABLE c ADD y int;\nCREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'TABLE a';";
    expect(&[
        (
            script,
            &[
                "2 - ? unknown_schema",
                "2 a REFERENCES x|public.c <or >",
                "2 define table x.a",
                "3 change table x.a <or >",
                "4 change table c",
                "5 - ? unknown_schema",
                "5 define function x.f()",
                "5 f READS a",
            ],
        ),
        (
            &format!("BEGIN; {script}"),
            &[
                "2 a REFERENCES x|public.c",
                "2 define table x.a",
                "3 change table x.a",
                "4 change table c",
                "5 define function x.f()",
                "5 f READS a",
            ],
        ),
        // The caller of a function always has a transaction.
        (
            "CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS $$ BEGIN SET LOCAL search_path = x; DELETE FROM a; END $$;",
            &["1 define function f()", "1 f WRITES x.a"],
        ),
    ]);
}

#[test]
fn more_notations_of_psql() {
    expect(&[
        (
            "TABLE a \\watch 5\nSELECT * FROM b WHERE x = $1 \\bind 'y' \\g\nSELECT 1 \\parse p\n\\bind_named p 1 \\g\nTABLE c;",
            &["1 - READS a", "2 - READS b", "5 - READS c"],
        ),
        (
            "SELECT JSON_OBJECT('a':f(1), 'b' : id), :'x', :y FROM t;",
            &["1 - EXECUTES f/1", "1 - READS t"],
        ),
    ]);
}

/// The syntax tree would take a hundred times the size of the text.
#[test]
fn statements_that_are_too_large_are_not_parsed() {
    let calls = format!(
        "INSERT INTO a VALUES (f(){});\nTABLE b;",
        ", f()".repeat(300_000)
    );
    let constants = format!(
        "INSERT INTO a VALUES (1){};\nTABLE b;",
        ", (1)".repeat(300_000)
    );
    assert_eq!(
        describe(&analyze(&calls)),
        ["1 - ? analysis_failed", "2 - READS b"]
    );
    assert_eq!(
        describe(&analyze(&constants)),
        ["1 - WRITES a", "2 - READS b"]
    );
}

#[test]
fn set_local_compares_creation_schemas_without_losing_search_paths() {
    expect(&[
        (
            "SET LOCAL search_path = public, extensions;\nCREATE TABLE t1(id int);\nTABLE t1;",
            &[
                "2 define table public.t1",
                "3 - READS public|extensions.t1 <or >",
            ],
        ),
        (
            "SELECT set_config('search_path', 'public, extensions', true);\nCREATE TABLE t1(id int);",
            &[
                "1 - maybe EXECUTES public|extensions.set_config/3 <or >",
                "2 define table public.t1",
            ],
        ),
        (
            "SET LOCAL search_path = app, public;\nCREATE TABLE t1(id int);",
            &["2 - ? unknown_schema", "2 define table app.t1"],
        ),
        (
            "SET LOCAL search_path = app, public;\nCREATE TRIGGER t AFTER INSERT ON orders EXECUTE FUNCTION app.audit();\nCREATE RULE r AS ON DELETE TO orders DO NOTHING;",
            &[
                "2 define trigger app.t on orders",
                "2 t on orders EXECUTES app.audit/0",
                "2 t on orders FIRES_ON app|public.orders <or >",
                "3 define rule app.r on orders",
                "3 r on orders FIRES_ON app|public.orders <or >",
            ],
        ),
    ]);
}

#[test]
fn otherwise_allows_a_default_path_but_rejects_empty_names() {
    let units = [Unit {
        file: "sample.sql".into(),
        text: "SET LOCAL search_path = app; ALTER TABLE a ADD id int; TABLE a;".into(),
        ..Unit::default()
    }];
    let results = PostgreSqlAnalyzer.analyze(&units).unwrap();
    validate(&PostgreSqlAnalyzer, &units, &results).unwrap();
    for definition in [true, false] {
        let mut invalid = results.clone();
        let alternative = if definition {
            &mut invalid[0].definitions[0].otherwise
        } else {
            &mut invalid[0].references[0].otherwise
        };
        let schemas = alternative.as_mut().unwrap();
        assert!(schemas.is_empty());
        schemas.push(String::new());
        let error = validate(&PostgreSqlAnalyzer, &units, &invalid).unwrap_err();
        assert!(error.to_string().contains("a name is empty"), "{error}");
    }
}
