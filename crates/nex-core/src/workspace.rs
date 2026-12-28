//! The single service through which commands read and change workspace settings.

pub use crate::config::LOCAL;
use crate::config::{check_alias, database_kind, Binding, Config, Source, DEFAULT_KIND};
use crate::error::{Error, Result};
use serde::Serialize;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Granted,
    Denied,
    /// Nobody can be asked, for example without a terminal.
    Unavailable,
}

/// Receives the real path of a folder outside the workspace.
pub type Approver<'a> = &'a mut dyn FnMut(&Path) -> Approval;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Added,
    Relocated,
    Bound,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceInfo {
    pub id: String,
    pub alias: String,
    pub path: String,
    pub external: bool,
    pub available: bool,
    pub database: Option<String>,
    /// Which SQL its `.sql` files have.
    pub database_kind: String,
    /// The first folder in the path of a `.sql` file names its database.
    pub database_from_folder: bool,
}

#[derive(Debug, Serialize)]
pub struct SourceList {
    pub root: String,
    pub sources: Vec<SourceInfo>,
}

#[derive(Debug, Serialize)]
pub struct SourceChange {
    pub status: Status,
    pub source: SourceInfo,
}

#[derive(Debug, Serialize)]
pub struct BindingInfo {
    pub source: String,
    pub database: String,
}

#[derive(Debug, Serialize)]
pub struct Removal {
    /// `None` when only leftover bindings of an unknown source ID were removed.
    pub source: Option<SourceInfo>,
    pub removed_bindings: Vec<BindingInfo>,
}

#[derive(Debug, Serialize)]
pub struct BindingChange {
    pub status: Status,
    pub source: String,
    pub database: String,
    pub previous: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Issue {
    pub code: &'static str,
    pub source: String,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Serialize)]
pub struct Diagnosis {
    pub ok: bool,
    pub issues: Vec<Issue>,
}

pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// Use the exact publication checked by status, even if a scan finishes meanwhile.
    pub fn graph_at(&self, id: i64) -> Result<crate::Graph> {
        nex_store::read(self.root(), id).map_err(crate::status::unreadable)
    }

    /// The files that this publication was made from, with their source. Older ones do not
    /// tell them.
    pub fn files_at(&self, id: i64) -> Result<Vec<(String, String)>> {
        let snapshot =
            nex_store::snapshot(self.root(), Some(id)).map_err(crate::status::unreadable)?;
        let files = snapshot
            .and_then(|s| s.version)
            .map_or_else(Vec::new, |v| v.files);
        Ok(files.into_iter().map(|f| (f.source, f.file)).collect())
    }

    pub fn open(start: &Path) -> Result<Self> {
        Ok(Self {
            root: canonical(&crate::find_root(start)?)?,
        })
    }

    pub fn config(&self) -> Result<Config> {
        Config::parse(&nex_store::read_config(&self.root).map_err(explain)?)
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// The ID and real path of every source.
    pub(crate) fn roots(&self, config: &Config) -> Result<Vec<(String, PathBuf)>> {
        let mut roots = vec![(LOCAL.to_owned(), self.root.clone())];
        for source in &config.sources {
            roots.push((source.id.clone(), canonical(&self.absolute(&source.path))?));
        }
        Ok(roots)
    }

    /// Like [`Self::roots`], for sources that may be offline.
    pub(crate) fn reach(&self, config: &Config) -> Vec<(String, io::Result<PathBuf>)> {
        let mut roots = vec![(LOCAL.to_owned(), Ok(self.root.clone()))];
        for source in &config.sources {
            let path = canonical(&self.absolute(&source.path)).and_then(|path| {
                let real = path.is_dir();
                real.then_some(path)
                    .ok_or_else(|| io::ErrorKind::NotADirectory.into())
            });
            roots.push((source.id.clone(), path));
        }
        roots
    }

    pub fn sources(&self) -> Result<SourceList> {
        let config = self.config()?;
        let ids = std::iter::once(LOCAL).chain(config.sources.iter().map(|s| s.id.as_str()));
        Ok(SourceList {
            root: self.root.display().to_string(),
            sources: ids.map(|id| self.info(&config, id)).collect(),
        })
    }

    pub fn add(&self, path: &Path, alias: &str, approve: Approver) -> Result<SourceChange> {
        self.add_database(path, alias, None, false, approve)
    }

    /// Like [`Self::add`], with the kind of the database that its `.sql` files are for, and
    /// whether their first folder names it.
    pub fn add_database(
        &self,
        path: &Path,
        alias: &str,
        kind: Option<&str>,
        from_folder: bool,
        approve: Approver,
    ) -> Result<SourceChange> {
        let kind = kind.map(database_kind).transpose()?;
        let wanted = kind.unwrap_or(DEFAULT_KIND);
        check_from_folder(wanted, from_folder)?;
        check_alias(alias).map_err(|e| Error::new("invalid_alias", e))?;
        let path = source_folder(path)?;
        let (config, (status, id)) = self.change(Some((&path, approve)), |config| {
            if let Some(id) = self.id_at(config, &path, None) {
                if config.id_of(alias) == Some(&id) {
                    let known = config.database_kind(&id);
                    let other_kind = kind.is_some_and(|kind| kind != known);
                    if other_kind || (from_folder && !config.database_from_folder(&id)) {
                        let option = match from_folder {
                            true => " --database-from-folder",
                            false => "",
                        };
                        return Err(Error::new(
                            "other_database_kind",
                            format!("{alias} is a source for {known}; use `nex database {alias} {wanted}{option}` to change that"),
                        ));
                    }
                    return Ok((Status::Unchanged, id));
                }
                return Err(duplicate(&path, config.name(&id)));
            }
            if config.id_of(alias).is_some() {
                return Err(Error::new(
                    "alias_in_use",
                    format!(
                        "alias {alias} already names another source; choose another alias, or use `nex relocate` if that source moved"
                    ),
                ));
            }
            let id = new_id(config);
            config.sources.push(Source {
                id: id.clone(),
                alias: alias.to_owned(),
                path: self.stored(&path)?,
                database_kind: stored_kind(wanted),
                database_from_folder: from_folder,
            });
            Ok((Status::Added, id))
        })?;
        Ok(SourceChange {
            status,
            source: self.info(&config, &id),
        })
    }

    pub fn relocate(&self, key: &str, path: &Path, approve: Approver) -> Result<SourceChange> {
        let path = source_folder(path)?;
        let (config, (status, id)) = self.change(Some((&path, approve)), |config| {
            let id = config.require(key)?;
            if id == LOCAL {
                return Err(local("moved with `nex relocate`"));
            }
            let stored = self.stored(&path)?;
            if let Some(other) = self.id_at(config, &path, Some(&id)) {
                return Err(duplicate(&path, config.name(&other)));
            }
            let mut status = Status::Unchanged;
            for source in config.sources.iter_mut().filter(|s| s.id == id) {
                if source.path != stored {
                    source.path.clone_from(&stored);
                    status = Status::Relocated;
                }
            }
            Ok((status, id))
        })?;
        Ok(SourceChange {
            status,
            source: self.info(&config, &id),
        })
    }

    /// Tell which SQL the `.sql` files of a source have, and whether their first folder names
    /// the database.
    pub fn set_database(&self, key: &str, kind: &str, from_folder: bool) -> Result<SourceChange> {
        let kind = database_kind(kind)?;
        check_from_folder(kind, from_folder)?;
        let (config, (status, id)) = self.change(None, |config| {
            let id = config.require(key)?;
            let known = (config.database_kind(&id), config.database_from_folder(&id));
            if known == (kind, from_folder) {
                return Ok((Status::Unchanged, id));
            }
            let (own_kind, own_from_folder) = match config.sources.iter_mut().find(|s| s.id == id) {
                Some(source) => (&mut source.database_kind, &mut source.database_from_folder),
                None => (&mut config.database_kind, &mut config.database_from_folder),
            };
            *own_kind = stored_kind(kind);
            *own_from_folder = from_folder;
            Ok((Status::Changed, id))
        })?;
        Ok(SourceChange {
            status,
            source: self.info(&config, &id),
        })
    }

    /// Only settings change; the folder of the source is never touched.
    pub fn remove(&self, key: &str) -> Result<Removal> {
        let (_, removal) = self.change(None, |config| {
            let uses = |b: &Binding, id: &str| b.source == id || b.database == id;
            let id = match config.id_of(key) {
                Some(LOCAL) => return Err(local("removed")),
                Some(id) => id.to_owned(),
                // An ID that only bindings still mention, as reported by `doctor`.
                None if config.bindings.iter().any(|b| uses(b, key)) => key.to_owned(),
                None => config.require(key)?,
            };
            let removal = Removal {
                source: config
                    .sources
                    .iter()
                    .any(|s| s.id == id)
                    .then(|| self.info(config, &id)),
                removed_bindings: config
                    .bindings
                    .iter()
                    .filter(|b| uses(b, &id))
                    .map(|b| BindingInfo {
                        source: config.name(&b.source).to_owned(),
                        database: config.name(&b.database).to_owned(),
                    })
                    .collect(),
            };
            config.sources.retain(|s| s.id != id);
            config.bindings.retain(|b| !uses(b, &id));
            Ok(removal)
        })?;
        Ok(removal)
    }

    /// A source uses one database at a time, so binding again corrects the choice.
    pub fn bind(&self, source: &str, database: &str) -> Result<BindingChange> {
        let (_, change) = self.change(None, |config| {
            let source = config.require(source)?;
            let database = config.require(database)?;
            if source == database {
                return Err(Error::new(
                    "self_binding",
                    format!("{} cannot be bound to itself", config.name(&source)),
                ));
            }
            let previous = config.database_of(&source).map(str::to_owned);
            let change = BindingChange {
                status: if previous.as_ref() == Some(&database) {
                    Status::Unchanged
                } else {
                    Status::Bound
                },
                source: config.name(&source).to_owned(),
                database: config.name(&database).to_owned(),
                previous: previous
                    .filter(|p| *p != database)
                    .map(|p| config.name(&p).to_owned()),
            };
            match config.bindings.iter_mut().find(|b| b.source == source) {
                Some(binding) => binding.database = database,
                None => config.bindings.push(Binding { source, database }),
            }
            Ok(change)
        })?;
        Ok(change)
    }

    /// Check settings without asking or changing anything.
    pub fn doctor(&self) -> Result<Diagnosis> {
        let config = self.config()?;
        let mut issues = Vec::new();
        let mut seen = vec![(self.root.clone(), LOCAL)];
        for source in &config.sources {
            let alias = &source.alias;
            let recorded = self.absolute(&source.path);
            let relocate = format!("nex relocate {alias} <new-path>");
            let mut report = |code, message, fix| {
                issues.push(Issue {
                    code,
                    source: alias.clone(),
                    message,
                    fix,
                })
            };
            let real = match canonical(&recorded) {
                Ok(real) if real.is_dir() => real,
                Ok(_) => {
                    let message = format!("{} is not a folder", recorded.display());
                    report("missing_path", message, relocate);
                    continue;
                }
                Err(error) => {
                    let message = format!("{} cannot be opened: {error}", recorded.display());
                    report("missing_path", message, relocate);
                    continue;
                }
            };
            if let Some((_, first)) = seen.iter().find(|(path, _)| *path == real) {
                let message = format!("{} is already used by {first}", real.display());
                report("duplicate_path", message, format!("nex remove {alias}"));
                continue;
            }
            if real != recorded {
                let message = format!(
                    "{} now leads to {}; confirm that this is intended",
                    recorded.display(),
                    real.display()
                );
                report("redirected_path", message, relocate);
            }
            seen.push((real, alias));
        }
        for binding in &config.bindings {
            let source = config.name(&binding.source);
            let database = config.name(&binding.database);
            let (message, fix) = if config.id_of(&binding.source).is_none() {
                (
                    format!("a binding to {database} belongs to the unknown source {source}"),
                    format!("nex remove {source}"),
                )
            } else if config.id_of(&binding.database).is_none() {
                (
                    format!("{source} is bound to the unknown source {database}"),
                    format!("nex bind {source} <database>"),
                )
            } else if binding.source == binding.database {
                (
                    format!("{source} is bound to itself"),
                    format!("nex bind {source} <database>"),
                )
            } else {
                continue;
            };
            issues.push(Issue {
                code: "broken_binding",
                source: source.to_owned(),
                message,
                fix,
            });
        }
        Ok(Diagnosis {
            ok: issues.is_empty(),
            issues,
        })
    }

    /// Run `plan` on a preview, ask for approval if it would save an external
    /// path, then run it again on the locked current settings and save.
    /// Nothing is locked while a person is thinking.
    fn change<T>(
        &self,
        path: Option<(&Path, Approver)>,
        plan: impl Fn(&mut Config) -> Result<T>,
    ) -> Result<(Config, T)> {
        let mut preview = self.config()?;
        let before = preview.clone();
        plan(&mut preview)?;
        let mut refused = None;
        if let Some((path, approve)) = path.filter(|(path, _)| !path.starts_with(&self.root)) {
            if preview == before {
                // Nothing to approve, unless a concurrent change makes a save necessary.
                refused = refusal(Approval::Unavailable, path);
            } else if let Some(error) = refusal(approve(path), path) {
                return Err(error);
            }
        }
        nex_store::update_config(&self.root, |text| {
            let before = Config::parse(text)?;
            let mut config = before.clone();
            let result = plan(&mut config)?;
            if config == before {
                return Ok((None, (config, result)));
            }
            if let Some(error) = refused {
                return Err(error);
            }
            Ok((Some(config.render(text)?), (config, result)))
        })
    }

    fn info(&self, config: &Config, id: &str) -> SourceInfo {
        let path = config
            .sources
            .iter()
            .find(|s| s.id == id)
            .map_or_else(|| self.root.clone(), |s| self.absolute(&s.path));
        let real = canonical(&path);
        SourceInfo {
            id: id.to_owned(),
            alias: config.name(id).to_owned(),
            path: path.display().to_string(),
            external: !real.as_ref().unwrap_or(&path).starts_with(&self.root),
            available: real.is_ok_and(|p| p.is_dir()),
            database: config
                .database_of(id)
                .map(|database| config.name(database).to_owned()),
            database_kind: config.database_kind(id).to_owned(),
            database_from_folder: config.database_from_folder(id),
        }
    }

    /// The source, other than `except`, that already covers exactly this folder.
    fn id_at(&self, config: &Config, path: &Path, except: Option<&str>) -> Option<String> {
        if path == self.root {
            return Some(LOCAL.to_owned());
        }
        config
            .sources
            .iter()
            .find(|s| {
                if except == Some(&s.id) {
                    return false;
                }
                let recorded = self.absolute(&s.path);
                canonical(&recorded).unwrap_or(recorded) == path
            })
            .map(|s| s.id.clone())
    }

    fn absolute(&self, stored: &str) -> PathBuf {
        let mut path = self.root.clone();
        for part in Path::new(stored).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    path.pop();
                }
                part => path.push(part),
            }
        }
        path
    }

    fn stored(&self, path: &Path) -> Result<String> {
        let unsupported = || {
            Error::new(
                "invalid_path",
                format!("{} is not valid Unicode", path.display()),
            )
        };
        let Ok(inside) = path.strip_prefix(&self.root) else {
            return path.to_str().map(str::to_owned).ok_or_else(unsupported);
        };
        let parts: Option<Vec<_>> = inside.iter().map(|part| part.to_str()).collect();
        Ok(parts.ok_or_else(unsupported)?.join("/"))
    }
}

fn source_folder(path: &Path) -> Result<PathBuf> {
    let fail = |reason: String| Error::new("invalid_path", format!("{}: {reason}", path.display()));
    let real = canonical(path).map_err(|e| fail(e.to_string()))?;
    if !real.is_dir() {
        return Err(fail("not a folder".into()));
    }
    let tool_data = |c: Component| {
        let name = c.as_os_str();
        name.eq_ignore_ascii_case(".nex") || name.eq_ignore_ascii_case(".xscanner")
    };
    if real.components().any(tool_data) {
        return Err(fail("tool data cannot be a source".into()));
    }
    // Also keeps the approval prompt from being disguised by terminal codes.
    if real.to_string_lossy().chars().any(char::is_control) {
        return Err(fail("control characters are not supported".into()));
    }
    Ok(real)
}

/// The real path without the `\\?\` prefix that Windows adds.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    let plain = crate::plain(&real);
    // A few Windows names are only reachable with the prefix.
    if plain != real && plain.canonicalize()? != real {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this folder name is not supported",
        ));
    }
    Ok(plain)
}

fn new_id(config: &Config) -> String {
    loop {
        // Every RandomState is seeded from the operating system's random source.
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            hasher.write_u128(now.as_nanos());
        }
        let id = format!("src:{:016x}", hasher.finish());
        let used = config.id_of(&id).is_some()
            || config
                .bindings
                .iter()
                .any(|b| b.source == id || b.database == id);
        if !used {
            return id;
        }
    }
}

fn refusal(approval: Approval, path: &Path) -> Option<Error> {
    let path = path.display();
    match approval {
        Approval::Granted => None,
        Approval::Denied => Some(Error::new(
            "approval_denied",
            format!("{path} was not approved; nothing changed"),
        )),
        Approval::Unavailable => Some(Error::new(
            "approval_required",
            format!("{path} is outside the workspace; check it, then rerun with --allow-external"),
        )),
    }
}

fn duplicate(path: &Path, alias: &str) -> Error {
    Error::new(
        "duplicate_path",
        format!("{} is already the source {alias}", path.display()),
    )
}

fn local(action: &str) -> Error {
    Error::new(
        "local_source",
        format!("{LOCAL} is the project that contains .nex and cannot be {action}"),
    )
}

fn explain(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::new(
            "not_initialized",
            "no workspace here; run `nex init` in the project first",
        ),
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => {
            Error::new("invalid_config", error.to_string())
        }
        _ => error.into(),
    }
}

fn check_from_folder(kind: &str, from_folder: bool) -> Result<()> {
    if from_folder && kind != DEFAULT_KIND {
        return Err(Error::new(
            "unsupported_database_option",
            format!("--database-from-folder is only for {DEFAULT_KIND}, not for {kind}"),
        ));
    }
    Ok(())
}

/// The usual kind is left out, so older versions of nex can still read the settings.
fn stored_kind(kind: &str) -> Option<String> {
    (kind != DEFAULT_KIND).then(|| kind.to_owned())
}
