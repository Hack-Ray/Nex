//! The real .NET worker. Build it, set NEX_SQL_WORKER, then add `-- --ignored`; see
//! README.md. Without that variable these tests fail instead of passing silently.

use nex_analyzers::{sql_server, worker::Worker, WORKER_VARIABLE};
use nex_core::analysis::{validate, Analysis, SourceAnalyzer, Unit};
use nex_core::contract;

fn worker() -> Worker {
    let path = std::env::var_os(WORKER_VARIABLE)
        .unwrap_or_else(|| panic!("set {WORKER_VARIABLE} to the built worker"));
    sql_server(path.into())
}

fn analyze(texts: &[&str]) -> Vec<Analysis> {
    let units: Vec<_> = texts
        .iter()
        .map(|text| Unit {
            file: "sample.sql".into(),
            text: (*text).into(),
            ..Unit::default()
        })
        .collect();
    let worker = worker();
    let results = worker.analyze(&units).unwrap();
    validate(&worker, &units, &results).unwrap();
    results
}

/// `<line> <owner> <what>`, sorted, where definitions have no owner.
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
    let mut lines: Vec<(u32, String)> = Vec::new();
    for d in &result.definitions {
        let schema: Vec<_> = d.schema.iter().cloned().collect();
        let verb = if d.partial { "change" } else { "define" };
        let name = join(&d.database, &schema, &d.name);
        let inside = d.from.map(|_| owner(d.from) + " ").unwrap_or_default();
        lines.push((d.line, format!("{inside}{verb} {} {name}", d.kind)));
    }
    for r in &result.references {
        let name = join(&r.database, &r.schemas, &r.name);
        let maybe = if r.uncertain { "maybe " } else { "" };
        lines.push((
            r.line,
            format!("{} {maybe}{} {name}", owner(r.from), r.kind),
        ));
    }
    for f in &result.findings {
        lines.push((
            f.line,
            format!("{} ? {}: {}", owner(f.from), f.code, f.detail),
        ));
    }
    lines.sort();
    let print = |(line, text)| format!("{line} {text}");
    lines.into_iter().map(print).collect()
}

/// Each case is a script and all that must be found in it.
fn expect(cases: &[(&str, &[&str])]) {
    let texts: Vec<_> = cases.iter().map(|(text, _)| *text).collect();
    for ((text, expected), result) in cases.iter().zip(analyze(&texts)) {
        assert_eq!(describe(&result), *expected, "{text}");
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn real_worker_passes_the_contract() {
    contract::check(
        &worker(),
        &contract::Samples {
            valid: "CREATE PROCEDURE dbo.SaveOrder AS\nBEGIN\n  UPDATE dbo.Orders\n  SET Total = 1;\n  EXEC (@sql);\nEND",
            broken: "EXEC dbo.Login N'nex_contract_secret",
        },
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn definitions_of_every_kind() {
    expect(&[
        (
            "CREATE TABLE dbo.Orders (Id int, CustomerId int\n REFERENCES dbo.Customers(Id), Tax AS dbo.Tax(Id))\nGO\nALTER TABLE [Orders] ADD\n CONSTRAINT fk FOREIGN KEY (Id) REFERENCES sales.[Other Table] (Id)\nGO\nALTER TABLE dbo.Orders DROP COLUMN x",
            &[
                "1 define table dbo.Orders",
                "2 Orders EXECUTES dbo.Tax",
                "2 Orders REFERENCES dbo.Customers",
                "4 change table Orders",
                "5 Orders REFERENCES sales.Other Table",
                "7 change table dbo.Orders",
            ],
        ),
        (
            "CREATE VIEW v AS SELECT * FROM dbo.a\nGO\nALTER VIEW v AS SELECT * FROM b\nGO\nCREATE OR ALTER VIEW s.v AS SELECT 1 x",
            &[
                "1 define view v",
                "1 v READS dbo.a",
                "3 define view v",
                "3 v READS b",
                "5 define view s.v",
            ],
        ),
        (
            "CREATE FUNCTION dbo.f() RETURNS int AS BEGIN RETURN (SELECT COUNT(*) FROM dbo.a) END\nGO\nALTER FUNCTION dbo.g() RETURNS TABLE AS RETURN SELECT * FROM dbo.b\nGO\nCREATE OR ALTER FUNCTION dbo.h() RETURNS @t TABLE (i int) AS BEGIN INSERT @t SELECT i FROM dbo.c; RETURN END",
            &[
                "1 define function dbo.f",
                "1 f READS dbo.a",
                "3 define function dbo.g",
                "3 g READS dbo.b",
                "5 define function dbo.h",
                "5 h READS dbo.c",
            ],
        ),
        (
            "CREATE TRIGGER sales.t ON sales.Orders AFTER INSERT AS\nINSERT dbo.Audit SELECT i.Id FROM inserted i JOIN deleted d ON 1 = 1\nGO\nALTER TRIGGER u ON sales.Orders AFTER UPDATE AS SELECT 1\nGO\nCREATE OR ALTER TRIGGER ddl ON DATABASE FOR CREATE_TABLE AS SELECT 1",
            &[
                "1 define trigger sales.t",
                "1 t FIRES_ON sales.Orders",
                "2 t WRITES dbo.Audit",
                "4 define trigger sales.u",
                "4 u FIRES_ON sales.Orders",
                "6 define trigger ddl",
            ],
        ),
        (
            "CREATE SYNONYM dbo.o FOR Shop.dbo.Orders\nGO\nCREATE SYNONYM dbo.r FOR srv.Shop.dbo.Orders",
            &[
                "1 define synonym dbo.o",
                "1 o REFERENCES Shop/dbo.Orders",
                "3 define synonym dbo.r",
                "3 r ? linked_server: srv.Shop.dbo.Orders",
            ],
        ),
        (
            "CREATE PROCEDURE dbo.clr AS EXTERNAL NAME a.b.c",
            &[
                "1 clr ? external_code: the body is in a .NET assembly",
                "1 define procedure dbo.clr",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn procedures_look_in_their_own_schema_first() {
    expect(&[
        (
            "CREATE PROC sales.p AS SELECT * FROM Orders; EXEC q\nGO\nALTER PROC p AS SELECT * FROM Orders\nGO\nCREATE OR ALTER PROC dbo.p AS SELECT * FROM Orders\nGO\nSELECT * FROM Orders",
            &[
                "1 define procedure sales.p",
                "1 p EXECUTES sales|dbo.q",
                "1 p READS sales|dbo.Orders",
                "3 define procedure p",
                "3 p READS dbo.Orders",
                "5 define procedure dbo.p",
                "5 p READS dbo.Orders",
                "7 - READS Orders",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn reads_and_writes_have_the_line_of_the_name() {
    expect(&[
        (
            "INSERT INTO\n  dbo.a (x)\nSELECT x\nFROM dbo.b\nWHERE EXISTS (SELECT 1\n  FROM dbo.c)",
            &["2 - WRITES dbo.a", "4 - READS dbo.b", "6 - READS dbo.c"],
        ),
        (
            "UPDATE o\nSET x = (SELECT MAX(x) FROM dbo.m)\nFROM dbo.Orders o\nJOIN dbo.Items i ON 1 = 1\nJOIN dbo.Orders other ON 1 = 1",
            &[
                "1 - WRITES dbo.Orders",
                "2 - READS dbo.m",
                "4 - READS dbo.Items",
                "5 - READS dbo.Orders",
            ],
        ),
        (
            "DELETE dbo.Orders FROM dbo.Orders JOIN dbo.b ON 1 = 1\nDELETE FROM O OUTPUT deleted.x INTO dbo.Audit FROM (dbo.Orders o CROSS JOIN dbo.b)",
            &[
                "1 - READS dbo.b",
                "1 - WRITES dbo.Orders",
                "2 - READS dbo.b",
                "2 - WRITES dbo.Audit",
                "2 - WRITES dbo.Orders",
            ],
        ),
        (
            "MERGE dbo.a AS t\nUSING dbo.b AS s ON t.i = s.i\nWHEN MATCHED THEN UPDATE SET x = (SELECT 1 FROM dbo.c)\nWHEN NOT MATCHED THEN INSERT (i) VALUES (1);",
            &["1 - WRITES dbo.a", "2 - READS dbo.b", "3 - READS dbo.c"],
        ),
        (
            "TRUNCATE TABLE dbo.a\nSELECT * INTO dbo.b FROM dbo.c\nBULK INSERT dbo.d FROM 'x'",
            &[
                "1 - WRITES dbo.a",
                "2 - READS dbo.c",
                "2 - WRITES dbo.b",
                "3 - WRITES dbo.d",
            ],
        ),
        (
            "DECLARE c CURSOR FOR SELECT * FROM dbo.a\nIF EXISTS (SELECT * FROM dbo.b)\n  WHILE 1 = 1 BEGIN TRY DELETE dbo.c END TRY BEGIN CATCH DELETE dbo.d END CATCH",
            &[
                "1 - READS dbo.a",
                "2 - READS dbo.b",
                "3 - WRITES dbo.c",
                "3 - WRITES dbo.d",
            ],
        ),
        (
            "CREATE PROC dbo.p AS\nDROP TABLE dbo.a\nALTER TABLE dbo.b SWITCH TO dbo.c\nGO\nDROP TABLE dbo.a",
            &[
                "1 define procedure dbo.p",
                "2 p DROPS dbo.a",
                "3 p WRITES dbo.c",
                "3 p change table dbo.b",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn names_that_are_not_tables_are_left_out() {
    expect(&[
        // Temporary tables, variables, derived tables and their aliases.
        (
            "CREATE TABLE #t (i int); DECLARE @v TABLE (i int);\nINSERT #t SELECT * FROM @v; INSERT @v SELECT * FROM #t; DROP TABLE #t\nSELECT * FROM (SELECT * FROM dbo.a) d; SELECT * FROM tempdb..#t\nUPDATE x SET i = 1 FROM #t x; DELETE v FROM @v v; TRUNCATE TABLE #t",
            &["3 - READS dbo.a"],
        ),
        // A common table expression hides a table only after its definition.
        (
            "WITH a AS (SELECT * FROM b),\n b AS (SELECT * FROM dbo.b)\nSELECT * FROM a JOIN B ON 1 = 1 JOIN dbo.a ON 1 = 1;\nSELECT * FROM a",
            &[
                "1 - READS b",
                "2 - READS dbo.b",
                "3 - READS dbo.a",
                "4 - READS a",
            ],
        ),
        // Writing to an expression writes to its only table.
        (
            "WITH c AS (SELECT * FROM dbo.a) DELETE FROM c;\nUPDATE d SET x = 1 FROM (SELECT * FROM dbo.b) d;\nWITH c AS (SELECT a.* FROM dbo.a JOIN dbo.b ON 1 = 1) UPDATE c SET x = 1",
            &[
                "1 - READS dbo.a",
                "1 - WRITES dbo.a",
                "2 - READS dbo.b",
                "2 - WRITES dbo.b",
                "3 - ? ambiguous_target: c does not stand for exactly one table",
                "3 - READS dbo.a",
                "3 - READS dbo.b",
            ],
        ),
        // Outside of a trigger these are ordinary names.
        ("SELECT * FROM inserted", &["1 - READS inserted"]),
        // Built-in functions, methods and system objects.
        (
            "SELECT COUNT(*), LEN(x), n.c.value('.', 'int'), hierarchyid::GetRoot() FROM STRING_SPLIT('a', ',')\nCROSS APPLY t.X.nodes('/a') n(c) CROSS APPLY OPENJSON('x')\nSELECT * FROM sys.objects; SELECT * FROM Information_Schema.Tables; EXEC sys.sp_addextendedproperty",
            // These two only matter when such functions exist.
            &["1 - maybe EXECUTES n/c.value", "2 - maybe EXECUTES t/X.nodes"],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn calls_and_what_cannot_be_followed() {
    expect(&[
        (
            "EXEC dbo.p\nEXECUTE @r = [dbo].[q] @a = 1\nINSERT dbo.t EXEC dbo.g\nSELECT dbo.f(1), Shop.dbo.f(2) FROM dbo.tvf(1) JOIN other(2) ON 1 = 1",
            &[
                "1 - EXECUTES dbo.p",
                "2 - EXECUTES dbo.q",
                "3 - EXECUTES dbo.g",
                "3 - WRITES dbo.t",
                "4 - EXECUTES Shop/dbo.f",
                "4 - EXECUTES dbo.f",
                "4 - EXECUTES dbo.tvf",
                "4 - EXECUTES other",
            ],
        ),
        (
            "CREATE PROC dbo.p @n sysname AS\nEXEC (@n)\nEXEC ('SELECT 1')\nEXEC @n\nEXEC sp_executesql @n\nEXEC sys.SP_EXECUTESQL N'SELECT * FROM dbo.a'\nEXEC ('x') AT srv\nEXEC srv.Shop.dbo.p",
            &[
                "1 define procedure dbo.p",
                "2 p ? dynamic_sql: EXEC (...)",
                "3 p ? dynamic_sql: EXEC (...)",
                "4 p ? dynamic_sql: EXEC @n",
                "5 p ? dynamic_sql: EXEC sp_executesql",
                "6 p ? dynamic_sql: EXEC SP_EXECUTESQL",
                "7 p ? linked_server: EXEC AT srv",
                "8 p ? linked_server: srv.Shop.dbo.p",
            ],
        ),
        (
            "SELECT * FROM Shop.dbo.a; SELECT * FROM Shop..b\nSELECT * FROM srv.Shop.dbo.c\nSELECT * FROM OPENQUERY(srv, 'x') q\nSELECT * FROM OPENROWSET(BULK 'f', SINGLE_CLOB) z",
            &[
                "1 - READS Shop/b",
                "1 - READS Shop/dbo.a",
                "2 - ? linked_server: srv.Shop.dbo.c",
                "3 - ? linked_server: OPENQUERY on srv",
                "4 - ? external_data: OPENROWSET",
            ],
        ),
        (
            "USE [Shop]\nGO\nCREATE TABLE dbo.a (i int)\nGO\nSELECT * FROM a",
            &["3 define table Shop/dbo.a", "5 - READS Shop/a"],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn batches_and_errors_keep_the_rest_and_the_lines() {
    expect(&[
        (
            "SELECT * FROM dbo.a\ngo 5\nSELECT * FROM dbo.b\nGO 2 -- twice\n/*\nGO\n*/ SELECT * FROM dbo.c",
            &["1 - READS dbo.a", "3 - READS dbo.b", "7 - READS dbo.c"],
        ),
        (
            "CREATE TABLE dbo.a (i int)\nGO\nCREATE PROC dbo.bad AS SELECT FORM x WHERE\nGO\nSELECT * FROM dbo.a",
            &[
                "1 define table dbo.a",
                "4 - ? parse_error: syntax error 46010; this part is not analyzed",
                "5 - READS dbo.a",
            ],
        ),
        (
            "SELECT * FROM dbo.a\rGO\rSELECT * FROM [dbo].\"odd.na\"\"me\"",
            &["1 - READS dbo.a", "3 - READS dbo.odd.na\"me"],
        ),
        ("-- only a comment", &[]),
    ]);
    // Far more nesting than the default stack allows.
    let deep = format!("SELECT 'a'{} FROM dbo.a", "+'a'".repeat(20_000));
    assert_eq!(describe(&analyze(&[&deep])[0]), ["1 - READS dbo.a"]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn given_a_failed_use_then_only_explicit_databases_are_known_until_the_next_use() {
    let script = "USE Shop
GO
CREATE TABLE dbo.Orders(i int)
GO
CREATE TABLE dbo.Partial(i int); uSe /* comment */ $(Arch)
GO
CREATE TABLE dbo.Log(i int)
GO
SELECT * FROM dbo.Orders
GO
CREATE TABLE Archive.dbo.Audit(i int)
GO
SELECT * FROM Shop.dbo.Orders
GO
USE Archive
GO
CREATE TABLE dbo.Events(i int)";
    expect(&[(
        script,
        &[
            "3 define table Shop/dbo.Orders",
            "5 - ? parse_error: syntax error 46010; this part is not analyzed",
            "7 - ? unknown_database: the current database is unknown after a skipped batch with USE",
            "9 - ? unknown_database: the current database is unknown after a skipped batch with USE",
            "11 define table Archive/dbo.Audit",
            "13 - READS Shop/dbo.Orders",
            "17 define table Archive/dbo.Events",
        ],
    )]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn given_a_sqlcmd_suffix_then_the_partial_database_name_is_not_used() {
    let script = "USE Shop\nGO\nUSE Shop_$(Env)\nGO\nCREATE TABLE dbo.Orders(i int)";
    let result = &analyze(&[script])[0];
    assert!(result.definitions.is_empty());
    assert!(result
        .findings
        .iter()
        .any(|finding| finding.code == "parse_error" && finding.line == 3));
    assert!(result
        .findings
        .iter()
        .any(|finding| finding.code == "unknown_database" && finding.line == 5));
}

#[test]
#[ignore = "needs the .NET worker"]
fn missing_go_retains_the_parser_error_location() {
    let script = "USE Shop\nGO\nCREATE TABLE dbo.K(i int)\nGO\nSET NOCOUNT ON\nCREATE PROC dbo.P AS SELECT * FROM dbo.K";
    let result = &analyze(&[script])[0];
    assert!(result.findings.iter().any(|finding| {
        finding.code == "parse_error"
            && finding.line == 6
            && finding.detail == "syntax error 46010; this SQL input is not analyzed"
    }));
    assert!(result.definitions.is_empty());
    assert!(result.references.is_empty());
}

#[test]
#[ignore = "needs the .NET worker"]
fn unrelated_parse_error_preserves_statements_in_the_same_batch() {
    let script = "USE Shop
CREATE TABLE dbo.A(i int);
CREATE TABLE dbo.B(i int);
INSERT dbo.A SELECT * FROM dbo.B;
GRANT SELECT ON dbo.A TO $(AppUser);
INSERT dbo.B SELECT * FROM dbo.A;";
    let result = &analyze(&[script])[0];
    assert_eq!(result.definitions.len(), 2);
    assert_eq!(result.references.len(), 4);
    assert!(result
        .definitions
        .iter()
        .all(|definition| definition.database.as_deref() == Some("Shop")));
    assert_eq!(result.findings.len(), 1);
    assert_eq!(result.findings[0].code, "parse_error");
    assert_eq!(result.findings[0].line, 5);
    let detail = &result.findings[0].detail;
    assert!(detail
        .strip_prefix("syntax error ")
        .and_then(|detail| detail.strip_suffix("; only parsed statements are analyzed"))
        .is_some_and(|number| number.parse::<u32>().is_ok()));
}

#[test]
#[ignore = "needs the .NET worker"]
fn given_use_only_in_comments_or_literals_then_an_error_keeps_the_database() {
    let script = "USE Shop\nGO\nSELECT 'USE', [USE] FROM /* USE */\nGO\nSELECT * FROM dbo.Orders";
    expect(&[(
        script,
        &[
            "4 - ? parse_error: syntax error 46010; this part is not analyzed",
            "5 - READS Shop/dbo.Orders",
        ],
    )]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn parameters_of_other_drivers_are_reported() {
    let unit = |parameters: &str| Unit {
        file: "Shop.cs".into(),
        text: "UPDATE dbo.a SET x = @x".into(),
        parameters: parameters.into(),
        ..Unit::default()
    };
    let results = worker().analyze(&[unit("@name"), unit("%s")]).unwrap();
    assert_eq!(describe(&results[0]), ["1 - WRITES dbo.a"]);
    assert_eq!(
        describe(&results[1]),
        ["1 - ? unsupported_parameters: T-SQL has no parameters like %s"]
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn a_script_starts_in_the_given_database_until_it_names_another_one() {
    let unit = |text: &str| Unit {
        file: "Sales/sample.sql".into(),
        text: text.into(),
        database: Some("Sales".into()),
        ..Unit::default()
    };
    let units = [
        unit("CREATE TABLE dbo.Orders (i int)\nGO\nSELECT * FROM Users.dbo.Account\nGO\nUSE Archive\nGO\nSELECT * FROM dbo.Orders"),
        unit("SELECT * FROM dbo.Orders\nGO\nUSE $(Other)\nGO\nSELECT * FROM dbo.Orders"),
    ];
    let results = worker().analyze(&units).unwrap();
    assert_eq!(
        describe(&results[0]),
        [
            "1 define table Sales/dbo.Orders",
            "3 - READS Users/dbo.Account",
            "7 - READS Archive/dbo.Orders",
        ]
    );
    // A database that cannot be read is unknown. It is not the first one again.
    assert_eq!(
        describe(&results[1]),
        [
            "1 - READS Sales/dbo.Orders",
            "3 - ? parse_error: syntax error 46010; this part is not analyzed",
            "5 - ? unknown_database: the current database is unknown after a skipped batch with USE",
        ]
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn empty_parts_of_names_are_left_out() {
    expect(&[
        (
            "SELECT Demo..Tax(1)\nSELECT * FROM Demo..Orders\nEXEC Demo..SaveOrder\nSELECT * FROM Demo..Lines(1)\nCREATE TABLE Demo..Items (i int)",
            &[
                "1 - EXECUTES Demo/Tax",
                "2 - READS Demo/Orders",
                "3 - EXECUTES Demo/SaveOrder",
                "4 - EXECUTES Demo/Lines",
                "5 define table Demo/Items",
            ],
        ),
        (
            "EXEC ..p\nSELECT ..f(1)\nEXEC srv.Demo..p",
            &[
                "1 - EXECUTES p",
                "2 - EXECUTES f",
                "3 - ? linked_server: srv.Demo..p",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn syntax_errors_never_quote_the_script() {
    let script = format!(
        "SELECT 1\nEXEC dbo.Login N'password={}",
        "x".repeat(100_000)
    );
    let file = "; this SQL input is not analyzed";
    let cases = [
        (script.as_str(), file),
        ("CREATE TABLE dbo.T(i int)\nGO\nSELECT 'secret_word", file),
        ("SELECT * FROM dbo.T\nGO\nSELECT [secret_word", file),
        ("SELECT * FROM dbo.T\nGO\nSELECT \"secret_word", file),
        ("SELECT * FROM dbo.T\nGO\n/* secret_word", file),
    ];
    let texts: Vec<_> = cases.iter().map(|(text, _)| *text).collect();
    for ((text, scope), result) in cases.into_iter().zip(analyze(&texts)) {
        assert!(result.definitions.is_empty());
        assert!(result.references.is_empty());
        assert!(!result.findings.is_empty(), "{:.60}", text);
        for finding in &result.findings {
            assert_eq!(finding.code, "parse_error");
            let detail = &finding.detail;
            let number = detail
                .strip_prefix("syntax error ")
                .and_then(|d| d.strip_suffix(scope));
            assert!(
                number.is_some_and(|n| n.parse::<u32>().is_ok()),
                "{detail:.200}"
            );
        }
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn objects_inside_create_schema_belong_to_it() {
    expect(&[
        (
            "CREATE SCHEMA sales AUTHORIZATION bob\nCREATE TABLE Orders (i int REFERENCES dbo.c(i))\nCREATE VIEW v AS SELECT * FROM Orders\nCREATE TABLE other.t (i int)\nGO\nCREATE TABLE a (i int)\nGO\nCREATE SCHEMA AUTHORIZATION bob CREATE TABLE b (i int)",
            &[
                "2 Orders REFERENCES dbo.c",
                "2 define table sales.Orders",
                "3 define view sales.v",
                "3 v READS Orders",
                "4 define table other.t",
                "6 define table a",
                "8 define table bob.b",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn changes_inside_a_module_belong_to_it() {
    expect(&[
        (
            "CREATE PROC dbo.Move AS\nALTER TABLE dbo.Fact SWITCH TO dbo.Arch\nALTER TABLE dbo.Fact ADD x int REFERENCES dbo.c(i)\nALTER TABLE #t ADD y int\nGO\nALTER TABLE dbo.Fact REBUILD",
            &[
                "1 define procedure dbo.Move",
                "2 Move WRITES dbo.Arch",
                "2 Move change table dbo.Fact",
                "3 Fact REFERENCES dbo.c",
                "3 Move change table dbo.Fact",
                "6 change table dbo.Fact",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn writetext_and_updatetext_write() {
    expect(&[
        (
            "WRITETEXT dbo.Docs.Body @p 'x'\nWRITETEXT BULK Shop..Docs.Body @p 'x'\nUPDATETEXT Docs.Body @p 0 NULL 'x'\nUPDATETEXT dbo.Docs.Body @p 0 NULL dbo.Old.Body @q\nWRITETEXT #t.Body @p 'x'",
            &[
                "1 - WRITES dbo.Docs",
                "2 - WRITES Shop/Docs",
                "3 - WRITES Docs",
                "4 - READS dbo.Old",
                "4 - WRITES dbo.Docs",
            ],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn functions_named_like_xml_methods_are_not_dropped() {
    expect(&[
        (
            "SELECT dbo.value('a', 'int'), dbo.query('/a')\nSELECT sales.value('a', 'b'), sales.exist('/a', 'b'), sales.VALUE('/a', 'b'), x.query(@p)\nSELECT * FROM dbo.nodes('/a')",
            &[
                "1 - EXECUTES dbo.query",
                "1 - EXECUTES dbo.value",
                "2 - EXECUTES sales.VALUE",
                "2 - EXECUTES sales.exist",
                "2 - EXECUTES sales.value",
                "2 - EXECUTES x.query",
                "3 - EXECUTES dbo.nodes",
            ],
        ),
        (
            "SELECT Data.value('(/a)[1]', 'int'), d.Data.query('a') FROM dbo.Docs d\nUPDATE dbo.Docs SET Data.modify('delete /a')\nSELECT @x.value('a', 'int')",
            &[
                "1 - READS dbo.Docs",
                "1 - maybe EXECUTES Data.value",
                "1 - maybe EXECUTES d/Data.query",
                "2 - WRITES dbo.Docs",
                "2 - maybe EXECUTES Data.modify",
            ],
        ),
    ]);
}

/// Names of the definitions whose hash differs, and `*` for the rest of the file.
fn changed(before: &str, after: &str) -> Vec<String> {
    let results = analyze(&[before, after]);
    let [before, after] = results.as_slice() else {
        panic!("two results")
    };
    let mut names = Vec::new();
    assert_eq!(before.definitions.len(), after.definitions.len());
    for (a, b) in before.definitions.iter().zip(&after.definitions) {
        assert!(a.content.is_some() && a.name == b.name);
        if a.content != b.content {
            names.push(a.name.clone());
        }
    }
    assert!(before.surroundings.is_some());
    if before.surroundings != after.surroundings {
        names.push("*".into());
    }
    names
}

#[test]
#[ignore = "needs the .NET worker"]
fn hashes_tell_which_object_of_a_script_changed() {
    let script = "SET ANSI_NULLS ON
GO
CREATE TABLE dbo.T (Id int, Name nvarchar(10))
GO
CREATE PROCEDURE dbo.P @a int AS
BEGIN
  -- why
  SELECT Id FROM dbo.T WHERE Name = N'x  y'
END
GO
ALTER TABLE dbo.T ADD Total money
";
    let none: [&str; 0] = [];
    let to = |from: &str, to: &str| {
        assert!(script.contains(from), "{from}");
        changed(script, &script.replace(from, to))
    };
    assert_eq!(to("-- why", "/* because */"), none);
    assert_eq!(to("  SELECT Id FROM", "SELECT\r\n\tId\r\nFROM"), none);
    assert_eq!(to("\n", "\r\n"), none);
    assert_eq!(to("GO\nALTER", "GO\n\nGO 2\n;ALTER"), none);
    assert_eq!(to("SELECT Id", "SELECT Name"), ["P"]);
    assert_eq!(to("@a int", "@a bigint"), ["P"]);
    // White space in a text is part of it.
    assert_eq!(to("x  y", "x y"), ["P"]);
    assert_eq!(to("nvarchar(10)", "nvarchar(20)"), ["T"]);
    assert_eq!(to("Total money", "Total int"), ["T"]);
    assert_eq!(to("ANSI_NULLS ON", "ANSI_NULLS OFF"), ["*"]);
    // What the parser cannot read is still text that changed.
    let broken = format!("{script}GO\nCREATE PROCEDURE oops oops 1");
    assert_eq!(changed(&broken, &broken.replace(" 1", " 2")), ["*"]);
}

/// A script with an error has to tell that something changed, wherever that was.
#[test]
#[ignore = "needs the .NET worker"]
fn hashes_cover_what_an_error_leaves_out() {
    // Batches without their database, and statements that the parser gave up on.
    let script = "CREATE TABLE dbo.T (Id int)
GO
USE $(Arch)
GO
CREATE TABLE dbo.Lost (Id int)
GO
CREATE TABLE Shop.dbo.Kept (Id int);
GRANT SELECT ON dbo.T TO $(Reader);
";
    let to = |from: &str, to: &str| {
        assert!(script.contains(from), "{from}");
        changed(script, &script.replace(from, to))
    };
    let none: [&str; 0] = [];
    assert_eq!(to("GRANT", "-- why\r\nGRANT"), none);
    assert_eq!(to("dbo.T (Id int)", "dbo.T (Id bigint)"), ["T"]);
    assert_eq!(to("Kept (Id int)", "Kept (Id bigint)"), ["Kept"]);
    assert_eq!(to("Lost (Id int)", "Lost (Id bigint)"), ["*"]);
    assert_eq!(to("$(Arch)", "$(Other)"), ["*"]);
    assert_eq!(to("$(Reader)", "$(Writer)"), ["*"]);

    // Nothing was read, so only the hash of the whole file can tell.
    for lost in ["CREATE TABLE dbo.T (Id int)\nGO\nSELECT 'open", "/* open"] {
        let result = &analyze(&[lost])[0];
        assert_eq!(result.findings[0].code, "parse_error");
        assert!(result.definitions.is_empty() && result.surroundings.is_none());
    }
}

/// An update of nex or its removal deletes the files of a worker that runs. It loads its
/// libraries when it first needs them, so what it still finds then is not certain.
#[test]
#[ignore = "needs the .NET worker"]
fn given_a_library_that_goes_away_then_the_worker_never_finishes() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};
    use std::{env, fs, path::PathBuf};
    let installed = PathBuf::from(env::var_os(WORKER_VARIABLE).unwrap());
    let folder = env::temp_dir().join(format!("nex-gone-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    for entry in fs::read_dir(installed.parent().unwrap()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            fs::copy(&path, folder.join(path.file_name().unwrap())).unwrap();
        }
    }
    // Never loaded, so Windows can delete it while the worker runs, and nothing else fails.
    let library = folder.join("Unused.dll");
    fs::copy(folder.join("nex-sql-worker.dll"), &library).unwrap();
    let list = folder.join("nex-sql-worker.deps.json");
    let own = r#""nex-sql-worker.dll": {}"#;
    let text = fs::read_to_string(&list).unwrap();
    assert!(text.contains(own), "{text}");
    fs::write(
        &list,
        text.replace(own, &format!(r#"{own}, "Unused.dll": {{}}"#)),
    )
    .unwrap();
    let run = |goes_away: bool| {
        let mut worker = Command::new(folder.join(installed.file_name().unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = worker.stdin.take().unwrap();
        let mut output = BufReader::new(worker.stdout.take().unwrap());
        let mut line = String::new();
        writeln!(input, r#"{{"type":"hello","protocol":2}}"#).unwrap();
        output.read_line(&mut line).unwrap();
        assert!(line.contains("hello"), "{line}");
        if goes_away {
            fs::remove_file(&library).unwrap();
        }
        let file = r#"{"type":"analyze","id":0,"language":"tsql","database_kind":"sqlserver","file":"a.sql","parameters":"","text":"SELECT 1"}"#;
        writeln!(input, "{file}\n{{\"type\":\"end\",\"count\":1}}").unwrap();
        drop(input);
        let (mut rest, mut error) = (String::new(), String::new());
        output.read_to_string(&mut rest).unwrap();
        worker
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        let is_done = rest.contains(r#""type":"end""#);
        (worker.wait().unwrap().success(), is_done, error)
    };
    assert_eq!(run(false), (true, true, String::new()));
    let (success, is_done, error) = run(true);
    let _ = fs::remove_dir_all(&folder);
    assert!(!success && !is_done, "{error}");
    assert!(error.contains("Unused.dll is gone"), "{error}");
}

/// The worker with its input and output, for what nex itself never does.
fn start() -> std::process::Child {
    use std::process::{Command, Stdio};
    Command::new(std::env::var_os(WORKER_VARIABLE).unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Without that a scan that is killed would leave a worker behind, which analyzes on.
#[test]
#[ignore = "needs the .NET worker"]
fn given_nex_is_killed_then_the_worker_stops() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::thread::sleep;
    use std::time::{Duration, Instant};
    // Any process can stand in for nex. This one waits for its input.
    let mut nex = start();
    let mut worker = start();
    let mut input = worker.stdin.take().unwrap();
    let process = nex.id();
    writeln!(
        input,
        r#"{{"type":"hello","protocol":2,"jobs":2,"process":{process}}}"#
    )
    .unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.contains("hello"), "{line}");
    assert!(worker.try_wait().unwrap().is_none());
    nex.kill().unwrap();
    nex.wait().unwrap();
    // The input is still open, so nothing else tells the worker.
    let begin = Instant::now();
    let status = loop {
        if let Some(status) = worker.try_wait().unwrap() {
            break status;
        }
        if begin.elapsed() > Duration::from_secs(60) {
            worker.kill().unwrap();
            panic!("the worker still runs");
        }
        sleep(Duration::from_millis(20));
    };
    assert!(!status.success());
    line.clear();
    output.read_to_string(&mut line).unwrap();
    assert_eq!(line, "");
    drop(input);
}

/// The threads that still work must not make an incomplete result look complete.
#[test]
#[ignore = "needs the .NET worker"]
fn given_one_of_several_jobs_fails_then_the_worker_never_finishes() {
    use std::io::Write;
    let mut worker = start();
    let mut input = worker.stdin.take().unwrap();
    writeln!(input, r#"{{"type":"hello","protocol":2,"jobs":4}}"#).unwrap();
    for id in 0..50 {
        let language = if id == 25 { "plsql" } else { "tsql" };
        // Fails when the worker is gone already.
        let _ = writeln!(
            input,
            r#"{{"type":"analyze","id":{id},"language":"{language}","database_kind":"sqlserver","file":"a.sql","parameters":"","text":"SELECT 1"}}"#
        );
    }
    let _ = writeln!(input, r#"{{"type":"end","count":50}}"#);
    drop(input);
    let out = worker.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(error.contains("the request is not supported"), "{error}");
    let output = String::from_utf8(out.stdout).unwrap();
    assert!(!output.contains(r#""type":"end""#), "{output}");
}

/// U+FDD0 stands for a part of the text that the program does not show.
#[test]
#[ignore = "needs the .NET worker"]
fn text_with_unknown_parts_keeps_the_names_that_are_written() {
    expect(&[
        // Values, conditions, numbers and whole clauses.
        ("SELECT * FROM Orders WHERE Id = \u{fdd0} AND Name LIKE '%\u{fdd0}%'", &["1 - READS Orders"]),
        ("SELECT TOP \u{fdd0} * FROM Orders WHERE \u{fdd0}", &["1 - READS Orders"]),
        ("SELECT * FROM Orders WHERE 1 = 1 \u{fdd0}", &["1 - READS Orders"]),
        ("SELECT \u{fdd0} FROM dbo.a WHERE x IN (\u{fdd0}) ORDER BY \u{fdd0}", &["1 - READS dbo.a"]),
        ("EXEC dbo.SaveOrder '\u{fdd0}', \u{fdd0}", &["1 - EXECUTES dbo.SaveOrder"]),
        ("INSERT dbo.a VALUES (\u{fdd0});\nDELETE dbo.b WHERE i = \u{fdd0}", &["1 - WRITES dbo.a", "2 - WRITES dbo.b"]),
        // Names with such a part are no names.
        ("SELECT * FROM dbo.Orders_\u{fdd0}", &[]),
        ("SELECT * FROM dbo.Orders\u{fdd0}", &[]),
        ("SELECT * FROM [dbo].[\u{fdd0}Orders] JOIN dbo.b ON 1 = 1", &["1 - READS dbo.b"]),
        ("SELECT * FROM \u{fdd0}.Orders", &[]),
        ("SELECT * FROM \u{fdd0}.dbo.Orders", &[]),
        ("EXEC \u{fdd0} 1", &[]),
        ("CREATE TABLE dbo.\u{fdd0} (i int REFERENCES dbo.b(i))", &["1 - REFERENCES dbo.b"]),
        // The other clause can say what `o` is, and the first part what `c` is.
        ("UPDATE o SET x = 1 \u{fdd0}", &["1 - maybe WRITES o"]),
        ("UPDATE dbo.o SET x = 1 \u{fdd0}", &["1 - WRITES dbo.o"]),
        ("\u{fdd0} SELECT * FROM c JOIN dbo.d ON 1 = 1", &["1 - READS dbo.d", "1 - maybe READS c"]),
        ("UPDATE o SET x = 1 FROM \u{fdd0}", &["1 - maybe WRITES o"]),
        ("DELETE o FROM \u{fdd0} WHERE x = 1", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = 1 FROM dbo.a \u{fdd0} WHERE x = 1", &["1 - READS dbo.a", "1 - maybe WRITES o"]),
        ("UPDATE o SET x = 1 FROM dbo.a a JOIN \u{fdd0} ON 1 = 1", &["1 - READS dbo.a", "1 - maybe WRITES o"]),
        ("UPDATE o SET \u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("UPDATE o SET y = 1, x = \u{fdd0}", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = \u{fdd0} WHERE i = \u{fdd0}", &["1 - WRITES o"]),
        ("WITH a AS (SELECT 1 x)\u{fdd0} SELECT * FROM c", &["1 - maybe READS c"]),
        ("WITH \u{fdd0} AS (SELECT 1 x) SELECT * FROM c", &["1 - maybe READS c"]),
        ("WITH a AS (SELECT * FROM dbo.b WHERE i = \u{fdd0}) SELECT * FROM a, c", &["1 - READS c", "1 - READS dbo.b"]),
        // Another part that needs a different form does not make them whole.
        ("SELECT * FROM dbo.Orders\u{fdd0} WHERE Total > 5 \u{fdd0}", &[]),
        ("SELECT * FROM dbo.Orders\u{fdd0} WHERE Total > 5 \u{fdd0} ORDER BY Id", &[]),
        ("SELECT * FROM [dbo].[Orders\u{fdd0}] WHERE Total > 5 \u{fdd0}", &[]),
        ("SELECT * FROM \u{fdd0}Orders WHERE Total > 5 \u{fdd0}", &[]),
        ("SELECT * FROM \u{fdd0}[Orders] WHERE Total > 5 \u{fdd0}", &[]),
        ("SELECT * FROM \u{fdd0} o JOIN dbo.a ON 5 > 5 \u{fdd0}", &["1 - READS dbo.a"]),
        ("SELECT * FROM Shop.\u{fdd0}.Orders WHERE Total > 5 \u{fdd0}", &[]),
        ("DELETE FROM dbo.Orders\u{fdd0} WHERE Id = 5 \u{fdd0}", &[]),
        ("EXEC dbo.Save\u{fdd0} 1 \u{fdd0}", &[]),
        ("SELECT dbo.f\u{fdd0}(1) WHERE 5 > 5 \u{fdd0}", &[]),
        // These go on after a whole name.
        ("SELECT * FROM [dbo].[Orders]\u{fdd0} WHERE Total > 5 \u{fdd0}", &["1 - READS dbo.Orders"]),
        ("SELECT * FROM dbo.Orders WHERE 1 = 1\u{fdd0} ORDER BY Id\u{fdd0}", &["1 - READS dbo.Orders"]),
        // An optional end after other values, which the parser blames on what is before it.
        ("SELECT * FROM dbo.a WHERE Id = \u{fdd0} AND Status = 5 \u{fdd0}", &["1 - READS dbo.a"]),
        ("UPDATE dbo.a SET x = \u{fdd0} WHERE y = 5 \u{fdd0}", &["1 - WRITES dbo.a"]),
        ("DELETE FROM dbo.a WHERE x = \u{fdd0} AND n = '\u{fdd0}' AND y > 5 \u{fdd0} \u{fdd0}", &["1 - WRITES dbo.a"]),
        ("INSERT dbo.a SELECT \u{fdd0}, x FROM dbo.b WHERE x = \u{fdd0} AND y = 5 \u{fdd0} ORDER BY \u{fdd0}", &["1 - READS dbo.b", "1 - WRITES dbo.a"]),
        ("SELECT * FROM dbo.a WHERE x = 5 \u{fdd0}; SELECT TOP \u{fdd0} * FROM dbo.b WHERE x = \u{fdd0} AND y = 5 \u{fdd0}", &["1 - READS dbo.a", "1 - READS dbo.b"]),
        // These parts say nothing about names elsewhere.
        ("WITH a AS (SELECT * FROM b WHERE 1 = 1 \u{fdd0}) SELECT * FROM a, c", &["1 - READS b", "1 - READS c"]),
        ("WITH a AS (\u{fdd0} SELECT * FROM b) SELECT * FROM a, c", &["1 - READS b", "1 - READS c"]),
        ("WITH a AS (SELECT * FROM b \u{fdd0}), \u{fdd0} SELECT * FROM c", &["1 - ? parse_error: syntax error 46010; this SQL input is not analyzed"]),
        ("UPDATE o SET x = '\u{fdd0}'", &["1 - WRITES o"]),
        ("UPDATE o SET \u{fdd0} = 'x' WHERE i = \u{fdd0}", &["1 - WRITES o"]),
        ("UPDATE o SET \u{fdd0}=1 WHERE i = 1", &["1 - WRITES o"]),
        ("DELETE o FROM dbo.a a WHERE x = '\u{fdd0}'", &["1 - READS dbo.a", "1 - WRITES o"]),
        ("DELETE o FROM dbo.a a JOIN dbo.b b ON a.x = '\u{fdd0}'", &["1 - READS dbo.a", "1 - READS dbo.b", "1 - WRITES o"]),
        // A part right after a value can still bring clauses.
        ("UPDATE o SET x = 5\u{fdd0}", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = @v\u{fdd0}", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = 5\u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = 1 OUTPUT inserted.i \u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("DELETE o OUTPUT deleted.i \u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("UPDATE o SET \u{fdd0} = @\u{fdd0} WHERE i = @i", &["1 - WRITES o"]),
        ("UPDATE o SET \u{fdd0} = @\u{fdd0}", &["1 - WRITES o"]),
        ("UPDATE o SET x = x + \u{fdd0} WHERE i = 1", &["1 - WRITES o"]),
        ("UPDATE o SET x = f(\u{fdd0}) WHERE i = 1", &["1 - WRITES o"]),
        ("UPDATE o SET x = 1 OUTPUT inserted.i\u{fdd0}", &["1 - maybe WRITES o"]),
        ("DELETE o OUTPUT deleted.i\u{fdd0}", &["1 - maybe WRITES o"]),
        ("DELETE o FROM dbo.a a JOIN dbo.b b ON a.x = 5\u{fdd0}", &["1 - READS dbo.a", "1 - READS dbo.b", "1 - maybe WRITES o"]),
        ("UPDATE o SET x = 1 FROM dbo.a a JOIN dbo.b b ON a.x = @v\u{fdd0}", &["1 - READS dbo.a", "1 - READS dbo.b", "1 - maybe WRITES o"]),
        // The current database is not the one of the source.
        // Nothing after a WHERE can say what the target is.
        ("DELETE FROM o WHERE 1 = 1 \u{fdd0}", &["1 - WRITES o"]),
        ("DELETE o WHERE 1 = 1 \u{fdd0} AND \u{fdd0}", &["1 - WRITES o"]),
        ("UPDATE o SET x = 1 WHERE i = 1 \u{fdd0}", &["1 - WRITES o"]),
        ("UPDATE o SET x = 1 WHERE i = 1\u{fdd0}", &["1 - WRITES o"]),
        ("UPDATE o SET x = 1 WHERE i = 1 \u{fdd0}; UPDATE o SET x = 1 \u{fdd0}", &["1 - WRITES o", "1 - maybe WRITES o"]),
        ("DELETE FROM o \u{fdd0}", &["1 - maybe WRITES o"]),
        ("DELETE o \u{fdd0} WHERE i = 1 \u{fdd0}", &["1 - maybe WRITES o"]),
        ("UPDATE o SET x = f(1) \u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("DELETE o FROM dbo.a a WHERE 1 = 1 \u{fdd0}", &["1 - READS dbo.a", "1 - WRITES o"]),
        // U+FDD1 is a number.
        ("UPDATE o SET x = @x\u{fdd1} WHERE i = @i\u{fdd1}", &["1 - WRITES o"]),
        ("UPDATE o SET x = 5\u{fdd1}", &["1 - WRITES o"]),
        ("UPDATE o SET x = @x\u{fdd1}\u{fdd0} WHERE i = 1", &["1 - maybe WRITES o"]),
        ("DELETE TOP (\u{fdd1}) o WHERE i IN (\u{fdd1}, -\u{fdd1})", &["1 - WRITES o"]),
        ("SELECT * FROM dbo.a\u{fdd1} JOIN [dbo].[b\u{fdd1}] ON 1 = \u{fdd1} JOIN \u{fdd1}.c ON 1 = 1", &["1 - ? parse_error: syntax error 46010; this SQL input is not analyzed"]),
        ("SELECT * FROM dbo.a\u{fdd1}, [dbo].[b\u{fdd1}], dbo.c", &["1 - READS dbo.c"]),
        ("USE \u{fdd0}; SELECT * FROM dbo.a", &["1 - ? unknown_database: the current database is unknown after a skipped batch with USE"]),
        // No form makes this valid.
        ("SELECT * FROM dbo.a\nWHERE ) \u{fdd0}", &["2 - ? parse_error: syntax error 46010; this SQL input is not analyzed"]),
        ("\u{fdd0} dbo.a SET x = 1", &["1 - ? parse_error: syntax error 46010; this SQL input is not analyzed"]),
    ]);
}
