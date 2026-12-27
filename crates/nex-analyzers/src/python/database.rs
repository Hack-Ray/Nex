//! Calls of database libraries: the SQL that they run, or why it is not known.

use super::calls::{Arguments, Call};
use super::libraries::{self, Argument, Db, Dialect, Does, Item, Parameters};
use super::parameters::{self, Sign};
use super::strings;
use super::text::Text;
use super::value::{Ty, Value};
use super::walk::{Sql, Walker};
use nex_core::POSTGRESQL;
use std::rc::Rc;

/// How the text has its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// As the database has them.
    Native,
    /// `%s`
    Percent,
    /// `:name`
    Colon,
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Anything but `None`.
fn is_given(value: &Value) -> bool {
    value.iter().any(|ty| *ty != Ty::None)
}

/// Whether the call has parameters. An argument that is not known is likely one.
fn has_parameters(arguments: &Arguments) -> bool {
    let names = ["params", "vars", "parameters"];
    let mut all = names.iter().filter_map(|name| arguments.get((name, 1)));
    arguments.is_open || all.any(|(value, _)| is_given(value))
}

impl<'a> Walker<'_, 'a> {
    pub fn run_method(&mut self, db: &Db, name: &str, does: Does, call: &Call<'a>) -> Value {
        let arguments = &call.arguments;
        let dialect = db.dialect();
        match does {
            Does::Gives(db) => db.into(),
            Does::Stays => db.clone().into(),
            Does::Runs(argument, has, gives) => {
                let style = match has {
                    Parameters::Native => Style::Native,
                    Parameters::Second if !has_parameters(arguments) => Style::Native,
                    _ => Style::Percent,
                };
                self.run_argument(&dialect, name, argument, style, call);
                gives.map_or(Value::other(), Value::from)
            }
            Does::Statement(argument) => self.statement(db, &dialect, name, argument, call),
            Does::Procedure => {
                self.procedure(&dialect, name, call);
                Value::other()
            }
            Does::Copies { table, writes } => {
                let schema = arguments.value("schema_name", usize::MAX);
                let schema = schema.filter(is_given).map(|schema| self.constant(&schema));
                let table = arguments
                    .get(table)
                    .and_then(|(table, _)| self.constant(table));
                let to = if writes { "FROM STDIN" } else { "TO STDOUT" };
                let sql = match (table, schema) {
                    (Some(table), None) => {
                        // Older versions of psycopg2 take a schema like this.
                        let parts: Vec<_> = table.split('.').map(quoted).collect();
                        Some(format!("COPY {} {to}", parts.join(".")))
                    }
                    (Some(table), Some(Some(schema))) => {
                        Some(format!("COPY {}.{} {to}", quoted(&schema), quoted(&table)))
                    }
                    _ => None,
                };
                self.run_made(&dialect, name, sql, call);
                Value::other()
            }
            Does::Maps => self.session_orm(&dialect, name, call),
            Does::Nothing => Value::other(),
            Does::Something | Does::Unlisted => Value::unknown(),
        }
    }

    /// Whoever gets `cursor.execute` runs a text that is not in the call.
    pub fn pass_methods(&mut self, arguments: &Arguments) {
        for (_, value, line) in arguments.values() {
            for ty in value.iter() {
                let Ty::Bound(object, name) = ty else {
                    continue;
                };
                let Ty::Db(db) = &**object else { continue };
                if matches!(
                    db.method(name),
                    Does::Runs(..) | Does::Statement(..) | Does::Procedure
                ) {
                    self.not_constant(name, *line);
                }
            }
        }
    }

    pub fn mapped(&mut self, name: &str, line: u32) {
        self.found
            .mapped
            .insert((self.owner, line, name.to_owned()));
    }

    fn not_constant(&mut self, name: &str, line: u32) {
        self.report(
            "dynamic_sql",
            format!("the text of {name} is not constant"),
            line,
        );
    }

    /// SQL that stands for the call.
    fn run_made(&mut self, dialect: &Dialect, name: &str, sql: Option<String>, call: &Call<'a>) {
        match sql {
            Some(sql) => {
                let text = Text::at(sql, (self.file, call.line));
                self.run_text(dialect, &text, Style::Native, call.line);
            }
            None => self.not_constant(name, call.line),
        }
    }

    fn procedure(&mut self, dialect: &Dialect, name: &str, call: &Call<'a>) {
        let function = call.arguments.first_of("procname", 0);
        let is_name = |name: &String| {
            let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '"');
            !name.is_empty() && name.chars().all(part)
        };
        let function = self.constant(&function).filter(is_name);
        let names = ["parameters", "params"];
        let given = names.iter().find_map(|name| call.arguments.get((name, 1)));
        let given = given.map(|(value, _)| value.clone()).filter(is_given);
        let count = match given {
            None => Some(0),
            Some(value) => match (value.iter().next(), value.iter().len()) {
                (Some(Ty::Tuple(all)), 1) => Some(all.len()),
                (Some(Ty::Map(entries)), 1) if entries.rest.is_empty() => Some(entries.named.len()),
                _ => None,
            },
        };
        let count = count.filter(|_| !call.arguments.is_open);
        let sql = function.zip(count).map(|(function, count)| {
            format!("SELECT * FROM {function}({})", vec!["$1"; count].join(","))
        });
        self.run_made(dialect, name, sql, call);
    }

    /// `execute` of SQLAlchemy gets `text()`, a query that it builds itself or, in old
    /// versions, a string. Rows of a text are only data, but a query can give any objects.
    fn statement(
        &mut self,
        db: &Db,
        dialect: &Dialect,
        name: &str,
        argument: Argument,
        call: &Call<'a>,
    ) -> Value {
        let result = match name {
            "scalar" => Value::unknown(),
            _ => Db::Result.into(),
        };
        let names = [argument, ("clause", 0), ("object_", 0), ("object", 0)];
        let Some((value, line)) = names.iter().find_map(|name| call.arguments.get(*name)) else {
            self.not_constant(name, call.line);
            return result;
        };
        let handled = self.execute_orm(value, dialect, name, call.line);
        let value = value.only(|ty| !matches!(ty, Ty::Orm(super::orm::Orm::Statement(..))));
        if handled && value.is_empty() {
            return result;
        }
        let is_built = |ty: &&Ty| matches!(ty, Ty::External(p) if libraries::is_alchemy(p));
        let is_text = |ty: &Ty| matches!(ty, Ty::Text(_) | Ty::Statement(_) | Ty::ManyTexts);
        let result = match value.iter().all(is_text) {
            true => Value::other(),
            false => result,
        };
        let is_mapped = value.iter().any(|ty| is_built(&ty));
        if is_mapped {
            self.mapped(name, call.line);
        }
        let of_session = matches!(db, Db::Session(_) | Db::Maker(_));
        let value: Value = value.iter().filter(|ty| !is_built(ty)).cloned().collect();
        let style = |ty: &Ty| match ty {
            Ty::Text(_) if of_session => Style::Colon,
            Ty::Text(_) if has_parameters(&call.arguments) => Style::Percent,
            Ty::Text(_) => Style::Native,
            _ => Style::Colon,
        };
        if value.is_empty() {
            // In the end, nothing may stay without a finding.
            if !is_mapped && self.state.is_complete() {
                self.not_constant(name, call.line);
            }
            return result;
        }
        for ty in value.iter() {
            if let Ty::Text(text) | Ty::Statement(text) = ty {
                if text.whole {
                    self.run_text(dialect, text, style(ty), line);
                }
            }
        }
        if value.texts().1 {
            self.not_constant(name, call.line);
        }
        result
    }

    fn run_argument(
        &mut self,
        dialect: &Dialect,
        name: &str,
        argument: Argument,
        style: Style,
        call: &Call<'a>,
    ) {
        let Some((value, line)) = call.arguments.get(argument) else {
            return self.not_constant(name, call.line);
        };
        let (texts, mut is_open) = value.texts();
        // In the end, nothing may stay without a finding.
        is_open |= value.is_empty() && self.state.is_complete();
        for text in texts {
            self.run_text(dialect, &text, style, line);
        }
        if is_open {
            self.not_constant(name, call.line);
        }
    }

    pub fn orm_sql(&mut self, dialect: &Dialect, sql: String, line: u32) {
        let text = Text::at(sql, (self.file, line));
        self.run_text(dialect, &text, Style::Native, line);
    }

    fn run_text(&mut self, dialect: &Dialect, text: &Text, style: Style, line: u32) {
        let is_server = dialect.as_deref() == Some("sqlserver");
        let sign = if is_server { Sign::At } else { Sign::Number };
        let sql = match style {
            Style::Native => text.value.clone(),
            Style::Percent => parameters::percent(&text.value),
            Style::Colon => parameters::colon(&text.value, sign),
        };
        // Text of another file runs here.
        let place = |(file, at): &(usize, u32)| if *file == self.file { *at } else { line };
        let lines = text.places.iter().map(place).collect();
        self.found.sql.insert(Sql {
            owner: self.owner,
            lines,
            if_bound: dialect.is_none(),
            kind: dialect.clone().unwrap_or_else(|| POSTGRESQL.into()),
            parameters: match is_server {
                false => "$1",
                true if sql.contains('@') => "@name",
                true => "",
            },
            text: sql,
        });
    }

    // ---- Functions and classes of libraries -----------------------------------------------

    pub fn call_item(&mut self, path: &str, item: Item, call: &Call<'a>) -> Value {
        let arguments = &call.arguments;
        let with = |make: fn(Dialect) -> Db| -> Value {
            let Some(all) = self.dialects(arguments, 0) else {
                return Value::default();
            };
            let all = if all.is_empty() { vec![None] } else { all };
            all.into_iter().map(|d| Ty::Db(make(d))).collect()
        };
        match item {
            Item::Object(db) => db.into(),
            Item::Url => with(Db::Url),
            Item::Engine => with(Db::Engine),
            Item::Session => with(Db::Session),
            Item::Maker => with(Db::Maker),
            Item::Text => arguments.first_of("text", 0).each(|ty| match ty {
                Ty::Text(text) => Ty::Statement(text.clone()).into(),
                _ => Ty::Statement(Rc::new(Text::unknown())).into(),
            }),
            Item::Batch => {
                let name = path.rsplit('.').next().unwrap_or_default();
                let postgres = Some(POSTGRESQL.into());
                self.run_argument(&postgres, name, ("sql", 1), Style::Percent, call);
                Value::other()
            }
            Item::Sql => arguments.first_of("string", 0).each(|ty| match ty {
                Ty::Tuple(_) => strings::join(&Text::at("", (self.file, call.line)), ty),
                other => strings::shown(&other.clone().into()),
            }),
            Item::Identifier => {
                let place = (self.file, call.line);
                let parts = arguments.positions();
                let parts = parts.iter().map(|part| {
                    part.each(|ty| match ty {
                        Ty::Text(text) if text.whole => Text::at(quoted(&text.value), place).into(),
                        _ => Text::unknown().into(),
                    })
                });
                let point = Value::from(Text::at(".", place));
                let name =
                    parts.reduce(|all, part| strings::add(&strings::add(&all, &point), &part));
                match name.filter(|_| !arguments.is_open) {
                    Some(name) => name,
                    None => Text::unknown().into(),
                }
            }
            // The value cannot name anything.
            Item::Literal => Text::at("NULL", (self.file, call.line)).into(),
            Item::Placeholder => Text::at("%s", (self.file, call.line)).into(),
        }
    }

    /// The kinds of databases that a URL or another object of SQLAlchemy leads to. `None` when
    /// that is not known yet.
    pub fn dialects(&self, arguments: &Arguments, at: usize) -> Option<Vec<Dialect>> {
        let names = [
            "bind",
            "url",
            "name_or_url",
            "engine",
            "drivername",
            "session_factory",
            "sync_engine",
        ];
        let Some((value, _)) = names.iter().find_map(|name| arguments.get((name, at))) else {
            return Some(Vec::new());
        };
        if value.is_empty() && !self.state.is_complete() {
            return None;
        }
        let one = |ty: &Ty| match ty {
            Ty::Db(db) => db.dialect(),
            Ty::Text(text) if text.whole || text.value.contains([':', '+']) => {
                libraries::dialect(&text.value)
            }
            _ => None,
        };
        let mut all: Vec<_> = value
            .iter()
            .filter(|ty| **ty != Ty::None)
            .map(one)
            .collect();
        all.sort();
        all.dedup();
        Some(all)
    }

    // ---- Calls that only look like it -----------------------------------------------------

    /// Whether an argument can be SQL.
    pub fn gets_text(&self, call: &Call) -> bool {
        call.arguments.values().next().is_some_and(|(_, value, _)| {
            value.iter().any(|ty| match ty {
                Ty::Text(text) => !text.whole || text.is_sql(),
                Ty::Statement(_) | Ty::ManyTexts | Ty::Anything | Ty::Unknown | Ty::Bound(..) => {
                    true
                }
                Ty::External(_) => true,
                _ => false,
            })
        })
    }

    /// Without a known receiver only the names and the text tell something.
    pub fn looks_like_sql(&self, name: &str, call: &Call) -> bool {
        // These methods can take SQL, depending on the driver.
        let needs_sql_argument = matches!(
            name,
            "cursor" | "copy_from_query" | "fetchmany" | "stream_scalars" | "exec"
        );
        let is_statement = |ty: &Ty| match ty {
            Ty::Text(text) | Ty::Statement(text) => text.is_statement(),
            Ty::External(path) => libraries::is_query(path),
            Ty::Orm(super::orm::Orm::Statement(..)) => true,
            _ => false,
        };
        if !needs_sql_argument && !libraries::runs_sql(name) {
            let mut values = call.arguments.values();
            let any = values.any(|(_, value, _)| value.iter().any(is_statement));
            // This one of pandas gets the name of a table.
            let fills_table = name == "to_sql" && !call.arguments.is_empty();
            let changes = libraries::keeps_text(name) || libraries::changes_query(name);
            return fills_table || (any && !changes);
        }
        let is_sql = |ty: &Ty| match ty {
            Ty::Statement(_) => true,
            Ty::Text(text) => text.is_sql(),
            Ty::External(path) => libraries::is_query(path),
            Ty::Orm(super::orm::Orm::Statement(..)) => true,
            _ => false,
        };
        let mut values = call.arguments.values();
        let sounds = !needs_sql_argument && call.receiver.is_some_and(libraries::sounds_like_sql);
        values.any(|(_, value, _)| value.iter().any(is_sql)) || (sounds && self.gets_text(call))
    }
}
