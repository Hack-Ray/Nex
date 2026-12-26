//! The analyzers that nex ships with. `nex scan` uses [`registry`].

mod sqlserver;
pub mod worker;

pub use sqlserver::{sql_server, SqlServer, WORKER_VARIABLE};

use nex_core::analysis::Registry;
use nex_core::error::Result;

/// Analyzers that cannot run here stay declared, so their files become gaps.
pub fn registry() -> Result<Registry> {
    let mut registry = Registry::default();
    sqlserver::register(&mut registry)?;
    registry.unavailable(
        "csharp",
        "",
        &[".cs"],
        "nex cannot analyze C# yet; calls from this file are unknown",
    )?;
    Ok(registry)
}
