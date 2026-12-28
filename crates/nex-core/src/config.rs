//! The contents of `.nex/config.toml`: validation and edits that keep user formatting.

use crate::analysis::SqlCall;
use crate::error::{Error, Result};
use serde::Deserialize;
use std::collections::HashSet;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

/// Alias and ID of the project that contains `.nex`. It is always a source and is not stored.
pub const LOCAL: &str = "local";
const VERSION: i64 = 1;
/// The database kind of a source that does not tell another one.
pub const DEFAULT_KIND: &str = "sqlserver";
/// Kinds that a source can have, and other names for them on the command line.
const KINDS: [(&str, &[&str]); 2] = [
    (DEFAULT_KIND, &["mssql"]),
    (crate::POSTGRESQL, &["postgres"]),
];

/// The kind that a person means.
pub fn database_kind(name: &str) -> Result<&'static str> {
    let same = |known: &str| known.eq_ignore_ascii_case(name);
    let mut kinds = KINDS.iter();
    let found = kinds.find(|(kind, others)| same(kind) || others.iter().any(|o| same(o)));
    found.map(|(kind, _)| *kind).ok_or_else(|| {
        let known = KINDS.map(|(kind, _)| kind).join(" or ");
        Error::new(
            "unknown_database_kind",
            format!("{name:?} is no kind of database that nex knows; use {known}"),
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    version: i64,
    /// Of [`LOCAL`], unless it is [`DEFAULT_KIND`]. An older nex refuses the file then,
    /// which is better than reading the scripts as those of another database.
    #[serde(default)]
    pub(crate) database_kind: Option<String>,
    /// Of [`LOCAL`], like [`Source::database_from_folder`].
    #[serde(default)]
    pub(crate) database_from_folder: bool,
    #[serde(default)]
    pub(crate) sources: Vec<Source>,
    #[serde(default)]
    pub(crate) bindings: Vec<Binding>,
    /// Only people write them. An older nex refuses the file then.
    #[serde(default)]
    pub(crate) sql_calls: Vec<SqlCall>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub id: String,
    pub alias: String,
    /// Relative to the workspace when inside it, otherwise absolute.
    pub path: String,
    /// Which SQL its `.sql` files have, unless it is [`DEFAULT_KIND`].
    #[serde(default)]
    pub database_kind: Option<String>,
    /// The first folder in the path of a `.sql` file names its database, until the script
    /// names another one. Only for SQL Server.
    #[serde(default)]
    pub database_from_folder: bool,
}

/// Both sides are source IDs, so aliases and paths can change freely.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub source: String,
    pub database: String,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let document: DocumentMut = text.parse().map_err(invalid)?;
        match document.get("version").map(|v| v.as_integer()) {
            Some(Some(VERSION)) => {}
            Some(Some(other)) => {
                return Err(Error::new(
                    "unsupported_version",
                    format!(
                        ".nex/config.toml uses version {other}; this nex supports version {VERSION}"
                    ),
                ))
            }
            _ => return Err(invalid("version must be an integer")),
        }
        let config: Self = toml_edit::de::from_document(document).map_err(invalid)?;
        config.validate()?;
        Ok(config)
    }

    /// Dangling IDs are accepted here so that `doctor` can explain them. Aliases in bindings
    /// are not: lookups compare IDs, so they would silently hide dependencies.
    fn validate(&self) -> Result<()> {
        let own = self.sources.iter().map(|s| &s.database_kind);
        for kind in own.chain([&self.database_kind]).flatten() {
            if !KINDS.iter().any(|(known, _)| known == kind) {
                return Err(invalid(format!("database_kind {kind:?} is not known")));
            }
        }
        let folders = self.sources.iter();
        let mut folders = folders.map(|s| (&s.database_kind, s.database_from_folder));
        let local = (&self.database_kind, self.database_from_folder);
        if folders.any(is_unsupported) || is_unsupported(local) {
            return Err(invalid("database_from_folder is only for sqlserver"));
        }
        let mut ids = HashSet::new();
        let mut aliases = HashSet::from([LOCAL.to_owned()]);
        for source in &self.sources {
            if !is_id(&source.id) {
                return Err(invalid(format!("source ID {:?} is not valid", source.id)));
            }
            if !ids.insert(&source.id) {
                return Err(invalid(format!("source ID {} is repeated", source.id)));
            }
            check_alias(&source.alias).map_err(invalid)?;
            if !aliases.insert(source.alias.to_lowercase()) {
                return Err(invalid(format!("alias {} is repeated", source.alias)));
            }
            if source.path.is_empty() || source.path.chars().any(char::is_control) {
                return Err(invalid(format!("path of {} is not valid", source.alias)));
            }
        }
        let mut bound = HashSet::new();
        for binding in &self.bindings {
            for id in [&binding.source, &binding.database] {
                if id != LOCAL && !is_id(id) {
                    return Err(invalid(format!(
                        "a binding refers to {id:?} instead of a source ID; remove that [[bindings]] entry, then run `nex bind <source> <database>`"
                    )));
                }
            }
            if !bound.insert(&binding.source) {
                return Err(invalid(format!(
                    "{} is bound more than once",
                    self.name(&binding.source)
                )));
            }
        }
        for call in &self.sql_calls {
            if !call.r#type.split('.').all(is_identifier) {
                return Err(invalid(format!(
                    "type {:?} in [[sql_calls]] is not the name of a class; write it like \"DbHelper\" or \"Shop.Data.DbHelper\", without type arguments",
                    call.r#type
                )));
            }
            if call.methods.is_empty() {
                return Err(invalid(format!(
                    "methods of {} in [[sql_calls]] is empty",
                    call.r#type
                )));
            }
            if let Some(method) = call.methods.iter().find(|m| !is_identifier(m)) {
                return Err(invalid(format!(
                    "method {method:?} of {} in [[sql_calls]] is not a name",
                    call.r#type
                )));
            }
        }
        Ok(())
    }

    /// Apply the difference to `text`, keeping comments and layout of everything else.
    pub(crate) fn render(&self, text: &str) -> Result<String> {
        let mut document: DocumentMut = text.parse().map_err(invalid)?;
        sync(
            &mut document,
            "sources",
            self.sources.iter().map(|s| {
                [
                    ("id", s.id.as_str()),
                    ("alias", s.alias.as_str()),
                    ("path", s.path.as_str()),
                ]
            }),
        )?;
        sync(
            &mut document,
            "bindings",
            self.bindings
                .iter()
                .map(|b| [("source", b.source.as_str()), ("database", &b.database)]),
        )?;
        set_kind(document.as_table_mut(), &self.database_kind);
        set_from_folder(document.as_table_mut(), self.database_from_folder);
        let list = document
            .get_mut("sources")
            .and_then(Item::as_array_of_tables_mut);
        if let Some(list) = list {
            for (table, source) in list.iter_mut().zip(&self.sources) {
                set_kind(table, &source.database_kind);
                set_from_folder(table, source.database_from_folder);
            }
        }
        let text = document.to_string();
        // Never publish text that this version would read differently.
        if Self::parse(&text)? != *self {
            return Err(invalid("the edited settings could not be verified"));
        }
        Ok(text)
    }

    /// Find a source ID by alias or by ID. Aliases cannot contain `:`, so IDs never clash.
    pub fn id_of(&self, key: &str) -> Option<&str> {
        if key.eq_ignore_ascii_case(LOCAL) {
            return Some(LOCAL);
        }
        let folded = key.to_lowercase();
        self.sources
            .iter()
            .find(|s| s.id == key || s.alias.to_lowercase() == folded)
            .map(|s| s.id.as_str())
    }

    pub(crate) fn require(&self, key: &str) -> Result<String> {
        self.id_of(key).map(str::to_owned).ok_or_else(|| {
            Error::new(
                "unknown_source",
                format!("no source named {key:?}; run `nex sources` to list them"),
            )
        })
    }

    /// The alias of a source ID, or the ID itself when the source no longer exists.
    pub(crate) fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.sources
            .iter()
            .find(|s| s.id == id)
            .map_or(id, |s| &s.alias)
    }

    /// Which SQL the `.sql` files of a source have.
    pub fn database_kind(&self, id: &str) -> &str {
        let kind = match id {
            LOCAL => self.database_kind.as_ref(),
            _ => {
                let source = self.sources.iter().find(|s| s.id == id);
                source.and_then(|s| s.database_kind.as_ref())
            }
        };
        kind.map_or(DEFAULT_KIND, String::as_str)
    }

    /// Whether the first folder in the path of a `.sql` file names its database.
    pub fn database_from_folder(&self, id: &str) -> bool {
        match id {
            LOCAL => self.database_from_folder,
            _ => {
                let mut sources = self.sources.iter();
                sources.any(|s| s.id == id && s.database_from_folder)
            }
        }
    }

    pub(crate) fn database_of(&self, id: &str) -> Option<&str> {
        self.bindings
            .iter()
            .find(|b| b.source == id)
            .map(|b| b.database.as_str())
    }
}

/// Only the SQL Server analyzer starts with a database that the script does not name.
fn is_unsupported((kind, from_folder): (&Option<String>, bool)) -> bool {
    from_folder && kind.as_deref().is_some_and(|kind| kind != DEFAULT_KIND)
}

fn set_from_folder(table: &mut Table, value: bool) {
    const KEY: &str = "database_from_folder";
    let known = table.get(KEY).and_then(Item::as_bool);
    if known.unwrap_or_default() == value {
        return;
    }
    if !value {
        table.remove(KEY);
        return;
    }
    let mut new = Value::from(true);
    if let Some(old) = table.get(KEY).and_then(Item::as_value) {
        *new.decor_mut() = old.decor().clone();
    }
    table[KEY] = Item::Value(new);
}

fn set_kind(table: &mut Table, kind: &Option<String>) {
    const KEY: &str = "database_kind";
    match kind {
        None => drop(table.remove(KEY)),
        Some(kind) if table.get(KEY).and_then(Item::as_str) == Some(kind) => {}
        Some(kind) => table[KEY] = Item::Value(kind.as_str().into()),
    }
}

/// Make one list of tables equal to `rows`, whose first column is the key.
fn sync<'a, const N: usize>(
    document: &mut DocumentMut,
    name: &str,
    rows: impl Iterator<Item = [(&'a str, &'a str); N]>,
) -> Result<()> {
    let rows: Vec<_> = rows.collect();
    let item = document.entry(name).or_insert_with(|| tables([]));
    if let Some(array) = item.as_array() {
        // `name = [{ ... }]` means the same; use the form that nex can extend.
        let inline = array.iter().filter_map(|v| v.as_inline_table());
        *item = tables(inline.map(|t| t.clone().into_table()));
    }
    let list = item
        .as_array_of_tables_mut()
        .ok_or_else(|| invalid(format!("{name} must be a list")))?;
    list.retain(|table| {
        rows.iter()
            .any(|row| table.get(row[0].0).and_then(Item::as_str) == Some(row[0].1))
    });
    for (index, row) in rows.iter().enumerate() {
        if index == list.len() {
            list.push(Table::new());
        }
        let table = list.get_mut(index).expect("the row was just ensured");
        for (key, text) in row {
            if table.get(key).and_then(Item::as_str) != Some(*text) {
                let mut new = Value::from(*text);
                if let Some(old) = table.get(key).and_then(Item::as_value) {
                    *new.decor_mut() = old.decor().clone();
                }
                table[*key] = Item::Value(new);
            }
        }
    }
    if rows.is_empty() {
        document.remove(name);
    }
    Ok(())
}

fn tables(items: impl IntoIterator<Item = Table>) -> Item {
    let mut list = ArrayOfTables::new();
    for item in items {
        list.push(item);
    }
    Item::ArrayOfTables(list)
}

fn is_identifier(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn is_id(text: &str) -> bool {
    text.strip_prefix("src:")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub(crate) fn check_alias(alias: &str) -> std::result::Result<(), String> {
    let valid = alias.starts_with(char::is_alphanumeric)
        && alias
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if valid {
        Ok(())
    } else {
        Err(format!(
            "alias {alias:?} must start with a letter or digit and use only letters, digits, '-', '_' and '.'"
        ))
    }
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::new(
        "invalid_config",
        format!(".nex/config.toml is not valid: {reason}"),
    )
}
