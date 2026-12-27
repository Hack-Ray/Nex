//! Which file an import means.
//!
//! Python looks in the folders of `sys.path`, which only the running program knows. Usual are
//! the folder that holds the package of the importing file, folders around it and their `src`.
//! Packages with `__init__.py` are also found in other places. When several files fit, or one
//! in a place that is not usual, the import stays open.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

/// A folder or file that can be imported.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Module {
    /// Index of the source.
    pub source: usize,
    /// Without `.py` or `/__init__.py`.
    pub path: Rc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Import {
    Found(Module),
    /// Its package is there, but not the module.
    Missing,
    /// One of them.
    Several(Vec<Module>),
    /// Any of them, or a library.
    Maybe(Vec<Module>),
    Library,
}

/// Names of the standard library, and those that [`super::libraries`] knows. They come first
/// unless the program starts in a folder with such a file. The value says whether it is one of
/// Python itself.
fn libraries() -> &'static HashMap<&'static str, bool> {
    static NAMES: OnceLock<HashMap<&str, bool>> = OnceLock::new();
    let load = || {
        let all = include_str!("known.txt");
        let (standard, others) = all.split_once("# Libraries").unwrap_or((all, ""));
        let names = |part: &'static str, is_standard| {
            let lines = part.lines().filter(|line| !line.starts_with(['#', ' ']));
            let names = lines.flat_map(str::split_whitespace);
            names.map(move |name| (name, is_standard))
        };
        names(standard, true).chain(names(others, false)).collect()
    };
    NAMES.get_or_init(load)
}

fn is_library(name: &str) -> bool {
    libraries().contains_key(name)
}

pub fn is_standard(name: &str) -> bool {
    libraries().get(name) == Some(&true)
}

/// The source by its index, and a path in it.
type Key = (usize, String);

pub struct Modules {
    /// The file of each module, or `None` for a folder without `__init__.py`.
    files: BTreeMap<Key, Option<usize>>,
    /// Folders with `__init__.py`.
    packages: HashSet<Key>,
    /// Modules by their last name, for places that are not usual.
    by_name: HashMap<String, Vec<Key>>,
    /// Folders that hold a package with `__init__.py`, by the name of the package.
    holders: HashMap<String, BTreeSet<Key>>,
    /// Names of the folders of the sources.
    roots: Vec<String>,
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn join(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        _ => format!("{folder}/{name}"),
    }
}

/// `a/b.py` as `a/b`, and whether it is an `__init__.py`.
fn stem(file: &str) -> (&str, bool) {
    let end = file.rfind('.').unwrap_or(file.len());
    match split(&file[..end]) {
        (folder, "__init__") => (folder, true),
        _ => (&file[..end], false),
    }
}

impl Modules {
    /// `all` are the source and path of each file, `roots` the names of the source folders.
    pub fn new(all: &[(usize, &str)], roots: Vec<String>) -> Self {
        let mut modules = Self {
            files: BTreeMap::new(),
            packages: HashSet::new(),
            by_name: HashMap::new(),
            holders: HashMap::new(),
            roots,
        };
        for (index, (source, file)) in all.iter().enumerate() {
            let (path, is_init) = stem(file);
            let key = (*source, path.to_owned());
            // Of `a.py` and `a/__init__.py` Python takes the package.
            if is_init || !modules.packages.contains(&key) {
                modules.files.insert(key.clone(), Some(index));
            }
            if is_init {
                modules.packages.insert(key);
            }
            let mut folder = path;
            while !folder.is_empty() {
                folder = split(folder).0;
                let key = (*source, folder.to_owned());
                modules.files.entry(key).or_insert(None);
            }
        }
        for (source, path) in modules.files.keys() {
            let (folder, name) = split(path);
            let key = (*source, path.clone());
            let all = modules.by_name.entry(name.to_owned()).or_default();
            all.push(key.clone());
            let holder = (*source, folder.to_owned());
            if modules.packages.contains(&key) && !modules.packages.contains(&holder) {
                let holders = modules.holders.entry(name.to_owned()).or_default();
                holders.insert(holder);
            }
        }
        modules
    }

    fn is_package(&self, source: usize, folder: &str) -> bool {
        self.packages.contains(&(source, folder.to_owned()))
    }

    pub fn file(&self, module: &Module) -> Option<usize> {
        *self.files.get(&(module.source, module.path.to_string()))?
    }

    /// The module that is this many names in front of it.
    pub fn outer(module: &Module, names: usize) -> Module {
        let path = (0..names).fold(&*module.path, |path, _| split(path).0);
        Module {
            path: path.into(),
            ..module.clone()
        }
    }

    pub fn child(&self, module: &Module, name: &str) -> Option<Module> {
        self.find(module.source, &join(&module.path, name))
    }

    fn find(&self, source: usize, path: &str) -> Option<Module> {
        let known = self.files.contains_key(&(source, path.to_owned()));
        known.then(|| Module {
            source,
            path: path.into(),
        })
    }

    /// The dotted name of a file, from the folder of its source on. It is unique there.
    pub fn name(file: &str) -> String {
        let (path, is_init) = stem(file);
        let path = if path.is_empty() && is_init {
            "__init__"
        } else {
            path
        };
        let part = |part: &str| match part.contains('.') {
            true => format!("[{part}]"),
            false => part.to_owned(),
        };
        path.split('/').map(part).collect::<Vec<_>>().join(".")
    }

    /// `from ..a.b import c` in the file has the level 2 and the name `a.b`.
    pub fn relative(&self, source: usize, file: &str, level: u32, name: &str) -> Import {
        let mut folder = split(file).0;
        for _ in 1..level {
            if folder.is_empty() {
                return Import::Missing;
            }
            folder = split(folder).0;
        }
        let path = match name {
            "" => folder.to_owned(),
            _ => join(folder, &name.replace('.', "/")),
        };
        self.find(source, &path)
            .map_or(Import::Missing, Import::Found)
    }

    /// `import a.b` in the file.
    pub fn absolute(&self, source: usize, file: &str, name: &str) -> Import {
        let path = name.replace('.', "/");
        let top = name.split('.').next().unwrap_or_default();
        let own = split(file).0;
        // The folder that holds the package of the file.
        let mut home = own;
        while !home.is_empty() && self.is_package(source, home) {
            home = split(home).0;
        }
        let library = is_library(top);
        // The source itself can be a package.
        if self.is_package(source, "") && self.roots[source] == top {
            let rest = path.split_once('/').map_or("", |(_, rest)| rest);
            return self
                .find(source, rest)
                .map_or(Import::Missing, Import::Found);
        }
        if home != own && !library {
            if let Some(found) = self.find(source, &join(home, &path)) {
                return Import::Found(found);
            }
        }
        // Of a file that is run on its own. Files in packages rarely are, and `logging.py` in a
        // package does not hide the library for the files next to it.
        let mut places = BTreeSet::new();
        if home == own || !library {
            places.insert((source, own.to_owned()));
        }
        let mut around = Some(home);
        while let Some(folder) = around {
            places.insert((source, folder.to_owned()));
            places.insert((source, join(folder, "src")));
            around = (!folder.is_empty()).then(|| split(folder).0);
        }
        let mut near = self.within(&places, &path);
        if library {
            let near: Vec<_> = near
                .into_iter()
                .filter(|m| self.file(m).is_some())
                .collect();
            return if near.is_empty() {
                Import::Library
            } else {
                Import::Maybe(near)
            };
        }
        if near.len() == 1 {
            return Import::Found(near.remove(0));
        }
        if !near.is_empty() {
            return Import::Several(near);
        }
        // A library can have the name of a folder that is no package.
        let is_there = |places: &BTreeSet<_>| {
            let tops = self.within(places, top);
            tops.iter().any(|top| self.file(top).is_some())
        };
        let mut is_partly = is_there(&places);
        // Packages elsewhere in the source, and then those of all others.
        let holders = self.holders.get(top).cloned().unwrap_or_default();
        let (here, mut others): (BTreeSet<_>, BTreeSet<_>) =
            holders.into_iter().partition(|(s, _)| *s == source);
        for other in (0..self.roots.len()).filter(|&s| s != source) {
            others.extend([(other, String::new()), (other, "src".to_owned())]);
        }
        for places in [here, others] {
            let mut found = self.within(&places, &path);
            match found.len() {
                0 => is_partly |= is_there(&places),
                1 => return Import::Found(found.remove(0)),
                _ => return Import::Several(found),
            }
        }
        if is_partly {
            return Import::Missing;
        }
        // Whoever runs the program can add any other folder.
        let last = split(&path).1;
        let ending = format!("/{path}");
        let all = self.by_name.get(last).into_iter().flatten();
        let all = all.filter(|(s, p)| *s == source && p.ends_with(&ending));
        let all: Vec<_> = all.filter_map(|(s, p)| self.find(*s, p)).collect();
        match all.is_empty() {
            true => Import::Library,
            false => Import::Maybe(all),
        }
    }

    fn within(&self, places: &BTreeSet<Key>, path: &str) -> Vec<Module> {
        let found = places
            .iter()
            .filter_map(|(s, folder)| self.find(*s, &join(folder, path)));
        found.collect()
    }
}
