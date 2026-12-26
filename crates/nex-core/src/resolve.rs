//! Decide which database object a name means, without guessing.
//!
//! - `alias::schema.name` looks only in that source.
//! - Otherwise only the database bound to the referring source is searched. If the
//!   object is not there the answer is `NotFound`, never another database.
//! - Without a binding the answer is at best `Ambiguous`, even for one candidate:
//!   the right database may simply not have been added yet.
//! - Without a schema SQL Server tries the caller's default schema, which is unknown
//!   here, and then `dbo`. Only a sole match in `dbo` is therefore certain.
//!
//! Names are compared by Unicode lowercase, like SQL Server's usual case-insensitive
//! collations. Other collation rules (accents, width, Turkish i) are not modelled. In
//! a case-sensitive database, names that differ only by case are reported as ambiguous.
//! `database.schema.name` is rejected, because the physical database name of a source
//! is not known. A reference written inside a database's own scripts gets no special
//! treatment; an analyzer that knows the origin should qualify the name.

use crate::config::Config;
use crate::error::{Error, Result};

/// An object defined in a source. Identifiers are plain, without brackets or quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Source ID.
    pub source: String,
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Match {
    /// `alias::schema.name`, usable as input again.
    pub qualified: String,
    /// Source ID.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Resolved(Match),
    /// All possible objects, sorted. A single entry is likely but unconfirmed.
    Ambiguous(Vec<Match>),
    NotFound,
}

struct SqlServer;
impl crate::DatabaseRules for SqlServer {
    fn kind(&self) -> &str {
        "sqlserver"
    }
    fn default_schema(&self) -> &str {
        "dbo"
    }
    fn normalize(&self, id: &str) -> String {
        id.to_lowercase()
    }
}

/// `from` is the alias or ID of the source that contains the reference.
pub fn resolve(
    config: &Config,
    from: &str,
    name: &str,
    candidates: &[Candidate],
) -> Result<Resolution> {
    resolve_with_rules(config, from, name, candidates, |_| &SqlServer)
}

/// Select identifier rules by exact source ID, including for unbound searches.
pub fn resolve_with_rules<'a>(
    config: &Config,
    from: &str,
    name: &str,
    candidates: &[Candidate],
    rules_for: impl Fn(&str) -> &'a dyn crate::DatabaseRules,
) -> Result<Resolution> {
    let from = config.require(from)?;
    let (alias, object) = split_alias(name)?;
    let (schema, object) = parse_object(object).ok_or_else(|| invalid(name))?;
    let target = match alias {
        Some(alias) => Some(config.require(alias)?),
        None => config.database_of(&from).map(str::to_owned),
    };
    if let Some(id) = target.as_deref().filter(|id| config.id_of(id).is_none()) {
        return Err(Error::new(
            "broken_binding",
            format!(
                "{} is bound to the unknown source {id}; run `nex doctor`",
                config.name(&from)
            ),
        ));
    }

    let mut matches = Vec::new();
    let mut only_default = true;
    for candidate in candidates {
        if config.require(&candidate.source)? != candidate.source {
            return Err(Error::new(
                "invalid_source_id",
                "candidate source must be an exact ID".to_owned(),
            ));
        }
        let rules = rules_for(&candidate.source);
        let same = |a: &str, b: &str| rules.normalize(a) == rules.normalize(b);
        if target.as_ref().is_some_and(|id| *id != candidate.source)
            || !same(&object, &candidate.name)
            || schema.as_ref().is_some_and(|s| !same(s, &candidate.schema))
        {
            continue;
        }
        only_default &= same(&candidate.schema, rules.default_schema());
        matches.push(Match {
            qualified: format!(
                "{}::{}.{}",
                config.name(&candidate.source),
                quote(&candidate.schema),
                quote(&candidate.name)
            ),
            source: candidate.source.clone(),
        });
    }
    matches.sort();
    matches.dedup();
    let certain = target.is_some() && (schema.is_some() || only_default);
    Ok(match matches.len() {
        0 => Resolution::NotFound,
        1 if certain => Resolution::Resolved(matches.remove(0)),
        _ => Resolution::Ambiguous(matches),
    })
}

fn split_alias(name: &str) -> Result<(Option<&str>, &str)> {
    match name.split_once("::") {
        // `::` inside brackets or quotes belongs to the identifier.
        Some((alias, object)) if !alias.contains(['[', '"']) => {
            let alias = alias.trim();
            if alias.is_empty() {
                return Err(invalid(name));
            }
            Ok((Some(alias), object))
        }
        _ => Ok((None, name)),
    }
}

/// `name` or `schema.name`, with optional `[...]` or `"..."` around each part.
fn parse_object(text: &str) -> Option<(Option<String>, String)> {
    let (first, rest) = parse_part(text)?;
    if rest.is_empty() {
        return Some((None, first));
    }
    let (second, rest) = parse_part(rest.strip_prefix('.')?)?;
    rest.is_empty().then_some((Some(first), second))
}

fn parse_part(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let close = match text.chars().next()? {
        '[' => ']',
        '"' => '"',
        _ => {
            let end = text.find('.').unwrap_or(text.len());
            let part = text[..end].trim_end();
            let plain = !part.is_empty() && !part.contains(['[', ']', '"', ':']);
            return plain.then(|| (part.to_owned(), &text[end..]));
        }
    };
    let mut part = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((index, c)) = chars.next() {
        if c != close {
            part.push(c);
        } else if chars.next_if(|(_, next)| *next == close).is_some() {
            part.push(close);
        } else {
            let rest = text[index + 1..].trim_start();
            return (!part.is_empty()).then_some((part, rest));
        }
    }
    None
}

fn quote(part: &str) -> String {
    let plain = part
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '@' | '#' | '$'));
    if plain && !part.is_empty() {
        part.to_owned()
    } else {
        format!("[{}]", part.replace(']', "]]"))
    }
}

fn invalid(name: &str) -> Error {
    Error::new(
        "invalid_name",
        format!("{name:?} is not an object name; use [alias::][schema.]name"),
    )
}
