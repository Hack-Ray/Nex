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
    /// Rows of a query that is not a text, which can have any objects.
    Result,
    /// Of a connection or session.
    Transaction(Rc<Db>),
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
    Statement(Argument),
    Procedure,
    /// Fills or reads a table without SQL.
    Copies {
        table: Argument,
        writes: bool,
    },
    /// Works with mapped classes.
    Maps,
    /// Gives data that has nothing to do with a database any more.
    Nothing,
    /// Gives any object.
    Something,
    /// Nex does not know the method.
    Unlisted,
}

use Does::{Copies, Gives, Maps, Nothing, Procedure, Runs, Something, Stays, Unlisted};
use Driver::{Asyncpg, Psycopg, Psycopg2};
use Parameters::{Always, Native, Second};

/// Methods and attributes that neither run SQL nor lead to an object that does.
const PLAIN: &str = "add_listener add_log_listener add_notice_handler add_notify_handler add_query_logger add_termination_listener arraysize autocommit autoflush begin_twophase binary_types broken cancel cancel_safe check clear_compiled_cache close close_all closeall closed commit configure cursor_factory default_isolation_level deferrable description detach dialect dirty dispose driver dsn echo encoding expire expire_all expire_on_commit expunge expunge_all expire_connections fetchall fetchmany fetchone fileno flush format get_backend_pid get_execution_options get_idle_size get_isolation_level get_max_size get_min_size get_parameter_status get_server_pid get_server_version get_settings get_size get_stats get_transaction_status has_table identity_map in_nested_transaction in_transaction info invalidate invalidated is_active is_closed is_closing is_in_transaction is_modified isolation_level itersize lastrowid max_size min_size mogrify name new nextset no_autoflush notices notifies open pgconn pgresult pipeline poll pop_stats prepare_threshold prepared_max putconn read_only release reload_schema_state remove remove_listener remove_log_listener remove_notice_handler remove_notify_handler remove_query_logger reset reset_type_codec resize rollback row_factory rowcount rownumber schema_for_object scroll server_cursor_factory set_autocommit set_builtin_type_codec set_client_encoding set_deferrable set_isolation_level set_read_only set_result set_session set_type_codec start status statusmessage statusmessages terminate timeout tpc_begin tpc_commit tpc_prepare tpc_recover tpc_rollback transaction update_execution_options url wait withhold xid";

impl Db {
    /// Where an attribute without a call leads to.
    pub fn attribute(&self, name: &str) -> Option<Self> {
        match (self, name) {
            (Self::Engine(_), "sync_engine" | "engine")
            | (Self::Session(_) | Self::Maker(_), "sync_session" | "session_factory")
            | (Self::Link(_), "sync_connection")
            | (Self::Transaction(_), "sync_transaction") => Some(self.clone()),
            (Self::Cursor(driver), "connection") => Some(Self::Connection(*driver)),
            // SQLAlchemy puts something around the one of the driver.
            (Self::Connection(_), "dbapi_connection" | "driver_connection") => Some(self.clone()),
            (Self::Link(d), "connection") => Self::driver(d),
            (Self::Link(d) | Self::Session(d) | Self::Maker(d), "engine" | "bind") => {
                Some(Self::Engine(d.clone()))
            }
            (Self::Transaction(of), "session") if of.is_session() => Some((**of).clone()),
            (Self::Transaction(of), "connection") if !of.is_session() => Some((**of).clone()),
            _ => None,
        }
    }

    fn is_session(&self) -> bool {
        matches!(self, Self::Session(_) | Self::Maker(_))
    }

    /// The connection behind SQLAlchemy.
    fn driver(dialect: &Dialect) -> Option<Self> {
        let is_postgres = dialect.as_deref() == Some("postgresql");
        is_postgres.then_some(Self::Connection(Psycopg2))
    }

    pub fn method(&self, name: &str) -> Does {
        let query = ("query", 0);
        match (self, name) {
            (_, "__enter__" | "__aenter__") => Stays,
            (Self::Connection(_), "connect") => Stays,
            (Self::Connection(Psycopg), "transaction")
            | (Self::Link(_) | Self::Session(_), "begin")
            | (Self::Link(_) | Self::Session(_) | Self::Maker(_), "begin_nested")
            | (
                Self::Link(_) | Self::Session(_) | Self::Maker(_),
                "get_transaction" | "get_nested_transaction",
            ) => Gives(Self::Transaction(Rc::new(self.clone()))),
            (Self::Transaction(of), "connection") => match &**of {
                Self::Session(d) | Self::Maker(d) => Gives(Self::Link(d.clone())),
                _ => Unlisted,
            },
            (Self::Maker(d), "registry") => Gives(Self::Session(d.clone())),
            (
                Self::Result,
                "scalars" | "mappings" | "unique" | "tuples" | "columns" | "yield_per"
                | "partitions" | "execution_options",
            ) => Stays,
            (
                Self::Result,
                "all" | "first" | "one" | "one_or_none" | "scalar" | "scalar_one"
                | "scalar_one_or_none" | "fetchall" | "fetchone" | "fetchmany" | "keys",
            ) => Something,
            (Self::Url(_), "set" | "update_query_dict") => Stays,
            (Self::Url(_), _) => Nothing,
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
                _ => Self::other(name),
            },
            (Self::Engine(d), "connect" | "begin") => Gives(Self::Link(d.clone())),
            (Self::Engine(d), "raw_connection") => Self::driver(d).map_or(Unlisted, Gives),
            (Self::Maker(d), "begin") => Gives(Self::Session(d.clone())),
            (Self::Engine(_) | Self::Link(_), "execution_options") => Stays,
            (Self::Link(_), "exec_driver_sql") => Runs(("statement", 0), Second, None),
            (Self::Session(d) | Self::Maker(d), _) => match name {
                "connection" => Gives(Self::Link(d.clone())),
                "get_bind" => Gives(Self::Engine(d.clone())),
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
                "exec" => Does::Statement(("statement", 0)),
                _ => Self::statement(name),
            },
            (Self::Engine(_) | Self::Link(_), _) => Self::statement(name),
            _ => Self::other(name),
        }
    }

    fn statement(name: &str) -> Does {
        match name {
            "execute" | "scalar" | "scalars" | "stream" | "stream_scalars" => {
                Does::Statement(("statement", 0))
            }
            _ => Self::other(name),
        }
    }

    fn other(name: &str) -> Does {
        match PLAIN.split(' ').any(|plain| plain == name) {
            true => Nothing,
            false => Unlisted,
        }
    }

    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Connection(_) | Self::Cursor(_) | Self::Pool(_) => Some("postgresql".into()),
            Self::Result => None,
            Self::Transaction(of) => of.dialect(),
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

/// Whether a class with this base has only the constructor that it defines.
pub fn is_plain_base(path: &str) -> bool {
    let is_type = path.starts_with("typing.") || path.starts_with("typing_extensions.");
    let is_data = path.ends_with(".NamedTuple") || path.ends_with(".TypedDict");
    let known = ["abc.", "builtins.", "enum."];
    (is_type && !is_data)
        || known.iter().any(|start| path.starts_with(start))
        || instance(path).is_some()
}

/// The kind of database that a URL such as `postgresql+psycopg://` or its first part names.
pub fn dialect(url: &str) -> Dialect {
    const OTHERS: [&str; 18] = [
        "access",
        "awsathena",
        "bigquery",
        "clickhouse",
        "cockroachdb",
        "databricks",
        "db2",
        "duckdb",
        "firebird",
        "hana",
        "hive",
        "mariadb",
        "mysql",
        "oracle",
        "redshift",
        "snowflake",
        "sqlite",
        "trino",
    ];
    let name = url.split([':', '+']).next().filter(|name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })?;
    Some(match name {
        "postgresql" | "postgres" => "postgresql".into(),
        "mssql" => "sqlserver".into(),
        // Anything else can be a part of the text that nobody should see.
        other => match OTHERS.contains(&other) {
            true => other.into(),
            false => "other".into(),
        },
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
            | "copy"
            | "copy_expert"
            | "copy_from"
            | "copy_to"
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
