//! Python programs, parsed by the parser of Ruff. No code of the project runs, and Python need
//! not be installed.
//!
//! - `source` parses a file and hashes its code.
//! - `index` lists functions and classes, `modules` finds the file that an import means.
//! - `solve` walks all code until every value is known that code gives to other code.
//! - `walk` follows statements, `eval` expressions, `annotations` types and `calls` calls.
//!   A `value` is all that an expression can be. `attributes` looks into classes.
//! - `text` and `strings` put constant text together, with the line of each part.
//! - `libraries` knows psycopg, asyncpg and SQLAlchemy, and `database` the SQL that their calls
//!   run. `parameters` writes it in the way of the database.
//! - `report` turns all of that into results.
//!
//! Queries of a mapper, such as the ones of SQLAlchemy ORM and Django, are only findings yet.
//! They start in [`libraries::Does::Maps`] and [`libraries::is_mapper`].

mod annotations;
mod attributes;
mod calls;
mod database;
mod eval;
mod index;
mod libraries;
mod modules;
mod parameters;
mod report;
mod solve;
mod source;
mod strings;
mod text;
mod value;
mod walk;

use nex_core::analysis::{Analysis, Registry, SourceAnalyzer, Unit};
use nex_core::error::Result;
use nex_core::fingerprint::Fingerprint;
use nex_core::DatabaseRules;
use source::File;
use std::collections::BTreeMap;

const LANGUAGE: &str = "python";
/// Parser and walk are recursive. `source` limits the depth, and this is enough for it.
const STACK: usize = 512 * 1024 * 1024;

/// Results of another build of this analyzer are not used again.
const BUILD: [&str; 19] = [
    include_str!("mod.rs"),
    include_str!("annotations.rs"),
    include_str!("attributes.rs"),
    include_str!("calls.rs"),
    include_str!("database.rs"),
    include_str!("eval.rs"),
    include_str!("index.rs"),
    include_str!("known.txt"),
    include_str!("libraries.rs"),
    include_str!("modules.rs"),
    include_str!("parameters.rs"),
    include_str!("report.rs"),
    include_str!("solve.rs"),
    include_str!("source.rs"),
    include_str!("strings.rs"),
    include_str!("text.rs"),
    include_str!("value.rs"),
    include_str!("walk.rs"),
    include_str!("../postgres/lex.rs"),
];
const PARSER: &str = "ruff_python_parser 0.0.25";

pub struct PythonAnalyzer;

pub(crate) fn register(registry: &mut Registry) -> Result<()> {
    registry.register(Box::new(PythonAnalyzer))
}

impl SourceAnalyzer for PythonAnalyzer {
    fn language(&self) -> &str {
        LANGUAGE
    }

    fn extensions(&self) -> &[&str] {
        &[".py", ".pyw"]
    }

    fn database(&self) -> Option<&dyn DatabaseRules> {
        None
    }

    fn needs_all_files(&self) -> bool {
        true
    }

    fn is_built_in(&self) -> bool {
        true
    }

    fn skips_packages(&self) -> bool {
        true
    }

    fn identity(&self) -> Option<String> {
        let mut identity = Fingerprint::new(PARSER);
        BUILD.iter().for_each(|part| identity.add(part));
        Some(identity.finish())
    }

    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, || analyze(units))?;
            thread
                .join()
                .map_err(|_| std::io::Error::other("the Python analyzer stopped").into())
        })
    }
}

fn analyze(units: &[Unit]) -> Vec<Analysis> {
    // The folder of each source.
    let mut roots = BTreeMap::new();
    for unit in units {
        let root = roots
            .entry(unit.source.as_str())
            .or_insert_with(String::new);
        if root.is_empty() {
            *root = root_name(unit).unwrap_or_default();
        }
    }
    let sources: Vec<_> = roots.keys().copied().collect();
    let files: Vec<_> = units
        .iter()
        .map(|unit| {
            let source = sources.binary_search(&&*unit.source).unwrap_or_default();
            File::new(
                source,
                &unit.file,
                modules::Modules::name(&unit.file),
                &unit.text,
            )
        })
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let project = solve::Project::new(&files, roots.into_values().collect());
    let (found, state) = solve::solve(&project);
    report::report(&project, found, &state, &sources)
}

fn root_name(unit: &Unit) -> Option<String> {
    let depth = unit.file.split('/').count();
    let root = unit.path.as_ref()?.ancestors().nth(depth)?;
    Some(root.file_name()?.to_str()?.to_owned())
}
