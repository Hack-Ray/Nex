use nex_core::resolve::{split_alias, WrittenName};
use nex_core::{
    config::Config, latest_graph, printable, workspace::Workspace, Gap, Graph, Object, Query,
};
use std::{
    collections::{BTreeSet, HashMap},
    env,
    ffi::OsString,
    io,
};

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Usage: nex (deps|refs) OBJECT [--depth N] or nex (path|explain) FROM TO [--depth N]",
    )
}

/// Candidates listed for an ambiguous name.
const SHOWN: usize = 10;

/// The end of a longer name: `Order.Save` for `Shop.Order.Save(Shop.Item)`, or `a.dll` for
/// `libs/a.dll`.
fn is_short(object: &Object, name: &str) -> bool {
    let is_path = matches!(object.kind.as_str(), "file" | "project" | "library");
    let ends = |full: &str, name: &str, separator: char| {
        full.strip_suffix(name)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with(separator))
    };
    if is_path {
        return ends(&object.name, &name.replace('\\', "/"), '/');
    }
    let without_parameters = object.name.split('(').next().unwrap_or_default();
    ends(&object.name, name, '.') || ends(without_parameters, name, '.')
}

/// Accepts a full ID or `[alias::][schema.]name`, written like in `nex_core::resolve`.
/// Code can also be named by the end of its name.
fn resolve(graph: &Graph, config: &Config, value: &str) -> io::Result<String> {
    if graph.objects.iter().any(|o| o.id() == value) {
        return Ok(value.to_owned());
    }
    let (source, name) = match split_alias(value) {
        Ok((alias, name)) => (alias.map(|a| config.id_of(a).unwrap_or(a)), name),
        Err(_) => (None, value),
    };
    let database = WrittenName::parse(name);
    let here = |o: &&Object| source.is_none_or(|source| o.source == source);
    let exact = graph.objects.iter().filter(|o| {
        let here = here(o);
        if o.database_kind.is_empty() {
            // Names in code may contain `::` themselves.
            return o.name == value || (here && o.name == name);
        }
        here && database.as_ref().is_some_and(|name| name.matches(o))
    });
    let mut matches: Vec<_> = exact.collect();
    if matches.is_empty() {
        let code = graph.objects.iter().filter(|o| o.database_kind.is_empty());
        let short = |o: &&Object| is_short(o, value) || (here(o) && is_short(o, name));
        matches = code.filter(short).collect();
    }
    if matches.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("unknown object {value:?}; use [alias::][schema.]name and write [a.b] for a name that contains a dot"),
        ));
    }
    if matches.len() > 1 {
        let mut message = "ambiguous object, specify its full ID".to_owned();
        for object in matches.iter().take(SHOWN) {
            message += &format!("\n  {}", printable(&object.id()));
        }
        if matches.len() > SHOWN {
            message += &format!("\n  ... {} more", matches.len() - SHOWN);
        }
        return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    }
    Ok(matches[0].id())
}

pub fn run(command: &str, args: &[OsString]) -> io::Result<()> {
    let args: Vec<_> = args
        .iter()
        .map(|arg| arg.to_str().ok_or_else(usage))
        .collect::<io::Result<_>>()?;
    let (objects, depth) = match args.as_slice() {
        [objects @ .., "--depth", value] => (objects, value.parse().map_err(|_| usage())?),
        objects => {
            let depth = match command {
                "deps" | "refs" => 1,
                _ => usize::MAX,
            };
            (objects, depth)
        }
    };
    if objects.iter().any(|s| s.is_empty() || s.starts_with("--")) {
        return Err(usage());
    }
    let cwd = env::current_dir()?;
    let graph = latest_graph(&cwd)?;
    let config = Workspace::open(&cwd)
        .and_then(|w| w.config())
        .map_err(io::Error::other)?;
    let steps = steps(&graph, &config, command, objects, depth)?;
    for step in steps {
        let edge = step.edge;
        println!(
            "{}\t{}\t{}\t{}\t{}:{}",
            step.depth,
            printable(&edge.from),
            printable(&edge.kind),
            printable(&edge.to),
            printable(&edge.file),
            edge.line
        );
    }
    if let ("refs", [object]) = (command, objects) {
        let (id, users) = possible_users(&graph, &config, object, depth)?;
        for gap in users {
            println!(
                "?\t{}\tPOSSIBLE\t{}\t{}:{}\t{}",
                printable(&gap.from),
                printable(&id),
                printable(&gap.file),
                gap.line,
                gap.candidates.len()
            );
        }
    }
    Ok(())
}

/// What may use the object directly. Nothing is confirmed, so no query goes on from here.
/// The first value is the ID of the object.
pub fn possible_users<'a>(
    graph: &'a Graph,
    config: &Config,
    object: &str,
    depth: usize,
) -> io::Result<(String, Vec<&'a Gap>)> {
    let id = resolve(graph, config, object)?;
    let gaps = graph.gaps.iter().filter(|_| depth > 0);
    let users = gaps.filter(|gap| gap.candidates.contains(&id)).collect();
    Ok((id, users))
}

/// Which gaps are wanted. Every given value must match.
pub struct GapFilter<'a> {
    /// A path in a source or the end of one, also with `alias::` in front.
    pub file: Option<&'a str>,
    pub code: Option<&'a str>,
    /// What the gap may mean.
    pub object: Option<&'a str>,
}

impl GapFilter<'_> {
    /// A value that the snapshot does not know is an error. No gap would look like good news.
    /// `files` tells the source and path of each scanned file.
    pub fn gaps<'g, E: From<io::Error>>(
        &self,
        graph: &'g Graph,
        config: &Config,
        files: impl FnOnce() -> Result<Vec<(String, String)>, E>,
    ) -> Result<Vec<&'g Gap>, E> {
        let mut gaps: Vec<_> = graph.gaps.iter().collect();
        if let Some(file) = self.file {
            gaps = in_file(graph, config, file, gaps, files)?;
        }
        if let Some(code) = self.code {
            let codes: BTreeSet<_> = graph.gaps.iter().map(code_of).collect();
            if !codes.contains(code) {
                let known: Vec<_> = codes.into_iter().collect();
                let message = format!(
                    "no gap in the snapshot has the code {code:?}; codes: {}",
                    known.join(", ")
                );
                return Err(io::Error::new(io::ErrorKind::NotFound, message).into());
            }
            gaps.retain(|gap| code_of(gap) == code);
        }
        if let Some(object) = self.object {
            let id = resolve(graph, config, object)?;
            gaps.retain(|gap| gap.candidates.contains(&id));
        }
        Ok(gaps)
    }
}

fn in_file<'g, E: From<io::Error>>(
    graph: &'g Graph,
    config: &Config,
    value: &str,
    gaps: Vec<&'g Gap>,
    files: impl FnOnce() -> Result<Vec<(String, String)>, E>,
) -> Result<Vec<&'g Gap>, E> {
    let sources: HashMap<_, _> = graph.objects.iter().map(|o| (o.id(), &*o.source)).collect();
    let (source, name) = match split_alias(value) {
        Ok((alias, name)) => (alias.map(|a| config.id_of(a).unwrap_or(a)), name),
        Err(_) => (None, value),
    };
    let name = name.replace('\\', "/");
    let name = name.strip_prefix("./").unwrap_or(&name);
    let is_meant = |of: Option<&str>, file: &str| {
        let rest = file.strip_suffix(name);
        rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            && source.is_none_or(|source| of == Some(source))
    };
    let of = |gap: &&Gap| is_meant(sources.get(&gap.from).copied(), &gap.file);
    let gaps: Vec<_> = gaps.into_iter().filter(of).collect();
    if gaps.is_empty() && !files()?.iter().any(|(of, file)| is_meant(Some(of), file)) {
        let message = format!("unknown file {value:?}; use [alias::]path or the end of a path");
        return Err(io::Error::new(io::ErrorKind::NotFound, message).into());
    }
    Ok(gaps)
}

fn code_of(gap: &Gap) -> &str {
    gap.reference.split(':').next().unwrap_or_default()
}

/// The terminal and MCP share name resolution, traversal and error handling.
pub fn steps<'a>(
    graph: &'a Graph,
    config: &Config,
    command: &str,
    objects: &[&str],
    depth: usize,
) -> io::Result<Vec<nex_core::Step<'a>>> {
    let query = Query::new(graph);
    match (command, objects) {
        ("deps", [start]) => Some(query.deps(&resolve(graph, config, start)?, depth)),
        ("refs", [start]) => Some(query.refs(&resolve(graph, config, start)?, depth)),
        ("path" | "explain", [from, to]) => {
            let from = resolve(graph, config, from)?;
            let to = resolve(graph, config, to)?;
            if command == "path" {
                query.path(&from, &to, depth)
            } else {
                query.explain(&from, &to, depth)
            }
        }
        _ => return Err(usage()),
    }
    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no path within depth limit"))
}
