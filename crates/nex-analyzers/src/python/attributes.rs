//! Attributes and methods of classes in the project. An object can be of a class that is
//! derived from the one that the code shows, so what those classes have counts too.

use super::calls::Arguments;
use super::eval::external;
use super::libraries::{self, Db};
use super::solve::{Key, Stage, ANY};
use super::value::{Id, Own, Receiver, Ty, Value};
use super::walk::Walker;
use std::collections::HashSet;
use std::rc::Rc;

/// Stands for all attributes of a class, when code sets one with a name that is not constant.
const ALL: &str = "*";
/// A walk depends on each class where it looks for an attribute, or on all when there are more.
const MAX_WATCHED: usize = 8;
/// With more derived classes that have the attribute, it can be anything else too.
pub const MAX_OTHERS: usize = 200;

/// What classes have for a name, where the first one wins.
#[derive(Default)]
struct Held {
    value: Value,
    /// What a type says when nothing sets a value.
    declared: Value,
    methods: Option<Value>,
    /// The class that hides all after it.
    holder: Option<Id>,
}

impl<'a> Walker<'_, 'a> {
    /// A method that the class or one of its bases defines.
    pub fn find(&mut self, class: Id, own: Own, name: &str) -> Option<Value> {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let receiver = Receiver::of(class, own);
        let mut all = order.classes.iter();
        all.find_map(|c| self.methods_of(*c, name, receiver))
    }

    fn read_bases(&mut self, classes: &[Id]) {
        for class in classes {
            let key = Key::Bases(*class);
            self.found.is_open |= self.state.get(key).is_none_or(Value::is_empty);
        }
        match classes.len() > MAX_WATCHED {
            true => drop(self.found.read.insert(Key::Bases(ANY))),
            false => {
                let keys = classes.iter().map(|class| Key::Bases(*class));
                self.found.read.extend(keys);
            }
        }
    }

    /// `receiver` has the class that was asked.
    fn methods_of(&self, class: Id, name: &str, receiver: Receiver) -> Option<Value> {
        let index = &self.project.index;
        let all = index.classes[class].methods.get(name)?;
        let real = all
            .iter()
            .filter(|id| !index.funcs[**id].is_decorated(&["overload", "setter"]));
        let bind = |id: &Id| {
            let func = &index.funcs[*id];
            let is_static = func.is_decorated(&["staticmethod"]) || func.node.name == *"__new__";
            let is_bound = match func.is_decorated(&["classmethod"]) {
                true => true,
                false => receiver.is_bound && !is_static,
            };
            Ty::Method(
                *id,
                Receiver {
                    is_bound,
                    ..receiver
                },
            )
        };
        let found: Value = real.map(bind).collect();
        (!found.is_empty()).then_some(found)
    }

    /// Classes that have the attribute and can replace what `holder` has when the known class
    /// of an object is `class`.
    fn others(&mut self, (class, own): (Id, Own), name: &str, holder: Option<Id>) -> Vec<Id> {
        if own == Own::Exact {
            return Vec::new();
        }
        self.found.read.insert(Key::Bases(ANY));
        let family = self.state.family(class);
        let Some(having) = self.state.having(name) else {
            return Vec::new();
        };
        let after = family.after.iter().filter(|_| holder != Some(class));
        let family = family.before.iter().chain(after);
        let all = family.filter(|class| having.contains(class));
        all.take(MAX_OTHERS + 1).copied().collect()
    }

    /// Methods that run instead of this one when the object is of a derived class.
    pub fn overrides(&mut self, id: Id, receiver: Receiver) -> Vec<Ty> {
        let func = &self.project.index.funcs[id];
        if receiver.maybe {
            return Vec::new();
        }
        let own = (receiver.class, receiver.own);
        let others = self.others(own, &func.node.name, func.class);
        let methods = others.into_iter().filter_map(|class| {
            let receiver = Receiver {
                class,
                own: Own::No,
                ..receiver
            };
            self.methods_of(class, &func.node.name, receiver)
        });
        let methods = methods.flat_map(|methods| methods.iter().cloned().collect::<Vec<_>>());
        methods.collect()
    }

    /// Add what the body of the class gives to the attribute. The result is whether that hides
    /// what its bases have. `None` stands for something that they may know better.
    fn values_of(&self, class: Id, name: &'a str, held: &mut Held) -> bool {
        let get = |key| self.state.get(key).cloned().unwrap_or_default();
        let known = get(Key::Attribute(class, name));
        let index = &self.project.index.classes[class];
        let is_sure = index.own.contains(name) && (known.is_empty() || !known.is_blank());
        let has_only_type = index.declared.contains(name);
        let place = match has_only_type && known.is_blank() {
            true => &mut held.declared,
            false => &mut held.value,
        };
        *place = std::mem::take(place).or(known);
        is_sure
    }

    fn hold(&mut self, classes: &[Id], name: &'a str, receiver: Receiver) -> Held {
        let index = &self.project.index;
        let mut held = Held::default();
        let having = self.state.having(name);
        let has = |class: &&Id| having.is_some_and(|all| all.contains(class));
        for &class in classes.iter().filter(has) {
            if let Some(methods) = self.methods_of(class, name, receiver) {
                held.methods = Some(methods);
                held.holder = Some(class);
                break;
            }
            if self.values_of(class, name, &mut held) {
                held.holder = Some(class);
                break;
            }
        }
        // Nothing can hide a property.
        let is_property = |ty: &Ty| match ty {
            Ty::Method(id, _) => index.funcs[*id].is_property() && !index.funcs[*id].is_cached(),
            _ => false,
        };
        let mut methods = held.methods.iter().flat_map(Value::iter);
        if !methods.any(is_property) {
            held.value = self.fields_of(classes, name).or(held.value);
        }
        self.watch(classes, name);
        held
    }

    fn fields_of(&self, classes: &[Id], name: &'a str) -> Value {
        let all = classes.iter().map(|class| Key::Field(*class, name));
        let all = all.filter_map(|key| self.state.get(key)).cloned();
        all.fold(Value::default(), Value::or)
    }

    fn watch(&mut self, classes: &[Id], name: &'a str) {
        let mut read = |class| {
            let keys = [
                Key::Attribute(class, name),
                Key::Field(class, name),
                Key::Field(class, ALL),
            ];
            self.found.read.extend(keys);
        };
        match classes.len() > MAX_WATCHED {
            true => read(ANY),
            false => classes.iter().copied().for_each(read),
        }
    }

    /// Whether a base of the class is not known yet, so that it may have what is missing.
    pub fn is_early(&self, class: Id) -> bool {
        let order = self.state.order(class);
        let is_open = |class: &Id| {
            let bases = self.state.get(Key::Bases(*class));
            bases.is_none_or(Value::is_empty)
        };
        self.state.stage < Stage::Classes && order.classes.iter().any(is_open)
    }

    /// The annotation that the first of the classes has for the attribute.
    fn type_of(&mut self, classes: &[Id], name: &'a str) -> Option<Value> {
        let index = &self.project.index;
        let mut classes = classes.iter();
        let class = classes.find(|class| index.classes[**class].typed.contains(name))?;
        let key = Key::Type(*class, name);
        self.found.read.insert(key);
        Some(self.state.get(key).cloned().unwrap_or_default())
    }

    /// Whether an object of another class can stand for one of this class.
    fn has_family(&self, class: Id, own: Own) -> bool {
        own != Own::Exact && !self.state.derived(class).is_empty()
    }

    pub fn of_class(
        &mut self,
        (class, own): (Id, Own),
        name: &'a str,
        is_object: bool,
        line: u32,
    ) -> Value {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let receiver = Receiver {
            is_bound: is_object,
            ..Receiver::of(class, own)
        };
        let mut held = self.hold(&order.classes, name, receiver);
        let others = self.others((class, own), name, held.holder);
        let has_family = self.has_family(class, own);
        if has_family {
            self.watch(&[ANY], name);
        }
        for &class in &others {
            let receiver = Receiver {
                class,
                own: Own::No,
                maybe: true,
                ..receiver
            };
            let methods = self.methods_of(class, name, receiver);
            // The report has those that replace a method.
            if let Some(methods) = methods.filter(|_| held.methods.is_none()) {
                let value = self.maybe_property(methods, is_object, line);
                held.value = held.value.or(value);
            }
            self.values_of(class, name, &mut held);
        }
        held.value = held.value.or(self.fields_of(&others, name));
        if others.len() > MAX_OTHERS {
            held.value.add(Ty::Unknown);
        }
        let mut value = held.value;
        if has_family {
            value = value.some();
        }
        if let Some(methods) = held.methods {
            let is_stub = |ty: &Ty| match ty {
                Ty::Method(id, _) => self.project.index.funcs[*id].is_stub(),
                _ => false,
            };
            let is_replaced = !value.is_blank() && methods.iter().all(is_stub);
            let more = self.maybe_property(methods, is_object, line);
            if !(is_replaced && more.is_blank()) {
                value = value.or(more);
            }
        }
        let annotation = match self.type_of(&order.classes, name) {
            // It decides what an object of a library is.
            Some(annotation) if annotation.is_empty() && self.state.stage < Stage::Classes => {
                self.found.is_open = true;
                return Value::default();
            }
            annotation => annotation.unwrap_or_default(),
        };
        // A derived class can give more than `None`.
        let is_none = has_family && value.iter().all(|ty| *ty == Ty::None);
        if value.is_empty() || is_none {
            self.found.is_open = true;
            // Something sets it, but nobody knows yet to what.
            let is_set = || {
                let all = order.classes.iter().chain(&others);
                all.map(|class| Key::Field(*class, name))
                    .any(|key| self.state.get(key).is_some())
            };
            let stage = match value.is_empty() && is_set() {
                true if annotation.has_object() => Stage::Annotations,
                true => Stage::Complete,
                false => Stage::Classes,
            };
            if self.state.stage < stage {
                return Value::default();
            }
            value = value.or(held.declared);
        }
        if annotation.has_object() {
            value = self.refine(annotation, value);
        }
        if value.is_empty() {
            return self.of_foreign((class, own), name, is_object, line);
        }
        // Any class can stand for a protocol, and any name for one that is not constant.
        let is_open = own != Own::Exact && self.state.is_protocol(class)
            || !self.others((class, own), ALL, None).is_empty()
            || self.is_open(order.classes.iter().chain(&others), name);
        match is_open || self.is_double(class) {
            true => value.incomplete(),
            false => value,
        }
    }

    /// Whether the class only stands for another one in a test. It does not show what the
    /// program itself has.
    pub fn is_double(&self, class: Id) -> bool {
        let file = self.project.index.classes[class].file;
        self.project.files[file].is_test && !self.source.is_test
    }

    /// Whether something that the program does not show can set the attribute.
    fn is_open<'c>(&self, mut classes: impl Iterator<Item = &'c Id>, name: &str) -> bool {
        let has = |name, class| {
            self.state
                .having(name)
                .is_some_and(|all| all.contains(class))
        };
        classes.any(|class| {
            let is_field = || self.project.index.classes[*class].fields.contains(&name);
            has(ALL, class) || (has(name, class) && is_field() && self.has_fields(*class))
        })
    }

    /// Whether something makes a constructor from the attributes that have a type.
    fn has_fields(&self, class: Id) -> bool {
        let order = self.state.order(class);
        let mut foreign = order.foreign.iter();
        self.project.index.classes[class].is_decorated
            || foreign.any(|ty| match ty {
                Ty::External(path) => !libraries::is_plain_base(path),
                Ty::Other => false,
                _ => true,
            })
    }

    /// `Class(...)` without `__init__`, or `replace()`.
    pub fn set_fields(&mut self, class: Id, arguments: &Arguments<'a>) {
        if arguments.values().next().is_none() {
            return;
        }
        let order = self.state.order(class);
        let mut fields: Vec<&str> = Vec::new();
        for &class in order.classes.iter().rev() {
            if self.has_fields(class) {
                fields.extend(&self.project.index.classes[class].fields);
            }
        }
        let mut seen = HashSet::new();
        fields.retain(|name| seen.insert(*name));
        let mut positions = fields.iter().copied();
        for (name, value, _) in arguments.values() {
            let name = match name {
                None => positions.next(),
                Some(name) => seen.contains(name).then_some(*name),
            };
            let is_known = |ty: &Ty| ty.is_vague() || !Value::from(ty.clone()).is_blank();
            let known = value.only(is_known);
            if let Some(name) = name.filter(|_| !known.is_empty()) {
                self.give(Key::Field(class, name), known.seen_from(None));
            }
        }
    }

    /// Code sets attributes whose names are not constant.
    pub fn forget_attributes(&mut self, object: &Value) {
        for ty in object.iter() {
            if let Ty::Instance(class, _) | Ty::Class(class, _) = ty {
                self.give(Key::Field(*class, ALL), Value::unknown());
            }
        }
    }

    /// What no class of the project has.
    fn of_foreign(
        &mut self,
        (class, own): (Id, Own),
        name: &'a str,
        is_object: bool,
        line: u32,
    ) -> Value {
        let order = self.state.order(class);
        let mut value = Value::default();
        let has_getter = order.classes.iter().any(|c| {
            self.project.index.classes[*c]
                .methods
                .contains_key("__getattr__")
        });
        let mut unknown = has_getter || order.foreign.is_empty();
        for foreign in &order.foreign {
            match foreign {
                Ty::External(path) => {
                    if matches!(
                        &**path,
                        "django.db.models.Model" | "django.db.models.base.Model"
                    ) {
                        let manager = Ty::Orm(super::orm::Orm::Manager(class));
                        match (is_object, name) {
                            (false, "objects" | "_default_manager" | "_base_manager") => {
                                return manager.into()
                            }
                            (true, "save" | "asave" | "delete" | "adelete" | "refresh_from_db") => {
                                return Ty::Bound(Rc::new(manager), name.into()).into();
                            }
                            _ => {}
                        }
                    }
                    let is_connection =
                        matches!(libraries::instance(path), Some(Db::Connection(_)));
                    let object = Ty::Instance(class, own);
                    let more = match name {
                        "connect" if is_connection && !is_object => Value::from(object).lambda(),
                        // Methods of `NamedTuple` and pydantic that copy an object.
                        "_replace" | "model_copy" if is_object => {
                            Ty::Bound(Rc::new(object), name.into()).into()
                        }
                        _ if is_object => self.of_library(&format!("{path}()"), name, line),
                        _ => self.of_library(path, name, line),
                    };
                    value = value.or(more);
                }
                Ty::Other => {}
                _ => unknown = true,
            }
        }
        if unknown || value.is_empty() {
            value.add(Ty::Bound(Rc::new(Ty::Unknown), name.into()));
        }
        value
    }

    /// An attribute that a class of a library gives to a class of the project.
    fn of_library(&mut self, path: &str, name: &'a str, line: u32) -> Value {
        if let Some(db) = libraries::instance(path.trim_end_matches("()")) {
            return self.attribute(&db.into(), name, line);
        }
        let is_model = path.starts_with("django.") && path.contains(".models.");
        match name {
            "objects" | "_default_manager" | "_base_manager" if is_model => {
                Value::external("django.db.models.Manager")
            }
            _ if is_model && !path.contains("Manager") => {
                Value::external(format!("django.db.models.Model.{name}"))
            }
            _ => external(path, &format!(".{name}")),
        }
    }

    /// `super().name`
    pub fn of_base(&mut self, class: Id, name: &'a str, line: u32) -> Value {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let receiver = Receiver::of(class, Own::Exact);
        let held = self.hold(&order.classes[1..], name, receiver);
        let mut value = held.value.or(held.declared);
        if let Some(methods) = held.methods {
            value = value.or(self.maybe_property(methods, true, line));
        }
        if !value.is_empty() {
            return match self.is_open(order.classes[1..].iter(), name) {
                true => value.incomplete(),
                false => value,
            };
        }
        self.found.is_open = true;
        if self.state.stage < Stage::Classes {
            return value;
        }
        if name == "__new__" {
            return Value::from(Ty::Instance(class, Own::Yes)).lambda();
        }
        // Next to it, a derived class can have another base with this method.
        self.found.read.insert(Key::Bases(ANY));
        for &class in self.state.family(class).after.iter().take(MAX_OTHERS) {
            let receiver = Receiver {
                maybe: true,
                ..Receiver::of(class, Own::No)
            };
            let methods = self.methods_of(class, name, receiver);
            value = value.or(methods.unwrap_or_default());
        }
        let foreign: Value = order.foreign.iter().cloned().collect();
        let foreign = foreign.each(|ty| match ty {
            Ty::External(path) => self.of_library(path, name, 0),
            _ => Value::unknown(),
        });
        // Every class has the methods of `object`.
        match value.is_empty() && foreign.is_empty() {
            true => Value::other(),
            false => value.or(foreign),
        }
    }

    /// Reading a property calls it.
    fn maybe_property(&mut self, methods: Value, is_object: bool, line: u32) -> Value {
        let is_property = |ty: &Ty| match ty {
            Ty::Method(id, _) => self.project.index.funcs[*id].is_property(),
            _ => false,
        };
        match is_object && methods.iter().any(is_property) {
            true => self.call_plain(&methods, line),
            false => methods,
        }
    }

    /// Writing one calls another method, which has the same name.
    pub fn set_property(&mut self, class: Id, name: &str, line: u32) {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let index = &self.project.index;
        let setter = order.classes.iter().find_map(|c| {
            let all = index.classes[*c].methods.get(name)?;
            all.iter()
                .copied()
                .find(|id| index.funcs[*id].is_decorated(&["setter"]))
        });
        if let Some(id) = setter {
            self.refer(id, "CALLS", line);
        }
    }
}
