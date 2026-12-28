//! C# projects, read by the Roslyn worker in `workers/Nex.CSharp`. It never builds them.
//! Everything specific to .NET is there.

use crate::worker::{find, Worker, VERSION};
use crate::Jobs;
use nex_core::analysis::Registry;
use nex_core::error::Result;
use std::path::PathBuf;
use std::time::Duration;

pub const CSHARP_VARIABLE: &str = "NEX_CSHARP_WORKER";
const LANGUAGE: &str = "csharp";
/// Project files tell which code belongs together and which libraries it uses. Of a
/// solution only the projects in it matter, for the meaning of `$(SolutionDir)`.
const EXTENSIONS: &[&str] = &[
    ".cs",
    ".csproj",
    ".props",
    ".targets",
    ".projitems",
    ".sln",
    ".slnx",
    ".dll",
];
/// The first answer comes after all projects are read.
const PATIENCE: Duration = Duration::from_secs(1800);

pub fn csharp(program: PathBuf) -> Worker {
    Worker::new(program, LANGUAGE, EXTENSIONS, None, PATIENCE)
        .projects(&[".dll"])
        .sql_calls()
        .release(VERSION)
}

pub(crate) fn register(registry: &mut Registry, jobs: Jobs) -> Result<()> {
    match find(CSHARP_VARIABLE, "nex-csharp-worker")? {
        Ok(program) => registry.register(Box::new(csharp(program).jobs(jobs))),
        Err(reason) => registry.unavailable(LANGUAGE, "", &[".cs", ".csproj"], reason),
    }
}
