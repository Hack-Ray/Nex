//! Values that code in one place gives to code in another: of modules, attributes and
//! functions. Every module and every function is walked once, and again as long as a value
//! that it read has grown. The result does not depend on the order of the files.

use super::index::Index;
use super::modules::{Import, Modules};
use super::source::File;
use super::value::{Id, Ty, Value};
use super::walk::{Found, Walker};
use ruff_python_ast::Stmt;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Much more than any chain of values needs. What still grows then counts as unknown.
const MAX_ROUNDS: usize = 60;
/// Of one class. What more of them would give counts as unknown.
const MAX_BASES: usize = 100;
/// In a key, any class.
pub const ANY: Id = Id::MAX;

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
    /// An attribute that the body of a class sets.
    Attribute(Id, &'a str),
    /// An attribute that other code sets, in the class or in its objects.
    Field(Id, &'a str),
    /// The bases of a class, as a tuple.
    Bases(Id),
    Return(Id),
    /// What callers give for a parameter without a known type.
    Parameter(Id, &'a str),
    /// Something calls the function.
    Called(Id),
    /// The annotation of a name in a file.
    GlobalType(usize, &'a str),
    /// The annotation of an attribute, in the body of the class or in a method.
    Type(Id, &'a str),
}

impl Key<'_> {
    /// The same of any class.
    fn of_any(self) -> Option<Self> {
        match self {
            Self::Attribute(_, name) => Some(Self::Attribute(ANY, name)),
            Self::Field(_, name) => Some(Self::Field(ANY, name)),
            Self::Type(_, name) => Some(Self::Type(ANY, name)),
            Self::Bases(_) => Some(Self::Bases(ANY)),
            _ => None,
        }
    }
}

/// Classes in the order in which Python looks for an attribute, and bases that are not in
/// the project.
#[derive(Default)]
pub struct Order {
    pub classes: Vec<Id>,
    pub foreign: Vec<Ty>,
    /// The first class has several bases in the project.
    pub is_joined: bool,
    /// One of the classes has.
    is_wide: bool,
}

/// Classes whose attributes an object can have instead of those of its known class, because
/// it can be of a derived class.
pub struct Family {
    /// Python looks there first.
    pub before: BTreeSet<Id>,
    pub after: BTreeSet<Id>,
}

/// How all classes are derived from each other.
#[derive(Default)]
struct Hierarchy {
    orders: Vec<Rc<Order>>,
    /// For each class those that are derived from it.
    derived: Vec<Vec<Id>>,
    families: RefCell<HashMap<Id, Rc<Family>>>,
}

/// What a missing value means. Each stage starts when no value grows any more, so that nothing
/// counts as unknown that something else still shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// It can still come.
    #[default]
    Values,
    /// All bases are known, and what a class does not have only they or its types can say.
    Classes,
    /// An annotation is all that there is to know.
    Annotations,
    /// It never comes.
    Complete,
}

#[derive(Default)]
pub struct State<'a> {
    values: HashMap<Key<'a>, Value>,
    pub stage: Stage,
    /// The classes that have an attribute or method, by its name.
    having: HashMap<&'a str, BTreeSet<Id>>,
    /// The number of classes.
    count: usize,
    hierarchy: OnceCell<Hierarchy>,
}

impl<'a> State<'a> {
    pub fn is_complete(&self) -> bool {
        self.stage == Stage::Complete
    }

    pub fn get(&self, key: Key<'a>) -> Option<&Value> {
        self.values.get(&key)
    }

    pub fn order(&self, class: Id) -> Rc<Order> {
        self.hierarchy().orders[class].clone()
    }

    pub fn derived(&self, class: Id) -> &[Id] {
        &self.hierarchy().derived[class]
    }

    pub fn having(&self, name: &str) -> Option<&BTreeSet<Id>> {
        self.having.get(name)
    }

    pub fn family(&self, class: Id) -> Rc<Family> {
        let hierarchy = self.hierarchy();
        if let Some(known) = hierarchy.families.borrow().get(&class) {
            return known.clone();
        }
        let own: HashSet<_> = hierarchy.orders[class].classes.iter().collect();
        let (mut before, mut after) = (BTreeSet::new(), BTreeSet::new());
        for derived in &hierarchy.derived[class] {
            before.insert(*derived);
            // Otherwise all others are derived too.
            if !hierarchy.orders[*derived].is_wide {
                continue;
            }
            let mut all = hierarchy.orders[*derived].classes.iter();
            before.extend(all.by_ref().take_while(|c| **c != class).copied());
            after.extend(all.filter(|c| !own.contains(c)).copied());
        }
        let family = Rc::new(Family { before, after });
        let mut known = hierarchy.families.borrow_mut();
        known.insert(class, family.clone());
        family
    }

    /// Whether every class with the same methods is one of these.
    pub fn is_protocol(&self, class: Id) -> bool {
        let names = ["typing.Protocol", "typing_extensions.Protocol"];
        let (_, foreign) = self.bases(class);
        foreign.iter().any(|ty| match ty {
            Ty::External(path) => names.contains(&path.trim_end_matches("[]")),
            _ => false,
        })
    }

    /// Those in the project and all others.
    fn bases(&self, class: Id) -> (Vec<Id>, Vec<Ty>) {
        let (mut own, mut foreign) = (Vec::new(), Vec::new());
        for ty in self
            .get(Key::Bases(class))
            .into_iter()
            .flat_map(Value::iter)
        {
            let Ty::Tuple(all) = ty else {
                foreign.push(Ty::Unknown);
                continue;
            };
            for base in all.iter().flat_map(Value::iter) {
                match base {
                    // A class that contains itself is not valid.
                    Ty::Class(id, _) if *id == class => {}
                    Ty::Class(id, _) => own.push(*id),
                    other => foreign.push(other.clone()),
                }
            }
        }
        (own, foreign)
    }

    fn hierarchy(&self) -> &Hierarchy {
        self.hierarchy.get_or_init(|| {
            let all = (0..self.count).map(|class| self.bases(class));
            Hierarchy::new(all.collect())
        })
    }
}

impl Hierarchy {
    /// Bases come before the classes that are derived from them.
    fn new(mut bases: Vec<(Vec<Id>, Vec<Ty>)>) -> Self {
        let count = bases.len();
        let mut users = vec![Vec::new(); count];
        for (class, (own, _)) in bases.iter().enumerate() {
            own.iter().for_each(|base| users[*base].push(class));
        }
        let open: Vec<_> = bases.iter().map(|(own, _)| own.len()).collect();
        let mut sorted = peel(open, |class| &users[class]);
        if sorted.len() < count {
            // Some contain each other, in different branches for example. Those and what
            // connects them are left when nothing can be taken away from either end.
            let mut is_done = vec![false; count];
            sorted.iter().for_each(|class| is_done[*class] = true);
            let open: Vec<_> = users.iter().map(Vec::len).collect();
            let ends = peel(open, |class| &bases[class].0);
            ends.iter().for_each(|class| is_done[*class] = true);
            for class in (0..count).filter(|class| !is_done[*class]) {
                let (own, foreign) = &mut bases[class];
                own.retain(|base| is_done[*base]);
                foreign.push(Ty::Unknown);
                sorted.push(class);
            }
            sorted.extend(ends.into_iter().rev());
        }
        let mut orders: Vec<_> = (0..count).map(|_| Rc::default()).collect();
        let mut derived = vec![Vec::new(); count];
        let mut has_order = vec![false; count];
        for class in sorted {
            if std::mem::replace(&mut has_order[class], true) {
                continue;
            }
            let order = Order::new(class, &bases[class], &orders);
            let all = order.classes[1..].iter();
            all.for_each(|base| derived[*base].push(class));
            orders[class] = Rc::new(order);
        }
        Self {
            orders,
            derived,
            families: RefCell::default(),
        }
    }
}

/// Take away what has nothing open, again and again.
fn peel<'v>(mut open: Vec<usize>, next: impl Fn(Id) -> &'v Vec<Id>) -> Vec<Id> {
    let mut sorted: Vec<_> = (0..open.len()).filter(|id| open[*id] == 0).collect();
    let mut at = 0;
    while let Some(&id) = sorted.get(at) {
        at += 1;
        for &next in next(id) {
            open[next] -= 1;
            if open[next] == 0 {
                sorted.push(next);
            }
        }
    }
    sorted
}

impl Order {
    fn new(class: Id, (own, foreign): &(Vec<Id>, Vec<Ty>), orders: &[Rc<Self>]) -> Self {
        let inner = || own.iter().map(|base| &orders[*base]);
        let mut seen = HashSet::from([class]);
        // The common base of two bases comes after both.
        let all = inner().flat_map(|order| order.classes.iter().copied());
        let mut classes: Vec<_> = all.collect();
        classes.reverse();
        classes.retain(|base| seen.insert(*base));
        classes.push(class);
        classes.reverse();
        let mut seen = BTreeSet::new();
        let all = foreign.iter().chain(inner().flat_map(|o| &o.foreign));
        let mut foreign: Vec<_> = all.filter(|ty| seen.insert(*ty)).cloned().collect();
        if classes.len() > MAX_BASES || foreign.len() > MAX_BASES {
            classes.truncate(MAX_BASES);
            foreign.truncate(MAX_BASES);
            foreign.push(Ty::Unknown);
        }
        Self {
            classes,
            foreign,
            is_joined: own.len() > 1,
            is_wide: own.len() > 1 || inner().any(|order| order.is_wide),
        }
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
    let mut state = State {
        count: project.index.classes.len(),
        ..State::default()
    };
    for (id, class) in project.index.classes.iter().enumerate() {
        for name in class
            .methods
            .keys()
            .chain(&class.own)
            .chain(&class.declared)
        {
            state.having.entry(name).or_default().insert(id);
        }
    }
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
                if rounds > MAX_ROUNDS && known.is_vague() {
                    continue;
                }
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
                if let Key::Attribute(class, name) | Key::Field(class, name) = key {
                    state.having.entry(name).or_default().insert(*class);
                }
            }
        }
        if grown.iter().any(|key| matches!(key, Key::Bases(_))) {
            state.hierarchy.take();
        }

        let any: HashSet<_> = grown.iter().filter_map(|key| key.of_any()).collect();
        let next = grown.iter().chain(&any).filter_map(|key| readers.get(key));
        let mut next: BTreeSet<_> = next.flatten().copied().collect();
        // Whatever has no value by then is not worth to wait for.
        if state.stage == Stage::Complete || (!next.is_empty() && rounds < MAX_ROUNDS) {
            if next.is_empty() {
                return (units.into_iter().zip(found).collect(), state);
            }
            open = next.into_iter().collect();
            continue;
        }
        let is_empty =
            |key: &Key| key.of_any() != Some(*key) && state.get(*key).is_none_or(Value::is_empty);
        let waits = |found: &Found| found.is_open || found.read.iter().any(is_empty);
        next.extend((0..units.len()).filter(|&unit| waits(&found[unit])));
        open = next.into_iter().collect();
        state.stage = match state.stage {
            _ if rounds >= MAX_ROUNDS => Stage::Complete,
            Stage::Values => Stage::Classes,
            Stage::Classes => Stage::Annotations,
            _ => Stage::Complete,
        };
    }
}
