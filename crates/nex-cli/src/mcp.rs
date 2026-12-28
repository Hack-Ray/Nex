//! Newline-delimited JSON-RPC over stdio. The workspace comes exclusively
//! from argv. No tool forwards arguments to a process, a path or SQL.
use crate::query;
use nex_core::{
    error::{Error, Result},
    impact::published_impact,
    status::{freshness, status, State},
    timing::step,
    workspace::Workspace,
};
use serde_json::{json, Map, Value};
use std::{
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    path::Path,
};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_LINE: u64 = 1024 * 1024;

struct Tool {
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
}

impl Tool {
    fn schema(&self) -> Value {
        let mut properties = Map::new();
        for &key in self.required.iter().chain(self.optional) {
            let rule = match key {
                "depth" => json!({"type":"integer","minimum":0}),
                "base" => json!({"type":"integer","minimum":1}),
                _ => json!({"type":"string","minLength":1}),
            };
            properties.insert(key.to_owned(), rule);
        }
        json!({"name":self.name,"description":self.description,
            "annotations":{"readOnlyHint":true,"openWorldHint":false},
            "inputSchema":{"type":"object","additionalProperties":false,
                "properties":properties,"required":self.required}})
    }

    fn valid(&self, args: &Value) -> bool {
        let Some(map) = args.as_object() else {
            return false;
        };
        self.required.iter().all(|&key| map.contains_key(key))
            && map.iter().all(|(key, value)| {
                let key = key.as_str();
                (self.required.contains(&key) || self.optional.contains(&key))
                    && match key {
                        "depth" => value.as_u64().is_some_and(|d| usize::try_from(d).is_ok()),
                        "base" => value.as_i64().is_some_and(|b| b > 0),
                        _ => value.as_str().is_some_and(|s| !s.trim().is_empty()),
                    }
            })
    }
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "nex_status",
        description: "Check snapshot freshness without analysis",
        required: &[],
        optional: &[],
    },
    Tool {
        name: "nex_find",
        description: "Find objects by case-insensitive ID or name substring",
        required: &["query"],
        optional: &[],
    },
    Tool {
        name: "nex_deps",
        description: "Dependencies of an object (default depth 1)",
        required: &["object"],
        optional: &["depth"],
    },
    Tool {
        name: "nex_refs",
        description: "Users of an object (default depth 1); possible_users has unconfirmed ones",
        required: &["object"],
        optional: &["depth"],
    },
    Tool {
        name: "nex_path",
        description: "Shortest dependency path between objects",
        required: &["from", "to"],
        optional: &["depth"],
    },
    Tool {
        name: "nex_explain",
        description: "Explain a dependency path with evidence",
        required: &["from", "to"],
        optional: &["depth"],
    },
    Tool {
        name: "nex_impact",
        description: "Compare the previous or specified base with the latest published snapshot",
        required: &[],
        optional: &["base", "depth"],
    },
    Tool {
        name: "nex_gaps",
        description: "List unresolved references in the snapshot. Filters: file (path or its end), code (such as dynamic_sql), object (what the reference may mean); all given ones must match",
        required: &[],
        optional: &["file", "code", "object"],
    },
];

fn call(workspace: &Workspace, name: &str, args: &Value) -> Result<Value> {
    let registry = nex_analyzers::registry(nex_analyzers::Jobs::default())?;
    let depth = args["depth"].as_u64().map(|n| n as usize);
    let mut possible = Vec::new();
    let (report, data) = if name == "nex_impact" {
        let (report, impact) = published_impact(
            workspace,
            &registry,
            args["base"].as_i64(),
            depth.unwrap_or(usize::MAX),
        )?;
        (report, json!(impact))
    } else {
        let is_status = name == "nex_status";
        let check = if is_status { status } else { freshness };
        let report = check(workspace, &registry)?;
        let data = if is_status {
            json!(report)
        } else {
            let snapshot = report
                .snapshot
                .as_ref()
                .ok_or_else(|| Error::new("not_scanned", "run nex scan first"))?;
            let graph = step("graph", || workspace.graph_at(snapshot.id))?;
            if name == "nex_refs" {
                possible = possible_users(workspace, &graph, args, depth)?;
            }
            graph_query(workspace, snapshot.id, &graph, name, args, depth)?
        };
        (report, data)
    };
    let mut result =
        json!({"snapshot":report.snapshot,"stale":report.index!=State::Current,"data":data});
    if !possible.is_empty() {
        result["possible_users"] = Value::Array(possible);
    }
    Ok(result)
}

fn possible_users(
    workspace: &Workspace,
    graph: &nex_core::Graph,
    args: &Value,
    depth: Option<usize>,
) -> Result<Vec<Value>> {
    let object = args["object"].as_str().expect("validated string");
    let config = workspace.config()?;
    let (_, gaps) = query::possible_users(graph, &config, object, depth.unwrap_or(1))?;
    let row = |gap: &nex_core::Gap| {
        json!({
            "from": gap.from, "reference": gap.reference, "file": gap.file, "line": gap.line,
            "candidates": gap.candidates.len()
        })
    };
    Ok(gaps.into_iter().map(row).collect())
}

// Argument names and types have already been checked against the tool schema.
fn graph_query(
    workspace: &Workspace,
    snapshot: i64,
    graph: &nex_core::Graph,
    name: &str,
    args: &Value,
    depth: Option<usize>,
) -> Result<Value> {
    let text = |key: &str| args[key].as_str().expect("validated string");
    let rows: Vec<Value> = match name {
        "nex_find" => {
            let needle = text("query").to_lowercase();
            graph
                .objects
                .iter()
                .filter_map(|object| {
                    let id = object.id();
                    if !id.to_lowercase().contains(&needle)
                        && !object.name.to_lowercase().contains(&needle)
                    {
                        return None;
                    }
                    Some(json!({
                        "id": id, "name": object.name, "source": object.source, "kind": object.kind
                    }))
                })
                .collect()
        }
        "nex_gaps" => {
            let filter = query::GapFilter {
                file: args["file"].as_str(),
                code: args["code"].as_str(),
                object: args["object"].as_str(),
            };
            let gaps = filter.gaps(graph, &workspace.config()?, || workspace.files_at(snapshot))?;
            let row = |gap: &nex_core::Gap| {
                json!({
                    "from": gap.from, "reference": gap.reference, "file": gap.file, "line": gap.line
                })
            };
            gaps.into_iter().map(row).collect()
        }
        _ => {
            let (names, default) = match name {
                "nex_deps" | "nex_refs" => (vec![text("object")], 1),
                _ => (vec![text("from"), text("to")], usize::MAX),
            };
            let config = workspace.config()?;
            let steps = query::steps(graph, &config, &name[4..], &names, depth.unwrap_or(default))?;
            steps
                .into_iter()
                .map(|step| {
                    let edge = step.edge;
                    json!({
                        "depth": step.depth, "from": edge.from, "to": edge.to,
                        "kind": edge.kind, "file": edge.file, "line": edge.line
                    })
                })
                .collect()
        }
    };
    Ok(Value::Array(rows))
}

#[derive(PartialEq)]
enum StateOfSession {
    New,
    Initializing,
    Ready,
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn respond(workspace: &Workspace, state: &mut StateOfSession, request: Value) -> Option<Value> {
    use StateOfSession::*;
    let id = &request["id"];
    let method = request["method"].as_str();
    let notification = request.get("id").is_none();
    if request["jsonrpc"] != "2.0"
        || method.is_none()
        || !(notification || id.is_string() || id.is_i64() || id.is_u64())
    {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    }
    let method = method?;
    if notification {
        if method == "notifications/initialized" && *state == Initializing {
            *state = Ready;
        }
        return None;
    }
    let params = &request["params"];
    let invalid = || Some(error(id, -32602, "Invalid params"));
    if request.get("params").is_some() && !params.is_object() {
        return invalid();
    }
    let result = match method {
        "initialize" if *state == New => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return invalid();
            };
            let version = if VERSIONS.contains(&version) {
                version
            } else {
                VERSIONS[0]
            };
            *state = Initializing;
            json!({"protocolVersion":version,"capabilities":{"tools":{}},
                "serverInfo":{"name":"nex","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if *state != Ready => return Some(error(id, -32002, "Initialize first")),
        "tools/list" => json!({"tools":TOOLS.iter().map(Tool::schema).collect::<Vec<_>>()}),
        "tools/call" => {
            let Some(tool) = TOOLS.iter().find(|t| params["name"] == t.name) else {
                return invalid();
            };
            if params
                .as_object()?
                .keys()
                .any(|key| !matches!(key.as_str(), "arguments" | "name" | "_meta"))
            {
                return invalid();
            }
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            if !tool.valid(args) {
                return invalid();
            }
            match call(workspace, tool.name, args) {
                Ok(value) => {
                    json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value})
                }
                Err(e) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{}: {}",e.code,e.message)}]})
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn run(args: &[OsString]) -> Result<()> {
    let root = match args {
        [s, w, p] if s == "--stdio" && w == "--workspace" => Path::new(p),
        [w, p, s] if s == "--stdio" && w == "--workspace" => Path::new(p),
        [s] if s == "--stdio" => Path::new("."),
        _ => {
            return Err(Error::new(
                "usage",
                "Usage: nex mcp --stdio [--workspace DIR]",
            ))
        }
    };
    let workspace = Workspace::open(root)?;
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    let mut state = StateOfSession::New;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = input
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(());
        }
        let response = if size as u64 > MAX_LINE {
            if !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            Some(error(&Value::Null, -32600, "Request exceeds 1 MiB"))
        } else {
            match serde_json::from_slice(&line) {
                Ok(request) => respond(&workspace, &mut state, request),
                Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
            }
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
}
