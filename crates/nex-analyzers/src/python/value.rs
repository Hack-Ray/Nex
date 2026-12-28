//! What an expression can be. Every way through the code counts, so a value is a set.
//!
//! An empty set means that nothing is known *yet*: [`super::solve`] repeats the walk until no
//! set grows any more. Operations on an empty set must therefore give an empty set.

use super::libraries::Db;
use super::modules::Module;
use super::text::Text;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// Index of a class or function in [`super::index::Index`].
pub type Id = usize;

/// Of more texts than that, a value has only the first ones in their order, so that it does not
/// matter which of them came first.
const MAX_TEXTS: usize = 16;
const MAX_TYPES: usize = 64;
const MAX_TUPLES: usize = 8;
/// Containers in containers.
const MAX_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ty {
    /// More than a value can hold. It stands alone.
    Anything,
    Unknown,
    /// More texts than the value has.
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
    Orm(super::orm::Orm),
    Module(Module),
    /// The import can mean any of these files, or a library with this name.
    Import(Rc<[Module]>, Rc<str>),
    /// A name that a file of the project should define, but does not.
    Lost(Rc<str>),
    /// The object can be in several files, as this text says.
    Unsure(Rc<str>),
    Class(Id, Own),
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
    /// What an annotation such as `Optional[X]` stands for, and the functions that a framework
    /// calls for it, as in `Annotated[X, Depends(f)]`.
    Alias(Rc<Value>, Rc<[Id]>),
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

/// Whether an object can be of a derived class, or a class can be a derived one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Own {
    /// It is `self` or `cls`.
    Yes,
    No,
    /// It is known where it was made.
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Receiver {
    /// The class through which the method was found.
    pub class: Id,
    pub own: Own,
    /// Only a derived class has the method.
    pub maybe: bool,
    /// The first parameter is the object or class itself, not an argument.
    pub is_bound: bool,
}

impl Receiver {
    /// An object of the class.
    pub fn of(class: Id, own: Own) -> Self {
        Self {
            class,
            own,
            maybe: false,
            is_bound: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Value(Vec<Ty>);

impl Ty {
    /// What it is in a test, if that is known.
    pub fn is_true(&self) -> Option<bool> {
        match self {
            Self::None => Some(false),
            Self::Text(text) if text.whole => Some(!text.value.is_empty()),
            Self::Tuple(all) => Some(!all.is_empty()),
            _ => None,
        }
    }

    /// Whether nothing shows what it is.
    pub fn is_vague(&self) -> bool {
        use Ty::{Anything, Bound, Lost, Unknown, Unsure};
        matches!(self, Anything | Unknown | Lost(_) | Unsure(_) | Bound(..))
    }

    /// The same, or it is something of a library, which can give any object.
    pub fn is_foreign(&self) -> bool {
        self.is_vague() || matches!(self, Self::External(_))
    }

    /// A number, a text or a container.
    pub fn is_data(&self) -> bool {
        use Ty::{Int, Many, ManyTexts, Map, Statement, Text, Tuple};
        matches!(
            self,
            Int(_) | Text(_) | Statement(_) | ManyTexts | Tuple(_) | Many(_) | Map(_)
        )
    }

    /// Of the project or a database.
    pub fn is_object(&self) -> bool {
        matches!(
            self,
            Self::Db(_) | Self::Orm(_) | Self::Instance(..) | Self::Class(..)
        )
    }
}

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

    pub fn alias(self, called: BTreeSet<Id>) -> Self {
        let value = self.flat();
        Ty::Alias(Rc::new(value), called.into_iter().collect()).into()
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
            Ty::Many(v) | Ty::Context(v) | Ty::Alias(v, _) | Ty::Lambda(v) => 1 + v.depth(),
            Ty::Map(entries) => 1 + entries.all().depth(),
            Ty::Bound(ty, _) => Self::from((**ty).clone()).depth(),
            _ => 0,
        };
        self.0.iter().map(one).max().unwrap_or(0)
    }

    /// Whatever is added again changes nothing, or [`super::solve`] would never end.
    pub fn add(&mut self, ty: Ty) {
        let is_text = |ty: &Ty| matches!(ty, Ty::Text(_) | Ty::Statement(_));
        if self.is_anything() {
            return;
        }
        let Err(at) = self.0.binary_search(&ty) else {
            return;
        };
        match &ty {
            Ty::Anything => return self.0 = vec![ty],
            Ty::Tuple(_) | Ty::Many(_) | Ty::Map(_) | Ty::Context(_) | Ty::Lambda(_) => {
                return self.add_container(ty);
            }
            _ => self.0.insert(at, ty),
        }
        if self.0.iter().filter(|ty| is_text(ty)).count() > MAX_TEXTS {
            let last = self.0.iter().rposition(is_text);
            last.map(|at| self.0.remove(at));
            self.insert(Ty::ManyTexts);
        }
        self.limit();
    }

    fn insert(&mut self, ty: Ty) {
        if let Err(at) = self.0.binary_search(&ty) {
            self.0.insert(at, ty);
        }
        self.limit();
    }

    fn limit(&mut self) {
        if self.0.len() > MAX_TYPES {
            self.0 = vec![Ty::Anything];
        }
    }

    /// Of each kind of container only one stays, which has the elements of all. Only tuples are
    /// kept apart, unless there are many.
    fn add_container(&mut self, ty: Ty) {
        let same = |one: &Ty| std::mem::discriminant(one) == std::mem::discriminant(&ty);
        if let Ty::Tuple(all) = &ty {
            let covers = |inner: &Rc<Self>| {
                all.iter()
                    .all(|v| (**inner).clone().or(v.clone()) == **inner)
            };
            if self
                .0
                .iter()
                .any(|known| matches!(known, Ty::Many(inner) if covers(inner)))
            {
                return;
            }
            if self.0.iter().filter(|one| same(one)).count() < MAX_TUPLES {
                return self.insert(ty);
            }
            let is_tuple = |ty: &Ty| matches!(ty, Ty::Tuple(_));
            let mut items: Self = all.iter().cloned().fold(Self::default(), Self::or);
            for known in self.0.iter().filter(|ty| is_tuple(ty)) {
                if let Ty::Tuple(all) = known {
                    items = all.iter().cloned().fold(items, Self::or);
                }
            }
            self.0.retain(|ty| !is_tuple(ty));
            return items.many().0.into_iter().for_each(|ty| self.add(ty));
        }
        let Some(at) = self.0.iter().position(same) else {
            self.insert(ty);
            return self.drop_covered();
        };
        let join = |a: &Rc<Self>, b: &Rc<Self>| (**a).clone().or((**b).clone());
        let joined = match (self.0.remove(at), ty) {
            (Ty::Many(a), Ty::Many(b)) => join(&a, &b).many(),
            (Ty::Context(a), Ty::Context(b)) => join(&a, &b).context(),
            (Ty::Lambda(a), Ty::Lambda(b)) => join(&a, &b).lambda(),
            (Ty::Map(a), Ty::Map(b)) => {
                let mut all = (*a).clone();
                for (key, value) in &b.named {
                    let old = all.named.entry(key.clone()).or_default();
                    *old = std::mem::take(old).or(value.clone());
                }
                all.rest = all.rest.or(b.rest.clone());
                Self::entries(all)
            }
            _ => Ty::Anything.into(),
        };
        joined.0.into_iter().for_each(|ty| self.insert(ty));
        self.drop_covered();
    }

    /// Tuples whose elements are all in the collection that is also there.
    fn drop_covered(&mut self) {
        let many = self.0.iter().find_map(|ty| match ty {
            Ty::Many(inner) => Some(inner.clone()),
            _ => None,
        });
        if let Some(inner) = many {
            let covers = |v: &Self| (*inner).clone().or(v.clone()) == *inner;
            self.0
                .retain(|ty| !matches!(ty, Ty::Tuple(all) if all.iter().all(covers)));
        }
    }

    fn is_anything(&self) -> bool {
        self.0.first() == Some(&Ty::Anything)
    }

    #[must_use]
    pub fn or(mut self, other: Self) -> Self {
        if self.0.is_empty() || other.is_anything() {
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

    /// Only what fits.
    #[must_use]
    pub fn only(&self, fits: impl Fn(&Ty) -> bool) -> Self {
        Self(self.0.iter().filter(|ty| fits(ty)).cloned().collect())
    }

    pub fn has(&self, ty: &Ty) -> bool {
        self.0.contains(ty)
    }

    /// Whether nothing or anything can be there.
    pub fn is_vague(&self) -> bool {
        self.has(&Ty::Unknown) || self.is_anything()
    }

    /// The union of what each of them becomes.
    pub fn each(&self, one: impl FnMut(&Ty) -> Self) -> Self {
        self.0.iter().map(one).fold(Self::default(), Self::or)
    }

    /// Without `None`, unless there is nothing else.
    pub fn some(&self) -> Self {
        let all = self.only(|ty| *ty != Ty::None);
        if all.is_empty() {
            self.clone()
        } else {
            all
        }
    }

    /// Whether it says more than that something is there.
    pub fn is_known(&self) -> bool {
        let vague = |ty: &Ty| ty.is_vague() || *ty == Ty::ManyTexts;
        !self.0.iter().any(vague) && self.0.iter().any(|ty| *ty != Ty::None)
    }

    /// `self`, seen from outside, is the object that it was called on.
    pub fn seen_from(&self, receiver: Option<(Id, Own)>) -> Self {
        let at = |own: &Id| receiver.unwrap_or((*own, Own::No));
        let one = |ty: &Ty| match ty {
            Ty::Instance(id, Own::Yes) => {
                let (class, own) = at(id);
                Ty::Instance(class, own)
            }
            Ty::Class(id, Own::Yes) => {
                let (class, own) = at(id);
                Ty::Class(class, own)
            }
            other => other.clone(),
        };
        self.0.iter().map(one).collect()
    }

    /// Whether it says nothing about what it is, or only that it is a text.
    pub fn is_blank(&self) -> bool {
        self.0.iter().all(|ty| match ty {
            Ty::Anything | Ty::Unknown | Ty::ManyTexts | Ty::None => true,
            Ty::Text(text) => !text.whole,
            _ => false,
        })
    }

    /// It can also be something else, which only matters for a text.
    pub fn incomplete(mut self) -> Self {
        if self.has_text() {
            self.add(Ty::Unknown);
        }
        self
    }

    fn has_text(&self) -> bool {
        self.0.iter().any(|ty| match ty {
            Ty::Text(text) | Ty::Statement(text) => text.whole,
            Ty::Tuple(all) => all.iter().any(Self::has_text),
            Ty::Many(v) | Ty::Lambda(v) | Ty::Context(v) => v.has_text(),
            Ty::Map(entries) => entries.all().has_text(),
            _ => false,
        })
    }

    /// Whether something in it is an object of the project or a database.
    pub fn has_object(&self) -> bool {
        self.0.iter().any(|ty| match ty {
            Ty::Tuple(all) => all.iter().any(Self::has_object),
            Ty::Many(v) | Ty::Lambda(v) | Ty::Context(v) | Ty::Alias(v, _) => v.has_object(),
            Ty::Map(entries) => entries.all().has_object(),
            other => other.is_object(),
        })
    }

    /// Whether something in it belongs to the project.
    pub fn has_ours(&self) -> bool {
        self.0.iter().any(|ty| match ty {
            Ty::Tuple(all) => all.iter().any(Self::has_ours),
            Ty::Many(v) | Ty::Lambda(v) | Ty::Context(v) | Ty::Alias(v, _) => v.has_ours(),
            Ty::Map(entries) => entries.all().has_ours(),
            Ty::Function(_) | Ty::Method(..) | Ty::Class(..) | Ty::Instance(..) => true,
            _ => false,
        })
    }

    /// It has texts that nobody can list, for example because each round of a loop adds one.
    pub fn without_end(&self) -> Self {
        let mut value = self.only(|ty| !matches!(ty, Ty::Text(_) | Ty::Statement(_)));
        value.add(Ty::ManyTexts);
        value
    }

    pub fn text_length(&self) -> usize {
        let length = |ty: &Ty| match ty {
            Ty::Text(text) | Ty::Statement(text) => text.value.len(),
            _ => 0,
        };
        self.0.iter().map(length).sum()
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
