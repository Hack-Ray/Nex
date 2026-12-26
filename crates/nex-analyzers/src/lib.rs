//! The analyzers that nex ships with. `nex scan` uses [`registry`].

mod csharp;
mod postgres;
mod sqlserver;
pub mod worker;

pub use csharp::{csharp, CSHARP_VARIABLE};
pub use postgres::{PostgreSql, PostgreSqlAnalyzer};
pub use sqlserver::{sql_server, SqlServer, WORKER_VARIABLE};

use nex_core::analysis::Registry;
use nex_core::error::Result;

/// Analyzers that cannot run here stay declared, so their files become gaps.
pub fn registry() -> Result<Registry> {
    let mut registry = Registry::default();
    sqlserver::register(&mut registry)?;
    postgres::register(&mut registry)?;
    csharp::register(&mut registry)?;
    Ok(registry)
}
