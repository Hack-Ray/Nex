//! Analyze every source of the workspace and publish one complete snapshot.
//!
//! Analyzers report names. This module decides what they mean, in two steps: first all
//! definitions are collected, then references are resolved with the rules of
//! [`crate::resolve`]. A reference with no confirmed object becomes a gap.
//!
//! Only analyses are used again, and only for exactly the same input. The second step always
//! runs on all of them, so the result is the same as that of a complete scan.

use crate::analysis::{
    validate, Analysis, Arguments, Definition, Fragment, Overload, Reference, Registry, Unit,
    INCOMPLETE, MAX_DETAIL,
};
use crate::compare;
use crate::config::{Config, DEFAULT_KIND};
use crate::error::{Error, Result};
use crate::fingerprint::{self, Fingerprint};
use crate::repository::Revision;
use crate::resolve::{
    qualify, qualify_object, quote, resolve_with_rules, Candidate, Match, Resolution,
};
use crate::workspace::Workspace;
use crate::{files, DatabaseRules, Edge, Gap, Graph, Object};
use nex_store::{Analyses, DefinedAt, FileVersion, Publication, Saved, SourceVersion, Version};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// Text held in memory before it is handed to an analyzer.
const BATCH_BYTES: usize = 16 * 1024 * 1024;

/// Change it when saved analyses of this nex must not be used by the next one.
const SAVED_FORMAT: &str = "nex analysis 2";

/// What the user can do when nex cannot tell whether the index is broken.
pub(crate) const REPAIR: &str =
    "\n  fix: if this stays, delete .nex/index.db and run `nex scan`; its snapshots are lost then";

/// Stands for the identity of an analyzer that cannot run.
pub(crate) const UNAVAILABLE: &str = "unavailable";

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
    /// The index was damaged. This snapshot is the first one of a new index.
    pub rebuilt: bool,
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
    /// Files and SQL texts in programs that the analyzer processed in this scan.
    pub analyzed: usize,
    /// Those whose last result was used again.
    pub reused: usize,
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

/// The last snapshot stays the current one unless this returns a report. Analyses of
/// unchanged input are used again.
pub fn scan(workspace: &Workspace, registry: &Registry) -> Result<ScanReport> {
    run(workspace, registry, false)
}

/// Like [`scan`], but analyze everything again.
pub fn scan_full(workspace: &Workspace, registry: &Registry) -> Result<ScanReport> {
    run(workspace, registry, true)
}

fn run(workspace: &Workspace, registry: &Registry, full: bool) -> Result<ScanReport> {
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
    let roots = workspace.roots(&config)?;
    let paths: Vec<_> = roots.iter().map(|(_, path)| path.clone()).collect();
    let mut listed = Vec::new();
    for (id, root) in roots {
        let source = Listed::new(id, root, &paths).map_err(|(id, error)| {
            let alias = config.name(&id);
            Error::new(
                "unreadable_source",
                format!("{alias} cannot be read: {error}; nothing was published"),
            )
        })?;
        listed.push(source);
    }
    // A folder where nothing is mounted looks like one whose files were all deleted.
    let last = nex_store::latest_version(workspace.root()).ok().flatten();
    let last = last.and_then(|(_, version)| version).filter(|_| !full);
    if let Some(empty) = last.and_then(|last| listed.iter().find(|l| compare::emptied(&last, l))) {
        let alias = config.name(&empty.id);
        return Err(Error::new(
            "empty_source",
            format!(
                "{alias} had files in the last snapshot and is an empty folder now; nothing was scanned\n  fix: make its files available, or run `nex scan --full` if it is empty on purpose"
            ),
        ));
    }
    let saved = match full {
        true => Analyses::none(),
        false => Analyses::open(workspace.root()),
    };
    let found = collect(&config, registry, listed, &saved)?;
    drop(saved);
    let publication = Publication {
        graph: &found.graph,
        version: Some(&found.version),
        reused: &found.reused,
        analyses: &found.analyses,
    };
    let publish = || nex_store::publish_version(workspace.root(), &publication, || false);
    let failed = |e: &nex_store::StoreError| {
        let hint = if nex_store::is_temporary(e) {
            ""
        } else {
            REPAIR
        };
        Error::new(
            "publish_failed",
            format!("nothing was published: {e}{hint}"),
        )
    };
    let mut rebuilt = false;
    let snapshot = match publish() {
        Err(error) if nex_store::is_damaged(&error) => {
            rebuilt = nex_store::set_aside(workspace.root())
                .map_err(|e| Error::new("publish_failed", format!("nothing was published: {e}")))?;
            publish()
        }
        result => result,
    }
    .map_err(|e| failed(&e))?
    .ok_or_else(|| Error::new("cancelled", "nothing was published"))?;
    let usage = |i: usize| found.usage.get(&i).copied().unwrap_or_default();
    // Of analyzers for the same files, the report has the first one and those that are used. Of
    // those that are always there it only has the used ones.
    let is_used = |(i, e): &(usize, &crate::analysis::Entry)| {
        let mut first = registry.entries[..*i].iter();
        let is_first = !first.any(|f| f.extensions.iter().any(|x| e.extensions.contains(x)));
        let is_built_in = e.analyzer.as_ref().is_ok_and(|a| a.is_built_in());
        usage(*i) != (0, 0) || (is_first && !is_built_in)
    };
    let analyzers = registry.entries.iter().enumerate().filter(is_used);
    Ok(ScanReport {
        snapshot,
        sources: found.sources,
        analyzers: analyzers
            .map(|(i, e)| AnalyzerInfo {
                language: e.language.clone(),
                database_kind: e.database_kind.clone(),
                available: e.analyzer.is_ok(),
                reason: e.analyzer.as_ref().err().cloned(),
                analyzed: usage(i).0,
                reused: usage(i).1,
            })
            .collect(),
        objects: found.graph.objects.len(),
        edges: found.graph.edges.len(),
        gaps: found.gaps,
        skipped: found.skipped,
        rebuilt,
    })
}

/// The files of a source that can be read.
pub(crate) struct Listed {
    pub id: String,
    pub root: PathBuf,
    pub entries: Vec<files::Entry>,
}

impl Listed {
    /// `roots` holds the paths of all sources. An error comes with the ID.
    pub fn new(
        id: String,
        root: PathBuf,
        roots: &[PathBuf],
    ) -> std::result::Result<Self, (String, std::io::Error)> {
        match files::walk(&root, roots) {
            Ok(entries) => Ok(Self { id, root, entries }),
            Err(error) => Err((id, error)),
        }
    }
}

/// Everything that a scan finds, before it is published.
pub(crate) struct Collection {
    pub graph: Graph,
    pub version: Version,
    sources: Vec<ScannedSource>,
    gaps: Vec<GapInfo>,
    skipped: BTreeMap<String, usize>,
    /// Analyzed and reused units, by index in the registry.
    usage: BTreeMap<usize, (usize, usize)>,
    reused: Vec<String>,
    analyses: Vec<Saved>,
}

/// Read and analyze the listed sources, without storing anything.
pub(crate) fn collect(
    config: &Config,
    registry: &Registry,
    listed: Vec<Listed>,
    saved: &Analyses,
) -> Result<Collection> {
    let mut scan = Scan {
        config,
        registry,
        saved,
        identities: identities(registry),
        calls: registry
            .entries
            .iter()
            .map(|entry| calls(config, entry))
            .collect(),
        pending: BTreeMap::new(),
        parsed: Vec::new(),
        graph: Collected::default(),
        files: Vec::new(),
        definitions: Vec::new(),
        usage: BTreeMap::new(),
        reused: Vec::new(),
        analyses: Vec::new(),
    };
    let mut skipped = BTreeMap::new();
    let mut sources = Vec::new();
    let mut versions = Vec::new();
    for Listed { id, root, entries } in listed {
        versions.push(source_version(config, &id, &root, Revision::of(&root)));
        let mut files = 0;
        for entry in entries {
            files += usize::from(scan.file(&id, entry, &mut skipped)?);
        }
        let alias = config.name(&id).to_owned();
        sources.push(ScannedSource { alias, files });
    }
    scan.flush()?;
    scan.link()?;
    // Results that were used again came first.
    scan.definitions.sort();
    let objects = &scan.graph.objects;
    let known = |id: &&String| objects.contains_key(*id);
    let gaps = scan.graph.gaps.iter().map(|(gap, candidates)| Gap {
        from: gap.from.clone(),
        reference: format!("{}: {}", gap.code, gap.detail),
        file: gap.file.clone(),
        line: gap.line,
        candidates: candidates.iter().filter(known).cloned().collect(),
    });
    let graph = Graph {
        gaps: gaps.collect(),
        objects: scan.graph.objects.into_values().collect(),
        edges: scan.graph.edges.into_iter().collect(),
    };
    let mut version = Version {
        fingerprint: String::new(),
        analyzers: analyzers(config, registry, &scan.identities),
        sources: versions,
        files: scan.files,
        definitions: scan.definitions,
    };
    version.fingerprint = summarize(&graph, &version);
    Ok(Collection {
        graph,
        version,
        sources,
        gaps: scan.graph.gaps.into_keys().collect(),
        skipped,
        usage: scan.usage,
        reused: scan.reused,
        analyses: scan.analyses,
    })
}

/// The outer `None` stands for an analyzer that cannot run, the inner one for an unknown
/// identity.
type Identity = Option<Option<String>>;

fn identities(registry: &Registry) -> Vec<Identity> {
    let entries = registry.entries.iter();
    entries
        .map(|e| e.analyzer.as_ref().ok().map(|a| a.identity()))
        .collect()
}

fn shown(identity: &Identity) -> String {
    match identity {
        None => UNAVAILABLE.to_owned(),
        Some(known) => known.clone().unwrap_or_else(|| "unknown".into()),
    }
}

/// Between the identity of an analyzer and the hash of the declared calls that it used.
const CALLS: &str = "+sql_calls:";

/// The identity in a snapshot without the declared calls, and these.
pub(crate) fn split_calls(shown: &str) -> (&str, Option<&str>) {
    match shown.split_once(CALLS) {
        Some((identity, calls)) => (identity, Some(calls)),
        None => (shown, None),
    }
}

/// `None` when nothing is declared, or when the analyzer does not read it.
fn calls(config: &Config, entry: &crate::analysis::Entry) -> Option<String> {
    let reads = entry.analyzer.as_ref().is_ok_and(|a| a.reads_sql_calls());
    (reads && !config.sql_calls.is_empty()).then(|| {
        let mut all = Fingerprint::new("sql_calls");
        for call in &config.sql_calls {
            all.add(&call.r#type);
            all.add([call.sql_argument]);
            all.add(call.methods.join(" "));
        }
        all.finish()
    })
}

/// The identity of every analyzer by its language, as a snapshot stores it. The declared calls
/// change its results like another analyzer would.
fn analyzers(
    config: &Config,
    registry: &Registry,
    identities: &[Identity],
) -> BTreeMap<String, String> {
    let entries = registry.entries.iter().zip(identities);
    entries
        .map(|(entry, identity)| {
            let calls = calls(config, entry).map(|calls| format!("{CALLS}{calls}"));
            let shown = shown(identity) + &calls.unwrap_or_default();
            (entry.language.clone(), shown)
        })
        .collect()
}

/// What a scan would store now.
pub(crate) fn current_analyzers(config: &Config, registry: &Registry) -> BTreeMap<String, String> {
    analyzers(config, registry, &identities(registry))
}

pub(crate) fn source_version(
    config: &Config,
    id: &str,
    root: &Path,
    revision: Revision,
) -> SourceVersion {
    SourceVersion {
        id: id.to_owned(),
        alias: config.name(id).to_owned(),
        location: location(
            root,
            config.database_kind(id),
            config.database_from_folder(id),
        ),
        database: config.database_of(id).map(str::to_owned),
        repository: revision.repository.to_owned(),
        commit: revision.commit,
        uncommitted: revision.uncommitted.map(|files| files.len()),
    }
}

/// Where the files are and, unless they are the usual ones, their database settings.
fn location(root: &Path, kind: &str, from_folder: bool) -> String {
    let path = root.as_os_str().as_encoded_bytes();
    let mut location = Fingerprint::new("location").with(path);
    if kind != DEFAULT_KIND {
        location.add(kind);
    }
    if from_folder {
        location.add("database_from_folder");
    }
    location.finish()
}

fn summarize(graph: &Graph, version: &Version) -> String {
    let mut sum = Fingerprint::new("snapshot");
    for (language, identity) in &version.analyzers {
        sum.add(language);
        sum.add(identity);
    }
    for s in &version.sources {
        sum.add_all([&s.id, &s.alias, &s.location]);
        sum.add_option(s.database.as_deref());
    }
    for f in &version.files {
        sum.add_all([&f.source, &f.file, &f.language]);
        for part in [&f.hash, &f.surroundings, &f.problem] {
            sum.add_option(part.as_deref());
        }
    }
    for d in &version.definitions {
        sum.add_all([&d.object, &d.source, &d.file]);
        sum.add(d.line.to_le_bytes());
        sum.add([u8::from(d.partial)]);
        sum.add_option(d.content.as_deref());
    }
    for object in &graph.objects {
        sum.add(object.id());
    }
    for e in &graph.edges {
        sum.add_all([&e.from, &e.to, &e.kind, &e.file]);
        sum.add(e.line.to_le_bytes());
    }
    for g in &graph.gaps {
        sum.add_all([&g.from, &g.reference, &g.file]);
        sum.add(g.line.to_le_bytes());
        g.candidates.iter().for_each(|id| sum.add(id));
    }
    sum.finish()
}

/// What a file is to nex.
pub(crate) enum Claim<'a> {
    /// No analyzer declares its type. The value is that type.
    Skipped(String),
    /// A folder or link that cannot be entered, or a file whose name cannot be used.
    Problem(&'static str, String),
    /// More than one analyzer declares it.
    Unclear(String),
    One(usize, &'a crate::analysis::Entry),
}

/// `kind` is the database kind of the source.
pub(crate) fn claim<'a>(
    registry: &'a Registry,
    entry: &files::Entry,
    kind: &str,
) -> (String, Claim<'a>) {
    let name = entry.file.rsplit('/').next().unwrap_or_default();
    let mut claims = registry.for_file(name, kind);
    if entry.is_installed {
        claims.retain(|&index| {
            let analyzer = registry.entries[index].analyzer.as_ref();
            !analyzer.is_ok_and(|a| a.skips_packages())
        });
    }
    let language = match claims.as_slice() {
        [index] => registry.entries[*index].language.clone(),
        _ => String::new(),
    };
    if let Some((code, detail)) = &entry.problem {
        if !claims.is_empty() || entry.path.is_dir() {
            return (language, Claim::Problem(code, detail.clone()));
        }
    }
    let claim = match claims.as_slice() {
        [] => Claim::Skipped(match name.rsplit_once('.') {
            Some((_, extension)) => format!(".{}", extension.to_lowercase()),
            None => "(none)".to_owned(),
        }),
        [index] => Claim::One(*index, &registry.entries[*index]),
        several => {
            let entries = several.iter().map(|&i| &registry.entries[i]);
            let kinds: Vec<_> = entries
                .map(|e| format!("{}/{}", e.language, e.database_kind))
                .collect();
            Claim::Unclear(format!("the file may be {}", kinds.join(" or ")))
        }
    };
    (language, claim)
}

/// Where a unit came from.
struct Origin {
    /// Source ID.
    source: String,
    file: String,
    /// Position in [`Scan::files`].
    index: usize,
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
    /// With the IDs of the objects that the reference can mean. Gaps that read the same, also
    /// after their details were cut, are one.
    gaps: BTreeMap<GapInfo, BTreeSet<String>>,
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

/// An analysis as it is saved. SQL in a program can contain passwords, so its text is left
/// out: only as many empty lines remain. The result for it is saved on its own.
#[derive(Serialize, Deserialize)]
struct Stored {
    analysis: Analysis,
    /// Hash of the text of every fragment, to find that result again.
    texts: Vec<String>,
}

impl Stored {
    fn new(analysis: &Analysis) -> Self {
        let mut analysis = analysis.clone();
        let hide = |fragment: &mut Fragment| {
            let empty = "\n".repeat(fragment.lines.len().saturating_sub(1));
            fingerprint::of_bytes(std::mem::replace(&mut fragment.text, empty).as_bytes())
        };
        let texts = analysis.fragments.iter_mut().map(hide).collect();
        Self { analysis, texts }
    }
}

/// A saved result, with those for its fragments. `None` stands for a fragment that no
/// analyzer can process now.
struct Recalled {
    key: String,
    analysis: Analysis,
    fragments: Vec<Option<Recalled>>,
}

/// Units and their total size. With each comes the key of its result, if it can be saved.
type Batch = (usize, Vec<(Origin, Unit, Option<String>)>);

struct Scan<'a> {
    config: &'a Config,
    registry: &'a Registry,
    saved: &'a Analyses,
    /// By index in the registry.
    identities: Vec<Identity>,
    /// Hash of the declared calls for those that read them, by index in the registry.
    calls: Vec<Option<String>>,
    pending: BTreeMap<usize, Batch>,
    parsed: Vec<Parsed>,
    graph: Collected,
    files: Vec<FileVersion>,
    definitions: Vec<DefinedAt>,
    usage: BTreeMap<usize, (usize, usize)>,
    /// Keys of the results that were used again.
    reused: Vec<String>,
    analyses: Vec<Saved>,
}

impl Scan<'_> {
    /// Return whether the content will be analyzed.
    fn file(
        &mut self,
        source: &str,
        entry: files::Entry,
        skipped: &mut BTreeMap<String, usize>,
    ) -> Result<bool> {
        let (language, claim) = claim(self.registry, &entry, self.config.database_kind(source));
        let object = Object::code(source, &language, "file", &entry.file);
        if let Claim::Skipped(extension) = claim {
            *skipped.entry(extension).or_default() += 1;
            return Ok(false);
        }
        self.files.push(FileVersion {
            source: source.to_owned(),
            file: entry.file.clone(),
            language,
            ..FileVersion::default()
        });
        let position = self.files.len() - 1;
        let version = &mut self.files[position];
        let mut problem = |code: &str, hash| {
            version.hash = hash;
            version.problem = Some(code.to_owned());
        };
        let hash = |path: &Path| fingerprint::of_file(path).ok();
        let (index, analyzer) = match claim {
            Claim::Problem(code, detail) => {
                problem(code, None);
                self.gap(&object, code, detail, &entry.file, 1);
                return Ok(false);
            }
            Claim::Unclear(detail) => {
                let code = "unknown_database_kind";
                problem(code, hash(&entry.path));
                self.gap(&object, code, detail, &entry.file, 1);
                return Ok(false);
            }
            Claim::One(index, claimed) => match &claimed.analyzer {
                Ok(analyzer) => (index, analyzer),
                Err(reason) => {
                    problem("no_analyzer", hash(&entry.path));
                    self.gap(&object, "no_analyzer", reason.clone(), &entry.file, 1);
                    return Ok(false);
                }
            },
            Claim::Skipped(_) => unreachable!("handled above"),
        };
        let name = entry.file.to_lowercase();
        let binary = analyzer.binaries().iter().any(|e| name.ends_with(e));
        let (hash, text) = match binary {
            true => (hash(&entry.path), Ok(String::new())),
            false => files::read(&entry.path),
        };
        let text = match text {
            Ok(text) => text,
            Err((code, detail)) => {
                problem(code, hash);
                self.gap(&object, code, detail, &entry.file, 1);
                return Ok(false);
            }
        };
        version.hash = hash;
        let origin = Origin {
            source: source.to_owned(),
            file: entry.file.clone(),
            index: position,
            embedded: None,
        };
        let names_database =
            analyzer.database().is_some() && self.config.database_from_folder(source);
        let folder = entry.file.split_once('/').filter(|_| names_database);
        let mut unit = Unit {
            database: folder.map(|(folder, _)| folder.to_owned()),
            file: entry.file,
            text,
            ..Unit::default()
        };
        if analyzer.needs_all_files() {
            unit.source = source.to_owned();
            unit.path = Some(entry.path);
        }
        self.queue(index, origin, unit)?;
        Ok(!binary)
    }

    fn queue(&mut self, index: usize, origin: Origin, unit: Unit) -> Result<()> {
        let registry = self.registry;
        let Ok(analyzer) = &registry.entries[index].analyzer else {
            return Ok(());
        };
        // Files that explain each other only have a common key, once all of them are known.
        let shared = analyzer.needs_all_files();
        let mut key = None;
        if !shared {
            key = self.unit_key(index, &unit, &fingerprint::of_bytes(unit.text.as_bytes()));
            if let Some(one) = key
                .as_ref()
                .and_then(|key| self.recall_one(index, &unit, key))
            {
                return self.reuse(index, origin, one);
            }
        }
        let batch = self.pending.entry(index).or_default();
        batch.0 += unit.text.len();
        batch.1.push((origin, unit, key));
        if batch.0 >= BATCH_BYTES && !shared {
            self.analyze(index)?;
        }
        Ok(())
    }

    /// The start of every key of an analyzer, or `None` when nothing can be saved for it.
    fn key(&self, index: usize) -> Option<Fingerprint> {
        let entry = &self.registry.entries[index];
        let identity = self.identities[index].as_ref()?.as_ref()?;
        let key = Fingerprint::new(SAVED_FORMAT).with(identity);
        let mut key = key.with(&entry.language).with(&entry.database_kind);
        if let Some(calls) = &self.calls[index] {
            key.add(calls);
        }
        Some(key)
    }

    /// The key of a unit whose result depends on nothing else. `text` is the hash of its text.
    fn unit_key(&self, index: usize, unit: &Unit, text: &String) -> Option<String> {
        let mut key = self.key(index)?;
        key.add_all([&unit.file, &unit.parameters, text]);
        if let Some(database) = &unit.database {
            key.add(database);
        }
        Some(key.finish())
    }

    /// One key for each unit. It depends on all of them.
    fn shared_keys(&self, index: usize, batch: &[(Origin, Unit, Option<String>)]) -> Vec<String> {
        let Some(mut all) = self.key(index) else {
            return Vec::new();
        };
        for (origin, unit, _) in batch {
            // What cannot be read now can be readable for the analyzer, a moment later.
            let Some(hash) = &self.files[origin.index].hash else {
                return Vec::new();
            };
            all.add_all([&unit.source, &unit.file, &unit.parameters, hash]);
            let path = unit.path.as_ref().map(|p| p.as_os_str().as_encoded_bytes());
            all.add(path.unwrap_or_default());
        }
        let all = all.finish();
        let keys = (0..batch.len()).map(|i| Fingerprint::new(&all).with(i.to_string()).finish());
        keys.collect()
    }

    /// A damaged result is like none. So is one with a fragment whose own result is missing,
    /// for example after an update of its analyzer: only the program has the text.
    fn recall(&self, source: &str, file: &str, key: &str) -> Option<Recalled> {
        let saved = self.saved.get(key)?;
        if saved.digest != digest(key, &saved.value) {
            return None;
        }
        let Stored { analysis, texts } = serde_json::from_str(&saved.value).ok()?;
        if texts.len() != analysis.fragments.len() {
            return None;
        }
        let one = |(fragment, text): (&Fragment, &String)| {
            let Some(index) = self.for_fragment(source, fragment) else {
                return Some(None);
            };
            let unit = Unit {
                file: file.to_owned(),
                text: fragment.text.clone(),
                parameters: fragment.parameters.clone(),
                ..Unit::default()
            };
            let key = self.unit_key(index, &unit, text)?;
            self.recall_one(index, &unit, &key).map(Some)
        };
        let fragments = analysis.fragments.iter().zip(&texts).map(one);
        Some(Recalled {
            fragments: fragments.collect::<Option<_>>()?,
            key: key.to_owned(),
            analysis,
        })
    }

    /// For a unit that does not depend on others. Of its text only the lines count.
    fn recall_one(&self, index: usize, unit: &Unit, key: &str) -> Option<Recalled> {
        let analyzer = self.registry.entries[index].analyzer.as_ref().ok()?;
        let one = self.recall(&unit.source, &unit.file, key)?;
        let units = std::slice::from_ref(unit);
        let valid = validate(
            analyzer.as_ref(),
            units,
            std::slice::from_ref(&one.analysis),
        );
        valid.ok().map(|()| one)
    }

    fn reuse(&mut self, index: usize, origin: Origin, one: Recalled) -> Result<()> {
        self.reused.push(one.key);
        self.usage.entry(index).or_default().1 += 1;
        self.accept(index, origin, one.analysis, Some(one.fragments))
    }

    /// The kind of the database, unless only a binding could tell it and there is none.
    fn kind_of<'f>(&self, source: &str, fragment: &'f Fragment) -> Option<&'f str> {
        let bound = self.config.database_of(source);
        let kind = fragment.database_kind.as_deref()?;
        let is_bound = || bound.is_some_and(|id| self.config.database_kind(id) == kind);
        (!fragment.if_bound || is_bound()).then_some(kind)
    }

    /// The analyzer that can process the SQL now.
    fn for_fragment(&self, source: &str, fragment: &Fragment) -> Option<usize> {
        let kind = self.kind_of(source, fragment)?;
        let index = self.registry.for_database(kind)?;
        let entry = &self.registry.entries[index];
        entry.analyzer.is_ok().then_some(index)
    }

    /// Analyzing a program can queue SQL, but SQL never queues anything.
    fn flush(&mut self) -> Result<()> {
        while let Some(&index) = self.pending.keys().next() {
            self.analyze(index)?;
        }
        Ok(())
    }

    fn analyze(&mut self, index: usize) -> Result<()> {
        let mut batch = self.pending.remove(&index).unwrap_or_default().1;
        let registry = self.registry;
        let Ok(analyzer) = &registry.entries[index].analyzer else {
            return Ok(());
        };
        if analyzer.needs_all_files() {
            let keys = self.shared_keys(index, &batch);
            for ((_, _, slot), key) in batch.iter_mut().zip(keys) {
                *slot = Some(key);
            }
        }
        let mut origins = Vec::new();
        let mut units = Vec::new();
        let mut keys = Vec::new();
        for (origin, unit, key) in batch {
            origins.push(origin);
            units.push(unit);
            keys.push(key);
        }
        if analyzer.needs_all_files() {
            // The files explain each other: use the results for all of them or for none.
            let all = units.iter().zip(&keys);
            let all = all.map(|(unit, key)| self.recall(&unit.source, &unit.file, key.as_ref()?));
            if let Some(all) = all.collect::<Option<Vec<_>>>() {
                let (kept, results): (Vec<_>, Vec<_>) = all
                    .into_iter()
                    .map(|one| ((one.key, one.fragments), one.analysis))
                    .unzip();
                if validate(analyzer.as_ref(), &units, &results).is_ok() {
                    let all = kept.into_iter().zip(results).zip(origins);
                    for (((key, fragments), analysis), origin) in all {
                        let one = Recalled {
                            key,
                            analysis,
                            fragments,
                        };
                        self.reuse(index, origin, one)?;
                    }
                    return Ok(());
                }
            }
        }
        let results = analyzer.analyze_with(&units, &self.config.sql_calls)?;
        validate(analyzer.as_ref(), &units, &results)?;
        // An update or removal of nex can take parts away from an analyzer that runs. What it
        // found is then not certain, even when it did not notice.
        if self.identities[index] != Some(analyzer.identity()) {
            let language = analyzer.language();
            return Err(Error::new(
                "analyzer_changed",
                format!("the {language} analyzer was replaced or removed while it ran; nothing was published\n  fix: run `nex scan` again"),
            ));
        }
        self.usage.entry(index).or_default().0 += units.len();
        self.save(index, &origins, &units, keys, &results)?;
        for (origin, analysis) in origins.into_iter().zip(results) {
            self.accept(index, origin, analysis, None)?;
        }
        Ok(())
    }

    fn save(
        &mut self,
        index: usize,
        origins: &[Origin],
        units: &[Unit],
        keys: Vec<Option<String>>,
        results: &[Analysis],
    ) -> Result<()> {
        let Ok(analyzer) = &self.registry.entries[index].analyzer else {
            return Ok(());
        };
        // The analyzer reads binary files on its own. Save nothing if one of them may have been
        // another one by then.
        let is_binary = |unit: &Unit| {
            let name = unit.file.to_lowercase();
            analyzer.binaries().iter().any(|e| name.ends_with(e))
        };
        let same = |((origin, unit), result): ((&Origin, &Unit), &Analysis)| {
            let hash = unit.path.as_ref().map(|p| fingerprint::of_file(p).ok());
            hash == Some(self.files[origin.index].hash.clone())
                && result.findings.iter().all(|f| f.code != "analysis_failed")
        };
        let mut binaries = origins.iter().zip(units).zip(results);
        if !binaries.all(|one| !is_binary(one.0 .1) || same(one)) {
            return Ok(());
        }
        for (key, result) in keys.into_iter().zip(results) {
            let Some(key) = key else { continue };
            let value =
                serde_json::to_string(&Stored::new(result)).map_err(std::io::Error::from)?;
            let digest = digest(&key, &value);
            self.analyses.push(Saved { key, digest, value });
        }
        Ok(())
    }

    /// `known` has the results for the fragments when these no longer have their text.
    fn accept(
        &mut self,
        index: usize,
        origin: Origin,
        mut analysis: Analysis,
        known: Option<Vec<Option<Recalled>>>,
    ) -> Result<()> {
        let language = &self.registry.entries[index].language;
        let is_known = known.is_some();
        let mut known = known.into_iter().flatten();
        for fragment in std::mem::take(&mut analysis.fragments) {
            let owner = match fragment.from {
                Some(i) => code(&origin.source, language, &analysis.definitions[i]),
                None => Object::code(&origin.source, language, "file", &origin.file),
            };
            let found = self.fragment(&origin, owner, &fragment);
            match (found, known.next().flatten()) {
                (Some((index, origin)), Some(one)) => self.reuse(index, origin, one)?,
                (Some((index, origin)), None) if !is_known => {
                    let unit = Unit {
                        file: origin.file.clone(),
                        text: fragment.text,
                        parameters: fragment.parameters,
                        ..Unit::default()
                    };
                    self.queue(index, origin, unit)?;
                }
                _ => {}
            }
        }
        if origin.embedded.is_none() {
            let version = &mut self.files[origin.index];
            version.surroundings = analysis.surroundings.take();
            let codes = analysis.findings.iter().map(|f| &f.code);
            let mut codes = codes.filter(|code| INCOMPLETE.contains(&code.as_str()));
            version.problem = codes.next().cloned();
        }
        self.parsed.push(Parsed {
            origin,
            analyzer: index,
            analysis,
        });
        Ok(())
    }

    /// The analyzer for SQL inside a program and its place, or a gap when there is none.
    fn fragment(
        &mut self,
        origin: &Origin,
        owner: Object,
        fragment: &Fragment,
    ) -> Option<(usize, Origin)> {
        let kind = self.kind_of(&origin.source, fragment);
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
        let origin = Origin {
            source: origin.source.clone(),
            file: origin.file.clone(),
            index: origin.index,
            embedded: Some((owner, fragment.lines.clone())),
        };
        self.for_fragment(&origin.source, fragment)
            .map(|index| (index, origin))
    }

    fn gap(&mut self, from: &Object, code: &str, detail: String, file: &str, line: u32) {
        self.unclear(from, code, detail, Vec::new(), file, line);
    }

    /// A gap whose reference can mean the `candidates`.
    fn unclear(
        &mut self,
        from: &Object,
        code: &str,
        mut detail: String,
        candidates: Vec<String>,
        file: &str,
        line: u32,
    ) {
        if detail.chars().count() > MAX_DETAIL {
            detail = detail.chars().take(MAX_DETAIL - 1).collect();
            detail.push('…');
        }
        let from_id = self.graph.add(from);
        let gap = GapInfo {
            source: self.config.name(&from.source).to_owned(),
            file: file.to_owned(),
            line,
            code: code.to_owned(),
            detail,
            from: from_id,
        };
        self.graph.gaps.entry(gap).or_default().extend(candidates);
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

    fn link(&mut self) -> Result<()> {
        let parsed = std::mem::take(&mut self.parsed);
        let index = Index::new(self.registry, &parsed);
        for item in &parsed {
            self.link_one(&index, item)?;
        }
        Ok(())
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
        // A PostgreSQL trigger or rule lives in the schema of its table. Resolve
        // the two readings before assigning its ID, even if the table is in another file.
        let mut table_schemas = HashMap::new();
        if let Some(rules) = rules.filter(|rules| rules.kind() == crate::POSTGRESQL) {
            for r in &analysis.references {
                if r.kind != "FIRES_ON" || r.otherwise.is_none() || r.uncertain {
                    continue;
                }
                let Some(owner) = r.from else { continue };
                if let Found::One(table) = self.locate(index, origin, rules, &Name::reference(r))? {
                    table_schemas.insert(owner, table.schema);
                }
            }
        }
        let mut owners: Vec<Option<Object>> = Vec::new();
        for (i, d) in analysis.definitions.iter().enumerate() {
            let line = origin.line(d.line);
            let outer: Option<Object> = d.from.and_then(|i| owners[i].clone());
            let owner = match rules {
                None => Some(code(&origin.source, &entry.language, d)),
                Some(rules) if d.partial => {
                    let name = Name {
                        database: d.database.as_deref(),
                        schemas: d.schema.as_slice(),
                        otherwise: d.otherwise.as_deref(),
                        name: &d.name,
                        targets: std::slice::from_ref(&d.kind),
                        arguments: None,
                    };
                    let from = outer.as_ref().unwrap_or(&base);
                    match self.locate(index, origin, rules, &name)? {
                        Found::One(object) => {
                            self.edge(from, &object, "ALTERS", file, line);
                            Some(object)
                        }
                        Found::System => outer.clone(),
                        Found::Missing(code, detail) => {
                            self.gap(from, code, detail, file, line);
                            outer.clone()
                        }
                        Found::Ambiguous(detail, all) => {
                            self.unclear(from, "ambiguous", detail, all, file, line);
                            outer.clone()
                        }
                    }
                }
                Some(_) if origin.embedded.is_some() => {
                    // Nothing shows in which database, or whether, the program runs this.
                    let detail = format!("the program defines {}", d.name);
                    self.gap(&base, "embedded_definition", detail, file, line);
                    None
                }
                Some(rules) => {
                    let mut object = index.object(&origin.source, rules, d);
                    if let Some(schema) = table_schemas.remove(&i) {
                        object.schema = schema;
                    }
                    Some(object)
                }
            };
            // What only changes an object, but not one that was found, leaves the outer one.
            let is_defined = !d.partial || owner != outer;
            if let Some(object) = &owner {
                let id = self.graph.add(object);
                if origin.embedded.is_none() && is_defined {
                    self.definitions.push(DefinedAt {
                        object: id,
                        source: origin.source.clone(),
                        file: file.clone(),
                        line,
                        content: d.content.clone(),
                        partial: d.partial,
                    });
                }
            }
            owners.push(owner);
        }
        let owner = |from: Option<usize>| from.and_then(|i| owners[i].as_ref()).unwrap_or(&base);

        let mut unknown = BTreeSet::new();
        for r in &analysis.references {
            let file = r.file.as_ref().unwrap_or(file);
            let line = origin.line(r.line);
            let name = Name::reference(r);
            let found = match rules {
                Some(rules) => self.locate(index, origin, rules, &name)?,
                None => index.code(self.config, &origin.source, &entry.language, r),
            };
            // Candidates are what `from` may use. Here they would be what may use it.
            let candidates = |all: Vec<String>| if r.incoming { Vec::new() } else { all };
            match found {
                Found::One(object) if r.uncertain => {
                    let it = describe(self.config, &object);
                    let shown = name.shown(rules.map_or("", |rules| rules.kind()));
                    let detail = format!("{shown} may be {it} or no object");
                    let all = candidates(vec![object.id()]);
                    self.unclear(owner(r.from), "ambiguous", detail, all, file, line);
                }
                Found::Missing(..) if r.uncertain => {}
                Found::One(object) if r.incoming => {
                    self.edge(&object, owner(r.from), &r.kind, file, line);
                }
                Found::One(object) => self.edge(owner(r.from), &object, &r.kind, file, line),
                Found::System => {}
                // Once per caller, not for every use of a library that nobody scans.
                Found::Missing("unknown_package", _) if !unknown.insert((r.from, &r.package)) => {}
                Found::Missing(code, detail) => self.gap(owner(r.from), code, detail, file, line),
                Found::Ambiguous(detail, all) => {
                    self.unclear(
                        owner(r.from),
                        "ambiguous",
                        detail,
                        candidates(all),
                        file,
                        line,
                    );
                }
            }
        }
        for f in &analysis.findings {
            let line = origin.line(f.line);
            self.gap(owner(f.from), &f.code, f.detail.clone(), file, line);
        }
        Ok(())
    }

    /// Find the one object that a name in SQL can mean, whichever way its text is run.
    fn locate(
        &self,
        index: &Index,
        origin: &Origin,
        rules: &dyn DatabaseRules,
        name: &Name,
    ) -> Result<Found> {
        Ok(match self.locate_all(index, origin, rules, name)? {
            (Found::Ambiguous(detail, _), all) => {
                let (entries, _) = index.find(rules, name);
                let meant = entries.iter().map(|entry| &entry.object);
                let meant = meant.filter(|o| all.contains(&describe(self.config, o)));
                Found::Ambiguous(detail, meant.map(Object::id).collect())
            }
            (found, _) => found,
        })
    }

    /// Also describes all objects that it can be.
    fn locate_all(
        &self,
        index: &Index,
        origin: &Origin,
        rules: &dyn DatabaseRules,
        name: &Name,
    ) -> Result<(Found, Vec<String>)> {
        let (first, mut all) = self.locate_in(index, origin, rules, name)?;
        let Some(schemas) = name.otherwise else {
            return Ok((first, all));
        };
        let other = Name { schemas, ..*name };
        let (second, others) = self.locate_in(index, origin, rules, &other)?;
        // One way can be sure of what the other one only suggests: a single object, or the one
        // in the default schema if the schemas are not known.
        let agrees = |found: &Found, others: &[String], schemas: &[String]| match found {
            Found::One(object) => {
                let is_default = object.schema == rules.default_schema();
                let known = describe(self.config, object);
                (others.len() == 1 || (is_default && schemas.is_empty())) && others.contains(&known)
            }
            Found::System | Found::Missing(..) | Found::Ambiguous(..) => false,
        };
        if agrees(&first, &others, schemas) {
            return Ok((first, all));
        }
        if agrees(&second, &all, name.schemas) {
            return Ok((second, others));
        }
        if all == others {
            return Ok((first, all));
        }
        let mut unknown = "";
        if all.is_empty() || others.is_empty() {
            unknown = " or an object that is not known";
        }
        all.extend(others);
        let schemas = &[];
        let shown = Name { schemas, ..*name }.shown(rules.kind());
        let found = ambiguous(&shown, &mut all, unknown);
        Ok((found, all))
    }

    /// The same for one way, with all objects that it can be.
    ///
    /// Scripts of a source refer to that source and to the database bound to it. SQL in a
    /// program refers only to the bound database.
    fn locate_in(
        &self,
        index: &Index,
        origin: &Origin,
        rules: &dyn DatabaseRules,
        name: &Name,
    ) -> Result<(Found, Vec<String>)> {
        let source = origin.source.as_str();
        let kind = rules.kind();
        let (entries, confirmed) = index.find(rules, name);
        // All of them have this name. Functions also have parameters, which are compared here
        // and not there.
        let base = rules.normalize(name.name);
        let candidates: Vec<_> = entries
            .iter()
            .map(|entry| Candidate {
                source: entry.object.source.clone(),
                schema: entry.object.schema.clone(),
                name: base.clone(),
            })
            .collect();
        let qualified = |entry: &Entry| {
            let object = &entry.object;
            qualify(self.config, kind, &object.source, &object.schema, &base)
        };
        // Everything with one of these names, with parameters if it has them.
        let listed = |names: Vec<Match>| -> Vec<String> {
            let mut all = Vec::new();
            for found in names {
                let same = entries.iter().filter(|e| qualified(e) == found.qualified);
                // Use the same database-qualified descriptions as confirmed hits. Otherwise
                // the two readings of SET LOCAL can list the same object twice.
                all.extend(same.map(|e| describe(self.config, &e.object)));
            }
            all
        };
        let resolve =
            |text: &str| resolve_with_rules(self.config, source, text, &candidates, |_| rules);
        let schemas: Vec<_> = match name.schemas {
            [] => vec![quote(kind, name.name)],
            all => all
                .iter()
                .map(|schema| format!("{}.{}", quote(kind, schema), quote(kind, name.name)))
                .collect(),
        };
        let shown = name.shown(kind);
        let ambiguous = |mut all: Vec<String>| {
            let found = ambiguous(&shown, &mut all, "");
            Ok((found, all))
        };
        let unconfirmed = || {
            let detail = format!("{shown}; no source confirms that it is this database");
            (Found::Missing("cross_database", detail), Vec::new())
        };
        let mut hits: BTreeMap<&Object, &Entry> = BTreeMap::new();
        for text in &schemas {
            let mut searches = vec![text.clone()];
            if origin.embedded.is_none() {
                searches[0] = format!("{source}::{text}");
                let bound = self.config.database_of(source);
                searches.extend(bound.map(|database| format!("{database}::{text}")));
            }
            let mut here: Vec<&Entry> = Vec::new();
            for search in &searches {
                match resolve(search)? {
                    Resolution::Resolved(found) => {
                        let same = entries.iter().filter(|e| qualified(e) == found.qualified);
                        here.extend(same.copied());
                    }
                    Resolution::Ambiguous(all) => {
                        let mut all = listed(all);
                        all.extend(hits.keys().map(|o| describe(self.config, o)));
                        return ambiguous(all);
                    }
                    Resolution::NotFound => {}
                }
            }
            // Of functions with the same parameters, the first schema has the one that is
            // meant. Others can still fit better.
            let hidden = |entry: &Entry| {
                let types = entry.overload.as_ref().map(|o| &o.types);
                let mut before = hits
                    .values()
                    .filter(|e| e.object.schema != entry.object.schema);
                types.is_none() || before.any(|e| e.overload.as_ref().map(|o| &o.types) == types)
            };
            let new: Vec<_> = match hits.is_empty() {
                true => here,
                false => here.into_iter().filter(|e| !hidden(e)).collect(),
            };
            hits.extend(new.into_iter().map(|e| (&e.object, e)));
            if !hits.is_empty() && name.arguments.is_none() {
                break;
            }
        }
        if !hits.is_empty() {
            let sure: Vec<_> = hits.keys().filter(|o| confirmed.contains(**o)).collect();
            let found = |object: &Object| {
                let all = vec![describe(self.config, object)];
                Ok((Found::One(object.clone()), all))
            };
            return match (name.database, sure.as_slice()) {
                // Scripts that do not name their database all mean the same one, but
                // that can also be the database of another hit.
                (None, [one]) if hits.len() == 1 => found(one),
                (Some(_), [one]) => found(one),
                (Some(_), []) => Ok(unconfirmed()),
                _ => ambiguous(hits.keys().map(|o| describe(self.config, o)).collect()),
            };
        }
        // Tell apart "nowhere" and "in a source that is not bound".
        for text in &schemas {
            if let Resolution::Ambiguous(all) = resolve(text)? {
                return ambiguous(listed(all));
            }
        }
        // Only now, because a source can define a procedure with the same name. A call that
        // names the database can mean that one even if its source is not bound.
        let may_be_own = name.database.is_some()
            && entries
                .iter()
                .any(|entry| name.allows_schema(rules, &entry.object.schema));
        if name.is_system(rules) && !may_be_own {
            return Ok((Found::System, Vec::new()));
        }
        let known = |database| index.knows(source, rules, database);
        Ok(match name.database {
            Some(database) if !known(database) => unconfirmed(),
            _ => {
                let detail = index.explain(rules, name, shown);
                (Found::Missing("not_found", detail), Vec::new())
            }
        })
    }
}

enum Found {
    One(Object),
    /// A procedure of the database itself.
    System,
    /// Finding code and detail.
    Missing(&'static str, String),
    /// Detail and the IDs of all objects that it can be.
    Ambiguous(String, Vec<String>),
}

fn ambiguous(shown: &str, all: &mut Vec<String>, more: &str) -> Found {
    all.sort();
    all.dedup();
    let detail = format!("{shown} may be {}{more}", all.join(" or "));
    Found::Ambiguous(detail, Vec::new())
}

struct Name<'a> {
    database: Option<&'a str>,
    schemas: &'a [String],
    otherwise: Option<&'a [String]>,
    name: &'a str,
    targets: &'a [String],
    /// For a call of a function.
    arguments: Option<&'a Arguments>,
}

impl<'a> Name<'a> {
    fn reference(r: &'a Reference) -> Self {
        Self {
            database: r.database.as_deref(),
            schemas: &r.schemas,
            otherwise: r.otherwise.as_deref(),
            name: &r.name,
            targets: &r.targets,
            arguments: r.arguments.as_ref(),
        }
    }

    /// System procedures can be called without a schema or in the default one.
    fn is_system(&self, rules: &dyn DatabaseRules) -> bool {
        self.targets.iter().any(|kind| kind == "procedure")
            && self.allows_schema(rules, rules.default_schema())
            && rules.is_system_procedure(&rules.normalize(self.name))
    }

    fn allows_schema(&self, rules: &dyn DatabaseRules, schema: &str) -> bool {
        let schema = rules.normalize(schema);
        let mut schemas = self.schemas.iter();
        self.schemas.is_empty() || schemas.any(|s| rules.normalize(s) == schema)
    }

    fn shown(&self, kind: &str) -> String {
        let mut parts: Vec<_> = self.database.iter().map(|d| quote(kind, d)).collect();
        match self.schemas {
            [schema] => parts.push(quote(kind, schema)),
            _ if self.database.is_some() => parts.push(String::new()),
            _ => {}
        }
        parts.push(quote(kind, self.name));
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
    objects: HashMap<(String, String), BTreeMap<String, Entry>>,
    /// By source, language, package and exact name.
    code: HashMap<[String; 4], BTreeMap<String, Object>>,
    /// Sources by language and package.
    packages: HashMap<(String, String), BTreeSet<String>>,
}

struct Entry {
    object: Object,
    overload: Option<Overload>,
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
            let key = (rules.kind().to_owned(), rules.normalize(&d.name));
            let same = index.objects.entry(key).or_default();
            let overload = d.overload.clone();
            same.insert(object.id(), Entry { object, overload });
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
        let object = Object::database(
            source,
            rules,
            database,
            d.schema.as_deref(),
            &d.kind,
            &d.name,
        );
        match &d.overload {
            Some(overload) => object.with_parameters(&overload.types),
            None => object,
        }
    }

    fn knows(&self, source: &str, rules: &dyn DatabaseRules, database: &str) -> bool {
        self.databases(source, rules.kind())
            .is_some_and(|all| all.names.contains(&rules.normalize(database)))
    }

    /// Objects that the name can mean, and those of them whose database is confirmed.
    fn find(&self, rules: &dyn DatabaseRules, name: &Name) -> (Vec<&Entry>, BTreeSet<&Object>) {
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
        let accepts = |e: &Entry| match (&e.overload, name.arguments) {
            (Some(overload), Some(arguments)) => overload.accepts(arguments),
            _ => true,
        };
        let found: Vec<_> = all
            .filter(|e| name.targets.contains(&e.object.kind) && accepts(e))
            .filter(|e| same_database(&e.object) != Some(false))
            .collect();
        let confirmed = found.iter().map(|e| &e.object);
        let confirmed = confirmed
            .filter(|o| same_database(o) == Some(true))
            .collect();
        (found, confirmed)
    }

    /// Say it when only the arguments are the reason that nothing is found.
    fn explain(&self, rules: &dyn DatabaseRules, name: &Name, shown: String) -> String {
        let Some(arguments) = name.arguments else {
            return shown;
        };
        let any = Name {
            arguments: None,
            ..*name
        };
        match self.find(rules, &any).0.is_empty() {
            true => shown,
            false => {
                let count = arguments.count;
                format!("{shown}; none of that name takes these {count} arguments")
            }
        }
    }

    /// Names in code have no database rules. Another source is only used when the analyzer
    /// confirmed it, or when no other source has the package.
    fn code(&self, config: &Config, source: &str, language: &str, r: &Reference) -> Found {
        let shown = match &r.package {
            Some(package) => format!("{} in {package}", r.name),
            None => r.name.clone(),
        };
        let package = r.package.as_deref().unwrap_or_default();
        let matches = |source: &str| {
            let key = [source, language, package, &r.name].map(str::to_owned);
            let all = self.code.get(&key).into_iter().flat_map(BTreeMap::values);
            let all = all.filter(|o| r.targets.contains(&o.kind));
            all.collect::<Vec<_>>()
        };
        let ids = |all: Vec<&Object>| all.into_iter().map(Object::id).collect();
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
                        let all = several.iter().flat_map(|s| matches(s)).collect();
                        return Found::Ambiguous(detail, ids(all));
                    }
                }
            }
        };
        let all = matches(source);
        match all.as_slice() {
            [object] => Found::One((*object).clone()),
            [] => Found::Missing("not_found", shown),
            _ => Found::Ambiguous(shown, ids(all)),
        }
    }
}

fn digest(key: &str, value: &str) -> String {
    Fingerprint::new("saved").with(key).with(value).finish()
}

fn describe(config: &Config, object: &Object) -> String {
    describe_as(config.name(&object.source), object)
}

pub(crate) fn describe_as(alias: &str, object: &Object) -> String {
    let name = qualify_object(alias, object);
    match object.database.as_str() {
        "" => name,
        database => format!("{name} in {database}"),
    }
}

fn code(source: &str, language: &str, d: &Definition) -> Object {
    let package = d.package.as_deref().unwrap_or_default();
    Object::packaged(source, language, &d.kind, package, &d.name)
}
