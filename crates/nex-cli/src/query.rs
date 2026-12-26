use nex_core::{config::Config, latest_graph, workspace::Workspace, Graph, Query};
use std::{env, ffi::OsString, io};

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Usage: nex (deps|refs) OBJECT [--depth N] or nex (path|explain) FROM TO [--depth N]",
    )
}

fn resolve(graph: &Graph, config: &Config, value: &str) -> io::Result<String> {
    if graph.objects.iter().any(|o| o.id() == value) {
        return Ok(value.to_owned());
    }
    let qualified = value
        .split_once("::")
        .map(|(key, name)| (config.id_of(key).unwrap_or(key), name));
    let mut matches = graph.objects.iter().filter(|o| {
        o.matches_name(value)
            || qualified.is_some_and(|(source, name)| o.source == source && o.matches_name(name))
    });
    let Some(object) = matches.next() else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "unknown object"));
    };
    if matches.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ambiguous object, specify its full ID",
        ));
    }
    Ok(object.id())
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
    let query = Query::new(&graph);
    let steps = match (command, objects) {
        ("deps", [start]) => Some(query.deps(&resolve(&graph, &config, start)?, depth)),
        ("refs", [start]) => Some(query.refs(&resolve(&graph, &config, start)?, depth)),
        ("path" | "explain", [from, to]) => {
            let from = resolve(&graph, &config, from)?;
            let to = resolve(&graph, &config, to)?;
            if command == "path" {
                query.path(&from, &to, depth)
            } else {
                query.explain(&from, &to, depth)
            }
        }
        _ => return Err(usage()),
    }
    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no path within depth limit"))?;
    for step in steps {
        let edge = step.edge;
        println!(
            "{}\t{}\t{}\t{}\t{}:{}",
            step.depth, edge.from, edge.kind, edge.to, edge.file, edge.line
        );
    }
    Ok(())
}
