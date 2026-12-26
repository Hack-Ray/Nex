use nex_core::{latest_graph, Graph, Query};
use std::{env, ffi::OsString, io};

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Usage: nex (deps|refs) OBJECT [--depth N] or nex (path|explain) FROM TO [--depth N]",
    )
}

fn resolve(graph: &Graph, value: &str) -> io::Result<String> {
    let mut matches = graph.objects.iter().filter(|o| {
        let qualified = if o.schema.is_empty() {
            o.name.clone()
        } else {
            format!("{}.{}", o.schema, o.name)
        };
        o.id() == value || qualified == value || format!("{}::{qualified}", o.source) == value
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
    let graph = latest_graph(&env::current_dir()?)?;
    let query = Query::new(&graph);
    let steps = match (command, objects) {
        ("deps", [start]) => Some(query.deps(&resolve(&graph, start)?, depth)),
        ("refs", [start]) => Some(query.refs(&resolve(&graph, start)?, depth)),
        ("path" | "explain", [from, to]) => {
            let from = resolve(&graph, from)?;
            let to = resolve(&graph, to)?;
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
