use nex_core::{latest_graph, Query};
use std::{env, ffi::OsString, io};

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Usage: nex (deps|refs) OBJECT [--depth N] or nex (path|explain) FROM TO [--depth N]",
    )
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
    let graph = latest_graph(&env::current_dir()?)?;
    let query = Query::new(&graph);
    let steps = match (command, objects) {
        ("deps", [start]) => Some(query.deps(start, depth)),
        ("refs", [start]) => Some(query.refs(start, depth)),
        ("path", [from, to]) => query.path(from, to, depth),
        ("explain", [from, to]) => query.explain(from, to, depth),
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
