//! What an expression can be. Every way through the code counts, so a value is a set.
//!
//! An empty set means that nothing is known *yet*: [`super::solve`] repeats the walk until no
//! set grows any more. Operations on an empty set must therefore give an empty set.

use super::libraries::Db;
use super::modules::Module;
use super::text::Text;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Index of a class or function in [`super::index::Index`].
pub type Id = usize;

/// With more texts than that, a value counts as unknown.
const MAX_TEXTS: usize = 16;
const MAX_TYPES: usize = 64;
/// Containers in containers.
const MAX_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ty {
    Unknown,
    /// Too many texts to follow.
    ManyTexts,
    None,
    /// Something that has neither to do with a database nor with the code of the project, for
    /// example a number.
    Other,
    Int(i64),
    Text(Rc<Text>),
    /// `text()` of SQLAlchemy.
    Statement(Rc<Text>),
    /// Something of a library by the way to it: `flask.request.args.get()`
    External(Rc<str>),
    Db(Db),
    Module(Module),
    /// The import can mean any of these files, or a library with this name.
    Import(Rc<[Module]>, Rc<str>),
    /// A name that a file of the project should define, but does not.
    Lost(Rc<str>),
    /// The object can be in several files, as this text says.
    Unsure(Rc<str>),
    Class(Id),
    Instance(Id, Own),
    Function(Id),
    Method(Id, Receiver),
    /// A method of anything else, by its name.
    Bound(Rc<Ty>, Rc<str>),
    Tuple(Rc<[Value]>),
    /// A collection or iterator of these.
    Many(Rc<Value>),
    Map(Rc<Entries>),
    /// A function without a name that returns this.
    Lambda(Rc<Value>),
    /// `super()` in a class.
    Super(Id),
    /// `with` gives this value.
    Context(Rc<Value>),
    /// What an annotation such as `Optional[X]` stands for.
    Alias(Rc<Value>),
}

/// Of a dictionary.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entries {
    /// By a constant key.
    pub named: BTreeMap<Rc<str>, Value>,
    /// Values of any other key.
    pub rest: Value,
}

impl Entries {
    pub fn all(&self) -> Value {
        self.named
            .values()
            .cloned()
            .fold(self.rest.clone(), Value::or)
    }
}

/// Whether an object is `self`, which can be of a derived class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Own {
    Yes,
    No,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Receiver {
    /// The class through which the method was found.
    pub class: Id,
    /// Only a derived class has the method.
    pub maybe: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Value(Vec<Ty>);

impl From<Ty> for Value {
    fn from(ty: Ty) -> Self {
        Self(vec![ty])
    }
}

impl From<Text> for Value {
    fn from(text: Text) -> Self {
        Ty::Text(Rc::new(text)).into()
    }
}

impl From<Db> for Value {
    fn from(db: Db) -> Self {
        Ty::Db(db).into()
    }
}

impl FromIterator<Ty> for Value {
    fn from_iter<T: IntoIterator<Item = Ty>>(all: T) -> Self {
        let mut value = Self::default();
        all.into_iter().for_each(|ty| value.add(ty));
        value
    }
}

impl Value {
    pub fn unknown() -> Self {
        Ty::Unknown.into()
    }

    pub fn other() -> Self {
        Ty::Other.into()
    }

    pub fn external(path: impl Into<Rc<str>>) -> Self {
        Ty::External(path.into()).into()
    }

    pub fn many(self) -> Self {
        self.wrap(Ty::Many)
    }

    /// A dictionary with these values.
    pub fn map(self) -> Self {
        Self::entries(Entries {
            rest: self,
            ..Entries::default()
        })
    }

    pub fn entries(entries: Entries) -> Self {
        match entries.all().depth() >= MAX_DEPTH {
            true => Self::unknown(),
            false => Ty::Map(Rc::new(entries)).into(),
        }
    }

    pub fn lambda(self) -> Self {
        self.wrap(Ty::Lambda)
    }

    pub fn context(self) -> Self {
        self.wrap(Ty::Context)
    }

    pub fn alias(self) -> Self {
        self.wrap(Ty::Alias)
    }

    fn wrap(self, with: fn(Rc<Self>) -> Ty) -> Self {
        match self.depth() >= MAX_DEPTH {
            true => Self::unknown(),
            false => with(Rc::new(self)).into(),
        }
    }

    pub fn tuple(all: Vec<Self>) -> Self {
        // Not known yet, like its parts.
        if all.iter().any(Self::is_empty) {
            return Self::default();
        }
        match all.iter().any(|v| v.depth() >= MAX_DEPTH) || all.len() > MAX_TYPES {
            true => all
                .into_iter()
                .fold(Self::default(), Self::or)
                .flat()
                .many(),
            false => Ty::Tuple(all.into()).into(),
        }
    }

    /// Without containers that are too deep to go into another one.
    fn flat(self) -> Self {
        let is_flat = self.depth() < MAX_DEPTH;
        if is_flat {
            self
        } else {
            Self::unknown()
        }
    }

    fn depth(&self) -> usize {
        let one = |ty: &Ty| match ty {
            Ty::Tuple(all) => 1 + all.iter().map(Self::depth).max().unwrap_or(0),
            Ty::Many(v) | Ty::Context(v) | Ty::Alias(v) | Ty::Lambda(v) => 1 + v.depth(),
            Ty::Map(entries) => 1 + entries.all().depth(),
            Ty::Bound(ty, _) => Self::from((**ty).clone()).depth(),
            _ => 0,
        };
        self.0.iter().map(one).max().unwrap_or(0)
    }

    pub fn add(&mut self, ty: Ty) {
        let is_text = |ty: &Ty| matches!(ty, Ty::Text(_) | Ty::Statement(_));
        if is_text(&ty) && self.0.contains(&Ty::ManyTexts) {
            return;
        }
        let Err(at) = self.0.binary_search(&ty) else {
            return;
        };
        let text = is_text(&ty);
        let marks = ty == Ty::ManyTexts;
        self.0.insert(at, ty);
        if marks || (text && self.0.iter().filter(|ty| is_text(ty)).count() > MAX_TEXTS) {
            self.0.retain(|ty| !is_text(ty) && *ty != Ty::ManyTexts);
            self.add_mark(Ty::ManyTexts);
        }
        if self.0.len() > MAX_TYPES {
            self.0 = vec![Ty::Unknown];
        }
    }

    fn add_mark(&mut self, ty: Ty) {
        if let Err(at) = self.0.binary_search(&ty) {
            self.0.insert(at, ty);
        }
    }

    #[must_use]
    pub fn or(mut self, other: Self) -> Self {
        if self.0.is_empty() {
            return other;
        }
        other.0.into_iter().for_each(|ty| self.add(ty));
        self
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Ty> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has(&self, ty: &Ty) -> bool {
        self.0.contains(ty)
    }

    /// The union of what each of them becomes.
    pub fn each(&self, one: impl FnMut(&Ty) -> Self) -> Self {
        self.0.iter().map(one).fold(Self::default(), Self::or)
    }

    /// Without `None`, unless there is nothing else.
    pub fn some(&self) -> Self {
        let all: Vec<_> = self
            .0
            .iter()
            .filter(|ty| **ty != Ty::None)
            .cloned()
            .collect();
        if all.is_empty() {
            self.clone()
        } else {
            Self(all)
        }
    }

    /// Whether it says more than that something is there.
    pub fn is_known(&self) -> bool {
        let vague = |ty: &Ty| {
            matches!(
                ty,
                Ty::Unknown | Ty::ManyTexts | Ty::Lost(_) | Ty::Unsure(_) | Ty::Bound(..)
            )
        };
        !self.0.iter().any(vague) && self.0.iter().any(|ty| *ty != Ty::None)
    }

    /// `self`, seen from outside, is an object of the class that it was called on.
    pub fn seen_from(&self, class: Option<Id>) -> Self {
        let one = |ty: &Ty| match ty {
            Ty::Instance(own, Own::Yes) => Ty::Instance(class.unwrap_or(*own), Own::No),
            other => other.clone(),
        };
        self.0.iter().map(one).collect()
    }

    /// All texts that it can be, and whether there are others.
    pub fn texts(&self) -> (Vec<Rc<Text>>, bool) {
        let mut open = self.0.iter().all(|ty| *ty == Ty::None) && !self.0.is_empty();
        let mut texts = Vec::new();
        for ty in &self.0 {
            match ty {
                Ty::Text(text) | Ty::Statement(text) if text.whole => texts.push(text.clone()),
                Ty::None => {}
                _ => open = true,
            }
        }
        (texts, open)
    }
}
