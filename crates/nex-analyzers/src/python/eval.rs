//! What an expression can be. Each one is evaluated once, since that also reports its calls.

use super::annotations::generic;
use super::libraries::{self, Db, Does};
use super::modules::Module;
use super::orm::{Orm, Target};
use super::solve::{Key, Stage};
use super::strings;
use super::text::Text;
use super::value::{Entries, Id, Own, Ty, Value};
use super::walk::{or_else, Use, Walker};
use ruff_python_ast::{self as ast, Expr, Number, Operator, StringLiteral};
use ruff_text_size::Ranged;
use std::rc::Rc;

/// Parts of the way to something in a library.
const MAX_PATH: usize = 10;
/// Modules that take names from others with `*`.
const MAX_STARS: usize = 8;

const BUILTINS: &str = "abs aiter all anext any ascii bin bool breakpoint bytearray bytes callable chr classmethod compile complex delattr dict dir divmod enumerate eval exec filter float format frozenset getattr globals hasattr hash help hex id input int isinstance issubclass iter len list locals map max memoryview min next object oct open ord pow print property range repr reversed round set setattr slice sorted staticmethod str sum super tuple type vars zip __import__ BaseException Exception ArithmeticError AssertionError AttributeError EOFError ImportError IndexError KeyError KeyboardInterrupt LookupError MemoryError ModuleNotFoundError NameError NotImplementedError OSError IOError OverflowError PermissionError RecursionError RuntimeError StopIteration StopAsyncIteration SyntaxError SystemExit TimeoutError TypeError UnicodeError ValueError ZeroDivisionError Warning NotImplemented Ellipsis __name__ __file__ __doc__";

impl<'a> Walker<'_, 'a> {
    pub fn eval(&mut self, expr: &'a Expr) -> Value {
        let value = self.callee(expr);
        let value = self.settle(value);
        if let Expr::Call(call) = expr {
            let line = match &*call.func {
                Expr::Attribute(attribute) => self.line(&attribute.attr),
                _ => self.line(expr),
            };
            self.read_query(&value, line);
        }
        if matches!(expr, Expr::Name(_) | Expr::Attribute(_)) {
            let line = match expr {
                Expr::Attribute(attribute) => self.line(&attribute.attr),
                _ => self.line(expr),
            };
            for ty in value.iter() {
                if let Ty::Function(id) | Ty::Method(id, _) = ty {
                    self.refer(*id, "USES", line);
                    self.expose(*id);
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
                // Only the final operation of a chain decides whether a QuerySet reads
                // or writes. Keep intermediate calls lazy, e.g. filter(...).delete().
                let object = if node.value.is_call_expr() {
                    let value = self.callee(&node.value);
                    self.settle(value)
                } else {
                    self.eval(&node.value)
                };
                let object = self
                    .member_of_enum(&node.value, &node.attr)
                    .unwrap_or(object);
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
                let mut all = Value::default();
                for value in &node.values {
                    let value = self.eval(value);
                    if node.op == ast::BoolOp::Or {
                        all = or_else(all, &value);
                    }
                    all = all.or(value);
                }
                all
            }
            Expr::Compare(node) => {
                node.operands.iter().for_each(|part| drop(self.eval(part)));
                Value::other()
            }
            Expr::If(node) => {
                self.eval(&node.test);
                let mut values = Vec::new();
                let mut ways = Vec::new();
                for (is_true, part) in [(true, &node.body), (false, &node.orelse)] {
                    ways.push(self.way(|walker| {
                        walker.narrow(&node.test, is_true);
                        values.push(walker.eval(part));
                    }));
                }
                self.meet(ways, true);
                let (no, yes) = (values.remove(1), values.remove(0));
                match self.tested(node) {
                    Some(true) => or_else(yes, &no).or(no),
                    Some(false) => or_else(no, &yes).or(yes),
                    None => yes.or(no),
                }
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

    /// For `x if x else y` and `y if x is None else x`, whether `x` comes first.
    fn tested(&self, node: &ast::ExprIf) -> Option<bool> {
        let shown = |expr: &Expr| self.source.slice(expr.range());
        let (yes, no) = (shown(&node.body), shown(&node.orelse));
        let is_none = |c: &ast::ExprCompare| c.operands[1].is_none_literal_expr();
        match &*node.test {
            Expr::UnaryOp(test) if test.op == ast::UnaryOp::Not => {
                (shown(&test.operand) == no).then_some(false)
            }
            Expr::Compare(test) if is_none(test) => match test.ops[0] {
                ast::CmpOp::Is | ast::CmpOp::Eq => {
                    (shown(&test.operands[0]) == no).then_some(false)
                }
                _ => (shown(&test.operands[0]) == yes).then_some(true),
            },
            test => (shown(test) == yes).then_some(true),
        }
    }

    /// In `Class.NAME.method`, the object behind the value of the name.
    fn member_of_enum(&mut self, expr: &'a Expr, method: &str) -> Option<Value> {
        let class = expr.as_attribute_expr()?.value.as_name_expr()?;
        let class = self
            .name(&class.id)
            .cloned()
            .or_else(|| self.global(self.file, &class.id, 0))?;
        let found = class.iter().find_map(|ty| match ty {
            Ty::Class(id, _) => Some(*id),
            _ => None,
        })?;
        let order = self.state.order(found);
        let is_enum = |ty: &Ty| matches!(ty, Ty::External(path) if path.starts_with("enum."));
        let is_member =
            order.foreign.iter().any(is_enum) && self.find(found, Own::Exact, method).is_some();
        is_member.then(|| Ty::Instance(found, Own::Exact).into())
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
            return self.alias(|walker| walker.annotation_of(&object, &node.slice));
        }
        let key = self.eval(&node.slice);
        let line = self.line(node);
        let name = self.constant(&key);
        let object = self.present(&object);
        object.each(|ty| match ty {
            Ty::Orm(Orm::Query(..)) if node.slice.is_slice_expr() => ty.clone().into(),
            Ty::Orm(Orm::Query(..)) => self.items(&ty.clone().into()),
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
            Ty::Class(..) | Ty::Alias(..) => ty.clone().into(),
            Ty::Instance(class, _) if self.is_typed_dict(*class) => {
                let text = node.slice.as_string_literal_expr();
                let key = text.map(|text| text.value.to_str());
                key.map_or(Value::unknown(), |key| {
                    self.attribute(&ty.clone().into(), key, line)
                })
            }
            Ty::Instance(..) => {
                let method = self.attribute(&ty.clone().into(), "__getitem__", line);
                self.call_plain(&method, line)
            }
            Ty::Other | Ty::Int(_) => Value::other(),
            _ => Value::unknown(),
        })
    }

    fn is_typed_dict(&self, class: Id) -> bool {
        let order = self.state.order(class);
        let mut foreign = order.foreign.iter();
        foreign.any(|ty| matches!(ty, Ty::External(path) if path.ends_with(".TypedDict")))
    }

    /// The elements of a container, without the code that an iterator runs.
    pub fn items(&mut self, value: &Value) -> Value {
        if value.is_empty() {
            return Value::default();
        }
        let items = value.each(|ty| match ty {
            Ty::Tuple(all) => all.iter().cloned().fold(Value::default(), Value::or),
            Ty::Many(all) => (**all).clone(),
            Ty::Orm(Orm::Query(Target::Model(id), _)) => Ty::Instance(*id, Own::Exact).into(),
            Ty::Db(Db::Result) => Value::unknown(),
            Ty::Text(_) | Ty::Other | Ty::Db(_) | Ty::Int(_) => Value::other(),
            Ty::External(path) => external(path, "[]"),
            Ty::None => Value::default(),
            _ => Value::unknown(),
        });
        // An empty list can be filled where nobody sees it.
        self.settle(items)
    }

    pub fn iterate(&mut self, value: &Value, line: u32) -> Value {
        value.each(|ty| match ty {
            Ty::Instance(class, own) => {
                let found = ["__iter__", "__aiter__"].iter().find_map(|name| {
                    let method = self.find(*class, *own, name)?;
                    Some(self.call_plain(&method, line))
                });
                match found {
                    None if self.is_early(*class) => self.settle(Value::default()),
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
        self.present(value).each(|ty| match ty {
            Ty::Context(inner) => (**inner).clone(),
            Ty::Instance(class, own) => {
                let mut result = None;
                for name in ["__enter__", "__aenter__", "__exit__", "__aexit__"] {
                    if let Some(method) = self.find(*class, *own, name) {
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
                    None if self.is_early(*class) => self.settle(Value::default()),
                    None => Value::unknown(),
                }
            }
            Ty::Db(_) | Ty::External(_) | Ty::Other => ty.clone().into(),
            _ => Value::unknown(),
        })
    }

    // ---- Names and attributes ------------------------------------------------------------

    pub(super) fn load(&mut self, name: &'a str) -> Value {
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
            let value = self.read(Key::Global(file, name));
            if !project.index.typed[file].contains(name) {
                return Some(value);
            }
            let annotation = self.known(Key::GlobalType(file, name));
            return Some(match (annotation.is_empty(), annotation.has_object()) {
                (true, _) if self.state.stage < Stage::Classes => self.settle(annotation),
                (_, true) => self.refine(annotation, value),
                _ => value,
            });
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
        self.present(object).each(|ty| match ty {
            Ty::Anything | Ty::Unknown | Ty::Unsure(_) | Ty::Super(_) | Ty::None => match ty {
                Ty::Super(class) => self.of_base(*class, name, line),
                Ty::Unsure(_) => ty.clone().into(),
                _ => Ty::Bound(Rc::new(Ty::Unknown), name.into()).into(),
            },
            Ty::Lost(_) => Ty::Lost(name.into()).into(),
            Ty::Bound(inner, _) => match **inner {
                Ty::Unknown | Ty::Db(_) | Ty::Instance(..) => {
                    Ty::Bound(Rc::new(Ty::Unknown), name.into()).into()
                }
                _ => Value::other(),
            },
            Ty::External(path) => match (&**path, name) {
                ("flask_sqlalchemy.SQLAlchemy()", "session") => Db::Session(None).into(),
                ("flask_sqlalchemy.SQLAlchemy()", "engine") => Db::Engine(None).into(),
                // It has the functions of the library too.
                (
                    "flask_sqlalchemy.SQLAlchemy()",
                    "text" | "select" | "insert" | "update" | "delete",
                ) => external("sqlalchemy", &format!(".{name}")),
                _ => external(path, &format!(".{name}")),
            },
            Ty::Orm(_) => Ty::Bound(Rc::new(ty.clone()), name.into()).into(),
            Ty::Db(db) => match (db.attribute(name), db.method(name)) {
                (Some(db), _) => db.into(),
                (_, Does::Nothing) => Value::other(),
                (_, Does::Unlisted) => Ty::Bound(Rc::new(Ty::Unknown), name.into()).into(),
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
            Ty::Instance(class, own) if name == "__class__" => Ty::Class(*class, *own).into(),
            Ty::Instance(class, own) => self.of_class((*class, *own), name, true, line),
            Ty::Class(class, own) => self.of_class((*class, *own), name, false, line),
            // Of a member of an `Enum`.
            Ty::Text(_) if name == "value" => ty.clone().into(),
            Ty::Text(_)
            | Ty::Statement(_)
            | Ty::ManyTexts
            | Ty::Tuple(_)
            | Ty::Many(_)
            | Ty::Map(_) => Ty::Bound(Rc::new(ty.clone()), name.into()).into(),
            Ty::Function(_) | Ty::Method(..) | Ty::Lambda(_) => {
                Ty::Bound(Rc::new(Ty::Unknown), name.into()).into()
            }
            Ty::Int(_) => Ty::Bound(Rc::new(ty.clone()), name.into()).into(),
            Ty::Other => Value::other(),
            Ty::Alias(value, _) => self.attribute(value, name, line),
            Ty::Context(_) => Value::unknown(),
        })
    }

    /// Relative to its source, like in all other places.
    fn shown(&self, module: &Module) -> String {
        match self.project.modules.file(module) {
            Some(file) => self.project.files[file].path.to_owned(),
            None => module.path.to_string(),
        }
    }

    pub fn refer(&mut self, func: Id, kind: &'static str, line: u32) {
        if self.in_alias && kind == "USES" {
            self.called.insert(func);
        }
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
    let mut done: Option<Value> = None;
    // Parts in a row with only one text. Adding each one to a value would copy all before it.
    let mut open: Option<Text> = None;
    for part in parts {
        let mut all = part.iter();
        let one = match (all.next(), all.next()) {
            (Some(Ty::Text(text)), None) => Some(text),
            _ => None,
        };
        open = match (open, one) {
            (None, Some(text)) => Some((**text).clone()),
            (Some(before), Some(text)) => Some(before.join(text)),
            (before, None) => {
                let all = done.into_iter().chain(before.map(Value::from));
                let all = all.chain([part]);
                done = all.reduce(|all, part| strings::add(&all, &part));
                None
            }
        };
    }
    let all = done.into_iter().chain(open.map(Value::from));
    let all = all.reduce(|all, part| strings::add(&all, &part));
    all.unwrap_or_else(|| Text::at("", (0, 1)).into())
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

/// Something that belongs to something else in a library. Of a long way only the start and the
/// last part count, and the same element or attribute of itself is nothing new.
pub fn external(path: &str, more: &str) -> Value {
    if more != "()" && path.ends_with(more) {
        return Value::external(path);
    }
    let parts = path.matches(['.', '(', '[']).count();
    let last = path.rfind(['.', '(', '[']).filter(|_| parts >= MAX_PATH);
    let start = last.map_or(path, |at| &path[..at]);
    Value::external(format!("{start}{more}"))
}
