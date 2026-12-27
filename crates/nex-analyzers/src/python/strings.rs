//! Operators and methods of strings on values that can be several texts.

use super::text::{self, Field, Text};
use super::value::{Entries, Ty, Value};
use std::rc::Rc;

/// More combinations than a value may have.
const MAX_PAIRS: usize = 32;

/// Something is not known yet, or neither is a text.
pub fn other(left: &Value, right: &Value) -> Value {
    match left.is_empty() || right.is_empty() {
        true => Value::default(),
        false if left.is_known() && right.is_known() => Value::other(),
        false => Value::unknown(),
    }
}

fn is_text(ty: &Ty) -> bool {
    matches!(ty, Ty::Text(_) | Ty::ManyTexts)
}

fn has_text(value: &Value) -> bool {
    value.iter().any(is_text)
}

pub fn add(left: &Value, right: &Value) -> Value {
    if left.is_empty() || right.is_empty() {
        return Value::default();
    }
    let count = |value: &Value| value.iter().filter(|ty| is_text(ty)).count();
    if count(left) * count(right) > MAX_PAIRS {
        return Ty::ManyTexts.into();
    }
    let any_text = has_text(left) || has_text(right);
    left.each(|a| {
        right.each(|b| match (a, b) {
            (Ty::Text(a), Ty::Text(b)) => (**a).clone().join(b).into(),
            (Ty::ManyTexts, _) | (_, Ty::ManyTexts) => Ty::ManyTexts.into(),
            (Ty::Text(a), _) => (**a).clone().join(&Text::unknown()).into(),
            _ if any_text => Text::unknown().into(),
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                Value::tuple(a.iter().chain(b.iter()).cloned().collect())
            }
            (Ty::Tuple(_) | Ty::Many(_), Ty::Tuple(_) | Ty::Many(_)) => {
                Value::from(a.clone()).or(b.clone().into())
            }
            _ => other(&a.clone().into(), &b.clone().into()),
        })
    })
}

/// What `str()` and formats without options make of it. It keeps every alternative.
pub fn shown(value: &Value) -> Value {
    value.each(|ty| match ty {
        Ty::Text(_) | Ty::ManyTexts => ty.clone().into(),
        Ty::Int(number) => Text::at(number.to_string(), (usize::MAX, 0)).into(),
        _ => Text::unknown().into(),
    })
}

/// The only text that it can be.
fn single(value: &Value) -> Option<Text> {
    let shown = shown(value);
    let mut all = shown.iter();
    match (all.next(), all.next()) {
        (Some(Ty::Text(text)), None) if text.whole => Some((**text).clone()),
        _ => None,
    }
}

pub fn percent(left: &Value, right: &Value) -> Value {
    if !has_text(left) || right.is_empty() {
        return other(left, right);
    }
    left.each(|ty| {
        let Ty::Text(text) = ty else {
            return ty.clone().into();
        };
        let results = right.each(|ty| {
            let field = |field: Field| match (field, ty) {
                (Field::Position(at), Ty::Tuple(all)) => single(all.get(at)?),
                (Field::Position(0), Ty::Map(_)) => None,
                (Field::Position(0), one) => single(&one.clone().into()),
                (Field::Name(name), Ty::Map(entries)) => named(entries, name),
                _ => None,
            };
            text::percent(text, field).into()
        });
        results
    })
}

fn named(entries: &Entries, name: &str) -> Option<Text> {
    let is_sure = entries.rest.is_empty();
    single(entries.named.get(name).filter(|_| is_sure)?)
}

/// `named` has the arguments with a name. `None` stands for arguments that are not known.
pub fn format(text: &Text, positions: Option<&[Value]>, named: Option<&Entries>) -> Text {
    text::format(text, |field| match field {
        Field::Position(at) => single(positions?.get(at)?),
        Field::Name(name) => self::named(named?, name),
    })
}

/// `separator.join(parts)`
pub fn join(separator: &Text, parts: &Ty) -> Value {
    let Ty::Tuple(parts) = parts else {
        return Text::unknown().into();
    };
    let mut done = Value::from(Text::at("", separator.places[0]));
    let separator = Value::from(separator.clone());
    for (at, part) in parts.iter().enumerate() {
        if at > 0 {
            done = add(&done, &separator);
        }
        done = add(&done, part);
    }
    done
}

/// Methods that give another text or something without any.
pub fn method(text: &Rc<Text>, name: &str, arguments: &[Value]) -> Value {
    let plain = arguments.is_empty();
    match name {
        "strip" | "lstrip" | "rstrip" if plain => {
            text.trim(name != "rstrip", name != "lstrip").into()
        }
        "encode" | "decode" | "as_string" | "as_bytes" => Ty::Text(text.clone()).into(),
        "lower" | "casefold" if plain => text.map(str::to_lowercase).into(),
        "upper" if plain => text.map(str::to_uppercase).into(),
        "replace" => {
            let [from, to] = arguments else {
                return Text::unknown().into();
            };
            let both = single(from).zip(single(to));
            let done = both.and_then(|(from, to)| text.replace(&from.value, &to.value));
            done.unwrap_or_else(Text::unknown).into()
        }
        "split" | "rsplit" | "splitlines" | "partition" | "rpartition" => {
            Value::from(Text::unknown()).many()
        }
        "startswith" | "endswith" | "find" | "index" | "count" | "isdigit" | "isalpha"
        | "isidentifier" => Value::other(),
        _ => Text::unknown().into(),
    }
}
