//! SQL Server scripts, parsed offline by the .NET worker in `workers/Nex.SqlServer`.
//! Everything specific to T-SQL is here or in that worker.

use crate::worker::Worker;
use nex_core::analysis::Registry;
use nex_core::error::{Error, Result};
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
    match find_worker()? {
        Ok(program) => registry.register(Box::new(sql_server(program))),
        Err(reason) => registry.unavailable("tsql", SqlServer.kind(), EXTENSIONS, reason),
    }
}

/// Never searches the current folder or PATH, so a scanned project cannot supply it.
///
/// Without a worker the scan continues and reports gaps. A wrong setting is an error
/// instead: such a snapshot would replace a complete one because of a typo.
fn find_worker() -> Result<std::result::Result<PathBuf, String>> {
    if let Some(path) = env::var_os(WORKER_VARIABLE).filter(|v| !v.is_empty()) {
        let found = PathBuf::from(&path).canonicalize().ok();
        return match found.filter(|path| path.is_file()) {
            Some(path) => Ok(Ok(nex_core::plain(&path))),
            None => Err(Error::new(
                "worker_not_found",
                format!("{WORKER_VARIABLE} is {path:?}, which is not a file; nothing was scanned"),
            )),
        };
    }
    let name = format!("nex-sql-worker{EXE_SUFFIX}");
    Ok(env::current_exe()
        .ok()
        .map(|nex| nex.with_file_name(&name))
        .filter(|path| path.is_file())
        .ok_or_else(|| format!("{name} is not next to nex and {WORKER_VARIABLE} is not set")))
}
