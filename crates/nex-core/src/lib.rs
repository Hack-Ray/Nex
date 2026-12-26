mod graph;

pub use graph::{Query, Step};
pub use nex_store::{Edge, Gap, Graph};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub trait Analyzer {
    fn run(&self, root: &Path) -> io::Result<()>;
}

#[derive(Debug)]
pub struct InitReport {
    pub root: PathBuf,
    pub created: bool,
    pub analyzers_run: usize,
}

fn has_marker(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn find_root(start: &Path) -> io::Result<PathBuf> {
    let start = start.canonicalize()?;
    // Stay inside the nearest repository, including Git worktrees.
    for dir in start.ancestors() {
        if matches!(
            dir.file_name().and_then(|n| n.to_str()),
            Some(".xscanner" | ".nex")
        ) {
            continue;
        }
        if has_marker(&dir.join(nex_store::STATE_DIR))? || has_marker(&dir.join(".git"))? {
            return Ok(dir.to_owned());
        }
    }
    Ok(start)
}

pub fn init(start: &Path, analyzers: &[&dyn Analyzer]) -> io::Result<InitReport> {
    let root = find_root(start)?;
    if root
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".xscanner"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot initialize inside .xscanner",
        ));
    }
    let created = nex_store::initialize(&root)?;
    for analyzer in analyzers {
        analyzer.run(&root)?;
    }
    Ok(InitReport {
        root,
        created,
        analyzers_run: analyzers.len(),
    })
}
