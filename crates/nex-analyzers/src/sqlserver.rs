//! SQL Server scripts, parsed offline by the .NET worker in `workers/Nex.SqlServer`.
//! Everything specific to T-SQL is here or in that worker.

use crate::worker::{find, Worker, VERSION};
use crate::Jobs;
use nex_core::analysis::Registry;
use nex_core::error::Result;
use nex_core::DatabaseRules;
use std::path::PathBuf;
use std::time::Duration;

pub const WORKER_VARIABLE: &str = "NEX_SQL_WORKER";
const EXTENSIONS: &[&str] = &[".sql"];
/// Per file. Even very large scripts take seconds.
const PATIENCE: Duration = Duration::from_secs(300);

/// Scripts do not tell the collation of their database, so this follows the usual ones,
/// which ignore case. Objects whose names differ only by case are treated as one.
pub struct SqlServer;

impl DatabaseRules for SqlServer {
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

pub fn sql_server(program: PathBuf) -> Worker {
    Worker::new(program, "tsql", EXTENSIONS, Some(&SqlServer), PATIENCE).release(VERSION)
}

pub(crate) fn register(registry: &mut Registry, jobs: Jobs) -> Result<()> {
    match find(WORKER_VARIABLE, "nex-sql-worker")? {
        Ok(program) => registry.register(Box::new(sql_server(program).jobs(jobs))),
        Err(reason) => registry.unavailable("tsql", SqlServer.kind(), EXTENSIONS, reason),
    }
}
