//! PostgreSQL scripts, parsed offline by the parser of PostgreSQL 18 itself (pg_query).
//!
//! - `lex` splits text into tokens and remembers where they are in the file.
//! - `script` splits a script into statements and knows the commands of psql.
//! - `walk` turns the syntax tree of a statement into definitions and references.
//! - `session` knows what earlier statements change for later ones.
//! - `plpgsql` finds the SQL in the body of a PL/pgSQL function. pg_query has a parser for
//!   that too, but it rejects types in schemas, triggers that change NEW, and deep nesting.

pub(crate) mod lex;
mod plpgsql;
mod script;
mod session;
mod walk;

use nex_core::analysis::{Analysis, Finding, Registry, SourceAnalyzer, Unit};
use nex_core::error::Result;
use nex_core::fingerprint::Fingerprint;
use nex_core::{DatabaseRules, POSTGRESQL};
use script::Style;
use std::collections::HashSet;
use std::sync::OnceLock;
use walk::Walker;

const LANGUAGE: &str = "pgsql";
/// The parser and the walk over its result are recursive. PostgreSQL limits the depth of
/// what it parses, and this is enough for all that it accepts.
const STACK: usize = 256 * 1024 * 1024;

/// Results of another build of this analyzer are not used again.
const BUILD: [&str; 7] = [
    include_str!("mod.rs"),
    include_str!("lex.rs"),
    include_str!("script.rs"),
    include_str!("session.rs"),
    include_str!("walk.rs"),
    include_str!("plpgsql.rs"),
    include_str!("functions.txt"),
];
const PARSER: &str = "pg_query 18.1.0";

/// Names arrive as PostgreSQL stores them: in lower case unless they were quoted. They are
/// then compared exactly, so `"Orders"` is not `orders`.
pub struct PostgreSql;

impl DatabaseRules for PostgreSql {
    fn kind(&self) -> &str {
        POSTGRESQL
    }
    fn default_schema(&self) -> &str {
        "public"
    }
    fn normalize(&self, id: &str) -> String {
        id.to_owned()
    }
}

pub struct PostgreSqlAnalyzer;

pub(crate) fn register(registry: &mut Registry) -> Result<()> {
    registry.register(Box::new(PostgreSqlAnalyzer))
}

impl SourceAnalyzer for PostgreSqlAnalyzer {
    fn language(&self) -> &str {
        LANGUAGE
    }

    fn extensions(&self) -> &[&str] {
        &[".sql"]
    }

    fn database(&self) -> Option<&dyn DatabaseRules> {
        Some(&PostgreSql)
    }

    fn identity(&self) -> Option<String> {
        let mut identity = Fingerprint::new(PARSER);
        BUILD.iter().for_each(|part| identity.add(part));
        Some(identity.finish())
    }

    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        std::thread::scope(|scope| {
            let run = || units.iter().map(analyze).collect();
            let thread = std::thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, run)?;
            thread
                .join()
                .map_err(|_| std::io::Error::other("the PostgreSQL analyzer stopped").into())
        })
    }
}

fn analyze(unit: &Unit) -> Analysis {
    let style = match unit.parameters.as_str() {
        "" => Style::Script,
        "$1" => Style::Plain,
        ":name" => Style::Parameters(b':'),
        "@name" => Style::Parameters(b'@'),
        other => {
            let detail = format!("PostgreSQL has no parameters like {other}");
            return Analysis {
                findings: vec![Finding {
                    from: None,
                    code: "unsupported_parameters".into(),
                    detail,
                    line: 1,
                }],
                language: LANGUAGE.into(),
                database_kind: POSTGRESQL.into(),
                ..Analysis::default()
            };
        }
    };
    let lines = lex::Lines::new(&unit.text);
    let mut walker = Walker::new(&lines);
    walker.run(&unit.text, style);
    Analysis {
        language: LANGUAGE.into(),
        database_kind: POSTGRESQL.into(),
        ..walker.finish()
    }
}

/// Whether PostgreSQL itself has a function with this name.
fn is_builtin(name: &str) -> bool {
    static NAMES: OnceLock<HashSet<&str>> = OnceLock::new();
    let load = || {
        let lines = include_str!("functions.txt").lines();
        lines.filter(|line| !line.starts_with('#')).collect()
    };
    NAMES.get_or_init(load).contains(name)
}
