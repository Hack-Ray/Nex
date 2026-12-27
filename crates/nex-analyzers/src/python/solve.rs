//! Values that code in one place gives to code in another: of modules, attributes and
//! functions. Every module and every function is walked once, and again as long as a value
//! that it read has grown. The result does not depend on the order of the files.

use super::index::Index;
use super::modules::{Import, Modules};
use super::source::File;
use super::value::{Id, Ty, Value};
use super::walk::{Found, Walker};
use ruff_python_ast::Stmt;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Much more than any chain of values needs. What still grows then counts as unknown.
const MAX_ROUNDS: usize = 60;

pub struct Project<'a> {
    pub files: &'a [File<'a>],
    pub index: Index<'a>,
    pub modules: Modules,
    /// `from ... import *` of each file.
    pub stars: Vec<Vec<(Import, &'a str)>>,
}

impl<'a> Project<'a> {
    pub fn new(files: &'a [File<'a>], roots: Vec<String>) -> Self {
        let all: Vec<_> = files.iter().map(|f| (f.source, f.path)).collect();
        let mut project = Self {
            files,
            index: Index::new(files),
            modules: Modules::new(&all, roots),
            stars: Vec::new(),
        };
        for (file, source) in files.iter().enumerate() {
            let mut found = Vec::new();
            project.find_stars(file, &source.body, &mut found);
            project.stars.push(found);
        }
        project
    }

    pub fn import(&self, file: usize, level: u32, name: &str) -> Import {
        let File { source, path, .. } = &self.files[file];
        match level {
            0 => self.modules.absolute(*source, path, name),
            _ => self.modules.relative(*source, path, level, name),
        }
    }

    fn find_stars(&self, file: usize, body: &'a [Stmt], found: &mut Vec<(Import, &'a str)>) {
        for stmt in body {
            match stmt {
                Stmt::ImportFrom(node) if node.names.iter().any(|n| &n.name == "*") => {
                    let name = node.module.as_ref().map_or("", |name| name.as_str());
                    found.push((self.import(file, node.level, name), name));
                }
                _ => {
                    for block in super::source::blocks(stmt) {
                        self.find_stars(file, block, found);
                    }
                }
            }
        }
    }
}

/// Where a value is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key<'a> {
    /// A name in a file.
    Global(usize, &'a str),
    /// An attribute of a class or of its objects.
    Attribute(Id, &'a str),
    /// The bases of a class, as a tuple.
    Bases(Id),
    Return(Id),
    /// Objects that callers give for a parameter without a known type.
    Parameter(Id, &'a str),
}

/// Classes in the order in which Python looks for an attribute, and bases that are not in
/// the project.
pub struct Order {
    pub classes: Vec<Id>,
    pub foreign: Vec<Ty>,
}

#[derive(Default)]
pub struct State<'a> {
    values: HashMap<Key<'a>, Value>,
    /// What has no value now never gets one.
    pub is_complete: bool,
    orders: RefCell<HashMap<Id, Rc<Order>>>,
    derived: RefCell<Option<Derived>>,
}

/// For each class those that are derived from it.
type Derived = Rc<HashMap<Id, BTreeSet<Id>>>;

impl<'a> State<'a> {
    pub fn get(&self, key: Key<'a>) -> Option<&Value> {
        self.values.get(&key)
    }

    pub fn order(&self, class: Id) -> Rc<Order> {
        if let Some(known) = self.orders.borrow().get(&class) {
            return known.clone();
        }
        let mut order = Order {
            classes: Vec::new(),
            foreign: Vec::new(),
        };
        let mut open = vec![class];
        while let Some(next) = open.pop() {
            // The common base of two bases comes after both.
            if let Some(at) = order.classes.iter().position(|c| *c == next) {
                if next == class {
                    continue;
                }
                order.classes.remove(at);
            }
            order.classes.push(next);
            if order.classes.len() > 1000 {
                break;
            }
            let bases = self.get(Key::Bases(next)).into_iter().flat_map(Value::iter);
            let bases = bases.flat_map(|ty| match ty {
                Ty::Tuple(all) => all.iter().flat_map(Value::iter).cloned().collect(),
                _ => vec![Ty::Unknown],
            });
            let mut inner = Vec::new();
            for base in bases {
                match base {
                    // A class that contains itself is not valid.
                    Ty::Class(id) if self.leads_to(id, next) => {}
                    Ty::Class(id) => inner.push(id),
                    foreign if order.foreign.contains(&foreign) => {}
                    foreign => order.foreign.push(foreign),
                }
            }
            open.extend(inner.into_iter().rev());
        }
        let order = Rc::new(order);
        self.orders.borrow_mut().insert(class, order.clone());
        order
    }

    fn leads_to(&self, from: Id, to: Id) -> bool {
        let mut seen = HashSet::from([from]);
        let mut open = vec![from];
        while let Some(next) = open.pop() {
            if next == to {
                return true;
            }
            let bases = self.get(Key::Bases(next)).into_iter().flat_map(Value::iter);
            for ty in bases {
                let Ty::Tuple(all) = ty else { continue };
                for base in all.iter().flat_map(Value::iter) {
                    if let Ty::Class(id) = base {
                        if seen.insert(*id) {
                            open.push(*id);
                        }
                    }
                }
            }
        }
        false
    }

    pub fn derived(&self, count: usize) -> Derived {
        let mut known = self.derived.borrow_mut();
        let make = || {
            let mut derived: HashMap<_, BTreeSet<_>> = HashMap::new();
            for class in 0..count {
                for base in &self.order(class).classes[1..] {
                    derived.entry(*base).or_default().insert(class);
                }
            }
            Rc::new(derived)
        };
        known.get_or_insert_with(make).clone()
    }
}

/// What is walked on its own. Inner functions belong to the one around them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Module(usize),
    Function(Id),
}

/// Walk everything until nothing grows. The result has one entry for each unit.
pub fn solve<'a>(project: &Project<'a>) -> (Vec<(Unit, Found<'a>)>, State<'a>) {
    let mut state = State::default();
    let mut units: Vec<_> = (0..project.files.len()).map(Unit::Module).collect();
    let outer = (0..project.index.funcs.len()).filter(|id| project.index.funcs[*id].home == *id);
    units.extend(outer.map(Unit::Function));
    let mut found: Vec<Found> = units.iter().map(|_| Found::default()).collect();
    let mut open: Vec<usize> = (0..units.len()).collect();
    // Units that ever read a value.
    let mut readers: HashMap<Key, HashSet<usize>> = HashMap::new();
    let mut rounds = 0;
    loop {
        for &unit in &open {
            found[unit] = Walker::new(project, &state).run(units[unit]);
            for key in &found[unit].read {
                readers.entry(*key).or_default().insert(unit);
            }
        }
        rounds += 1;
        let mut grown = Vec::new();
        for &unit in &open {
            for (key, value) in &found[unit].given {
                let known = state.values.entry(*key).or_default();
                let mut next = known.clone().or(value.clone());
                if next == *known {
                    continue;
                }
                if rounds > MAX_ROUNDS {
                    // This cannot grow again.
                    next = Ty::Anything.into();
                }
                *known = next;
                grown.push(*key);
            }
        }
        if grown.iter().any(|key| matches!(key, Key::Bases(_))) {
            state.orders.take();
            state.derived.take();
        }
        if !grown.is_empty() {
            let units = grown.iter().filter_map(|key| readers.get(key)).flatten();
            open = units
                .copied()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            continue;
        }
        if state.is_complete {
            return (units.into_iter().zip(found).collect(), state);
        }
        let is_empty = |key: &Key| state.get(*key).is_none_or(Value::is_empty);
        let waits = |found: &Found| found.is_open || found.read.iter().any(is_empty);
        open = (0..units.len())
            .filter(|&unit| waits(&found[unit]))
            .collect();
        state.is_complete = true;
    }
}
