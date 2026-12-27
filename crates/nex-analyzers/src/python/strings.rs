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
        // Of the project, it decides what the operator does.
        false if left.has_ours() || right.has_ours() => Value::unknown(),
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
    let any_text = has_text(left) || has_text(right);
    let mut pairs = 0;
    let mut done = Value::default();
    for (a, b) in left.iter().flat_map(|a| right.iter().map(move |b| (a, b))) {
        pairs += usize::from(is_text(a) && is_text(b));
        if pairs > MAX_PAIRS {
            return done.or(Ty::ManyTexts.into());
        }
        done = done.or(match (a, b) {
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
        });
    }
    done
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

/// A part of a format for each text that it can be. `make` gets a function that chooses one of
/// them, and runs once for each combination.
fn each_way(make: impl Fn(&mut dyn FnMut(&Value) -> Option<Text>) -> Text) -> Value {
    let mut done = Value::default();
    // What was chosen for each part, and how many there are.
    let mut ways: Vec<(usize, usize)> = Vec::new();
    for _ in 0..MAX_PAIRS {
        let mut at = 0;
        let mut is_open = false;
        let text = make(&mut |value| {
            let shown = shown(value);
            is_open |= shown.is_empty();
            if at == ways.len() {
                ways.push((0, shown.iter().len()));
            }
            at += 1;
            single(&shown.iter().nth(ways[at - 1].0)?.clone().into())
        });
        if is_open {
            return Value::default();
        }
        done = done.or(text.into());
        ways.truncate(at);
        while let Some((way, count)) = ways.pop() {
            if way + 1 < count {
                ways.push((way + 1, count));
                break;
            }
        }
        if ways.is_empty() {
            return done;
        }
    }
    done.or(Ty::ManyTexts.into())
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
            each_way(|choose| {
                text::percent(text, |field| match (field, ty) {
                    (Field::Position(at), Ty::Tuple(all)) => choose(all.get(at)?),
                    (Field::Position(0), Ty::Map(_)) => None,
                    (Field::Position(0), one) => choose(&one.clone().into()),
                    (Field::Name(name), Ty::Map(entries)) => choose(named(entries, name)?),
                    _ => None,
                })
            })
        });
        results
    })
}

fn named<'v>(entries: &'v Entries, name: &str) -> Option<&'v Value> {
    let is_sure = entries.rest.is_empty();
    entries.named.get(name).filter(|_| is_sure)
}

/// `named` has the arguments with a name. `None` stands for arguments that are not known.
pub fn format(text: &Text, positions: Option<&[Value]>, named: Option<&Entries>) -> Value {
    each_way(|choose| {
        text::format(text, |field| match field {
            Field::Position(at) => choose(positions?.get(at)?),
            Field::Name(name) => choose(self::named(named?, name)?),
        })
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
