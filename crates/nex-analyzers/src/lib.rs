//! The analyzers that nex ships with. `nex scan` uses [`registry`].

mod csharp;
mod postgres;
mod python;
mod sqlserver;
pub mod worker;

pub use csharp::{csharp, CSHARP_VARIABLE};
pub use postgres::{PostgreSql, PostgreSqlAnalyzer};
pub use python::PythonAnalyzer;
pub use sqlserver::{sql_server, SqlServer, WORKER_VARIABLE};

use nex_core::analysis::Registry;
use nex_core::error::Result;
use std::str::FromStr;

/// How many files are analyzed at the same time. The result is the same with any number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jobs(usize);

impl Jobs {
    pub const MAX: usize = 64;
}

impl Default for Jobs {
    fn default() -> Self {
        Self(2)
    }
}

impl FromStr for Jobs {
    type Err = ();

    fn from_str(text: &str) -> std::result::Result<Self, ()> {
        let count = text.parse().map_err(|_| ())?;
        (1..=Self::MAX)
            .contains(&count)
            .then_some(Self(count))
            .ok_or(())
    }
}

/// Analyzers that cannot run here stay declared, so their files become gaps.
pub fn registry(jobs: Jobs) -> Result<Registry> {
    let mut registry = Registry::default();
    sqlserver::register(&mut registry, jobs)?;
    postgres::register(&mut registry)?;
    csharp::register(&mut registry, jobs)?;
    python::register(&mut registry)?;
    Ok(registry)
}
