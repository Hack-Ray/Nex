//! SQL Server scripts, parsed offline by the .NET worker in `workers/Nex.SqlServer`.
//! Everything specific to T-SQL is here or in that worker.

use crate::worker::{find, Worker, VERSION};
use crate::Jobs;
use nex_core::analysis::Registry;
use nex_core::error::Result;
use nex_core::DatabaseRules;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;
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
    fn is_system_procedure(&self, name: &str) -> bool {
        static NAMES: OnceLock<HashSet<&str>> = OnceLock::new();
        let load = || {
            let lines = include_str!("sqlserver/procedures.txt").lines();
            lines.filter(|line| !line.starts_with('#')).collect()
        };
        NAMES.get_or_init(load).contains(name)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_names_are_system_procedures() {
        let is_system = |name: &str| SqlServer.is_system_procedure(&SqlServer.normalize(name));
        for name in [
            "sp_addextendedproperty",
            "sp_xml_preparedocument",
            "SP_Rename",
            "sp_OACreate",
            "sp_add_job",
            "sysmail_add_account_sp",
            "xp_logevent",
        ] {
            assert!(is_system(name), "{name}");
        }
        // The last ones can run a text or script that uses objects of a source.
        for name in [
            "",
            "sp_",
            "sp_archive_orders",
            "sp_rename_orders",
            "sp_executesql",
            "sp_add_jobstep",
            "sp_addscriptexec",
            "sp_changearticle",
            "sp_execute",
            "sp_syscollector_create_collection_item",
            "sp_syscollector_update_collection_item",
            "xp_cmdshell",
            "xp_sqlmaint",
        ] {
            assert!(!is_system(name), "{name}");
        }
        let names = include_str!("sqlserver/procedures.txt").lines();
        for name in names.filter(|line| !line.starts_with('#')) {
            assert_eq!(SqlServer.normalize(name.trim()), name);
        }
    }
}
