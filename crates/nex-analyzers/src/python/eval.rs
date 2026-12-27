//! What an expression can be. Each one is evaluated once, since that also reports its calls.

use super::annotations::generic;
use super::libraries::{self, Db, Does};
use super::modules::Module;
use super::solve::Key;
use super::strings;
use super::text::Text;
use super::value::{Entries, Id, Own, Receiver, Ty, Value};
use super::walk::{Use, Walker};
use ruff_python_ast::{self as ast, Expr, Number, Operator, StringLiteral};
use std::collections::BTreeSet;
use std::rc::Rc;

/// Parts of the way to something in a library.
const MAX_PATH: usize = 10;
/// Modules that take names from others with `*`.
const MAX_STARS: usize = 8;

const BUILTINS: &str = "abs aiter all anext any ascii bin bool breakpoint bytearray bytes callable chr classmethod compile complex delattr dict dir divmod enumerate eval exec filter float format frozenset getattr globals hasattr hash help hex id input int isinstance issubclass iter len list locals map max memoryview min next object oct open ord pow print property range repr reversed round set setattr slice sorted staticmethod str sum super tuple type vars zip __import__ BaseException Exception ArithmeticError AssertionError AttributeError EOFError ImportError IndexError KeyError KeyboardInterrupt LookupError MemoryError ModuleNotFoundError NameError NotImplementedError OSError IOError OverflowError PermissionError RecursionError RuntimeError StopIteration StopAsyncIteration SyntaxError SystemExit TimeoutError TypeError UnicodeError ValueError ZeroDivisionError Warning NotImplemented Ellipsis __name__ __file__ __doc__";

impl<'a> Walker<'_, 'a> {
    pub fn eval(&mut self, expr: &'a Expr) -> Value {
        let value = self.callee(expr);
        if matches!(expr, Expr::Name(_) | Expr::Attribute(_)) {
            let line = match expr {
                Expr::Attribute(attribute) => self.line(&attribute.attr),
                _ => self.line(expr),
            };
            for ty in value.iter() {
                if let Ty::Function(id) | Ty::Method(id, _) = ty {
                    self.refer(*id, "USES", line);
                }
            }
        }
        value
    }

    /// The same without a report that a function is mentioned.
    pub fn callee(&mut self, expr: &'a Expr) -> Value {
        match expr {
            Expr::Name(name) => self.load(&name.id),
            Expr::Attribute(node) => {
                let object = self.eval(&node.value);
                let line = self.line(&node.attr);
                self.attribute(&object, &node.attr, line)
            }
            Expr::Call(node) => self.call_expr(node),
            Expr::StringLiteral(node) => {
                let parts = node.value.iter().map(|part| self.literal(part));
                joined(parts.map(Value::from).collect())
            }
            Expr::BytesLiteral(node) => {
                let part = |part: &ast::BytesLiteral| match std::str::from_utf8(part.as_slice()) {
                    Ok(value) => {
                        let is_raw = part.flags.prefix().is_raw();
                        self.text(value, part.content_range(), is_raw)
                    }
                    Err(_) => Text::unknown(),
                };
                joined(node.value.iter().map(part).map(Value::from).collect())
            }
            Expr::FString(node) => self.f_string(node),
            Expr::TString(node) => {
                for element in node.value.elements() {
                    if let Some(inner) = element.as_interpolation() {
                        self.eval(&inner.expression);
                    }
                }
                Value::unknown()
            }
            Expr::NumberLiteral(node) => match &node.value {
                Number::Int(number) => match number.as_i64() {
                    Some(number) => Ty::Int(number).into(),
                    None => Value::other(),
                },
                _ => Value::other(),
            },
            Expr::BooleanLiteral(_) | Expr::EllipsisLiteral(_) => Value::other(),
            Expr::NoneLiteral(_) => Ty::None.into(),
            Expr::BinOp(node) => self.operators(node),
            Expr::UnaryOp(node) => {
                let value = self.eval(&node.operand);
                match (node.op, value.iter().next()) {
                    (_, None) => value,
                    (ast::UnaryOp::USub, Some(Ty::Int(n))) if value.iter().len() == 1 => n
                        .checked_neg()
                        .map_or(Value::other(), |n| Ty::Int(n).into()),
                    _ => Value::other(),
                }
            }
            Expr::BoolOp(node) => {
                let values = node.values.iter().map(|value| self.eval(value));
                values.fold(Value::default(), Value::or)
            }
            Expr::Compare(node) => {
                node.operands.iter().for_each(|part| drop(self.eval(part)));
                Value::other()
            }
            Expr::If(node) => {
                self.eval(&node.test);
                let first = self.eval(&node.body);
                first.or(self.eval(&node.orelse))
            }
            Expr::Named(node) => {
                let value = self.eval(&node.value);
                if let Expr::Name(name) = &*node.target {
                    self.bind(&name.id, value.clone());
                }
                value
            }
            Expr::Await(node) => self.eval(&node.value),
            Expr::Yield(node) => {
                let value = node.value.as_ref().map(|value| self.eval(value));
                self.yields = std::mem::take(&mut self.yields).or(value.unwrap_or(Ty::None.into()));
                Value::unknown()
            }
            Expr::YieldFrom(node) => {
                let value = self.eval(&node.value);
                let line = self.line(node);
                let items = self.iterate(&value, line);
                self.yields = std::mem::take(&mut self.yields).or(items);
                Value::unknown()
            }
            Expr::Lambda(node) => self.lambda(node),
            Expr::List(ast::ExprList { elts, .. }) | Expr::Tuple(ast::ExprTuple { elts, .. }) => {
                self.elements(elts)
            }
            Expr::Set(node) => {
                let all = self.elements(&node.elts);
                all.each(|ty| self.items(&ty.clone().into()).many())
            }
            Expr::Dict(node) => self.dict(node),
            Expr::ListComp(node) => self
                .comprehension(&node.generators, |w| w.eval(&node.elt))
                .many(),
            Expr::SetComp(node) => self
                .comprehension(&node.generators, |w| w.eval(&node.elt))
                .many(),
            Expr::Generator(node) => self
                .comprehension(&node.generators, |w| w.eval(&node.elt))
                .many(),
            Expr::DictComp(node) => {
                let value = self.comprehension(&node.generators, |w| {
                    if let Some(key) = &node.key {
                        w.eval(key);
                    }
                    w.eval(&node.value)
                });
                value.map()
            }
            Expr::Subscript(node) => self.subscript(node),
            Expr::Starred(node) => {
                let value = self.eval(&node.value);
                self.items(&value)
            }
            Expr::Slice(node) => {
                for part in [&node.lower, &node.upper, &node.step].into_iter().flatten() {
                    self.eval(part);
                }
                Value::other()
            }
            Expr::IpyEscapeCommand(_) => Value::unknown(),
        }
    }

    // ---- Texts and containers ------------------------------------------------------------

    fn text(&self, value: &str, range: ruff_text_size::TextRange, is_raw: bool) -> Text {
        let place = (self.file, self.source.line(range.start()));
        Text::literal(value, self.source.slice(range), is_raw, place)
    }

    fn literal(&self, part: &StringLiteral) -> Text {
        self.text(
            &part.value,
            part.content_range(),
            part.flags.prefix().is_raw(),
        )
    }

    fn f_string(&mut self, node: &'a ast::ExprFString) -> Value {
        let mut parts = Vec::new();
        for part in &node.value {
            let string = match part {
                ast::FStringPartRef::Literal(literal) => {
                    parts.push(self.literal(literal).into());
                    continue;
                }
                ast::FStringPartRef::FString(string) => string,
            };
            let is_raw = string.flags.prefix().is_raw();
            for element in &string.elements {
                parts.push(match element {
                    ast::InterpolatedStringElement::Literal(literal) => {
                        self.text(&literal.value, literal.range, is_raw).into()
                    }
                    ast::InterpolatedStringElement::Interpolation(inner) => {
                        let value = self.eval(&inner.expression);
                        let is_plain = inner.format_spec.is_none()
                            && inner.debug_text.is_none()
                            && matches!(
                                inner.conversion,
                                ast::ConversionFlag::None | ast::ConversionFlag::Str
                            );
                        let line = self.line(inner);
                        match is_plain || value.is_empty() {
                            true => self.placed(strings::shown(&value), line),
                            false => Text::unknown().into(),
                        }
                    }
                });
            }
        }
        joined(parts)
    }

    /// Text that a number gave has no place yet.
    pub fn placed(&self, value: Value, line: u32) -> Value {
        value.each(|ty| match ty {
            Ty::Text(text) if text.places[0].0 == usize::MAX => {
                Text::at(text.value.clone(), (self.file, line)).into()
            }
            other => other.clone().into(),
        })
    }

    /// Operators in a row are nested to the left, often deeply.
    fn operators(&mut self, node: &'a ast::ExprBinOp) -> Value {
        let mut rest = Vec::new();
        let mut first = node;
        loop {
            rest.push((first.op, &*first.right));
            match &*first.left {
                Expr::BinOp(left) => first = left,
                _ => break,
            }
        }
        let mut value = self.eval(&first.left);
        for (op, right) in rest.into_iter().rev() {
            let line = self.line(right);
            let mut right = self.eval(right);
            if op == Operator::Mod {
                right = self.placed_all(&right, line);
            }
            value = self.operate(&value, op, &right);
        }
        value
    }

    pub fn placed_all(&self, value: &Value, line: u32) -> Value {
        value.each(|ty| match ty {
            Ty::Int(number) => Text::at(number.to_string(), (self.file, line)).into(),
            Ty::Tuple(all) => Value::tuple(all.iter().map(|v| self.placed_all(v, line)).collect()),
            other => other.clone().into(),
        })
    }

    fn elements(&mut self, all: &'a [Expr]) -> Value {
        let is_open = all.iter().any(Expr::is_starred_expr);
        let values: Vec<_> = all.iter().map(|element| self.eval(element)).collect();
        match is_open {
            true => values.into_iter().fold(Value::default(), Value::or).many(),
            false => Value::tuple(values),
        }
    }

    fn dict(&mut self, node: &'a ast::ExprDict) -> Value {
        let mut entries = Entries::default();
        for item in &node.items {
            let key = item.key.as_ref().map(|key| self.eval(key));
            let value = self.eval(&item.value);
            match key {
                Some(key) => match self.constant(&key) {
                    Some(key) => drop(entries.named.insert(key.into(), value)),
                    None => entries.rest = std::mem::take(&mut entries.rest).or(value),
                },
                // `**other`
                None => {
                    let all = value.each(|ty| match ty {
                        Ty::Map(inner) => inner.all(),
                        _ => Value::unknown(),
                    });
                    entries.rest = std::mem::take(&mut entries.rest).or(all);
                }
            }
        }
        Value::entries(entries)
    }

    /// The text, if there is only one.
    pub fn constant(&self, value: &Value) -> Option<String> {
        let mut all = value.iter();
        match (all.next(), all.next()) {
            (Some(Ty::Text(text)), None) if text.whole => Some(text.value.clone()),
            _ => None,
        }
    }

    fn subscript(&mut self, node: &'a ast::ExprSubscript) -> Value {
        let object = self.eval(&node.value);
        let is_typing = |ty: &Ty| match ty {
            Ty::External(path) => generic(path).is_some(),
            _ => false,
        };
        if object.iter().any(is_typing) {
            return self.annotation_of(&object, &node.slice).alias();
        }
        let key = self.eval(&node.slice);
        let line = self.line(node);
        let name = self.constant(&key);
        object.each(|ty| match ty {
            Ty::Tuple(_) | Ty::Many(_) if node.slice.is_slice_expr() => {
                self.items(&ty.clone().into()).many()
            }
            Ty::Tuple(all) => {
                let index = match key.iter().next() {
                    Some(Ty::Int(n)) if *n >= 0 => usize::try_from(*n).ok(),
                    Some(Ty::Int(n)) => all.len().checked_sub(n.unsigned_abs() as usize),
                    _ => None,
                };
                let one = index.and_then(|at| all.get(at)).cloned();
                one.unwrap_or_else(|| self.items(&ty.clone().into()))
            }
            Ty::Many(all) => (**all).clone(),
            Ty::Map(entries) => entry(entries, name.as_deref()),
            Ty::Text(_) | Ty::ManyTexts => Text::unknown().into(),
            Ty::External(path) if libraries::item(path).is_some() => ty.clone().into(),
            Ty::External(path) => external(path, "[]"),
            Ty::Class(_) => ty.clone().into(),
            Ty::Instance(..) => {
                let method = self.attribute(&ty.clone().into(), "__getitem__", line);
                self.call_plain(&method, line)
            }
            Ty::Other | Ty::Int(_) => Value::other(),
            _ => Value::unknown(),
        })
    }

    /// The elements of a container, without the code that an iterator runs.
    pub fn items(&mut self, value: &Value) -> Value {
        if value.is_empty() {
            return Value::default();
        }
        let items = value.each(|ty| match ty {
            Ty::Tuple(all) => all.iter().cloned().fold(Value::default(), Value::or),
            Ty::Many(all) => (**all).clone(),
            Ty::Map(_) | Ty::Text(_) | Ty::Other | Ty::Db(_) | Ty::Int(_) => Value::other(),
            Ty::External(path) => external(path, "[]"),
            Ty::None => Value::default(),
            _ => Value::unknown(),
        });
        // An empty list can be filled where nobody sees it.
        self.settle(items)
    }

    pub fn iterate(&mut self, value: &Value, line: u32) -> Value {
        value.each(|ty| match ty {
            Ty::Instance(class, _) => {
                let found = ["__iter__", "__aiter__"].iter().find_map(|name| {
                    let method = self.find(*class, name)?;
                    Some(self.call_plain(&method, line))
                });
                match found {
                    // An iterator that is an object itself.
                    Some(all) if all.iter().any(|ty| matches!(ty, Ty::Instance(..))) => {
                        Value::unknown()
                    }
                    Some(all) => self.items(&all),
                    None => Value::unknown(),
                }
            }
            other => self.items(&other.clone().into()),
        })
    }

    /// `with value as name`
    pub fn enter_context(&mut self, value: &Value, line: u32) -> Value {
        value.some().each(|ty| match ty {
            Ty::Context(inner) => (**inner).clone(),
            Ty::Instance(class, _) => {
                let mut result = None;
                for name in ["__enter__", "__aenter__", "__exit__", "__aexit__"] {
                    if let Some(method) = self.find(*class, name) {
                        let value = self.call_plain(&method, line);
                        result.get_or_insert(value);
                    }
                }
                let is_db = |ty: &Ty| match ty {
                    Ty::External(path) => libraries::instance(path).is_some(),
                    _ => false,
                };
                let order = self.state.order(*class);
                match result {
                    Some(value) => value,
                    None if order.foreign.iter().any(is_db) => ty.clone().into(),
                    None => Value::unknown(),
                }
            }
            Ty::Db(_) | Ty::External(_) | Ty::Other => ty.clone().into(),
            _ => Value::unknown(),
        })
    }

    // ---- Names and attributes ------------------------------------------------------------

    fn load(&mut self, name: &'a str) -> Value {
        if let Some(value) = self.name(name).cloned() {
            return value;
        }
        if let Some(value) = self.global(self.file, name, 0) {
            return value;
        }
        if BUILTINS.split(' ').any(|known| known == name) {
            return match name {
                "__name__" | "__file__" | "__doc__" => Text::unknown().into(),
                _ => Value::external(format!("builtins.{name}")),
            };
        }
        Ty::Bound(Rc::new(Ty::Unknown), name.into()).into()
    }

    /// A name of a file, also one that it takes from others with `*`.
    fn global(&mut self, file: usize, name: &'a str, depth: usize) -> Option<Value> {
        let project = self.project;
        if project.index.names[file].contains(name) {
            return Some(self.read(Key::Global(file, name)));
        }
        if depth > MAX_STARS {
            return None;
        }
        let mut open = None;
        for (import, path) in &project.stars[file] {
            use super::modules::Import::{Found, Library, Maybe, Missing, Several};
            match import {
                Found(module) => {
                    let inner = project.modules.file(module);
                    let value = inner.and_then(|file| self.global(file, name, depth + 1));
                    if value.is_some() {
                        return value;
                    }
                }
                Library if libraries::item(&format!("{path}.{name}")).is_some() => {
                    return Some(external(path, &format!(".{name}")));
                }
                // The name can come from there.
                Library | Missing | Several(_) | Maybe(_) => {
                    open = Some(Ty::Bound(Rc::new(Ty::Unknown), name.into()))
                }
            }
        }
        // Built-in names are more likely than those of a library.
        open.filter(|_| !BUILTINS.split(' ').any(|known| known == name))
            .map(Value::from)
    }

    fn defines(&self, module: &Module, name: &str) -> bool {
        let file = self.project.modules.file(module);
        let known = file.is_some_and(|file| self.project.index.names[file].contains(name));
        known || self.project.modules.child(module, name).is_some()
    }

    fn member(&mut self, module: &Module, name: &'a str) -> Value {
        let project = self.project;
        let file = project.modules.file(module);
        if let Some(value) = file.and_then(|file| self.global(file, name, 0)) {
            return value;
        }
        if let Some(child) = project.modules.child(module, name) {
            return Ty::Module(child).into();
        }
        match file {
            Some(file) if project.index.names[file].contains("__getattr__") => Value::unknown(),
            Some(_) => Ty::Lost(name.into()).into(),
            // A library can have the name of a folder.
            None => Value::external(format!("{}.{name}", module.path.replace('/', "."))),
        }
    }

    pub fn attribute(&mut self, object: &Value, name: &'a str, line: u32) -> Value {
        object.some().each(|ty| match ty {
            Ty::Anything | Ty::Unknown | Ty::Unsure(_) | Ty::Super(_) | Ty::None => match ty {
                Ty::Super(class) => self.of_base(*class, name),
                Ty::Unsure(_) => ty.clone().into(),
                _ => Ty::Bound(Rc::new(Ty::Unknown), name.into()).into(),
            },
            Ty::Lost(_) => Ty::Lost(name.into()).into(),
            Ty::Bound(inner, _) => match **inner {
                Ty::Unknown => Ty::Bound(Rc::new(Ty::Unknown), name.into()).into(),
                _ => Value::other(),
            },
            Ty::External(path) => match (&**path, name) {
                ("flask_sqlalchemy.SQLAlchemy()", "session") => Db::Session(None).into(),
                ("flask_sqlalchemy.SQLAlchemy()", "engine") => Db::Engine(None).into(),
                _ => external(path, &format!(".{name}")),
            },
            Ty::Db(db) => match (name, db.method(name)) {
                ("sync_engine" | "sync_session" | "sync_connection", Does::Stays) => {
                    ty.clone().into()
                }
                ("connection", Does::Gives(db)) if matches!(ty, Ty::Db(Db::Cursor(_))) => db.into(),
                ("bind", Does::Gives(db)) => db.into(),
                _ => Ty::Bound(Rc::new(ty.clone()), name.into()).into(),
            },
            Ty::Module(module) => self.member(module, name),
            Ty::Import(all, library) => {
                let known: Vec<_> = all.iter().filter(|m| self.defines(m, name)).collect();
                match (known.as_slice(), library.is_empty()) {
                    ([], true) => Ty::Lost(name.into()).into(),
                    ([], false) => external(library, &format!(".{name}")),
                    // The others would not have it.
                    ([one], true) => {
                        let one = (*one).clone();
                        self.member(&one, name)
                    }
                    (several, _) => {
                        let files = several.iter().map(|m| self.shown(m)).collect::<Vec<_>>();
                        let detail = format!("{name} may be in {}", files.join(" or "));
                        Ty::Unsure(detail.into()).into()
                    }
                }
            }
            Ty::Instance(class, _) | Ty::Class(class) => {
                let is_object = matches!(ty, Ty::Instance(..));
                self.of_class(*class, name, is_object, line)
            }
            Ty::Text(_)
            | Ty::Statement(_)
            | Ty::ManyTexts
            | Ty::Tuple(_)
            | Ty::Many(_)
            | Ty::Map(_) => Ty::Bound(Rc::new(ty.clone()), name.into()).into(),
            Ty::Function(_) | Ty::Method(..) | Ty::Lambda(_) | Ty::Other | Ty::Int(_) => {
                Value::other()
            }
            Ty::Context(_) | Ty::Alias(_) => Value::unknown(),
        })
    }

    /// Relative to its source, like in all other places.
    fn shown(&self, module: &Module) -> String {
        match self.project.modules.file(module) {
            Some(file) => self.project.files[file].path.to_owned(),
            None => module.path.to_string(),
        }
    }

    /// A method that the class or one of its bases defines.
    pub fn find(&mut self, class: Id, name: &str) -> Option<Value> {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let receiver = Receiver::of(class);
        let mut all = order.classes.iter();
        all.find_map(|c| self.methods_of(*c, name, receiver))
    }

    fn read_bases(&mut self, classes: &[Id]) {
        for class in classes {
            let key = Key::Bases(*class);
            self.found.is_open |= self.state.get(key).is_none_or(Value::is_empty);
            self.found.read.insert(key);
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

    fn derived(&self, class: Id) -> BTreeSet<Id> {
        let derived = self.state.derived(self.project.index.classes.len());
        derived.get(&class).cloned().unwrap_or_default()
    }

    fn of_class(&mut self, class: Id, name: &'a str, is_object: bool, line: u32) -> Value {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let mut value = Value::default();
        let receiver = Receiver {
            is_bound: is_object,
            ..Receiver::of(class)
        };
        for &c in &order.classes {
            if let Some(methods) = self.methods_of(c, name, receiver) {
                return self.maybe_property(methods, is_object, line);
            }
            let key = Key::Attribute(c, name);
            self.found.read.insert(key);
            value = value.or(self.state.get(key).cloned().unwrap_or_default());
        }
        if !value.is_empty() {
            return value;
        }
        self.found.is_open = true;
        if !self.state.is_complete {
            return value;
        }
        // Only a derived class has it.
        for c in self.derived(class) {
            let receiver = Receiver {
                class: c,
                maybe: true,
                ..receiver
            };
            if let Some(methods) = self.methods_of(c, name, receiver) {
                value = value.or(self.maybe_property(methods, is_object, line));
            }
            let key = Key::Attribute(c, name);
            self.found.read.insert(key);
            value = value.or(self.state.get(key).cloned().unwrap_or_default());
        }
        if !value.is_empty() {
            return value;
        }
        let has_getter = order.classes.iter().any(|c| {
            self.project.index.classes[*c]
                .methods
                .contains_key("__getattr__")
        });
        let mut unknown = has_getter || order.foreign.is_empty();
        for foreign in &order.foreign {
            match foreign {
                Ty::External(path) => value = value.or(self.of_library(path, name, line)),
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
        if let Some(db) = libraries::instance(path) {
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

    fn of_base(&mut self, class: Id, name: &'a str) -> Value {
        let order = self.state.order(class);
        self.read_bases(&order.classes);
        let own = order.classes.iter().skip(1);
        let mut own = own.filter_map(|c| self.methods_of(*c, name, Receiver::of(class)));
        match own.next() {
            Some(methods) => methods,
            None if !self.state.is_complete => {
                self.found.is_open = true;
                Value::default()
            }
            None if name == "__new__" => Value::from(Ty::Instance(class, Own::Yes)).lambda(),
            None => {
                let foreign: Value = order.foreign.iter().cloned().collect();
                let foreign = foreign.each(|ty| match ty {
                    Ty::External(path) => self.of_library(path, name, 0),
                    _ => Value::unknown(),
                });
                // Every class has the methods of `object`.
                if foreign.is_empty() {
                    Value::other()
                } else {
                    foreign
                }
            }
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

    pub fn refer(&mut self, func: Id, kind: &'static str, line: u32) {
        let home = self.project.index.funcs[func].home;
        // Inner functions belong to the one around them.
        if home != func && Some(home) == self.home {
            return;
        }
        let owner = self.owner;
        self.found.uses.insert(Use {
            line,
            owner,
            kind,
            func: home,
        });
    }
}

fn joined(parts: Vec<Value>) -> Value {
    let mut parts = parts.into_iter();
    let first = parts.next().unwrap_or_else(|| Text::at("", (0, 1)).into());
    parts.fold(first, |all, part| strings::add(&all, &part))
}

/// What a dictionary has for a key. Without a constant key every text of it is possible.
pub fn entry(entries: &Entries, key: Option<&str>) -> Value {
    match key.and_then(|key| entries.named.get(key)) {
        Some(value) => value.clone().or(entries.rest.clone()),
        None if key.is_some() && !entries.rest.is_empty() => entries.rest.clone(),
        None => entries.all().each(|ty| match ty {
            Ty::Text(_) => Text::unknown().into(),
            other => other.clone().into(),
        }),
    }
}

/// Something that belongs to something else in a library.
pub fn external(path: &str, more: &str) -> Value {
    let parts = path.matches(['.', '(', '[']).count();
    match parts >= MAX_PATH {
        true => Value::external(path),
        false => Value::external(format!("{path}{more}")),
    }
}
