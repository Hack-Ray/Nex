//! What the walks found, as results for each file.

use super::solve::{Project, State, Unit};
use super::value::Id;
use super::walk::Found;
use nex_core::analysis::{Analysis, Definition, Finding, Fragment, Reference};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Names that a finding lists.
const SHOWN_NAMES: usize = 3;
/// Every object can be asked for these, or only the class itself runs them.
const OWN: [&str; 4] = ["__init__", "__new__", "__post_init__", "__init_subclass__"];

/// `sources` are the names that [`super::source::File::source`] counts.
pub fn report<'a>(
    project: &Project<'a>,
    found: Vec<(Unit, Found<'a>)>,
    state: &State<'a>,
    sources: &[&str],
) -> Vec<Analysis> {
    let mut results: Vec<_> = project
        .files
        .iter()
        .enumerate()
        .map(|(file, source)| {
            let definitions = project.index.definitions[file].iter().map(|d| Definition {
                kind: d.kind.into(),
                name: d.name.clone(),
                line: d.line,
                content: Some(d.content()),
                ..Definition::default()
            });
            let finding = |&(code, detail, line): &(&str, &str, u32)| Finding {
                from: None,
                code: code.into(),
                detail: detail.into(),
                line,
            };
            Analysis {
                language: super::LANGUAGE.into(),
                definitions: definitions.collect(),
                findings: source.problem.iter().map(finding).collect(),
                surroundings: source.surroundings.clone(),
                ..Analysis::default()
            }
        })
        .collect();
    let reference = |kind: &str, func: Id, from, line, incoming| {
        let func = &project.index.funcs[func];
        let definition = &project.index.definitions[func.file][func.definition];
        Reference {
            from,
            kind: kind.into(),
            targets: vec![definition.kind.into()],
            source: Some(sources[project.files[func.file].source].into()),
            name: definition.name.clone(),
            line,
            incoming,
            ..Reference::default()
        }
    };
    for (unit, found) in found {
        let file = match unit {
            Unit::Module(file) => file,
            Unit::Function(id) => project.index.funcs[id].file,
        };
        let result = &mut results[file];
        let uses = found.uses.iter();
        result
            .references
            .extend(uses.map(|u| reference(u.kind, u.func, u.owner, u.line, false)));
        result
            .fragments
            .extend(found.sql.into_iter().map(|sql| Fragment {
                from: sql.owner,
                text: sql.text,
                database_kind: Some(sql.kind.to_string()),
                if_bound: sql.if_bound,
                parameters: sql.parameters.into(),
                lines: sql.lines,
            }));
        let one = |(line, from, code, detail): (u32, _, &str, _)| Finding {
            from,
            code: code.into(),
            detail,
            line,
        };
        result.findings.extend(found.findings.into_iter().map(one));
        let unresolved = |names: &str, count| {
            let ending = if count == 1 { "s" } else { "" };
            format!("nothing shows what {names} mean{ending}")
        };
        result
            .findings
            .extend(together(&found.unresolved, "unresolved_call", unresolved));
        let mapped =
            |names: &str, _| format!("nex does not analyze queries that a mapper builds: {names}");
        result
            .findings
            .extend(together(&found.mapped, "unsupported_database_call", mapped));
    }
    for (winner, covered) in overrides(project, state) {
        let func = &project.index.funcs[winner];
        let from = Some(func.definition);
        let line = project.files[func.file].line(func.node.name.range.start());
        results[func.file]
            .references
            .push(reference("MAY_CALL", covered, from, line, true));
    }
    results
}

/// One finding for each owner.
fn together(
    all: &BTreeSet<(Option<usize>, u32, String)>,
    code: &str,
    detail: impl Fn(&str, usize) -> String,
) -> Vec<Finding> {
    let mut owners: BTreeMap<_, (u32, Vec<&str>)> = BTreeMap::new();
    for (owner, line, name) in all {
        let (_, names) = owners.entry(*owner).or_insert((*line, Vec::new()));
        if !names.contains(&&**name) {
            names.push(name);
        }
    }
    let one = |(from, (line, names)): (_, (_, Vec<&str>))| {
        let more = match names.len() > SHOWN_NAMES {
            true => format!(" and {} more", names.len() - SHOWN_NAMES),
            false => String::new(),
        };
        let shown = names[..names.len().min(SHOWN_NAMES)].join(", ");
        Finding {
            from,
            code: code.into(),
            detail: detail(&format!("{shown}{more}"), names.len()),
            line,
        }
    };
    owners.into_iter().map(one).collect()
}

fn is_shared(name: &str) -> bool {
    let is_private = name.starts_with("__") && !name.ends_with("__");
    !is_private && !OWN.contains(&name)
}

/// Methods that run when the program calls another one: `(what runs, what is called)`.
fn overrides(project: &Project, state: &State) -> BTreeSet<(Id, Id)> {
    let index = &project.index;
    let count = index.classes.len();
    let mut found = BTreeSet::new();
    let mut add = |winner: &[Id], covered: &[Id]| {
        for &winner in winner {
            for &covered in covered {
                let key = |id: Id| (index.funcs[id].file, index.funcs[id].definition);
                // Those inside of functions belong to that function.
                let is_own = |id: Id| index.funcs[id].home == id;
                if key(winner) != key(covered) && is_own(winner) && is_own(covered) {
                    found.insert((winner, covered));
                }
            }
        }
    };
    let methods = |class: Id, name: &str| index.classes[class].methods.get(name);
    let mut protocols = Vec::new();
    for class in 0..count {
        let order = state.order(class);
        // Those of a single base are the ones that the base itself has.
        let new = if order.is_joined {
            order.classes.len()
        } else {
            1
        };
        let mut seen = HashSet::new();
        for (at, winner) in order.classes.iter().enumerate().take(new) {
            for (name, ids) in &index.classes[*winner].methods {
                if is_shared(name) && seen.insert(*name) {
                    let covered = order.classes[at..].iter();
                    covered
                        .filter_map(|base| methods(*base, name))
                        .for_each(|covered| add(ids, covered));
                }
            }
        }
        if state.is_protocol(class) {
            protocols.push(class);
        }
    }
    let is_protocol: HashSet<_> = protocols.iter().copied().collect();
    for &protocol in &protocols {
        let mut wanted: BTreeMap<&str, &[Id]> = BTreeMap::new();
        for base in &state.order(protocol).classes {
            let all = index.classes[*base].methods.iter();
            for (name, ids) in all.filter(|(name, _)| is_shared(name)) {
                wanted.entry(name).or_insert(ids);
            }
        }
        let having = |name: &&str| state.having(name).into_iter().flatten();
        let Some(rarest) = wanted.keys().min_by_key(|name| having(name).count()) else {
            continue;
        };
        let classes = having(rarest).flat_map(|c| state.derived(*c).iter().chain([c]));
        let classes: BTreeSet<_> = classes.filter(|c| !is_protocol.contains(c)).collect();
        for class in classes {
            let order = state.order(*class);
            let winner = |name: &str| order.classes.iter().find_map(|c| methods(*c, name));
            let winners: Option<Vec<_>> = wanted.keys().map(|name| winner(name)).collect();
            for (winner, covered) in winners.iter().flatten().zip(wanted.values()) {
                add(winner, covered);
            }
        }
    }
    found
}
