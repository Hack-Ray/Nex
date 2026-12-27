//! What nex knows about psycopg 2 and 3, asyncpg and SQLAlchemy: which of their objects run
//! SQL, and where the text and its parameters are. An object is only one of these when its
//! type is confirmed, never because of the name of a method.

use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Driver {
    Psycopg2,
    Psycopg,
    Asyncpg,
}

/// The kind of database behind SQLAlchemy, when the program shows it.
pub type Dialect = Option<Rc<str>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Db {
    Connection(Driver),
    Cursor(Driver),
    Pool(Driver),
    /// The rest is of SQLAlchemy.
    Url(Dialect),
    Engine(Dialect),
    Session(Dialect),
    /// Makes sessions. A `scoped_session` can also be used like one.
    Maker(Dialect),
    Link(Dialect),
}

/// When a call has parameters. Without them psycopg does not touch `%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parameters {
    /// The text has them in the way of PostgreSQL.
    Native,
    Always,
    /// If there is a second argument, which has one of these names.
    Second,
}

/// The name and position of an argument.
pub type Argument = (&'static str, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does {
    Gives(Db),
    /// Returns the object itself.
    Stays,
    Runs(Argument, Parameters, Option<Db>),
    /// `text()` or a query that SQLAlchemy builds.
    Statement(Argument, Option<Db>),
    Procedure,
    /// Fills or reads a table without SQL.
    Copies {
        table: Argument,
        writes: bool,
    },
    /// Works with mapped classes.
    Maps,
    Nothing,
}

use Does::{Copies, Gives, Maps, Nothing, Procedure, Runs, Stays};
use Driver::{Asyncpg, Psycopg, Psycopg2};
use Parameters::{Always, Native, Second};

impl Db {
    pub fn method(&self, name: &str) -> Does {
        let query = ("query", 0);
        match (self, name) {
            (Self::Pool(Psycopg), "connection" | "getconn")
            | (Self::Pool(Psycopg2), "getconn")
            | (Self::Pool(Asyncpg), "acquire") => match self {
                Self::Pool(driver) => Gives(Self::Connection(*driver)),
                _ => Nothing,
            },
            (Self::Connection(driver @ (Psycopg | Psycopg2)), "cursor") => {
                Gives(Self::Cursor(*driver))
            }
            (Self::Connection(Psycopg), "execute") => {
                Runs(query, Second, Some(Self::Cursor(Psycopg)))
            }
            (Self::Cursor(Psycopg), "execute") => Runs(query, Second, Some(self.clone())),
            (Self::Cursor(Psycopg2), "execute") => Runs(query, Second, None),
            (Self::Cursor(Psycopg | Psycopg2), "executemany") => Runs(query, Always, None),
            (Self::Cursor(Psycopg), "stream") => Runs(query, Second, None),
            (Self::Cursor(Psycopg), "copy") => Runs(("statement", 0), Second, None),
            (Self::Cursor(Psycopg2), "copy_expert") => Runs(("sql", 0), Native, None),
            (Self::Cursor(Psycopg2), "copy_from" | "copy_to") => Copies {
                table: ("table", 1),
                writes: name == "copy_from",
            },
            (Self::Cursor(Psycopg | Psycopg2), "callproc") => Procedure,
            (Self::Cursor(driver), "connection") => Gives(Self::Connection(*driver)),
            (Self::Connection(Asyncpg) | Self::Pool(Asyncpg), _) => match name {
                "execute" | "fetch" | "fetchrow" | "fetchval" | "fetchmany" | "copy_from_query" => {
                    Runs(query, Native, None)
                }
                "executemany" => Runs(("command", 0), Native, None),
                "prepare" | "cursor" => Runs(query, Native, None),
                "copy_from_table" | "copy_to_table" | "copy_records_to_table" => Copies {
                    table: ("table_name", 0),
                    writes: name != "copy_from_table",
                },
                _ => Nothing,
            },
            (Self::Url(_), "set" | "update_query_dict") => Stays,
            (Self::Engine(d), "connect" | "begin") => Gives(Self::Link(d.clone())),
            (Self::Engine(_), "execution_options" | "sync_engine") => Stays,
            (Self::Engine(d) | Self::Link(d), "raw_connection" | "connection") => {
                match d.as_deref() {
                    Some("postgresql") => Gives(Self::Connection(Psycopg2)),
                    _ => Nothing,
                }
            }
            (Self::Maker(d), "begin") => Gives(Self::Session(d.clone())),
            (Self::Link(_), "execution_options" | "sync_connection") => Stays,
            (Self::Link(_), "exec_driver_sql") => Runs(("statement", 0), Second, None),
            (Self::Session(d) | Self::Maker(d), _) => match name {
                "connection" => Gives(Self::Link(d.clone())),
                "get_bind" | "bind" => Gives(Self::Engine(d.clone())),
                "sync_session" => Stays,
                "query"
                | "add"
                | "add_all"
                | "delete"
                | "merge"
                | "get"
                | "get_one"
                | "refresh"
                | "bulk_save_objects"
                | "bulk_insert_mappings"
                | "bulk_update_mappings" => Maps,
                "exec" => Does::Statement(("statement", 0), None),
                _ => self.statement(name),
            },
            (Self::Engine(_) | Self::Link(_), _) => self.statement(name),
            _ => Nothing,
        }
    }

    fn statement(&self, name: &str) -> Does {
        match name {
            "execute" | "scalar" | "scalars" | "stream" | "stream_scalars" => {
                Does::Statement(("statement", 0), None)
            }
            _ => Nothing,
        }
    }

    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Connection(_) | Self::Cursor(_) | Self::Pool(_) => Some("postgresql".into()),
            Self::Url(d) | Self::Engine(d) | Self::Session(d) | Self::Maker(d) | Self::Link(d) => {
                d.clone()
            }
        }
    }
}

/// What a function or class of a library gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Object(Db),
    /// Of SQLAlchemy. The arguments tell the dialect.
    Url,
    Engine,
    Session,
    Maker,
    Text,
    /// `execute_values` and `execute_batch` of psycopg2, with a cursor in front.
    Batch,
    /// The parts of `psycopg.sql`.
    Sql,
    Identifier,
    Literal,
    Placeholder,
}

/// `path` leads to the function or class, for example `psycopg.Connection.connect`.
pub fn item(path: &str) -> Option<Item> {
    let (root, _) = path.split_once('.')?;
    let (outer, name) = path.rsplit_once('.')?;
    if path.contains('(') {
        return None;
    }
    let object = |db| Some(Item::Object(db));
    match root {
        "psycopg" | "psycopg2" if outer.ends_with(".sql") => match name {
            "SQL" | "Composed" => Some(Item::Sql),
            "Identifier" => Some(Item::Identifier),
            "Literal" => Some(Item::Literal),
            "Placeholder" => Some(Item::Placeholder),
            _ => None,
        },
        "psycopg2" if matches!(name, "execute_values" | "execute_batch") => Some(Item::Batch),
        "psycopg" | "psycopg2" | "psycopg_pool" => {
            let driver = if root == "psycopg2" {
                Psycopg2
            } else {
                Psycopg
            };
            match name {
                "connect" | "connection" => object(Db::Connection(driver)),
                "cursor" => object(Db::Cursor(driver)),
                _ if name.ends_with("Connection") => object(Db::Connection(driver)),
                _ if name.ends_with("Cursor") => object(Db::Cursor(driver)),
                _ if name.ends_with("ConnectionPool") => object(Db::Pool(driver)),
                _ => None,
            }
        }
        "asyncpg" => match name {
            "connect" | "Connection" | "PoolConnectionProxy" => object(Db::Connection(Asyncpg)),
            "create_pool" | "Pool" => object(Db::Pool(Asyncpg)),
            _ => None,
        },
        "sqlalchemy" | "sqlmodel" => match name {
            "create_engine" | "create_async_engine" | "Engine" | "AsyncEngine" => {
                Some(Item::Engine)
            }
            "create" if outer.ends_with(".URL") => Some(Item::Url),
            "make_url" | "URL" => Some(Item::Url),
            "Connection" | "AsyncConnection" => object(Db::Link(None)),
            "Session" | "AsyncSession" => Some(Item::Session),
            "sessionmaker" | "async_sessionmaker" | "scoped_session" | "async_scoped_session" => {
                Some(Item::Maker)
            }
            "text" => Some(Item::Text),
            _ => None,
        },
        _ => None,
    }
}

/// An object of a class, as an annotation or base names it.
pub fn instance(path: &str) -> Option<Db> {
    match item(path)? {
        Item::Object(db) => Some(db),
        Item::Url => Some(Db::Url(None)),
        Item::Engine => Some(Db::Engine(None)),
        Item::Session => Some(Db::Session(None)),
        Item::Maker => Some(Db::Maker(None)),
        _ => None,
    }
}

/// The kind of database that a URL such as `postgresql+psycopg://` or its first part names.
pub fn dialect(url: &str) -> Dialect {
    let name = url.split([':', '+']).next().filter(|name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })?;
    Some(match name {
        "postgresql" | "postgres" => "postgresql".into(),
        "mssql" => "sqlserver".into(),
        other => other.to_lowercase().into(),
    })
}

/// Of an object that belongs to a library which nex does not analyze: whether the method runs
/// queries that a mapper such as the one of Django builds.
pub fn is_mapper(path: &str) -> bool {
    let django = ["django.db.models.Manager", "django.db.models.QuerySet"];
    let flask = path.starts_with("flask_sqlalchemy.SQLAlchemy()") && path.contains(".query.");
    let model = path.strip_prefix("django.db.models.Model.");
    django.iter().any(|start| path.starts_with(start))
        || flask
        || model.is_some_and(|name| matches!(name, "save" | "delete" | "refresh_from_db"))
}

/// Libraries that run SQL in methods with the usual names.
pub fn is_database(path: &str) -> bool {
    const ROOTS: [&str; 28] = [
        "MySQLdb",
        "aiomysql",
        "aioodbc",
        "aiopg",
        "aiosqlite",
        "asyncmy",
        "clickhouse_connect",
        "clickhouse_driver",
        "cx_Oracle",
        "databases",
        "django",
        "duckdb",
        "mysql",
        "oracledb",
        "pandas",
        "peewee",
        "pg8000",
        "polars",
        "psycopg2cffi",
        "pymssql",
        "pymysql",
        "pyodbc",
        "records",
        "snowflake",
        "sqlalchemy",
        "sqlite3",
        "tortoise",
        "trino",
    ];
    let root = path.split(['.', '(']).next().unwrap_or_default();
    ROOTS.binary_search(&root).is_ok()
}

/// Methods that usually get SQL.
pub fn runs_sql(name: &str) -> bool {
    matches!(
        name,
        "execute"
            | "executemany"
            | "executescript"
            | "execute_async"
            | "execute_values"
            | "execute_batch"
            | "exec_driver_sql"
            | "callproc"
            | "copy_expert"
            | "fetch"
            | "fetchrow"
            | "fetchval"
            | "fetch_all"
            | "fetch_one"
            | "fetch_val"
            | "raw"
            | "read_sql"
            | "read_sql_query"
            | "run_sql"
            | "sql"
            | "query"
            | "prepare"
            | "stream"
            | "scalar"
            | "scalars"
    )
}

/// Methods that write a text somewhere or make another one of it.
pub fn keeps_text(name: &str) -> bool {
    matches!(
        name,
        "add"
            | "append"
            | "critical"
            | "debug"
            | "error"
            | "exception"
            | "extend"
            | "info"
            | "insert"
            | "log"
            | "print"
            | "put"
            | "set"
            | "setdefault"
            | "text"
            | "update"
            | "warn"
            | "warning"
            | "write"
    )
}

/// Names that people give to connections and the like, or to SQL.
pub fn sounds_like_sql(name: &str) -> bool {
    let name = name.to_lowercase();
    let last = name.rsplit('_').next().unwrap_or_default();
    matches!(
        last,
        "conn"
            | "connection"
            | "cur"
            | "curs"
            | "cursor"
            | "database"
            | "db"
            | "engine"
            | "pool"
            | "query"
            | "session"
            | "sql"
            | "statement"
            | "stmt"
            | "tx"
    )
}
