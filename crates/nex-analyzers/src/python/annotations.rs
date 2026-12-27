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
        // Also a dependency of FastAPI is there.
        if name == Generic::Same {
            all.iter().skip(1).for_each(|part| drop(self.eval(part)));
        }
        let mut at = |index: Option<usize>| match index.and_then(|index| all.get(index)) {
            Some(expr) => self.annotation(expr),
            None => Value::unknown(),
        };
        let last = all.len().checked_sub(1);
        match name {
            Generic::Same => at(Some(0)),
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
                Ty::Instance(class, _) => Ty::Class(*class).into(),
                _ => Value::unknown(),
            }),
            Generic::Text => Text::unknown().into(),
            Generic::Open => Value::unknown(),
        }
    }

    /// An object of a class.
    pub fn meaning(&mut self, class: &Value) -> Value {
        class.each(|ty| match ty {
            Ty::Class(id) => Ty::Instance(*id, Own::No).into(),
            Ty::Alias(value) => (**value).clone(),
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
