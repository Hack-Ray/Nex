mod graph;

pub use graph::{Query, Step};
pub use nex_store::{
    fold_postgresql, publish, read, DatabaseRules, Edge, Gap, Graph, Object, POSTGRESQL,
};

pub mod analysis;
mod compare;
pub mod config;
pub mod contract;
pub mod error;
mod files;
pub mod fingerprint;
pub mod impact;
pub mod repository;
pub mod resolve;
pub mod scan;
pub mod status;
pub mod timing;
pub mod workspace;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A step that `init` runs on the new workspace. Analyzers of source files implement
/// [`analysis::SourceAnalyzer`] and run in [`scan::scan`].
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

/// Remove the `\\?\` prefix of canonical Windows paths. Other paths stay as they are.
pub fn plain(path: &Path) -> PathBuf {
    if cfg!(windows) {
        if let Some(text) = path.to_str() {
            if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{share}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                if rest.as_bytes().get(1) == Some(&b':') {
                    return PathBuf::from(rest);
                }
            }
        }
    }
    path.to_owned()
}

/// Text for a terminal. Names come from scanned projects, so characters that start new lines,
/// move the cursor or reorder text are shown as escapes.
pub fn printable(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}');
        if c.is_control() || hidden {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
    }
    shown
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
    let (_, graph) =
        nex_store::latest(&root).map_err(|error| match nex_store::is_damaged(&error) {
            true => io::Error::other(status::unreadable(error).message),
            false => io::Error::other(error),
        })?;
    Ok(graph)
}
