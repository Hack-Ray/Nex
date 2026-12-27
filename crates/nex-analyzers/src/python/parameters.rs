//! The parameters of Python libraries, written in the way of the database.
//!
//! The analyzer of the database gets `$1` for all of them. Which value stands there does not
//! matter, and lines never change. PostgreSQL does not accept a parameter in some places where
//! psycopg2 puts a value into the text, so something else that is valid stands there.

use crate::postgres::lex::{tokens, Kind};

/// How a parameter is written for a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    /// `$1`
    Number,
    /// `@name`
    At,
}

/// `%s`, `%(name)s` and `%%` of psycopg. It replaces them everywhere, also in strings.
pub fn percent(text: &str) -> String {
    let mut done = String::with_capacity(text.len());
    let mut rest = text;
    // How much is left where a name can end. Without this, each `%(` would search for it.
    let mut end = text.len() + 1;
    while let Some(at) = rest.find('%') {
        done.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if rest.starts_with('(') && rest.len() < end {
            end = rest.find([')', '\n']).map_or(0, |at| rest.len() - at);
        }
        let named = rest.starts_with('(').then(|| rest.len().checked_sub(end));
        let named = named.flatten().and_then(|at| rest[at..].strip_prefix(')'));
        let named = named.filter(|after| is_format(after));
        if let Some(after) = named {
            done.push_str("$1");
            rest = &after[1..];
        } else if is_format(rest) {
            done.push_str("$1");
            rest = &rest[1..];
        } else {
            done.push('%');
            rest = rest.strip_prefix('%').unwrap_or(rest);
        }
    }
    done.push_str(rest);
    fitted(done)
}

/// The second letter tells psycopg 3 how to send the value.
fn is_format(text: &str) -> bool {
    text.starts_with(['s', 'b', 't'])
}

/// `:name` in `text()` of SQLAlchemy, where `\:` stands for a colon and `::` is none.
pub fn colon(text: &str, sign: Sign) -> String {
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut done = String::with_capacity(text.len());
    let mut rest = text;
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if c == '\\' && after.starts_with(':') {
            done.push(':');
            rest = &after[1..];
            before = Some(':');
            continue;
        }
        let end = after.find(|c| !in_name(c)).unwrap_or(after.len());
        let is_start = !before.is_some_and(|b| in_name(b) || b == ':');
        if c == ':' && is_start && end > 0 {
            match sign {
                Sign::Number => done.push_str("$1"),
                Sign::At => {
                    let word = done.trim_end().rsplit(|c| !in_name(c)).next();
                    let is_list = word.is_some_and(|w| w.eq_ignore_ascii_case("in"));
                    let (open, close) = if is_list { ("(", ")") } else { ("", "") };
                    done.extend([open, "@", &after[..end], close]);
                }
            }
            before = after[..end].chars().next_back();
            rest = &after[end..];
            continue;
        }
        done.push(c);
        before = Some(c);
        rest = after;
    }
    match sign {
        Sign::Number => fitted(done),
        Sign::At => done,
    }
}

/// Give parameters the form that the grammar of PostgreSQL has at their place.
fn fitted(text: String) -> String {
    let Ok(all) = tokens(&text) else {
        return text;
    };
    let mut done = String::with_capacity(text.len());
    let mut copied = 0;
    for (index, token) in all
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind == Kind::Param)
    {
        let is = |back: usize, word: &str| {
            let before = index.checked_sub(back).map(|at| all[at]);
            before.is_some_and(|t| t.is_word(&text, word))
        };
        let typed = ["interval", "date", "time", "timestamp", "timestamptz"];
        let with = if is(1, "in") || is(1, "values") {
            "($1)"
        } else if is(1, "is") || (is(1, "not") && is(2, "is")) {
            "NULL"
        } else if typed.iter().any(|word| is(1, word)) {
            "'0'"
        } else {
            continue;
        };
        done.push_str(&text[copied..token.start]);
        done.push_str(with);
        copied = token.end;
    }
    done.push_str(&text[copied..]);
    done
}
