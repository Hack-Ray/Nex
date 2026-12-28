//! What a call runs in the project, and what it gives.

use super::attributes::MAX_OTHERS;
use super::eval;
use super::libraries;
use super::modules::Import;
use super::solve::Key;
use super::strings;
use super::text::Text;
use super::value::{Entries, Id, Own, Ty, Value};
use super::walk::Walker;
use ruff_python_ast::{self as ast, Expr};
use std::collections::BTreeSet;

/// Arguments with their values.
#[derive(Default)]
pub struct Arguments<'a> {
    /// The name of each one that has one, its value and its line.
    all: Vec<(Option<&'a str>, Value, u32)>,
    /// `*rest` or `**rest` can have any others.
    pub is_open: bool,
    /// What is in those.
    rest: Value,
}

impl<'a> Arguments<'a> {
    /// By its position or name.
    pub fn get(&self, (name, at): libraries::Argument) -> Option<(&Value, u32)> {
        let by_name = self.all.iter().find(|(n, ..)| *n == Some(name));
        let position = self.all.iter().filter(|(n, ..)| n.is_none()).nth(at);
        by_name.or(position).map(|(_, value, line)| (value, *line))
    }

    pub fn value(&self, name: &'static str, at: usize) -> Option<Value> {
        self.get((name, at)).map(|(value, _)| value.clone())
    }

    fn first(&self) -> Value {
        self.first_of("", 0)
    }

    /// Unknown when it is not there.
    pub fn first_of(&self, name: &'static str, at: usize) -> Value {
        self.value(name, at).unwrap_or_else(Value::unknown)
    }

    pub fn positions(&self) -> Vec<Value> {
        let all = self.all.iter().filter(|(name, ..)| name.is_none());
        all.map(|(_, value, _)| value.clone()).collect()
    }

    fn named(&self) -> Entries {
        let all = self.all.iter();
        let named = all.filter_map(|(name, value, _)| Some(((*name)?.into(), value.clone())));
        Entries {
            named: named.collect(),
            rest: self.rest.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty() && !self.is_open
    }

    /// The first one is the object of a method.
    fn without_first(&self) -> Self {
        Self {
            all: self.all.iter().skip(1).cloned().collect(),
            is_open: self.is_open,
            rest: self.rest.clone(),
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &(Option<&'a str>, Value, u32)> {
        self.all.iter()
    }
}

pub struct Call<'a> {
    /// Preserve predicate syntax because a comparison evaluates to a plain value.
    pub syntax: Option<&'a ast::Arguments>,
    pub arguments: Arguments<'a>,
    /// The last name in front of the method, as in `self.cursor.execute()`.
    pub receiver: Option<&'a str>,
    pub line: u32,
}

/// A constant that is the name of an attribute. Reports show such names.
fn constant_name(expr: &Expr) -> Option<&str> {
    let text = expr.as_string_literal_expr()?;
    let name = (!text.value.is_implicit_concatenated()).then(|| text.value.to_str())?;
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let is_start = |c: char| is_name(c) && !c.is_numeric();
    (name.starts_with(is_start) && name.chars().all(is_name)).then_some(name)
}

/// What a function gets to know about an argument. Of texts nobody could tell later which of the
/// callers they belong to.
fn passed(value: &Value) -> Value {
    let one = |ty: &Ty| match ty {
        Ty::Text(_) | Ty::Statement(_) | Ty::ManyTexts => Ty::ManyTexts,
        Ty::Int(_) | Ty::Other => Ty::Other,
        Ty::None => Ty::None,
        // An object that the library makes, such as `httpx.Client()`.
        Ty::External(path) if path.find(['(', '[']) == path.len().checked_sub(2) => ty.clone(),
        other if other.is_object() => other.clone(),
        _ => Ty::Unknown,
    };
    value.iter().map(one).collect::<Value>().seen_from(None)
}

fn is_dependency(path: &str) -> bool {
    let name = path.strip_prefix("fastapi.");
    let name = name.map(|name| name.rsplit('.').next().unwrap_or_default());
    matches!(name, Some("Depends" | "Security")) && !path.contains('(')
}

fn last_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Name(name) => Some(&name.id),
        Expr::Attribute(attribute) => Some(&attribute.attr),
        Expr::Call(call) => last_name(&call.func),
        _ => None,
    }
}

impl<'a> Walker<'_, 'a> {
    pub fn call_expr(&mut self, node: &'a ast::ExprCall) -> Value {
        if let Expr::Name(name) = &*node.func {
            let class = self.home.and_then(|id| self.project.index.funcs[id].class);
            if name.id == "super" && self.name("super").is_none() {
                self.arguments(&node.arguments);
                return class.map_or(Value::unknown(), |class| Ty::Super(class).into());
            }
        }
        let callee = self.callee(&node.func);
        let (receiver, line) = match &*node.func {
            Expr::Attribute(f) => (last_name(&f.value), self.line(&f.attr)),
            other => (None, self.line(other)),
        };
        let arguments = self.arguments(&node.arguments);
        self.pass_classes(&callee, &arguments);
        self.pass_methods(&arguments);
        if let Expr::Attribute(method) = &*node.func {
            match &*method.value {
                // `self.__dict__.update(values)`
                Expr::Attribute(all) if all.attr == *"__dict__" && method.attr == *"update" => {
                    let object = self.eval(&all.value);
                    self.forget_attributes(&object);
                }
                _ => {}
            }
            self.fill(&callee, method, &arguments);
        }
        let builtin = callee.iter().find_map(|ty| match ty {
            Ty::External(path) => path.strip_prefix("builtins.").map(str::to_owned),
            _ => None,
        });
        if builtin.as_deref() == Some("getattr") {
            return self.get_attribute(node, &arguments, line);
        }
        if matches!(builtin.as_deref(), Some("setattr" | "object.__setattr__")) {
            self.set_by_name(node, &arguments, line);
        }
        if callee.has(&Ty::External("typing.cast".into())) {
            if let Some(annotation) = node.arguments.args.first() {
                return self.annotation(annotation);
            }
        }
        let call = Call {
            syntax: Some(&node.arguments),
            arguments,
            receiver,
            line,
        };
        // More than a value can hold.
        if callee.has(&Ty::Anything) {
            match &*node.func {
                Expr::Attribute(method) => self.call_unknown(&method.attr, &call),
                Expr::Subscript(all) => {
                    self.unresolved(last_name(&all.value).unwrap_or("it"), line)
                }
                other => self.unresolved(last_name(other).unwrap_or("it"), line),
            }
        }
        self.call(&callee, &call)
    }

    fn arguments(&mut self, node: &'a ast::Arguments) -> Arguments<'a> {
        let mut found = Arguments::default();
        for expr in &node.args {
            let value = self.eval(expr);
            if expr.is_starred_expr() {
                found.is_open = true;
                found.rest = std::mem::take(&mut found.rest).or(value.clone());
            }
            // Positions after a `*rest` are not known.
            if !found.is_open {
                let line = self.line(expr);
                found.all.push((None, value, line));
            }
        }
        for keyword in &node.keywords {
            let value = self.eval(&keyword.value);
            match &keyword.arg {
                Some(name) => {
                    let line = self.line(&keyword.value);
                    found.all.push((Some(name.as_str()), value, line));
                }
                None => {
                    found.is_open = true;
                    let all = value.each(|ty| match ty {
                        Ty::Map(entries) => entries.all(),
                        _ => Value::unknown(),
                    });
                    found.rest = std::mem::take(&mut found.rest).or(all);
                }
            }
        }
        found
    }

    /// Whoever gets a class can make objects of it.
    fn pass_classes(&mut self, callee: &Value, arguments: &Arguments) {
        let is_harmless = |ty: &Ty| match ty {
            Ty::External(path) if &**path == "builtins.map" => false,
            Ty::External(path) => path.starts_with("builtins.") || path.starts_with("typing."),
            _ => false,
        };
        if callee.iter().all(is_harmless) {
            return;
        }
        for (_, value, line) in arguments.values() {
            for ty in value.iter() {
                let Ty::Class(class, own) = ty else {
                    continue;
                };
                let made = self.find(*class, *own, "__init__").unwrap_or_default();
                for ty in made.iter() {
                    if let Ty::Method(id, _) = ty {
                        self.refer(*id, "USES", *line);
                    }
                }
            }
        }
    }

    /// Methods that put something into a container.
    fn fill(&mut self, callee: &Value, method: &'a ast::ExprAttribute, arguments: &Arguments) {
        let is_container = |ty: &Ty| match ty {
            Ty::Bound(object, _) => matches!(**object, Ty::Tuple(_) | Ty::Many(_) | Ty::Map(_)),
            _ => false,
        };
        // Other expressions would be evaluated again.
        let is_place = match &*method.value {
            Expr::Name(_) => true,
            Expr::Attribute(attribute) => attribute.value.is_name_expr(),
            _ => false,
        };
        if !is_place || !callee.iter().any(is_container) {
            return;
        }
        let first = arguments.first();
        let (value, entries) = match method.attr.as_str() {
            "append" | "add" | "appendleft" => (first, None),
            "insert" => (arguments.value("", 1).unwrap_or_else(Value::unknown), None),
            "extend" => (self.items(&first), None),
            "setdefault" | "update" if !arguments.is_empty() => {
                let more = first.iter().find_map(|ty| match ty {
                    Ty::Map(entries) => Some((**entries).clone()),
                    _ => None,
                });
                let mut entries = arguments.named();
                if let ("update", Some(more)) = (method.attr.as_str(), more) {
                    entries.named.extend(more.named);
                    entries.rest = entries.rest.or(more.rest);
                } else if !arguments.positions().is_empty() {
                    entries.rest = arguments.value("", 1).unwrap_or_else(Value::unknown);
                }
                (entries.all(), Some(entries))
            }
            _ => return,
        };
        let is_last = method.attr.as_str() == "append";
        match &*method.value {
            // The order counts for `join`.
            Expr::Name(name) if is_last && self.is_straight(&name.id) => {
                let known = self.name(&name.id).cloned().unwrap_or_default();
                let more = strings::add(&known, &Value::tuple(vec![value]));
                self.bind(&name.id, more);
            }
            container => self.extend(container, &value, entries),
        }
    }

    fn get_attribute(
        &mut self,
        node: &'a ast::ExprCall,
        arguments: &Arguments,
        line: u32,
    ) -> Value {
        let default = arguments.value("", 2);
        let value = match node.arguments.args.get(1).and_then(constant_name) {
            Some(name) => self.attribute(&arguments.first(), name, line),
            None => Ty::Lost("getattr".into()).into(),
        };
        value.or(default.unwrap_or_default())
    }

    /// `setattr(object, name, value)`, also the one of `object`.
    fn set_by_name(&mut self, node: &'a ast::ExprCall, arguments: &Arguments, line: u32) {
        let object = arguments.first();
        let name = node.arguments.args.get(1).and_then(constant_name);
        let value = arguments.value("", 2).unwrap_or_else(Value::unknown);
        match name {
            Some(name) => self.give_attribute(&object, name, value, line),
            None => self.forget_attributes(&object),
        }
    }

    /// Without arguments.
    pub fn call_plain(&mut self, callee: &Value, line: u32) -> Value {
        let call = Call {
            syntax: None,
            arguments: Arguments::default(),
            receiver: None,
            line,
        };
        self.call(callee, &call)
    }

    pub fn call(&mut self, callee: &Value, call: &Call<'a>) -> Value {
        let index = &self.project.index;
        let callee = &self.present(callee);
        let target = |ty: &Ty| match ty {
            Ty::Function(id) | Ty::Method(id, _) => {
                let func = &index.funcs[*id];
                Some((func.file, func.definition, false))
            }
            Ty::Class(id, _) => Some((*id, 0, true)),
            Ty::Instance(id, _) => Some((*id, 1, true)),
            _ => None,
        };
        let targets: BTreeSet<_> = callee.iter().filter_map(target).collect();
        let is_other = |ty: &Ty| target(ty).is_none() && !matches!(ty, Ty::None | Ty::Other);
        // Nothing but objects that stand for others in tests.
        let double = |ty: &Ty| match ty {
            Ty::Method(id, _) => {
                let func = &index.funcs[*id];
                let is_double = func.class.is_some_and(|class| self.is_double(class));
                is_double.then_some(func.node.name.as_str())
            }
            Ty::Instance(class, _) => self.is_double(*class).then_some("__call__"),
            _ => None,
        };
        let mut all = callee
            .iter()
            .filter(|ty| !matches!(ty, Ty::None | Ty::Other));
        let doubles: Option<Vec<_>> = all.by_ref().map(double).collect();
        let double = doubles.and_then(|names| names.first().copied());
        let is_sure = targets.len() == 1 && double.is_none() && !callee.iter().any(is_other);
        let kind = if is_sure { "CALLS" } else { "MAY_CALL" };
        // It is most likely one of the texts and containers that are there too.
        let is_data = |ty: &Ty| match ty {
            Ty::Bound(object, name) => object.is_data() && libraries::is_of_data(name),
            _ => false,
        };
        let any_data = callee.iter().any(is_data);
        // What a method gives that only another class can fill.
        let mut empty = Value::default();
        let value = callee.some().each(|ty| match ty {
            Ty::Bound(object, _) if any_data && **object == Ty::Unknown => Value::unknown(),
            // One of the objects explains it.
            Ty::Bound(object, name)
                if object.is_data() && !libraries::is_of_data(name) && !targets.is_empty() =>
            {
                Value::unknown()
            }
            Ty::Method(id, _) if index.funcs[*id].is_stub() => {
                let value = self.call_one(ty, kind, call);
                if !value.is_blank() {
                    return value;
                }
                empty = std::mem::take(&mut empty).or(value);
                Value::default()
            }
            _ => self.call_one(ty, kind, call),
        });
        let value = if value.is_empty() { empty } else { value };
        match double {
            Some(name) => {
                self.call_unknown(name, call);
                value.or(Value::unknown())
            }
            None => value,
        }
    }

    fn call_one(&mut self, ty: &Ty, kind: &'static str, call: &Call<'a>) -> Value {
        let line = call.line;
        match ty {
            Ty::Function(id) => {
                self.refer(*id, kind, line);
                self.pass(*id, false, &call.arguments);
                self.returned(*id, None)
            }
            Ty::Method(id, receiver) => {
                let kind = if receiver.maybe { "MAY_CALL" } else { kind };
                self.refer(*id, kind, line);
                self.pass(*id, receiver.is_bound, &call.arguments);
                let mut value = self.returned(*id, Some((receiver.class, receiver.own)));
                let others = self.overrides(*id, *receiver);
                if !others.is_empty() && self.project.index.funcs[*id].is_stub() && value.is_blank()
                {
                    value = Value::default();
                }
                // The report shows that these can run.
                if others.len() > MAX_OTHERS {
                    value.add(Ty::Unknown);
                }
                for ty in &others {
                    if let Ty::Method(id, receiver) = ty {
                        self.pass(*id, receiver.is_bound, &call.arguments);
                        let more = self.returned(*id, Some((receiver.class, receiver.own)));
                        value = value.or(more);
                    }
                }
                match receiver.own != Own::Exact && self.state.is_protocol(receiver.class) {
                    true => value.incomplete(),
                    false => value,
                }
            }
            Ty::Class(class, own) => {
                let mut has_constructor = false;
                for name in ["__new__", "__init__", "__post_init__"] {
                    let made = self.find(*class, *own, name).unwrap_or_default();
                    has_constructor |= name == "__init__" && !made.is_empty();
                    for ty in made.iter() {
                        if let Ty::Method(id, _) = ty {
                            self.refer(*id, kind, line);
                            self.pass(*id, true, &call.arguments);
                        }
                    }
                }
                if !has_constructor {
                    self.set_fields(*class, &call.arguments);
                }
                Ty::Instance(*class, *own).into()
            }
            Ty::Instance(class, own) => match self.find(*class, *own, "__call__") {
                Some(method) => method.each(|ty| self.call_one(ty, kind, call)),
                None if self.is_early(*class) => self.settle(Value::default()),
                None => Value::unknown(),
            },
            Ty::Bound(object, name) => self.call_bound(object, name, call),
            Ty::Lambda(value) => (**value).clone(),
            Ty::External(path) => self.call_external(path, call),
            Ty::Db(db) => match db {
                libraries::Db::Maker(dialect) => {
                    let Some(bound) = self.dialects(&call.arguments, usize::MAX) else {
                        return self.settle(Value::default());
                    };
                    let own = vec![dialect.clone()];
                    let all = if bound.is_empty() { own } else { bound };
                    all.into_iter()
                        .map(|d| Ty::Db(libraries::Db::Session(d)))
                        .collect()
                }
                _ => ty.clone().into(),
            },
            Ty::Lost(name) => {
                self.unresolved(name, line);
                Value::unknown()
            }
            Ty::Unsure(detail) => {
                self.report("ambiguous", detail.to_string(), line);
                Value::unknown()
            }
            Ty::Other => Value::other(),
            _ => Value::unknown(),
        }
    }

    fn unresolved(&mut self, name: &str, line: u32) {
        self.found
            .unresolved
            .insert((self.owner, line, name.to_owned()));
    }

    fn pass(&mut self, id: Id, is_bound: bool, arguments: &Arguments) {
        self.give(Key::Called(id), Value::other());
        let parameters = &self.project.index.funcs[id].node.parameters;
        let positions = parameters.posonlyargs.iter().chain(&parameters.args);
        let mut positions = positions.skip(usize::from(is_bound));
        let mut seen = BTreeSet::new();
        for (name, value, _) in arguments.values() {
            let name = match name {
                None => positions.next().map(|p| p.name().as_str()),
                Some(name) => {
                    let mut all = parameters.iter_non_variadic_params().map(|p| p.name());
                    all.find(|known| known.as_str() == *name)
                        .map(|p| p.as_str())
                }
            };
            if let Some(name) = name {
                seen.insert(name);
                self.give(Key::Parameter(id, name), passed(value));
            }
        }
        if arguments.is_open {
            let named = positions.chain(&parameters.kwonlyargs);
            let names = named.map(|p| p.name().as_str());
            for name in names.filter(|name| !seen.contains(name)) {
                self.give(Key::Parameter(id, name), passed(&arguments.rest));
            }
        }
    }

    /// Code that nobody sees can call the function too, since it is a value somewhere.
    pub fn expose(&mut self, id: Id) {
        let func = &self.project.index.funcs[id];
        let own = usize::from(func.class.is_some() && !func.is_decorated(&["staticmethod"]));
        let parameters = &func.node.parameters;
        let positions = parameters.posonlyargs.iter().chain(&parameters.args);
        let all = positions.skip(own).chain(&parameters.kwonlyargs);
        for parameter in all.filter(|p| p.annotation().is_none() && p.default().is_none()) {
            let key = Key::Parameter(id, parameter.name().as_str());
            self.give(key, Value::unknown());
        }
    }

    fn returned(&mut self, id: Id, receiver: Option<(Id, Own)>) -> Value {
        self.read(Key::Return(id)).seen_from(receiver)
    }

    fn call_bound(&mut self, object: &Ty, name: &str, call: &Call<'a>) -> Value {
        let arguments = &call.arguments;
        // An `Enum` for example gives a name to a text and has methods for it.
        if object.is_data() && !libraries::is_of_data(name) && self.is_method(name) {
            self.call_unknown(name, call);
            return Value::unknown();
        }
        match object {
            Ty::Orm(orm) => self.orm_method(orm, name, call),
            Ty::Db(db) => self.run_method(db, name, db.method(name), call),
            Ty::Text(text) => match name {
                "format" | "format_map" => {
                    let positions = arguments.positions();
                    let positions: Vec<_> = positions
                        .iter()
                        .map(|v| self.placed_all(v, call.line))
                        .collect();
                    let mut named = arguments.named();
                    if let ("format_map", Some(Ty::Map(entries))) =
                        (name, arguments.first().iter().next())
                    {
                        named = (**entries).clone();
                    }
                    for value in named.named.values_mut() {
                        *value = self.placed_all(value, call.line);
                    }
                    let positions = (!arguments.is_open).then_some(&*positions);
                    strings::format(text, positions, Some(&named))
                }
                "join" => arguments.first().each(|parts| strings::join(text, parts)),
                _ => strings::method(text, name, &arguments.positions()),
            },
            Ty::Statement(_) if matches!(name, "bindparams" | "columns" | "execution_options") => {
                object.clone().into()
            }
            Ty::ManyTexts => Text::unknown().into(),
            Ty::Tuple(_) | Ty::Many(_) => match name {
                "copy" => object.clone().into(),
                "pop" | "popleft" => self.items(&object.clone().into()),
                _ => Value::other(),
            },
            Ty::Map(entries) => match name {
                "copy" => object.clone().into(),
                "get" | "pop" | "setdefault" => {
                    let key = self.constant(&arguments.first());
                    let default = arguments.value("", 1).unwrap_or_default();
                    let found = eval::entry(entries, key.as_deref()).or(default);
                    match found.is_empty() {
                        true => self.settle(found).or(Ty::None.into()),
                        false => found,
                    }
                }
                "values" => entries.all().many(),
                "items" => {
                    let all = self.settle(entries.all());
                    Value::tuple(vec![Value::unknown(), all]).many()
                }
                "popitem" => {
                    let all = self.settle(entries.all());
                    Value::tuple(vec![Value::unknown(), all])
                }
                "keys" => Value::unknown().many(),
                _ => Value::other(),
            },
            Ty::Instance(..) => {
                self.replace(&object.clone().into(), arguments);
                object.clone().into()
            }
            _ => {
                self.call_unknown(name, call);
                Value::unknown()
            }
        }
    }

    fn is_method(&self, name: &str) -> bool {
        self.project.index.methods.contains(name)
    }

    /// Nothing shows what the object is.
    pub fn call_unknown(&mut self, name: &str, call: &Call<'a>) {
        if self.looks_like_sql(name, call) {
            let is_query = |ty: &Ty| matches!(ty, Ty::External(path) if libraries::is_query(path));
            let mut values = call.arguments.values();
            let what = match values.any(|(_, value, _)| value.iter().any(is_query)) {
                true => "query",
                false => "text",
            };
            let detail = match call.receiver {
                Some(receiver) => {
                    format!("{name} gets a {what}, but the type of {receiver} is unknown")
                }
                None => format!("{name} gets a {what}, but it is not known what that is"),
            };
            self.report("unknown_command", detail, call.line);
        } else if self.project.index.known.contains(name) && !name.starts_with("__") {
            self.unresolved(name, call.line);
        }
    }

    /// `Depends(f)` of FastAPI gives what the function does, and leads to it.
    fn dependency(&mut self, call: &Call<'a>) -> Value {
        let Some(given) = call.arguments.value("dependency", 0) else {
            // It is the type of the parameter.
            return Value::other().alias(BTreeSet::new());
        };
        let mut called = BTreeSet::new();
        let value = given.each(|ty| {
            let (class, own, name) = match ty {
                Ty::Function(id) | Ty::Method(id, _) => {
                    called.insert(*id);
                    return self.returned(*id, None);
                }
                Ty::Class(class, own) => (*class, *own, "__init__"),
                Ty::Instance(class, own) => (*class, *own, "__call__"),
                _ => return Value::unknown(),
            };
            let methods = self.find(class, own, name).unwrap_or_default();
            let given = methods.each(|ty| {
                let Ty::Method(id, _) = ty else {
                    return Value::unknown();
                };
                called.insert(*id);
                self.refer(*id, "USES", call.line);
                self.returned(*id, None)
            });
            match ty {
                Ty::Class(..) => Ty::Instance(class, own).into(),
                _ => given,
            }
        });
        let value = value.each(|ty| match ty {
            Ty::Many(all) => (**all).clone(),
            other => other.clone().into(),
        });
        value.alias(called)
    }

    /// What a function without arguments returns, or an object of a class.
    fn made_by(&mut self, factory: &Value) -> Value {
        factory.each(|ty| match ty {
            Ty::Function(id) | Ty::Method(id, _) => self.returned(*id, None),
            Ty::Lambda(value) => (**value).clone(),
            other => self.meaning(&other.clone().into()),
        })
    }

    /// A copy of the object with other values.
    fn replace(&mut self, object: &Value, arguments: &Arguments<'a>) {
        for ty in object.iter() {
            if let Ty::Instance(class, _) = ty {
                self.set_fields(*class, arguments);
            }
        }
    }

    fn call_external(&mut self, path: &str, call: &Call<'a>) -> Value {
        if let Some(builder) = self.orm_builder(path, call) {
            return builder;
        }
        if let Some(item) = libraries::item(path) {
            return self.call_item(path, item, call);
        }
        let arguments = &call.arguments;
        let first = || arguments.first();
        if let Some(name) = path.strip_prefix("builtins.") {
            return self.call_builtin(path, name, call);
        }
        match path {
            "asyncio.run"
            | "asyncio.wait_for"
            | "asyncio.create_task"
            | "asyncio.shield"
            | "asyncio.ensure_future"
            | "copy.copy"
            | "copy.deepcopy"
            | "functools.partial"
            | "functools.partialmethod" => return first(),
            "dataclasses.replace" | "copy.replace" | "attr.evolve" | "attrs.evolve" => {
                let object = first();
                self.replace(&object, arguments);
                return object;
            }
            "asyncio.gather" => return Value::tuple(arguments.positions()),
            "contextlib.closing" | "contextlib.aclosing" | "contextlib.nullcontext" => {
                return first().context();
            }
            "textwrap.dedent" | "inspect.cleandoc" => {
                return first().each(|ty| match ty {
                    Ty::Text(text) => text.dedent().into(),
                    _ => Text::unknown().into(),
                });
            }
            "textwrap.indent" => {
                let prefix = arguments.value("prefix", 1).and_then(|p| self.constant(&p));
                return first().each(|ty| match (ty, &prefix) {
                    (Ty::Text(text), Some(prefix)) if arguments.value("predicate", 2).is_none() => {
                        text.indent(prefix).into()
                    }
                    _ => Text::unknown().into(),
                });
            }
            "dataclasses.field"
            | "pydantic.Field"
            | "pydantic.fields.Field"
            | "sqlmodel.Field"
            | "attr.ib"
            | "attr.attrib"
            | "attr.field"
            | "attrs.field"
            | "msgspec.field" => {
                let names = ["default_factory", "factory"];
                let made = names.iter().find_map(|n| arguments.value(n, usize::MAX));
                let made = made.map(|value| self.made_by(&value));
                let default = arguments.value("default", 0);
                return made.or(default).unwrap_or_else(Value::unknown);
            }
            "typing.TypeAliasType" | "typing_extensions.TypeAliasType" => {
                return arguments.first_of("value", 1);
            }
            _ if is_dependency(path) => return self.dependency(call),
            "importlib.import_module" => {
                let name = arguments
                    .value("name", 0)
                    .and_then(|name| self.constant(&name));
                let found = name.filter(|name| !name.starts_with('.'));
                let found = found.map(|name| (self.project.import(self.file, 0, &name), name));
                return match found {
                    None | Some((Import::Missing, _)) => Ty::Lost("import_module".into()).into(),
                    Some((found, name)) => self.imported(found, &name, 0),
                };
            }
            _ if path.ends_with(".run_until_complete") => return first(),
            _ if path.ends_with(".enter_context") || path.ends_with(".enter_async_context") => {
                return self.enter_context(&first(), call.line);
            }
            _ => {}
        }
        let (outer, name) = path.rsplit_once('.').unwrap_or(("", path));
        // `Cursor.execute(self, query)` in a derived class.
        if let Some(db) = libraries::instance(outer) {
            let call = Call {
                arguments: arguments.without_first(),
                ..*call
            };
            return self.run_method(&db, name, db.method(name), &call);
        }
        if libraries::is_mapper(path) {
            self.mapped(name, call.line);
        } else if libraries::is_database(path) && libraries::runs_sql(name) && self.gets_text(call)
        {
            let library = path.split(['.', '(']).next().unwrap_or_default();
            let detail = format!("nex does not analyze {name} of {library}");
            self.report("unsupported_database_call", detail, call.line);
        } else if !libraries::is_database(path)
            && self.looks_like_sql(name, call)
            && !libraries::is_for_text(path)
        {
            self.call_unknown(name, call);
        } else if libraries::gives_objects(path) && self.is_method(name) {
            self.unresolved(name, call.line);
        }
        // `container.resolve(Class)`
        let gets_object = |(_, value, _): &(_, Value, _)| value.has_ours();
        match arguments.values().any(gets_object) && libraries::may_return(path) {
            true => Value::unknown(),
            false => eval::external(path, "()"),
        }
    }

    fn call_builtin(&mut self, path: &str, name: &str, call: &Call<'a>) -> Value {
        let arguments = &call.arguments;
        let first = arguments.first();
        let items = |walker: &mut Self| match arguments.is_empty() {
            true => Value::default(),
            false => walker.iterate(&first, call.line),
        };
        match name {
            "str" | "bytes" => match arguments.is_empty() {
                true => Text::at("", (self.file, call.line)).into(),
                false => {
                    let shown = strings::shown(&first);
                    self.placed(shown, call.line)
                }
            },
            "staticmethod" | "classmethod" => first,
            "property" => Value::unknown(),
            "list" | "tuple" if arguments.is_empty() => Value::tuple(Vec::new()),
            "list" | "tuple" if first.iter().all(|ty| matches!(ty, Ty::Tuple(_))) => first,
            "list" | "tuple" | "set" | "frozenset" | "sorted" | "reversed" | "iter" | "aiter"
            | "filter" => {
                if name == "filter" {
                    let all = arguments.value("", 1).unwrap_or_else(Value::unknown);
                    return self.iterate(&all, call.line).many();
                }
                let items = items(self);
                match arguments.is_empty() {
                    true => Value::tuple(Vec::new()),
                    false => items.many(),
                }
            }
            "next" | "anext" | "min" | "max" => {
                items(self).or(arguments.value("default", 1).unwrap_or_default())
            }
            "enumerate" => {
                let items = items(self);
                Value::tuple(vec![Value::other(), items]).many()
            }
            "zip" => {
                let all = arguments.positions();
                let all = all
                    .iter()
                    .map(|value| self.iterate(value, call.line))
                    .collect();
                Value::tuple(all).many()
            }
            "map" => {
                let item = arguments.value("", 1).unwrap_or_else(Value::unknown);
                self.iterate(&item, call.line);
                let one = first.each(|ty| match ty {
                    Ty::Function(id) => self.returned(*id, None),
                    Ty::Lambda(value) => (**value).clone(),
                    Ty::Class(id, own) => Ty::Instance(*id, *own).into(),
                    _ => Value::unknown(),
                });
                one.many()
            }
            "dict" => match first.iter().next() {
                Some(Ty::Map(_)) if !arguments.is_empty() => first,
                _ => {
                    let mut entries = arguments.named();
                    if !arguments.positions().is_empty() {
                        entries.rest = Value::unknown();
                    }
                    Value::entries(entries)
                }
            },
            "type" => first.each(|ty| match ty {
                Ty::Instance(class, own) => Ty::Class(*class, *own).into(),
                _ => Value::unknown(),
            }),
            // This runs code that nobody sees.
            "exec" | "eval" | "__import__" => {
                self.unresolved(name, call.line);
                Value::unknown()
            }
            "vars" | "globals" | "locals" | "object" => Value::unknown(),
            "object.__new__" => self.made_by(&first),
            "dict.fromkeys" => arguments.first_of("value", 1).map(),
            _ if name.contains('.') => Value::unknown(),
            "open" => eval::external(path, "()"),
            _ => Value::other(),
        }
    }
}
