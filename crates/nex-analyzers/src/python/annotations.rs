//! What a value with an annotation can be.

use super::eval::external;
use super::libraries;
use super::text::Text;
use super::value::{Own, Ty, Value};
use super::walk::Walker;
use ruff_python_ast::{Expr, Operator};

impl<'a> Walker<'_, 'a> {
    /// What a value with this annotation can be.
    pub fn annotation(&mut self, expr: &'a Expr) -> Value {
        match expr {
            Expr::StringLiteral(text) => match self.source.quoted.get(&text.range.start()) {
                Some(inner) => self.annotation(inner),
                None => Value::unknown(),
            },
            Expr::NoneLiteral(_) => Ty::None.into(),
            Expr::BinOp(node) if node.op == Operator::BitOr => {
                let left = self.annotation(&node.left);
                left.or(self.annotation(&node.right))
            }
            Expr::Subscript(node) => {
                let base = self.callee(&node.value);
                self.annotation_of(&base, &node.slice)
            }
            Expr::Name(_) | Expr::Attribute(_) => {
                let class = self.callee(expr);
                self.meaning(&class)
            }
            _ => Value::unknown(),
        }
    }

    /// `base[slice]`
    pub fn annotation_of(&mut self, base: &Value, slice: &'a Expr) -> Value {
        let all: Vec<&Expr> = match slice {
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            one => vec![one],
        };
        let name = base.iter().find_map(|ty| match ty {
            Ty::External(path) => generic(path),
            _ => None,
        });
        let Some(name) = name else {
            return self.meaning(base);
        };
        if name == Generic::Same {
            let value = all.first().map(|first| self.annotation(first));
            let value = value.unwrap_or_else(Value::unknown);
            // Also a dependency of FastAPI is there.
            for part in all.iter().skip(1) {
                let more = self.eval(part);
                self.depend(part, &more, &value);
            }
            return value;
        }
        let mut at = |index: Option<usize>| match index.and_then(|index| all.get(index)) {
            Some(expr) => self.annotation(expr),
            None => Value::unknown(),
        };
        let last = all.len().checked_sub(1);
        match name {
            Generic::Same => unreachable!("handled above"),
            Generic::Optional => at(Some(0)).or(Ty::None.into()),
            Generic::Union => {
                let all = (0..all.len()).map(|index| at(Some(index)));
                all.fold(Value::default(), Value::or)
            }
            Generic::Last => at(last),
            Generic::Many => at(Some(0)).many(),
            Generic::Map => at(last).map(),
            Generic::Context => at(Some(0)).context(),
            Generic::Tuple if all.last().is_some_and(|e| e.is_ellipsis_literal_expr()) => {
                at(Some(0)).many()
            }
            Generic::Tuple => Value::tuple((0..all.len()).map(|index| at(Some(index))).collect()),
            Generic::Class => at(Some(0)).each(|ty| match ty {
                Ty::Instance(class, own) => Ty::Class(*class, *own).into(),
                _ => Value::unknown(),
            }),
            Generic::Text => Text::unknown().into(),
            Generic::Open => Value::unknown(),
        }
    }

    /// Remember what a framework calls for a parameter that has `Depends()` in `part`.
    fn depend(&mut self, part: &Expr, value: &Value, annotation: &Value) {
        for ty in value.iter() {
            let Ty::Alias(given, called) = ty else {
                continue;
            };
            // The call itself is a use already.
            if !part.is_call_expr() {
                self.called.extend(called.iter());
            }
            // Without a function it is the type.
            if **given != Value::other() || !called.is_empty() {
                continue;
            }
            for ty in annotation.iter() {
                if let Ty::Instance(class, own) = ty {
                    let made = self.find(*class, *own, "__init__").unwrap_or_default();
                    self.called.extend(made.iter().filter_map(|ty| match ty {
                        Ty::Method(id, _) => Some(*id),
                        _ => None,
                    }));
                }
            }
        }
    }

    /// The annotation of a parameter or field, and its default. A framework calls the
    /// functions there for the function or class that has it.
    pub fn typed(&mut self, annotation: Option<&'a Expr>, default: Option<&'a Expr>) -> Value {
        let outer = std::mem::take(&mut self.called);
        let given = default.map(|default| self.eval(default));
        let value = annotation.map(|annotation| self.annotation(annotation));
        if let (Some(part), Some(given)) = (default, &given) {
            self.depend(part, given, value.as_ref().unwrap_or(&Value::default()));
        }
        let called = std::mem::replace(&mut self.called, outer);
        if let Some(part) = annotation.or(default) {
            let line = self.line(part);
            for id in called {
                self.refer(id, "USES", line);
            }
        }
        let given = given.unwrap_or_default().each(|ty| match ty {
            Ty::Alias(value, _) if **value == Value::other() => Value::default(),
            Ty::Alias(value, _) => (**value).clone(),
            other => other.clone().into(),
        });
        match value {
            Some(value) if value.is_blank() => value.or(given),
            Some(value) => value,
            None => given.or(Value::unknown()),
        }
    }

    /// A type that code gives a name, with the functions that belong to it.
    pub fn alias(&mut self, make: impl FnOnce(&mut Self) -> Value) -> Value {
        let outer = std::mem::take(&mut self.called);
        let in_alias = std::mem::replace(&mut self.in_alias, true);
        let value = make(self);
        self.in_alias = in_alias;
        let called = std::mem::replace(&mut self.called, outer);
        value.alias(called)
    }

    /// An object of a class.
    pub fn meaning(&mut self, class: &Value) -> Value {
        class.each(|ty| match ty {
            Ty::Class(id, _) => Ty::Instance(*id, Own::No).into(),
            Ty::Alias(value, called) => {
                self.called.extend(called.iter());
                (**value).clone()
            }
            Ty::None => Ty::None.into(),
            Ty::Module(_) | Ty::Other => Value::other(),
            Ty::External(path) => {
                if let Some(db) = libraries::instance(path) {
                    return db.into();
                }
                let class = self.func.and_then(|id| self.project.index.funcs[id].class);
                match &**path {
                    "builtins.str"
                    | "builtins.bytes"
                    | "typing.LiteralString"
                    | "typing.AnyStr"
                    | "typing.Text" => Text::unknown().into(),
                    "builtins.object" | "typing.Any" => Value::unknown(),
                    "typing.Self" | "typing_extensions.Self" => {
                        class.map_or(Value::unknown(), |id| Ty::Instance(id, Own::Yes).into())
                    }
                    _ => match generic(path) {
                        Some(Generic::Many | Generic::Tuple) => Value::unknown().many(),
                        Some(Generic::Map) => Value::unknown().map(),
                        Some(_) => Value::unknown(),
                        None if &**path == "builtins.callable" => Value::unknown(),
                        None if path.starts_with("builtins.") => Value::other(),
                        // A type variable, for example.
                        None if path.contains('(') => Value::unknown(),
                        None => external(path, "()"),
                    },
                }
            }
            _ => Value::unknown(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generic {
    /// Its first argument.
    Same,
    Optional,
    Union,
    Last,
    Many,
    Map,
    Context,
    Tuple,
    Class,
    Text,
    Open,
}

/// What the arguments of a type mean.
pub fn generic(path: &str) -> Option<Generic> {
    let (module, name) = path.rsplit_once('.')?;
    let modules = [
        "typing",
        "typing_extensions",
        "builtins",
        "collections",
        "collections.abc",
        "contextlib",
        "dataclasses",
        "sqlalchemy.orm",
    ];
    if !modules.contains(&module) {
        return None;
    }
    Some(match name {
        "Annotated" | "Final" | "ClassVar" | "Required" | "NotRequired" | "ReadOnly"
        | "Awaitable" | "InitVar" | "Mapped" => Generic::Same,
        "Optional" => Generic::Optional,
        "Union" => Generic::Union,
        "Coroutine" => Generic::Last,
        "List" | "list" | "Set" | "set" | "FrozenSet" | "frozenset" | "Sequence"
        | "MutableSequence" | "Collection" | "Iterable" | "Iterator" | "Generator"
        | "AsyncIterable" | "AsyncIterator" | "AsyncGenerator" | "Deque" | "deque"
        | "AbstractSet" => Generic::Many,
        "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "defaultdict"
        | "OrderedDict" => Generic::Map,
        "ContextManager"
        | "AsyncContextManager"
        | "AbstractContextManager"
        | "AbstractAsyncContextManager" => Generic::Context,
        "Tuple" | "tuple" => Generic::Tuple,
        "Type" | "type" => Generic::Class,
        "Literal" => Generic::Text,
        "Callable" => Generic::Open,
        _ => return None,
    })
}
