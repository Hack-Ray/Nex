//! Analyze every source of the workspace and publish one complete snapshot.
//!
//! Analyzers report names. This module decides what they mean, in two steps: first all
//! definitions are collected, then references are resolved with the rules of
//! [`crate::resolve`]. A reference with no confirmed object becomes a gap.

use crate::analysis::{
    validate, Analysis, Definition, Fragment, Reference, Registry, Unit, MAX_DETAIL,
};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::resolve::{qualify, quote, resolve_with_rules, Candidate, Resolution};
use crate::workspace::Workspace;
use crate::{files, DatabaseRules, Edge, Gap, Graph, Object};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Text held in memory before it is handed to an analyzer.
const BATCH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct ScanReport {
    pub snapshot: i64,
    pub sources: Vec<ScannedSource>,
    pub analyzers: Vec<AnalyzerInfo>,
    pub objects: usize,
    pub edges: usize,
    pub gaps: Vec<GapInfo>,
    /// Files whose type no analyzer declares, counted by extension.
    pub skipped: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
pub struct ScannedSource {
    pub alias: String,
    pub files: usize,
}

#[derive(Debug, Serialize)]
pub struct AnalyzerInfo {
    pub language: String,
    pub database_kind: String,
    pub available: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct GapInfo {
    /// Alias of the source.
    pub source: String,
    pub file: String,
    pub line: u32,
    pub code: String,
    pub detail: String,
    /// Object ID.
    pub from: String,
}

/// The last snapshot stays the current one unless this returns a report.
pub fn scan(workspace: &Workspace, registry: &Registry) -> Result<ScanReport> {
    let config = workspace.config()?;
    // A graph without one of its sources would look complete, so do not publish it.
    if let Some(issue) = workspace.doctor()?.issues.into_iter().next() {
        return Err(Error::new(
            issue.code,
            format!(
                "{}: {}; nothing was scanned\n  fix: {}",
                issue.source, issue.message, issue.fix
            ),
        ));
    }
    let mut scan = Scan {
        config: &config,
        registry,
        pending: BTreeMap::new(),
        parsed: Vec::new(),
        graph: Collected::default(),
    };
    let roots = workspace.roots(&config)?;
    let paths: Vec<_> = roots.iter().map(|(_, path)| path.clone()).collect();
    let mut skipped = BTreeMap::new();
    let mut sources = Vec::new();
    for (id, root) in &roots {
        let alias = config.name(id).to_owned();
        let entries = files::walk(root, &paths).map_err(|error| {
            Error::new(
                "unreadable_source",
                format!("{alias} cannot be read: {error}; nothing was published"),
            )
        })?;
        let mut files = 0;
        for entry in entries {
            files += usize::from(scan.file(id, entry, &mut skipped)?);
        }
        sources.push(ScannedSource { alias, files });
    }
    scan.flush()?;
    let (graph, gaps) = scan.link()?;
    let snapshot = crate::publish(workspace.root(), &graph, || false)
        .map_err(|e| Error::new("publish_failed", format!("nothing was published: {e}")))?
        .ok_or_else(|| Error::new("cancelled", "nothing was published"))?;
    Ok(ScanReport {
        snapshot,
        sources,
        analyzers: registry
            .entries
            .iter()
            .map(|e| AnalyzerInfo {
                language: e.language.clone(),
                database_kind: e.database_kind.clone(),
                available: e.analyzer.is_ok(),
                reason: e.analyzer.as_ref().err().cloned(),
            })
            .collect(),
        objects: graph.objects.len(),
        edges: graph.edges.len(),
        gaps,
        skipped,
    })
}

/// Where a unit came from.
struct Origin {
    /// Source ID.
    source: String,
    file: String,
    /// For SQL inside a program: the object that contains it and its source lines.
    embedded: Option<(Object, Vec<u32>)>,
}

impl Origin {
    fn line(&self, line: u32) -> u32 {
        match &self.embedded {
            Some((_, lines)) => lines[line as usize - 1],
            None => line,
        }
    }
}

struct Parsed {
    origin: Origin,
    /// Index in the registry.
    analyzer: usize,
    analysis: Analysis,
}

#[derive(Default)]
struct Collected {
    objects: BTreeMap<String, Object>,
    edges: BTreeSet<Edge>,
    gaps: BTreeSet<GapInfo>,
}

impl Collected {
    fn add(&mut self, object: &Object) -> String {
        let id = object.id();
        if !self.objects.contains_key(&id) {
            self.objects.insert(id.clone(), object.clone());
        }
        id
    }
}

struct Scan<'a> {
    config: &'a Config,
    registry: &'a Registry,
    /// Units and their total size, by index in the registry.
    pending: BTreeMap<usize, (usize, Vec<(Origin, Unit)>)>,
    parsed: Vec<Parsed>,
    graph: Collected,
}

impl Scan<'_> {
    /// Return whether the content will be analyzed.
    fn file(
        &mut self,
        source: &str,
        entry: files::Entry,
        skipped: &mut BTreeMap<String, usize>,
    ) -> Result<bool> {
        let name = entry.file.rsplit('/').next().unwrap_or_default();
        let claims = self.registry.for_file(name);
        let language = match claims.as_slice() {
            [index] => self.registry.entries[*index].language.as_str(),
            _ => "",
        };
        let object = Object::code(source, language, "file", &entry.file);
        if let Some((code, detail)) = entry.problem {
            if !claims.is_empty() || entry.path.is_dir() {
                self.gap(&object, code, detail, &entry.file, 1);
                return Ok(false);
            }
        }
        let index = match claims.as_slice() {
            [] => {
                let extension = match name.rsplit_once('.') {
                    Some((_, extension)) => format!(".{}", extension.to_lowercase()),
                    None => "(none)".to_owned(),
                };
                *skipped.entry(extension).or_default() += 1;
                return Ok(false);
            }
            [index] => *index,
            several => {
                let kinds: Vec<_> = several
                    .iter()
                    .map(|&i| &self.registry.entries[i])
                    .map(|e| format!("{}/{}", e.language, e.database_kind))
                    .collect();
                let detail = format!("the file may be {}", kinds.join(" or "));
                self.gap(&object, "unknown_database_kind", detail, &entry.file, 1);
                return Ok(false);
            }
        };
        if let Err(reason) = &self.registry.entries[index].analyzer {
            self.gap(&object, "no_analyzer", reason.clone(), &entry.file, 1);
            return Ok(false);
        }
        let analyzer = self.registry.entries[index].analyzer.as_ref();
        let ends = |e: &&str| name.to_lowercase().ends_with(*e);
        let binary = analyzer.is_ok_and(|a| a.binaries().iter().any(ends));
        let shared = analyzer.is_ok_and(|a| a.needs_all_files());
        let text = match files::read(&entry.path) {
            _ if binary => String::new(),
            Ok(text) => text,
            Err((code, detail)) => {
                self.gap(&object, code, detail, &entry.file, 1);
                return Ok(false);
            }
        };
        let origin = Origin {
            source: source.to_owned(),
            file: entry.file.clone(),
            embedded: None,
        };
        let mut unit = Unit {
            file: entry.file,
            text,
            ..Unit::default()
        };
        if shared {
            unit.source = source.to_owned();
            unit.path = Some(entry.path);
        }
        self.queue(index, origin, unit)?;
        Ok(!binary)
    }

    fn queue(&mut self, index: usize, origin: Origin, unit: Unit) -> Result<()> {
        let batch = self.pending.entry(index).or_default();
        batch.0 += unit.text.len();
        batch.1.push((origin, unit));
        let analyzer = self.registry.entries[index].analyzer.as_ref();
        if batch.0 >= BATCH_BYTES && !analyzer.is_ok_and(|a| a.needs_all_files()) {
            self.analyze(index)?;
        }
        Ok(())
    }

    /// Analyzing a program can queue SQL, but SQL never queues anything.
    fn flush(&mut self) -> Result<()> {
        while let Some(&index) = self.pending.keys().next() {
            self.analyze(index)?;
        }
        Ok(())
    }

    fn analyze(&mut self, index: usize) -> Result<()> {
        let (origins, units): (Vec<_>, Vec<_>) = self
            .pending
            .remove(&index)
            .unwrap_or_default()
            .1
            .into_iter()
            .unzip();
        let registry = self.registry;
        let entry = &registry.entries[index];
        let Ok(analyzer) = &entry.analyzer else {
            return Ok(());
        };
        let results = analyzer.analyze(&units)?;
        validate(analyzer.as_ref(), &units, &results)?;
        for (origin, mut analysis) in origins.into_iter().zip(results) {
            for fragment in std::mem::take(&mut analysis.fragments) {
                let owner = match fragment.from {
                    Some(i) => code(&origin.source, &entry.language, &analysis.definitions[i]),
                    None => Object::code(&origin.source, &entry.language, "file", &origin.file),
                };
                self.fragment(&origin, owner, fragment)?;
            }
            self.parsed.push(Parsed {
                origin,
                analyzer: index,
                analysis,
            });
        }
        Ok(())
    }

    /// Send SQL inside a program to the analyzer of its database.
    fn fragment(&mut self, origin: &Origin, owner: Object, fragment: Fragment) -> Result<()> {
        let kind = fragment.database_kind.as_deref();
        let index = kind.and_then(|kind| self.registry.for_database(kind));
        let problem = match (kind, index.map(|i| &self.registry.entries[i].analyzer)) {
            (None | Some(""), _) => Some((
                "unknown_database_kind",
                "the program does not show which database runs this SQL".to_owned(),
            )),
            (Some(kind), None) => Some(("no_analyzer", format!("no analyzer for {kind}"))),
            (_, Some(Err(reason))) => Some(("no_analyzer", reason.clone())),
            (_, Some(Ok(_))) => None,
        };
        if let Some((code, detail)) = problem {
            self.gap(&owner, code, detail, &origin.file, fragment.lines[0]);
        }
        let Some(index) = index.filter(|&i| self.registry.entries[i].analyzer.is_ok()) else {
            return Ok(());
        };
        let origin = Origin {
            source: origin.source.clone(),
            file: origin.file.clone(),
            embedded: Some((owner, fragment.lines)),
        };
        let unit = Unit {
            file: origin.file.clone(),
            text: fragment.text,
            parameters: fragment.parameters,
            ..Unit::default()
        };
        self.queue(index, origin, unit)
    }

    fn gap(&mut self, from: &Object, code: &str, mut detail: String, file: &str, line: u32) {
        if detail.chars().count() > MAX_DETAIL {
            detail = detail.chars().take(MAX_DETAIL - 1).collect();
            detail.push('…');
        }
        let from_id = self.graph.add(from);
        self.graph.gaps.insert(GapInfo {
            source: self.config.name(&from.source).to_owned(),
            file: file.to_owned(),
            line,
            code: code.to_owned(),
            detail,
            from: from_id,
        });
    }

    fn edge(&mut self, from: &Object, to: &Object, kind: &str, file: &str, line: u32) {
        let edge = Edge {
            from: self.graph.add(from),
            to: self.graph.add(to),
            kind: kind.to_owned(),
            file: file.to_owned(),
            line,
        };
        self.graph.edges.insert(edge);
    }

    fn link(mut self) -> Result<(Graph, Vec<GapInfo>)> {
        let parsed = std::mem::take(&mut self.parsed);
        let index = Index::new(self.registry, &parsed);
        for item in &parsed {
            self.link_one(&index, item)?;
        }
        let gaps = self.graph.gaps.iter().map(|gap| Gap {
            from: gap.from.clone(),
            reference: format!("{}: {}", gap.code, gap.detail),
            file: gap.file.clone(),
            line: gap.line,
        });
        let graph = Graph {
            gaps: gaps.collect(),
            objects: self.graph.objects.into_values().collect(),
            edges: self.graph.edges.into_iter().collect(),
        };
        Ok((graph, self.graph.gaps.into_iter().collect()))
    }

    fn link_one(&mut self, index: &Index, item: &Parsed) -> Result<()> {
        let (origin, analysis) = (&item.origin, &item.analysis);
        let entry = &self.registry.entries[item.analyzer];
        let rules = entry.analyzer.as_ref().ok().and_then(|a| a.database());
        let file = &origin.file;
        // Statements outside any definition belong to the file or the calling code.
        let base = match &origin.embedded {
            Some((owner, _)) => owner.clone(),
            None => Object::code(&origin.source, &entry.language, "file", file),
        };
        let mut owners: Vec<Option<Object>> = Vec::new();
        for d in &analysis.definitions {
            let line = origin.line(d.line);
            let outer = d.from.and_then(|i| owners[i].clone());
            let owner = match rules {
                None => Some(code(&origin.source, &entry.language, d)),
                Some(rules) if d.partial => {
                    let name = Name {
                        database: d.database.as_deref(),
                        schemas: d.schema.as_slice(),
                        name: &d.name,
                        targets: std::slice::from_ref(&d.kind),
                    };
                    let from = outer.as_ref().unwrap_or(&base);
                    match self.locate(index, origin, rules, &name)? {
                        Found::One(object) => {
                            self.edge(from, &object, "ALTERS", file, line);
                            Some(object)
                        }
                        Found::Missing(code, detail) => {
                            self.gap(from, code, detail, file, line);
                            outer
                        }
                    }
                }
                Some(_) if origin.embedded.is_some() => {
                    // Nothing shows in which database, or whether, the program runs this.
                    let detail = format!("the program defines {}", d.name);
                    self.gap(&base, "embedded_definition", detail, file, line);
                    None
                }
                Some(rules) => Some(index.object(&origin.source, rules, d)),
            };
            if let Some(object) = &owner {
                self.graph.add(object);
            }
            owners.push(owner);
        }
        let owner = |from: Option<usize>| from.and_then(|i| owners[i].as_ref()).unwrap_or(&base);

        let mut unknown = BTreeSet::new();
        for r in &analysis.references {
            let file = r.file.as_ref().unwrap_or(file);
            let line = origin.line(r.line);
            let name = Name {
                database: r.database.as_deref(),
                schemas: &r.schemas,
                name: &r.name,
                targets: &r.targets,
            };
            let found = match rules {
                Some(rules) => self.locate(index, origin, rules, &name)?,
                None => index.code(self.config, &origin.source, &entry.language, r),
            };
            match found {
                Found::One(object) if r.uncertain => {
                    let it = describe(self.config, &object);
                    let detail = format!("{} may be {it} or no object", name.shown());
                    self.gap(owner(r.from), "ambiguous", detail, file, line);
                }
                Found::Missing(code, _) if r.uncertain && code != "ambiguous" => {}
                Found::One(object) if r.incoming => {
                    self.edge(&object, owner(r.from), &r.kind, file, line);
                }
                Found::One(object) => self.edge(owner(r.from), &object, &r.kind, file, line),
                // Once per caller, not for every use of a library that nobody scans.
                Found::Missing("unknown_package", _) if !unknown.insert((r.from, &r.package)) => {}
                Found::Missing(code, detail) => self.gap(owner(r.from), code, detail, file, line),
            }
        }
        for f in &analysis.findings {
            let line = origin.line(f.line);
            self.gap(owner(f.from), &f.code, f.detail.clone(), file, line);
        }
        Ok(())
    }

    /// Find the one object that a name in SQL can mean.
    ///
    /// Scripts of a source refer to that source and to the database bound to it. SQL in a
    /// program refers only to the bound database.
    fn locate(
        &self,
        index: &Index,
        origin: &Origin,
        rules: &dyn DatabaseRules,
        name: &Name,
    ) -> Result<Found> {
        let source = origin.source.as_str();
        let (entries, confirmed) = index.find(rules, name);
        let candidates: Vec<_> = entries
            .iter()
            .map(|object| Candidate {
                source: object.source.clone(),
                schema: object.schema.clone(),
                name: object.name.clone(),
            })
            .collect();
        let resolve =
            |text: &str| resolve_with_rules(self.config, source, text, &candidates, |_| rules);
        let schemas: Vec<_> = match name.schemas {
            [] => vec![quote(name.name)],
            all => all
                .iter()
                .map(|schema| format!("{}.{}", quote(schema), quote(name.name)))
                .collect(),
        };
        let shown = name.shown();
        let ambiguous = |mut all: Vec<String>| {
            all.sort();
            let detail = format!("{shown} may be {}", all.join(" or "));
            Ok(Found::Missing("ambiguous", detail))
        };
        let unconfirmed = || {
            let detail = format!("{shown}; no source confirms that it is this database");
            Found::Missing("cross_database", detail)
        };
        for text in &schemas {
            let mut searches = vec![text.clone()];
            if origin.embedded.is_none() {
                searches[0] = format!("{source}::{text}");
                let bound = self.config.database_of(source);
                searches.extend(bound.map(|database| format!("{database}::{text}")));
            }
            let mut hits: BTreeSet<&Object> = BTreeSet::new();
            for search in &searches {
                match resolve(search)? {
                    Resolution::Resolved(found) => {
                        hits.extend(entries.iter().copied().filter(|o| {
                            let name = qualify(self.config, &o.source, &o.schema, &o.name);
                            name == found.qualified
                        }));
                    }
                    Resolution::Ambiguous(all) => {
                        return ambiguous(all.into_iter().map(|m| m.qualified).collect());
                    }
                    Resolution::NotFound => {}
                }
            }
            if hits.is_empty() {
                continue;
            }
            let sure: Vec<_> = hits.iter().filter(|o| confirmed.contains(**o)).collect();
            return match (name.database, sure.as_slice()) {
                // Scripts that do not name their database all mean the same one, but
                // that can also be the database of another hit.
                (None, [one]) if hits.len() == 1 => Ok(Found::One((**one).clone())),
                (Some(_), [one]) => Ok(Found::One((**one).clone())),
                (Some(_), []) => Ok(unconfirmed()),
                _ => ambiguous(hits.iter().map(|o| describe(self.config, o)).collect()),
            };
        }
        // Tell apart "nowhere" and "in a source that is not bound".
        for text in &schemas {
            if let Resolution::Ambiguous(all) = resolve(text)? {
                return ambiguous(all.into_iter().map(|m| m.qualified).collect());
            }
        }
        let known = |database| index.knows(source, rules, database);
        Ok(match name.database {
            Some(database) if !known(database) => unconfirmed(),
            _ => Found::Missing("not_found", shown),
        })
    }
}

enum Found {
    One(Object),
    /// Finding code and detail.
    Missing(&'static str, String),
}

struct Name<'a> {
    database: Option<&'a str>,
    schemas: &'a [String],
    name: &'a str,
    targets: &'a [String],
}

impl Name<'_> {
    fn shown(&self) -> String {
        let mut parts: Vec<_> = self.database.iter().map(|d| quote(d)).collect();
        match self.schemas {
            [schema] => parts.push(quote(schema)),
            _ if self.database.is_some() => parts.push(String::new()),
            _ => {}
        }
        parts.push(quote(self.name));
        parts.join(".")
    }
}

/// All definitions of the scan.
///
/// A source holds one database when all its definitions name the same one, or none does.
/// Its objects then need no database name, and a name without a database means them.
///
/// Otherwise objects keep the database of their script, and those without one stay apart:
/// they are in the same unnamed database, which may or may not be one of the named ones.
#[derive(Default)]
struct Index {
    /// By source and database kind.
    databases: HashMap<(String, String), Databases>,
    /// By database kind and normalized name. Unique and sorted by ID.
    objects: HashMap<(String, String), BTreeMap<String, Object>>,
    /// By source, language, package and exact name.
    code: HashMap<[String; 4], BTreeMap<String, Object>>,
    /// Sources by language and package.
    packages: HashMap<(String, String), BTreeSet<String>>,
}

#[derive(Default)]
struct Databases {
    names: BTreeSet<String>,
    /// Some definitions do not tell their database.
    unnamed: bool,
}

impl Databases {
    fn single(&self) -> bool {
        self.names.len() + usize::from(self.unnamed) <= 1
    }
}

impl Index {
    fn new(registry: &Registry, parsed: &[Parsed]) -> Self {
        let mut index = Self::default();
        let mut database = Vec::new();
        for item in parsed {
            let entry = &registry.entries[item.analyzer];
            let rules = entry.analyzer.as_ref().ok().and_then(|a| a.database());
            let source = &item.origin.source;
            for d in item.analysis.definitions.iter().filter(|d| !d.partial) {
                match rules {
                    None => {
                        let object = code(source, &entry.language, d);
                        let language = entry.language.clone();
                        if let Some(package) = &d.package {
                            let key = (language.clone(), package.clone());
                            let sources = index.packages.entry(key).or_default();
                            sources.insert(source.clone());
                        }
                        let package = d.package.clone().unwrap_or_default();
                        let key = [source.clone(), language, package, d.name.clone()];
                        let same = index.code.entry(key).or_default();
                        same.insert(object.id(), object);
                    }
                    Some(_) if item.origin.embedded.is_some() => {}
                    Some(rules) => {
                        let key = (source.clone(), rules.kind().to_owned());
                        let databases = index.databases.entry(key).or_default();
                        match &d.database {
                            Some(name) => {
                                databases.names.insert(rules.normalize(name));
                            }
                            None => databases.unnamed = true,
                        }
                        database.push((source, rules, d));
                    }
                }
            }
        }
        for (source, rules, d) in database {
            let object = index.object(source, rules, d);
            let key = (rules.kind().to_owned(), object.name.clone());
            let same = index.objects.entry(key).or_default();
            same.insert(object.id(), object);
        }
        index
    }

    fn databases(&self, source: &str, kind: &str) -> Option<&Databases> {
        self.databases.get(&(source.to_owned(), kind.to_owned()))
    }

    fn object(&self, source: &str, rules: &dyn DatabaseRules, d: &Definition) -> Object {
        let several = self
            .databases(source, rules.kind())
            .is_some_and(|all| !all.single());
        let database = d.database.as_deref().filter(|_| several).unwrap_or("");
        Object::database(
            source,
            rules,
            database,
            d.schema.as_deref(),
            &d.kind,
            &d.name,
        )
    }

    fn knows(&self, source: &str, rules: &dyn DatabaseRules, database: &str) -> bool {
        self.databases(source, rules.kind())
            .is_some_and(|all| all.names.contains(&rules.normalize(database)))
    }

    /// Objects that the name can mean, and those of them whose database is confirmed.
    fn find(&self, rules: &dyn DatabaseRules, name: &Name) -> (Vec<&Object>, BTreeSet<&Object>) {
        let key = (rules.kind().to_owned(), rules.normalize(name.name));
        // `None` when the scripts do not tell.
        let same_database = |object: &Object| match name.database {
            None => object.database.is_empty().then_some(true),
            Some(database) if object.database.is_empty() => {
                let all = self.databases(&object.source, rules.kind())?;
                let named = !all.unnamed;
                named.then(|| all.names.contains(&rules.normalize(database)))
            }
            Some(database) => Some(object.database == rules.normalize(database)),
        };
        let all = self.objects.get(&key).into_iter();
        let all = all.flat_map(BTreeMap::values);
        let found: Vec<_> = all
            .filter(|o| name.targets.contains(&o.kind) && same_database(o) != Some(false))
            .collect();
        let confirmed = found.iter().copied();
        let confirmed = confirmed.filter(|o| same_database(o) == Some(true));
        (found.clone(), confirmed.collect())
    }

    /// Names in code have no database rules. Another source is only used when the analyzer
    /// confirmed it, or when no other source has the package.
    fn code(&self, config: &Config, source: &str, language: &str, r: &Reference) -> Found {
        let shown = match &r.package {
            Some(package) => format!("{} in {package}", r.name),
            None => r.name.clone(),
        };
        let source = match (&r.source, &r.package) {
            (Some(confirmed), _) => confirmed,
            (None, None) => source,
            (None, Some(package)) => {
                let key = (language.to_owned(), package.clone());
                let sources: Vec<_> = self.packages.get(&key).into_iter().flatten().collect();
                match sources.as_slice() {
                    [one] => *one,
                    [] => {
                        let detail = format!("{package}; no source defines it");
                        return Found::Missing("unknown_package", detail);
                    }
                    several => {
                        let mut names: Vec<_> = several.iter().map(|s| config.name(s)).collect();
                        names.sort_unstable();
                        let detail = format!("{shown} may be from {}", names.join(" or "));
                        return Found::Missing("ambiguous", detail);
                    }
                }
            }
        };
        let package = r.package.as_deref().unwrap_or_default();
        let key = [source, language, package, &r.name].map(str::to_owned);
        let all = self.code.get(&key).into_iter().flat_map(BTreeMap::values);
        let mut matches = all.filter(|o| r.targets.contains(&o.kind));
        match (matches.next(), matches.next()) {
            (Some(object), None) => Found::One(object.clone()),
            (None, _) => Found::Missing("not_found", shown),
            _ => Found::Missing("ambiguous", shown),
        }
    }
}

fn describe(config: &Config, object: &Object) -> String {
    let name = qualify(config, &object.source, &object.schema, &object.name);
    match object.database.as_str() {
        "" => name,
        database => format!("{name} in {database}"),
    }
}

fn code(source: &str, language: &str, d: &Definition) -> Object {
    let package = d.package.as_deref().unwrap_or_default();
    Object::packaged(source, language, &d.kind, package, &d.name)
}
