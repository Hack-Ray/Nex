//! What a change can affect: compare a snapshot with the sources as they are now.
//!
//! The sources are analyzed like in a scan, but nothing is stored, so the snapshot stays the
//! base. Callers of a deleted object come from the graph of the snapshot, those of a new one
//! from the graph of now, and those of a changed one from both.
//!
//! An object is changed when
//! - its own text differs, apart from comments and white space (`content`),
//! - the text outside of all objects of its file differs, for example a constant or a
//!   `using`. Nobody knows which objects that concerns, so it counts for all (`surroundings`),
//! - it has the same text but uses other objects, for example after a new binding
//!   (`relations`).
//!
//! An object that is not found is only deleted when nothing speaks against it. When its
//! source or file cannot be read or analyzed, it is unconfirmed instead.
//!
//! Files of a language can explain each other. When one of them is broken or missing, others
//! can seem to use other objects than before. These are unconfirmed as well. Code that is
//! only left out, for example by `#if`, has no such effect.

use crate::analysis::{Registry, LEFT_OUT};
use crate::compare::{self, FileChange, FileState, Files, Paths, Types};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::scan::{collect, describe_as, Listed, UNAVAILABLE};
use crate::status::{unreadable, ScannedRevision, SnapshotEntry, CLOSED, EMPTY};
use crate::workspace::Workspace;
use crate::{Edge, Graph, Object, Query};
use nex_store::{Analyses, DefinedAt, Version};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

#[derive(Debug, Serialize)]
pub struct ImpactReport {
    pub base: SnapshotEntry,
    /// Other snapshots to start from, oldest first.
    pub other_bases: Vec<SnapshotEntry>,
    pub sources: Vec<SourceImpact>,
    pub changes: Vec<Change>,
    /// Everything that uses a changed object, directly or through others. Changes share it:
    /// each relation is here only once. [`Self::users`] tells whom a single change concerns.
    pub dependents: Vec<Dependent>,
    /// The limit for the distance of dependents, if there is one.
    pub depth: Option<usize>,
    /// What could not be compared. Objects in it are not listed as deleted.
    pub unconfirmed: Vec<Unconfirmed>,
    /// Everything could be compared. Otherwise a change can be missing in `changes`.
    pub complete: bool,
}

#[derive(Debug, Serialize)]
pub struct SourceImpact {
    pub alias: String,
    pub compared: bool,
    pub base: Option<ScannedRevision>,
    pub now: Option<ScannedRevision>,
    pub files: Vec<FileChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Deleted,
    Modified,
    Added,
    /// It is not found, or cannot be compared, but may still be the same.
    Unconfirmed,
}

#[derive(Debug, Serialize)]
pub struct Change {
    /// Object ID, the one of now if the object exists.
    pub object: String,
    /// `alias::name`, which queries accept.
    pub name: String,
    pub kind: String,
    pub change: Kind,
    /// Stable code: `content`, `surroundings` or `relations` for a modified object, else why
    /// it is not confirmed.
    pub reason: Option<String>,
    /// For people.
    pub detail: Option<String>,
    /// Where the object was and is defined. Its dependents come from the old graph when it
    /// has an old place, and from the new one when it has a new place.
    pub old: Vec<Place>,
    pub new: Vec<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Place {
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Old,
    New,
    Both,
}

/// One relation on the way to a changed object.
#[derive(Debug, Serialize)]
pub struct Dependent {
    /// Object ID.
    pub object: String,
    pub name: String,
    pub relation: String,
    /// Object ID and name of what it uses: a changed object, or another dependent.
    pub uses: String,
    pub uses_name: String,
    /// The graph that has the relation.
    pub graph: Origin,
    pub old: Option<Evidence>,
    pub new: Option<Evidence>,
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    /// To the nearest changed object.
    pub distance: usize,
    pub places: Vec<Place>,
}

/// One dependent of a single change.
#[derive(Debug, Clone, Copy)]
pub struct User<'a> {
    pub dependent: &'a Dependent,
    /// Distance to that change in the old and in the new graph.
    distances: [Option<usize>; 2],
}

impl<'a> User<'a> {
    pub fn distance(&self) -> usize {
        let distances = self.distances.into_iter().flatten();
        distances.min().unwrap_or_default()
    }

    /// The graph in which the change concerns it.
    pub fn graph(&self) -> Origin {
        origin(self.distances.map(|d| d.is_some()))
    }

    pub fn places(&self) -> &'a [Place] {
        let side = match self.graph() {
            Origin::Old => &self.dependent.old,
            _ => &self.dependent.new,
        };
        side.as_ref().map_or(&[], |side| &side.places)
    }
}

fn origin([old, new]: [bool; 2]) -> Origin {
    match (old, new) {
        (true, true) => Origin::Both,
        (true, false) => Origin::Old,
        _ => Origin::New,
    }
}

/// The dependents of a report by what they use.
pub struct Users<'a> {
    by_used: HashMap<&'a str, Vec<usize>>,
    all: &'a [Dependent],
    depth: usize,
}

impl ImpactReport {
    pub fn users(&self) -> Users<'_> {
        let mut by_used: HashMap<_, Vec<_>> = HashMap::new();
        for (index, d) in self.dependents.iter().enumerate() {
            by_used.entry(&*d.uses).or_default().push(index);
        }
        Users {
            by_used,
            all: &self.dependents,
            depth: self.depth.unwrap_or(usize::MAX),
        }
    }
}

impl<'a> Users<'a> {
    /// The nearest first.
    pub fn of(&self, change: &'a Change) -> Vec<User<'a>> {
        let mut found: BTreeMap<usize, [Option<usize>; 2]> = BTreeMap::new();
        let in_graph = [
            |d: &Dependent| d.old.is_some(),
            |d: &Dependent| d.new.is_some(),
        ];
        let starts = [!change.old.is_empty(), !change.new.is_empty()];
        for side in [0, 1].into_iter().filter(|&side| starts[side]) {
            let mut distance = HashMap::from([(&*change.object, 0)]);
            let mut queue = VecDeque::from([&*change.object]);
            while let Some(node) = queue.pop_front() {
                let next = distance[node] + 1;
                let users = self.by_used.get(node).filter(|_| next <= self.depth);
                for &index in users.into_iter().flatten() {
                    let dependent = &self.all[index];
                    if !in_graph[side](dependent) {
                        continue;
                    }
                    let known = distance.entry(&dependent.object).or_insert_with(|| {
                        queue.push_back(&dependent.object);
                        next
                    });
                    // Only the shortest ways, like in other queries.
                    if *known == next {
                        found.entry(index).or_default()[side] = Some(next);
                    }
                }
            }
        }
        let user = |(index, distances): (usize, _)| User {
            dependent: &self.all[index],
            distances,
        };
        let mut users: Vec<_> = found.into_iter().map(user).collect();
        users.sort_by_key(|u| (u.distance(), &*u.dependent.name, &*u.dependent.uses_name));
        users
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Unconfirmed {
    /// Alias. `None` when it concerns a language in all sources.
    pub source: Option<String>,
    pub file: Option<String>,
    pub code: String,
    pub detail: String,
}

/// Compare with the last snapshot or the one that `base` names. `depth` limits the distance
/// of dependents.
pub fn impact(
    workspace: &Workspace,
    registry: &Registry,
    base: Option<i64>,
    depth: usize,
) -> Result<ImpactReport> {
    let config = workspace.config()?;
    let history = nex_store::history(workspace.root()).map_err(unreadable)?;
    let kept: Vec<_> = history.iter().map(SnapshotEntry::from).collect();
    let Some(snapshot) = nex_store::snapshot(workspace.root(), base).map_err(unreadable)? else {
        let ids: Vec<_> = kept.iter().map(|s| s.id.to_string()).collect();
        return Err(match (base, ids.as_slice()) {
            (Some(base), [_, ..]) => Error::new(
                "unknown_snapshot",
                format!("snapshot {base} is not kept; use one of {}", ids.join(", ")),
            ),
            _ => Error::new(
                "not_scanned",
                "there is no snapshot yet; run `nex scan` first",
            ),
        });
    };
    let Some(version) = &snapshot.version else {
        return Err(Error::new(
            "old_snapshot",
            format!(
                "snapshot {} is from an older nex and does not tell what it was made from; run `nex scan` and compare later changes with the new one",
                snapshot.info.id
            ),
        ));
    };

    // Problems other than a missing folder make the settings themselves unclear.
    if let Some(issue) = workspace
        .doctor()?
        .issues
        .into_iter()
        .find(|issue| issue.code != "missing_path")
    {
        let (source, message, fix) = (issue.source, issue.message, issue.fix);
        let message = format!("{source}: {message}; nothing was compared\n  fix: {fix}");
        return Err(Error::new(issue.code, message));
    }
    let mut unconfirmed = BTreeSet::new();
    let reached = workspace.reach(&config);
    let known = reached.iter().filter_map(|(id, path)| {
        let path = path.as_ref().ok()?;
        Some((id.clone(), path.clone()))
    });
    let known: Vec<_> = known.collect();
    let roots: Vec<_> = known.iter().map(|(_, path)| path.clone()).collect();
    let mut listed = Vec::new();
    for (id, path) in reached {
        let found = path.ok().map(|root| Listed::new(id.clone(), root, &roots));
        let (code, detail) = match found.and_then(std::result::Result::ok) {
            Some(source) if !compare::emptied(version, &source) => {
                listed.push(source);
                continue;
            }
            Some(_) => ("empty_source", EMPTY),
            None => ("offline", CLOSED),
        };
        unconfirmed.insert(Unconfirmed {
            source: Some(config.name(&id).to_owned()),
            file: None,
            code: code.into(),
            detail: format!("{detail}; its objects are not compared"),
        });
    }
    let paths = Paths::new(&listed, &known);
    let saved = Analyses::open(workspace.root());
    let now = collect(&config, registry, listed, &saved)?;

    let comparison = Comparison::new(
        Side::new(&snapshot.graph, version),
        Side::new(&now.graph, &now.version),
        registry,
        Some(&config),
        &paths,
    );
    Ok(report(comparison, &snapshot.info, kept, depth, unconfirmed))
}

/// Compare only stored inputs. The live inventory is used for freshness, never
/// passed to collect() or any analyzer.
pub fn published_impact(
    workspace: &Workspace,
    registry: &Registry,
    base: Option<i64>,
    depth: usize,
) -> Result<(crate::status::StatusReport, ImpactReport)> {
    let status = crate::status::freshness(workspace, registry)?;
    let latest = status
        .snapshot
        .as_ref()
        .ok_or_else(|| Error::new("not_scanned", "run nex scan first"))?;
    let read = |id| {
        nex_store::snapshot(workspace.root(), Some(id))
            .map_err(unreadable)?
            .ok_or_else(|| {
                Error::new(
                    "unknown_snapshot",
                    "snapshot not retained; check nex_status",
                )
            })
    };
    let now = read(latest.id)?;
    let old =
        read(base.unwrap_or_else(|| status.snapshots.iter().rev().nth(1).unwrap_or(latest).id))?;
    if now.info.id != latest.id || old.info.id > latest.id {
        return Err(Error::new("snapshot_changed", "snapshot changed; retry"));
    }
    let (Some(before), Some(after)) = (&old.version, &now.version) else {
        return Err(Error::new(
            "old_snapshot",
            "comparison needs two versioned snapshots",
        ));
    };
    let paths = Paths::at_version(before, after);
    let comparison = Comparison::new(
        Side::new(&old.graph, before),
        Side::new(&now.graph, after),
        registry,
        None,
        &paths,
    );
    let impact = report(
        comparison,
        &old.info,
        status.snapshots.clone(),
        depth,
        BTreeSet::new(),
    );
    Ok((status, impact))
}

fn report(
    comparison: Comparison<'_>,
    info: &nex_store::SnapshotInfo,
    kept: Vec<SnapshotEntry>,
    depth: usize,
    mut unconfirmed: BTreeSet<Unconfirmed>,
) -> ImpactReport {
    comparison.notes(&mut unconfirmed);
    let changes = comparison.changes();
    let dependents = comparison.dependents(&changes, depth);
    let sources = comparison.sources();
    let sure = changes.iter().all(|c| c.change != Kind::Unconfirmed);
    ImpactReport {
        complete: sure && unconfirmed.is_empty(),
        base: info.into(),
        other_bases: kept.into_iter().filter(|s| s.id != info.id).collect(),
        sources,
        changes,
        dependents,
        depth: (depth != usize::MAX).then_some(depth),
        unconfirmed: unconfirmed.into_iter().collect(),
    }
}

/// One of the two graphs.
struct Side<'a> {
    version: &'a Version,
    objects: BTreeMap<String, &'a Object>,
    definitions: HashMap<&'a str, Vec<&'a DefinedAt>>,
    files: Files<'a>,
    query: Query<'a>,
    graph: &'a Graph,
}

impl<'a> Side<'a> {
    fn new(graph: &'a Graph, version: &'a Version) -> Self {
        let mut definitions: HashMap<_, Vec<_>> = HashMap::new();
        for d in &version.definitions {
            definitions.entry(&*d.object).or_default().push(d);
        }
        Self {
            version,
            objects: graph.objects.iter().map(|o| (o.id(), o)).collect(),
            definitions,
            files: Files::new(&version.files),
            query: Query::new(graph),
            graph,
        }
    }

    fn of(&self, id: &str) -> &[&'a DefinedAt] {
        self.definitions.get(id).map_or(&[], Vec::as_slice)
    }

    fn places(&self, id: &str) -> Vec<Place> {
        let place = |d: &&DefinedAt| Place {
            file: d.file.clone(),
            line: d.line,
        };
        let mut places: Vec<_> = self.of(id).iter().map(place).collect();
        places.sort();
        places
    }

    /// The hash of a definition, or of its file. `None` when that file could not be read.
    fn content(&self, d: &DefinedAt) -> Option<String> {
        let file = || self.files.get(&d.source, &d.file)?.hash.as_ref();
        d.content.as_ref().or_else(file).cloned()
    }

    /// Of the files that define the object. What only alters it does not count.
    fn surroundings(&self, id: &str) -> Vec<Option<&'a String>> {
        let files = self.of(id).iter().filter(|d| !d.partial);
        let files = files.filter_map(|d| self.files.get(&d.source, &d.file));
        let mut all: Vec<_> = files
            .map(|f| f.surroundings.as_ref().or(f.hash.as_ref()))
            .collect();
        all.sort();
        all
    }
}

struct Comparison<'a> {
    old: Side<'a>,
    new: Side<'a>,
    /// IDs and aliases in the target of the comparison, including offline
    /// sources for a live comparison and only published sources for MCP.
    sources: Vec<(&'a str, &'a str)>,
    paths: &'a Paths,
    /// File types of the snapshot.
    types: Types<'a>,
    /// Languages whose results can differ although nothing in the files did, and why. The
    /// reasons in [`EXPLAINED`] concern single objects, the others all of them.
    unstable: BTreeMap<String, &'static str>,
    /// Files, by source and language, that are new or changed and not completely analyzed.
    /// Whatever is missing may be there.
    suspects: BTreeMap<(String, String), &'a str>,
    /// What each file defines now: source, file, kind and name, but not the package.
    present: HashSet<[&'a str; 4]>,
    /// Sources whose SQL files were read as those of another database.
    switched: BTreeMap<&'a str, String>,
    /// Objects that are the same although their ID differs: from old to new, and back.
    renamed: [HashMap<String, String>; 2],
}

/// Why files that explain each other cannot do so now, and how to say it.
const EXPLAINED: [(&str, &str); 3] = [
    (
        "incomplete",
        "another file that may explain it is not completely analyzed",
    ),
    ("missing_source", "a source that may explain it is missing"),
    ("new_source", "a source that may explain it is new"),
];

type Finding = (Kind, Option<String>, Option<String>);

impl<'a> Comparison<'a> {
    fn new(
        old: Side<'a>,
        new: Side<'a>,
        registry: &Registry,
        live: Option<&'a Config>,
        paths: &'a Paths,
    ) -> Self {
        let mut suspects = BTreeMap::new();
        for file in &new.version.files {
            if Self::is_suspect(&old, file) {
                let key = (file.source.clone(), file.language.clone());
                suspects.entry(key).or_insert(&*file.file);
            }
        }
        let mut unstable = BTreeMap::new();
        for entry in &registry.entries {
            let language = &entry.language;
            let identity = |side: &Side| side.version.analyzers.get(language).cloned();
            let shared = |a: &dyn crate::analysis::SourceAnalyzer| a.needs_all_files();
            let reason = if entry.analyzer.is_err() {
                Some("no_analyzer")
            } else if identity(&old).is_none_or(|old| old == UNAVAILABLE) {
                Some("not_analyzed_before")
            } else if identity(&old) != identity(&new) {
                Some("analyzer_changed")
            } else if entry.analyzer.as_deref().is_ok_and(shared) {
                Self::disturbed(&old, &new, language)
            } else {
                None
            };
            unstable.extend(reason.map(|reason| (language.clone(), reason)));
        }
        let renamed = renamed(&old, &new);
        let definitions = new.version.definitions.iter();
        let present = definitions.filter_map(|d| {
            let object = *new.objects.get(&d.object)?;
            Some([&*d.source, &*d.file, &*object.kind, &*object.name])
        });
        let files = new.version.files.iter();
        let switched = files.filter(|now| {
            let before = old.files.get(&now.source, &now.file);
            before.is_some_and(|b| {
                let known = !b.language.is_empty() && !now.language.is_empty();
                known && b.language != now.language
            })
        });
        let switched = switched.map(|file| {
            let kind = match live {
                Some(config) => config.database_kind(&file.source),
                None => registry
                    .entries
                    .iter()
                    .find(|entry| {
                        entry.language == file.language && !entry.database_kind.is_empty()
                    })
                    .map_or(file.language.as_str(), |entry| &entry.database_kind),
            };
            (file.source.as_str(), kind.to_owned())
        });
        let sources = match live {
            Some(config) => {
                let local = crate::config::LOCAL;
                std::iter::once((local, local))
                    .chain(
                        config
                            .sources
                            .iter()
                            .map(|s| (s.id.as_str(), s.alias.as_str())),
                    )
                    .collect()
            }
            None => new
                .version
                .sources
                .iter()
                .map(|s| (s.id.as_str(), s.alias.as_str()))
                .collect(),
        };
        Self {
            switched: switched.collect(),
            present: present.collect(),
            types: Types::new(old.version),
            old,
            new,
            sources,
            paths,
            unstable,
            suspects,
            renamed,
        }
    }

    /// The file is not completely analyzed, and was not already like that.
    fn is_suspect(old: &Side, file: &nex_store::FileVersion) -> bool {
        let before = old.files.get(&file.source, &file.file);
        // Without its analyzer an unchanged file still has what it had.
        let same = |b: &nex_store::FileVersion| {
            let unavailable = file.problem.as_deref() == Some("no_analyzer");
            b.hash == file.hash && (b.problem == file.problem || unavailable)
        };
        file.problem.is_some() && !before.is_some_and(same)
    }

    /// Files that explain each other also change the results for files that did not change.
    fn disturbed(old: &Side, new: &Side, language: &str) -> Option<&'static str> {
        let sources = |side: &Side| -> BTreeSet<String> {
            let files = side.version.files.iter();
            let files = files.filter(|f| f.language == language);
            files.map(|f| f.source.clone()).collect()
        };
        let known = |side: &Side, id: &String| side.version.sources.iter().any(|s| s.id == *id);
        // An online source whose last file was deleted did not go away.
        if sources(old).iter().any(|id| !known(new, id)) {
            return Some("missing_source");
        }
        if sources(new).iter().any(|id| !known(old, id)) {
            return Some("new_source");
        }
        let closed = |f: &nex_store::FileVersion| {
            let before = old.files.get(&f.source, &f.file);
            f.hash.is_none() && f.language == language && before.is_some_and(|b| b.hash.is_some())
        };
        let broken = |f: &nex_store::FileVersion| {
            let left_out = f.problem.as_deref().is_some_and(|p| LEFT_OUT.contains(&p));
            let is_related = f.language == language || f.language.is_empty();
            is_related && !left_out && Self::is_suspect(old, f)
        };
        let mut files = new.version.files.iter();
        files
            .any(|f| closed(f) || broken(f))
            .then_some("incomplete")
    }

    fn sources(&self) -> Vec<SourceImpact> {
        let revision = |side: &Side, id: &str| {
            let source = side.version.sources.iter().find(|s| s.id == id);
            source.map(ScannedRevision::from)
        };
        self.sources
            .iter()
            .map(|&(id, alias)| {
                let (base, now) = (revision(&self.old, id), revision(&self.new, id));
                let compared = base.is_some() && now.is_some();
                SourceImpact {
                    alias: alias.to_owned(),
                    compared,
                    files: match compared {
                        true => self.files(id),
                        false => Vec::new(),
                    },
                    base,
                    now,
                }
            })
            .collect()
    }

    fn files(&self, source: &str) -> Vec<FileChange> {
        compare::changes(
            source,
            self.old.version,
            &self.new.version.files,
            self.paths,
        )
    }

    /// Everything that is not about a single object.
    fn notes(&self, notes: &mut BTreeSet<Unconfirmed>) {
        let mut put = |source: Option<&str>, file: Option<&str>, code: &str, detail: String| {
            notes.insert(Unconfirmed {
                source: source.map(str::to_owned),
                file: file.map(str::to_owned),
                code: code.to_owned(),
                detail,
            });
        };
        let (old, new) = (&self.old.version.sources, &self.new.version.sources);
        for before in old {
            let alias = self.alias(&before.id);
            if self.current_alias(&before.id).is_none() {
                let detail =
                    "the source is no longer in the settings; its objects are not compared";
                put(Some(&alias), None, "removed_source", detail.into());
            } else if let Some(now) = new.iter().find(|s| s.id == before.id) {
                if now.database != before.database {
                    let name = |id: &Option<String>| match id {
                        Some(id) => self.alias(id),
                        None => "no database".into(),
                    };
                    let (from, to) = (name(&before.database), name(&now.database));
                    let detail = format!("bound to {to} now, and to {from} in the snapshot");
                    put(Some(&alias), None, "binding_changed", detail);
                }
            }
        }
        for (id, kind) in &self.switched {
            let detail = format!(
                "its SQL files are for {kind} now, and were for another database in the snapshot; its database objects are not compared"
            );
            put(Some(&self.alias(id)), None, "database_kind_changed", detail);
        }
        for source in new.iter().filter(|s| old.iter().all(|o| o.id != s.id)) {
            let detail = "the snapshot does not have this source; its objects are not compared";
            put(Some(&source.alias), None, "new_source", detail.into());
        }
        for (language, reason) in &self.unstable {
            let detail = match *reason {
                "no_analyzer" => "its analyzer cannot run here; only changed files are compared",
                "not_analyzed_before" => {
                    "the snapshot was made without its analyzer; only changed files are compared"
                }
                "analyzer_changed" => {
                    "another version of its analyzer made the snapshot; objects with the same text that use others than before are not listed"
                }
                // The source or file itself is listed, and so are the objects.
                _ => continue,
            };
            // Only of interest when there are such files.
            let mut files = self.new.version.files.iter().chain(&self.old.version.files);
            if files.any(|f| f.language == *language) {
                let detail = format!("{language}: {detail}");
                put(None, None, reason, detail);
            }
        }
        for source in new {
            for file in self.files(&source.id) {
                let known = self.new.files.get(&source.id, &file.file);
                let problem = known.and_then(|f| f.problem.as_deref());
                let detail = match problem {
                    Some("no_analyzer") => continue,
                    Some("conditional_code") => {
                        "code that is turned off by #if is not analyzed; objects may be missing"
                    }
                    Some(_) => "the file is not completely analyzed; objects may be missing",
                    None if file.change == FileState::Unreadable => "the file cannot be read",
                    None => continue,
                };
                let code = problem.unwrap_or("unreadable");
                put(Some(&source.alias), Some(&file.file), code, detail.into());
            }
        }
        for (source, file) in self.untraced() {
            let detail = "the file changed outside of all objects that nex knows, for example in a constant, a type or a script; who else uses that is not known";
            put(
                Some(&self.alias(source)),
                Some(file),
                "untraced",
                detail.into(),
            );
        }
    }

    /// Changed files with a difference that belongs to no object.
    fn untraced(&self) -> BTreeSet<(&'a str, &'a str)> {
        let mut found = BTreeSet::new();
        let empty = self.empty_surroundings();
        let mut check = |file: &'a nex_store::FileVersion,
                         other: Option<&nex_store::FileVersion>| {
            if other.is_some_and(|other| other.hash == file.hash) {
                return;
            }
            let Some(own) = &file.surroundings else {
                return;
            };
            let other = other.map(|f| f.surroundings.as_ref());
            let same = match other {
                Some(Some(other)) => other == own,
                // Not known, or the whole file is new or gone.
                Some(None) => true,
                None => empty.contains(own),
            };
            if !same {
                found.insert((&*file.source, &*file.file));
            }
        };
        let both = |id: &str| {
            let has = |side: &Side| side.version.sources.iter().any(|s| s.id == id);
            has(&self.old) && has(&self.new)
        };
        for file in self.new.version.files.iter().filter(|f| both(&f.source)) {
            // What is new was used by nobody.
            if let Some(before) = self.old.files.get(&file.source, &file.file) {
                check(file, Some(before));
            }
        }
        for file in self.old.version.files.iter().filter(|f| both(&f.source)) {
            let exists = self.paths.has(&file.source, &file.file)
                || self.paths.moved(&file.source, &file.file).is_some();
            if !exists && !self.is_moved(file) {
                check(file, None);
            }
        }
        found
    }

    /// Hashes of files without any code outside of their objects.
    fn empty_surroundings(&self) -> HashSet<&'a String> {
        let nothing = crate::fingerprint::of_bytes(b"");
        let files = self.old.version.files.iter();
        let all = files.filter_map(|f| f.surroundings.as_ref());
        all.filter(|s| **s == nothing).collect()
    }

    /// The same content exists in a file that is new.
    fn is_moved(&self, file: &nex_store::FileVersion) -> bool {
        let files = self.new.version.files.iter();
        let mut same = files.filter(|f| f.hash.is_some() && f.hash == file.hash);
        same.any(|f| self.old.files.get(&f.source, &f.file).is_none())
    }

    fn changes(&self) -> Vec<Change> {
        let mut found: BTreeMap<String, Change> = BTreeMap::new();
        let mut add = |old: Option<&str>, new: Option<&str>, (change, reason, detail): Finding| {
            let id = new.or(old).unwrap_or_default().to_owned();
            let one = self.change(old, new, change, reason, detail);
            found.entry(id).or_insert(one);
        };
        for (id, object) in &self.old.objects {
            if !self.is_compared(object) || self.old.of(id).iter().all(|d| d.partial) {
                continue;
            }
            let now = self.renamed[0].get(id).unwrap_or(id);
            if !self.new.objects.contains_key(now) || self.new.of(now).is_empty() {
                if let Some(finding) = self.missing(id) {
                    add(Some(id), None, finding);
                }
            } else if let Some(finding) = self.differs(id, now) {
                add(Some(id), Some(now), finding);
            }
        }
        for (id, object) in &self.new.objects {
            let before = self.renamed[1].get(id).unwrap_or(id);
            let is_new = self.old.of(before).is_empty() && !self.new.of(id).is_empty();
            if self.is_compared(object) && is_new {
                if let Some(finding) = self.additional(id) {
                    add(None, Some(id), finding);
                }
            }
        }
        for (id, finding) in self.rewired() {
            let now = self.renamed[0].get(id).map_or(id, String::as_str);
            add(Some(id), Some(now), finding);
        }
        let mut found: Vec<_> = found.into_values().collect();
        found.sort_by(|a, b| (a.change, &a.name, &a.object).cmp(&(b.change, &b.name, &b.object)));
        found
    }

    /// Both graphs have the source, and the object is more than the file itself.
    fn is_compared(&self, object: &Object) -> bool {
        let has = |side: &Side| side.version.sources.iter().any(|s| s.id == object.source);
        let switched =
            !object.database_kind.is_empty() && self.switched.contains_key(&*object.source);
        object.kind != "file" && !switched && has(&self.old) && has(&self.new)
    }

    /// Something else can be the reason for what differs. `None` when nothing is.
    fn explained(&self, language: &str) -> Option<(&'static str, &'static str)> {
        let reason = self.unstable.get(language)?;
        EXPLAINED.into_iter().find(|(code, _)| code == reason)
    }

    fn language(&self, d: &DefinedAt, side: &Side) -> String {
        let file = side.files.get(&d.source, &d.file);
        file.map(|f| f.language.clone()).unwrap_or_default()
    }

    /// Why an object of the snapshot is not found now. `None` when nothing changed there.
    fn missing(&self, id: &str) -> Option<Finding> {
        let unsure = |code: &str, detail: String| {
            Some((Kind::Unconfirmed, Some(code.to_owned()), Some(detail)))
        };
        let definitions = self.old.of(id).iter().filter(|d| !d.partial);
        let mut all_same = true;
        let mut present = false;
        let mut languages = BTreeSet::new();
        let mut sources = BTreeSet::new();
        let mut problem = None;
        for d in definitions {
            languages.insert(self.language(d, &self.old));
            sources.insert(&d.source);
            let before = self.old.files.get(&d.source, &d.file);
            match self.new.files.get(&d.source, &d.file) {
                Some(now) => {
                    present = true;
                    let same =
                        now.hash.is_some() && now.hash == before.and_then(|b| b.hash.clone());
                    all_same &= same;
                    if let Some(code) = &now.problem {
                        let object = self.old.objects[id];
                        let key = [&*d.source, &*d.file, &*object.kind, &*object.name];
                        // Code that is still there, in another package, was not left out.
                        let is_there =
                            LEFT_OUT.contains(&code.as_str()) && self.present.contains(&key);
                        // The same text is the same object, whether it is analyzed or not.
                        if !is_there && !(same && code == "no_analyzer") {
                            problem = problem.or(Some((code.clone(), d.file.clone())));
                        }
                    }
                }
                None => {
                    if let Some(around) = self.new.files.closed_around(&d.source, &d.file) {
                        problem = problem.or(Some(("unreadable".into(), around.file.clone())));
                    } else if let Some(other) = self.paths.moved(&d.source, &d.file) {
                        let detail = match other {
                            compare::Reassignment::Known(id) => {
                                format!("{} belongs to the source {} now", d.file, self.alias(id))
                            }
                            compare::Reassignment::Possible => {
                                format!(
                                    "{} may belong to a nested source in the published snapshot",
                                    d.file
                                )
                            }
                        };
                        return unsure("moved_source", detail);
                    } else if self.paths.has(&d.source, &d.file) {
                        // An analyzer that cannot run may declare fewer types.
                        present = true;
                        continue;
                    }
                    all_same = false;
                }
            }
        }
        if let Some((code, file)) = problem {
            return unsure(&code, format!("{file} is not completely analyzed now"));
        }
        let unstable = languages.iter().find_map(|l| self.unstable.get(l));
        if all_same {
            if let Some((code, detail)) = languages.iter().find_map(|l| self.explained(l)) {
                return unsure(code, format!("its file did not change, but {detail}"));
            }
            if unstable.is_some() {
                return None;
            }
            let detail = "its file did not change, but its database, assembly or project did";
            return Some((Kind::Deleted, Some("identity".into()), Some(detail.into())));
        }
        for source in sources {
            for language in languages.iter().map(String::as_str).chain([""]) {
                let key = (source.clone(), language.to_owned());
                if let Some(file) = self.suspects.get(&key) {
                    let detail = format!("it may be in {file}, which is not completely analyzed");
                    return unsure("incomplete", detail);
                }
            }
        }
        match unstable {
            Some(reason) if present => {
                let detail = "its file changed, but other files that explain it cannot be compared";
                unsure(reason, detail.into())
            }
            _ => Some((Kind::Deleted, None, None)),
        }
    }

    fn differs(&self, id: &str, now: &str) -> Option<Finding> {
        let contents = |side: &Side, id: &str| {
            let all: Option<Vec<_>> = side.of(id).iter().map(|d| side.content(d)).collect();
            all.map(|mut all| {
                all.sort();
                all
            })
        };
        let modified = |reason: &str, detail: Option<&str>| {
            let detail = detail.map(str::to_owned);
            Some((Kind::Modified, Some(reason.to_owned()), detail))
        };
        let (before, after) = (contents(&self.old, id), contents(&self.new, now));
        let (Some(before), Some(after)) = (before, after) else {
            let detail = "its file cannot be read".to_owned();
            return Some((Kind::Unconfirmed, Some("unreadable".into()), Some(detail)));
        };
        // Another version of an analyzer may hash in another way. Equal files are then equal.
        let replaced = |d: &&DefinedAt| {
            let language = self.language(d, &self.old);
            let reason = self.unstable.get(&language).copied();
            matches!(reason, Some("analyzer_changed"))
        };
        let files = |side: &Side<'a>, id: &str| {
            let hash = |d: &&DefinedAt| side.files.get(&d.source, &d.file)?.hash.clone();
            let mut all: Vec<_> = side.of(id).iter().map(hash).collect();
            all.sort();
            all
        };
        let equal_files = files(&self.old, id) == files(&self.new, now);
        if self.old.of(id).iter().any(replaced) && equal_files {
            return None;
        }
        if before != after {
            return modified("content", None);
        }
        if self.old.surroundings(id) != self.new.surroundings(now) {
            let detail = "its file changed outside of all objects, which may concern it";
            return modified("surroundings", Some(detail));
        }
        None
    }

    fn additional(&self, id: &str) -> Option<Finding> {
        let added = Some((Kind::Added, None, None));
        for d in self.new.of(id).iter().filter(|d| !d.partial) {
            let now = self.new.files.get(&d.source, &d.file);
            if now.is_some_and(|now| !self.types.had(now)) {
                return None;
            }
            let Some(before) = self.old.files.get(&d.source, &d.file) else {
                if let Some(around) = self.old.files.closed_around(&d.source, &d.file) {
                    let detail = format!("the snapshot could not read {}", around.file);
                    return Some((Kind::Unconfirmed, Some("unreadable".into()), Some(detail)));
                }
                continue;
            };
            let same = before.hash.is_some() && before.hash == now.and_then(|n| n.hash.clone());
            let language = self.language(d, &self.new);
            match before.problem.as_deref() {
                // Other files decide whether these are used.
                Some(code) if LEFT_OUT.contains(&code) => {}
                Some(_) if same => return None,
                Some(code) => {
                    let detail = format!("the snapshot has no complete analysis of {}", d.file);
                    return Some((Kind::Unconfirmed, Some(code.to_owned()), Some(detail)));
                }
                None => {}
            }
            if let Some((code, detail)) = self.explained(&language).filter(|_| same) {
                let detail = format!("its file did not change, but {detail}");
                return Some((Kind::Unconfirmed, Some(code.into()), Some(detail)));
            }
            if same && self.unstable.contains_key(&language) {
                return None;
            }
        }
        added
    }

    /// Objects that use others than before, although both ends exist in both graphs. With the
    /// same text, a gap elsewhere in the file does not matter: what was found is certain.
    fn rewired(&self) -> BTreeMap<&'a str, Finding> {
        let defined = |side: &Side<'a>, id: &str| -> Option<&'a str> {
            side.definitions.get_key_value(id).map(|(id, _)| *id)
        };
        type Relation<'r> = (&'r str, &'r str, &'r str);
        let now = |id: &'a str| -> &str { self.renamed[0].get(id).map_or(id, String::as_str) };
        let mut old: HashMap<Relation, &'a str> = HashMap::new();
        for e in &self.old.graph.edges {
            old.insert((now(&e.from), &e.kind, now(&e.to)), &e.from);
        }
        let new: HashSet<Relation> = self
            .new
            .graph
            .edges
            .iter()
            .map(|e| (&*e.from, &*e.kind, &*e.to))
            .collect();
        let back = |id: &str| -> Option<&'a str> {
            let id = self.renamed[1].get(id).map_or(id, String::as_str);
            defined(&self.old, id)
        };
        let mut found = BTreeMap::new();
        let gone = old.keys().filter(|r| !new.contains(*r));
        let come = new.iter().filter(|r| !old.contains_key(*r));
        for (from, _, to) in gone.chain(come).copied() {
            let (Some(old_from), Some(_)) = (back(from), back(to)) else {
                continue;
            };
            if defined(&self.new, from).is_none() || defined(&self.new, to).is_none() {
                continue;
            }
            let languages = self.old.of(old_from).iter();
            let languages: BTreeSet<_> = languages.map(|d| self.language(d, &self.old)).collect();
            let finding = match languages.iter().find_map(|l| self.explained(l)) {
                Some((code, detail)) => {
                    let detail = format!("it uses other objects than before, but {detail}");
                    (Kind::Unconfirmed, Some(code.to_owned()), Some(detail))
                }
                None if languages.iter().any(|l| self.unstable.contains_key(l)) => continue,
                None => (Kind::Modified, Some("relations".to_owned()), None),
            };
            found.insert(old_from, finding);
        }
        found
    }

    fn change(
        &self,
        old: Option<&str>,
        new: Option<&str>,
        change: Kind,
        reason: Option<String>,
        detail: Option<String>,
    ) -> Change {
        let id = new.or(old).unwrap_or_default();
        let side = if new.is_some() { &self.new } else { &self.old };
        Change {
            object: id.to_owned(),
            name: self.name(id),
            kind: side.objects[id].kind.clone(),
            change,
            reason,
            detail,
            old: old.map(|id| self.old.places(id)).unwrap_or_default(),
            new: new.map(|id| self.new.places(id)).unwrap_or_default(),
        }
    }

    /// Those of all changes together, so that common callers do not multiply with them.
    fn dependents(&self, changes: &[Change], depth: usize) -> Vec<Dependent> {
        fn mapped<'m>(ids: &'m HashMap<String, String>, id: &'m str) -> &'m str {
            ids.get(id).map_or(id, String::as_str)
        }
        let [now, before] = &self.renamed;
        let mut found: BTreeMap<(&str, &str, &str), [Option<Evidence>; 2]> = BTreeMap::new();
        let mut add = |index: usize, distance: usize, key, edge: &Edge| {
            let sides = found.entry(key).or_default();
            let evidence = sides[index].get_or_insert_with(|| Evidence {
                distance,
                places: Vec::new(),
            });
            evidence.places.push(Place {
                file: edge.file.clone(),
                line: edge.line,
            });
        };
        let old = changes.iter().filter(|c| !c.old.is_empty());
        let old = old.map(|c| mapped(before, &c.object));
        for step in self.old.query.refs_of_all(old, depth) {
            let edge = step.edge;
            add(
                0,
                step.depth,
                (mapped(now, &edge.from), &*edge.kind, mapped(now, &edge.to)),
                edge,
            );
        }
        let new = changes.iter().filter(|c| !c.new.is_empty());
        for step in self.new.query.refs_of_all(new.map(|c| &*c.object), depth) {
            let edge = step.edge;
            add(1, step.depth, (&edge.from, &edge.kind, &edge.to), edge);
        }
        let mut all: Vec<_> = found
            .into_iter()
            .map(|((from, relation, to), [old, new])| Dependent {
                name: self.name(from),
                object: from.to_owned(),
                relation: relation.to_owned(),
                uses_name: self.name(to),
                uses: to.to_owned(),
                graph: origin([old.is_some(), new.is_some()]),
                old,
                new,
            })
            .collect();
        all.sort_by(|a, b| {
            let distance = |d: &Dependent| {
                let sides = [&d.old, &d.new].into_iter().flatten();
                sides.map(|e| e.distance).min()
            };
            let key = |d| (distance(d), &*d.name, &*d.uses_name);
            key(a).cmp(&key(b))
        });
        all
    }

    fn current_alias(&self, id: &str) -> Option<&str> {
        self.sources
            .iter()
            .find(|(source, _)| *source == id)
            .map(|(_, alias)| *alias)
    }

    /// The alias now, or the one in the snapshot for a source that was removed.
    fn alias(&self, id: &str) -> String {
        self.current_alias(id)
            .or_else(|| {
                self.old
                    .version
                    .sources
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| s.alias.as_str())
            })
            .unwrap_or(id)
            .to_owned()
    }

    fn name(&self, id: &str) -> String {
        let old = || self.old.objects.get(id);
        let Some(object) = self.new.objects.get(id).or_else(old) else {
            return id.to_owned();
        };
        if object.database_kind.is_empty() || self.current_alias(&object.source).is_none() {
            return format!("{}::{}", self.alias(&object.source), object.name);
        }
        describe_as(&self.alias(&object.source), object)
    }
}

/// Objects of a source get the name of their database only when it has several. One more
/// database therefore changes the IDs of all others, but not what they are.
fn renamed(old: &Side, new: &Side) -> [HashMap<String, String>; 2] {
    type Key<'k> = [&'k str; 5];
    fn alone<'s>(one: &Side<'s>, other: &Side) -> BTreeMap<Key<'s>, Vec<String>> {
        let mut found: BTreeMap<Key, Vec<String>> = BTreeMap::new();
        for (id, o) in &one.objects {
            if !o.database_kind.is_empty() && !other.objects.contains_key(id) {
                let key = [&o.source, &o.database_kind, &o.kind, &o.schema, &o.name];
                let same = found.entry(key.map(String::as_str)).or_default();
                same.push(id.clone());
            }
        }
        found
    }
    let after = alone(new, old);
    let mut maps = [HashMap::new(), HashMap::new()];
    for (key, before) in alone(old, new) {
        if let ([before], Some([after])) = (&*before, after.get(&key).map(Vec::as_slice)) {
            maps[0].insert(before.clone(), after.clone());
            maps[1].insert(after.clone(), before.clone());
        }
    }
    maps
}
