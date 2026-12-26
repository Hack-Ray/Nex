use nex_core::config::Config;
use nex_core::error::Result;
use nex_core::resolve::{resolve_with_rules, Candidate, Resolution};

struct SqlServer;

impl nex_core::DatabaseRules for SqlServer {
    fn kind(&self) -> &str {
        "sqlserver"
    }
    fn default_schema(&self) -> &str {
        "dbo"
    }
    fn normalize(&self, id: &str) -> String {
        id.to_lowercase()
    }
}

fn resolve(config: &Config, from: &str, name: &str, all: &[Candidate]) -> Result<Resolution> {
    resolve_with_rules(config, from, name, all, |_| &SqlServer)
}

const CONFIG: &str = r#"
version = 1
[[sources]]
id = "src:s"
alias = "server"
path = "server"
[[sources]]
id = "src:1"
alias = "db"
path = "db"
[[sources]]
id = "src:2"
alias = "archive"
path = "archive"
"#;

fn unbound() -> Config {
    Config::parse(CONFIG).unwrap()
}

fn bound(database: &str) -> Config {
    let binding = format!("[[bindings]]\nsource = \"src:s\"\ndatabase = \"{database}\"\n");
    Config::parse(&(CONFIG.to_owned() + &binding)).unwrap()
}

fn object(source: &str, schema: &str, name: &str) -> Candidate {
    Candidate {
        source: source.into(),
        schema: schema.into(),
        name: name.into(),
    }
}

fn same_name() -> Vec<Candidate> {
    vec![
        object("src:1", "dbo", "SaveOrder"),
        object("src:2", "dbo", "SaveOrder"),
        object("src:2", "dbo", "Other"),
    ]
}

/// Compact form: `=x` resolved, `?a,b` ambiguous, `-` not found, `!code` error.
fn run(config: &Config, name: &str, candidates: &[Candidate]) -> String {
    match resolve(config, "server", name, candidates) {
        Ok(Resolution::Resolved(found)) => format!("={}", found.qualified),
        Ok(Resolution::Ambiguous(all)) => {
            let names: Vec<_> = all.into_iter().map(|m| m.qualified).collect();
            format!("?{}", names.join(","))
        }
        Ok(Resolution::NotFound) => "-".into(),
        Err(error) => format!("!{}", error.code),
    }
}

#[test]
fn given_same_procedure_in_two_databases_then_ambiguous_until_bound() {
    let mut candidates = same_name();
    let all = "?archive::dbo.SaveOrder,db::dbo.SaveOrder";
    assert_eq!(run(&unbound(), "dbo.SaveOrder", &candidates), all);
    candidates.reverse();
    assert_eq!(run(&unbound(), "dbo.SaveOrder", &candidates), all);
    assert_eq!(
        run(&bound("src:1"), "dbo.SaveOrder", &candidates),
        "=db::dbo.SaveOrder"
    );
    assert_eq!(
        run(&bound("src:2"), "dbo.SaveOrder", &candidates),
        "=archive::dbo.SaveOrder"
    );
}

#[test]
fn given_bound_database_lacks_object_then_do_not_fall_back_to_another() {
    assert_eq!(run(&bound("src:1"), "dbo.Other", &same_name()), "-");
}

#[test]
fn given_single_candidate_without_binding_then_do_not_guess() {
    let candidates = same_name();
    assert_eq!(
        run(&unbound(), "dbo.Other", &candidates),
        "?archive::dbo.Other"
    );
    assert_eq!(run(&unbound(), "dbo.Missing", &candidates), "-");
}

#[test]
fn given_qualified_name_then_use_that_source_regardless_of_binding() {
    let candidates = same_name();
    for config in [unbound(), bound("src:1")] {
        assert_eq!(
            run(&config, "archive::dbo.SaveOrder", &candidates),
            "=archive::dbo.SaveOrder"
        );
        assert_eq!(run(&config, "db::dbo.Other", &candidates), "-");
        assert_eq!(
            run(&config, "nope::dbo.Other", &candidates),
            "!unknown_source"
        );
    }
}

#[test]
fn given_brackets_quotes_and_case_then_match_the_same_object() {
    let candidates = [
        object("src:1", "dbo", "SaveOrder"),
        object("src:1", "dbo", "odd.na]me::x"),
    ];
    let config = bound("src:1");
    for name in [
        "[dbo].[SaveOrder]",
        "DBO.saveorder",
        r#""dbo"."SaveOrder""#,
        " dbo . [SAVEORDER] ",
        "DB::[dbo].SaveOrder",
    ] {
        assert_eq!(run(&config, name, &candidates), "=db::dbo.SaveOrder");
    }
    // The printed name can be used as input again.
    let odd = "db::dbo.[odd.na]]me::x]";
    assert_eq!(
        run(&config, "[dbo].[odd.na]]me::x]", &candidates),
        format!("={odd}")
    );
    assert_eq!(run(&config, odd, &candidates), format!("={odd}"));
}

#[test]
fn given_name_without_schema_then_only_a_sole_dbo_match_resolves() {
    let config = bound("src:1");
    let dbo = object("src:1", "dbo", "SaveOrder");
    let sales = object("src:1", "sales", "SaveOrder");
    assert_eq!(
        run(&config, "SaveOrder", std::slice::from_ref(&dbo)),
        "=db::dbo.SaveOrder"
    );
    assert_eq!(
        run(&config, "SaveOrder", std::slice::from_ref(&sales)),
        "?db::sales.SaveOrder"
    );
    assert_eq!(
        run(&config, "SaveOrder", &[sales, dbo]),
        "?db::dbo.SaveOrder,db::sales.SaveOrder"
    );
}

#[test]
fn given_repeated_or_case_variant_candidates_then_collapse_only_exact_copies() {
    let config = bound("src:1");
    let exact = object("src:1", "dbo", "SaveOrder");
    assert_eq!(
        run(&config, "dbo.SaveOrder", &[exact.clone(), exact.clone()]),
        "=db::dbo.SaveOrder"
    );
    assert_eq!(
        run(
            &config,
            "dbo.SaveOrder",
            &[exact, object("src:1", "dbo", "saveorder")]
        ),
        "?db::dbo.SaveOrder,db::dbo.saveorder"
    );
}

#[test]
fn given_names_or_settings_that_cannot_be_interpreted_then_report_error() {
    let candidates = same_name();
    for name in [
        "",
        ".",
        "dbo.",
        ".x",
        "[dbo",
        "[dbo]x.y",
        "[].x",
        "OtherDb.dbo.SaveOrder",
        "OtherDb..SaveOrder",
        "::dbo.SaveOrder",
        "db::",
    ] {
        assert_eq!(
            run(&unbound(), name, &candidates),
            "!invalid_name",
            "{name}"
        );
    }
    assert_eq!(
        run(&bound("src:gone"), "dbo.SaveOrder", &candidates),
        "!broken_binding"
    );
    assert_eq!(
        run(
            &unbound(),
            "dbo.SaveOrder",
            &[object("src:gone", "dbo", "SaveOrder")]
        ),
        "!unknown_source"
    );
    assert_eq!(
        resolve(&unbound(), "nope", "dbo.SaveOrder", &candidates)
            .unwrap_err()
            .code,
        "unknown_source"
    );
}

#[test]
fn given_source_alias_in_candidate_then_reject_it() {
    assert_eq!(
        resolve(
            &bound("src:1"),
            "server",
            "Orders",
            &[object("db", "dbo", "Orders")]
        )
        .unwrap_err()
        .code,
        "invalid_source_id"
    );
}

#[test]
fn given_case_sensitive_source_then_use_its_default_schema() {
    struct Exact;
    impl nex_core::DatabaseRules for Exact {
        fn kind(&self) -> &str {
            "custom"
        }
        fn default_schema(&self) -> &str {
            "public"
        }
        fn normalize(&self, id: &str) -> String {
            id.to_owned()
        }
    }
    let config = bound("src:1");
    let candidates = [object("src:1", "public", "Orders")];
    let lookup = |name: &str| {
        resolve_with_rules(&config, "server", name, &candidates, |id| {
            assert_eq!(id, "src:1");
            &Exact
        })
        .unwrap()
    };
    assert!(matches!(lookup("Orders"), Resolution::Resolved(_)));
    assert_eq!(lookup("orders"), Resolution::NotFound);
    assert_eq!(lookup("dbo.Orders"), Resolution::NotFound);
}
