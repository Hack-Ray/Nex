//! SQL Server scripts, parsed offline by the .NET worker in `workers/Nex.SqlServer`.
//! Everything specific to T-SQL is here or in that worker.

use crate::worker::Worker;
use nex_core::analysis::Registry;
use nex_core::error::Result;
use nex_core::DatabaseRules;
use std::env::{self, consts::EXE_SUFFIX};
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
    Worker::new(program, "tsql", EXTENSIONS, Some(&SqlServer), PATIENCE)
}

pub(crate) fn register(registry: &mut Registry) -> Result<()> {
    match find_worker() {
        Ok(program) => registry.register(Box::new(sql_server(program))),
        Err(reason) => registry.unavailable("tsql", SqlServer.kind(), EXTENSIONS, reason),
    }
}

/// Never searches the current folder or PATH, so a scanned project cannot supply it.
fn find_worker() -> std::result::Result<PathBuf, String> {
    if let Some(path) = env::var_os(WORKER_VARIABLE).filter(|v| !v.is_empty()) {
        // Snapshots must not contain local paths, so the reason does not repeat it.
        return PathBuf::from(path)
            .canonicalize()
            .ok()
            .filter(|path| path.is_file())
            .map(|path| nex_core::plain(&path))
            .ok_or_else(|| format!("{WORKER_VARIABLE} does not lead to a file"));
    }
    let name = format!("nex-sql-worker{EXE_SUFFIX}");
    env::current_exe()
        .ok()
        .map(|nex| nex.with_file_name(&name))
        .filter(|path| path.is_file())
        .ok_or_else(|| format!("{name} is not next to nex and {WORKER_VARIABLE} is not set"))
}
