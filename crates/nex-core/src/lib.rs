mod graph;

pub use graph::{Query, Step};
pub use nex_store::{publish, read, DatabaseRules, Edge, Gap, Graph, Object};

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub trait Analyzer {
    /// Return objects, resolved edges with file/line evidence and unresolved gaps.
    fn run(&self, root: &Path) -> io::Result<Graph>;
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
    if !analyzers.is_empty() {
        let mut graph = Graph::default();
        for analyzer in analyzers {
            let output = analyzer.run(&root)?;
            graph.objects.extend(output.objects);
            graph.edges.extend(output.edges);
            graph.gaps.extend(output.gaps);
        }
        graph.objects.sort_unstable();
        graph.objects.dedup();
        publish(&root, &graph, || false).map_err(io::Error::other)?;
    }
    Ok(InitReport {
        root,
        created,
        analyzers_run: analyzers.len(),
    })
}

pub fn latest_graph(start: &Path) -> io::Result<Graph> {
    let root = find_root(start)?;
    let (_, graph) = nex_store::latest(&root).map_err(io::Error::other)?;
    Ok(graph)
}
