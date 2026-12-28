//! Python needs neither a worker nor an interpreter, so these always run.

use nex_analyzers::PythonAnalyzer;
use nex_core::analysis::{validate, Analysis, SourceAnalyzer, Unit};
use nex_core::contract;

/// `(file, text)`, where `source::file` is in another source.
type Files<'a> = &'a [(&'a str, &'a str)];

fn analyze(files: Files) -> Vec<Analysis> {
    let unit = |(file, text): &(&str, &str)| {
        let (source, file) = file.split_once("::").unwrap_or(("app", file));
        Unit {
            source: source.into(),
            file: file.into(),
            text: (*text).into(),
            ..Unit::default()
        }
    };
    let units: Vec<_> = files.iter().map(unit).collect();
    let results = PythonAnalyzer.analyze(&units).unwrap();
    validate(&PythonAnalyzer, &units, &results).unwrap();
    results
}

/// `<file>:<line> <owner> <what>` in the order of files and lines, without definitions.
fn describe(files: Files) -> Vec<String> {
    let mut all = Vec::new();
    for ((file, _), result) in files.iter().zip(analyze(files)) {
        let owner = |from: Option<usize>| {
            from.map_or("-".into(), |index| result.definitions[index].name.clone())
        };
        let mut lines: Vec<(u32, String)> = Vec::new();
        for r in &result.references {
            let from = owner(r.from);
            let text = match r.incoming {
                true => format!("{} {} {from}", r.name, r.kind),
                false => format!("{from} {} {}", r.kind, r.name),
            };
            lines.push((r.line, text));
        }
        for f in &result.findings {
            lines.push((f.line, format!("{} ? {}", owner(f.from), f.code)));
        }
        for f in &result.fragments {
            let kind = f.database_kind.as_deref().unwrap_or("-");
            let kind = if f.if_bound { "bound" } else { kind };
            let last = f.lines.last().copied().unwrap_or_default();
            let more = match f.lines[0] == last {
                true => String::new(),
                false => format!("-{last}"),
            };
            let text = f.text.replace('\n', "|");
            lines.push((
                f.lines[0],
                format!("{} {kind}{more}: {text}", owner(f.from)),
            ));
        }
        lines.sort();
        all.extend(
            lines
                .iter()
                .map(|(line, text)| format!("{file}:{line} {text}")),
        );
    }
    all
}

#[track_caller]
fn expect(files: Files, expected: &[&str]) {
    let found = describe(files);
    assert_eq!(found, expected, "{found:#?}");
}

/// Each case is a module `a.py` and all that must be found in it, as `<line> <owner> <what>`,
/// where functions of `a` have only their own name.
#[track_caller]
fn cases(cases: &[(&str, &[&str])]) {
    let mut failed = Vec::new();
    for (text, expected) in cases {
        let found = describe(&[("a.py", text)]);
        let short = |line: &String| {
            let line = line.strip_prefix("a.py:").unwrap();
            line.replace(" a.", " ")
        };
        let found: Vec<_> = found.iter().map(short).collect();
        if found != *expected {
            failed.push(format!(
                "{text}\n  found {found:#?}\n  expected {expected:#?}"
            ));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// Statements in a function `f` that starts on line 2 and has a cursor `cur`.
#[track_caller]
fn bodies(all: &[(&str, &[&str])]) {
    let texts: Vec<_> = all
        .iter()
        .map(|(body, expected)| {
            let body = body.replace('\n', "\n    ");
            (
                format!("import psycopg\ndef f(x, cur: psycopg.Cursor):\n    {body}\n"),
                *expected,
            )
        })
        .collect();
    let texts: Vec<_> = texts.iter().map(|(t, e)| (t.as_str(), *e)).collect();
    cases(&texts);
}

#[test]
fn passes_the_contract() {
    contract::check(
        &PythonAnalyzer,
        &contract::Samples {
            valid: "import psycopg\nconn = psycopg.connect()\nconn.execute('''INSERT INTO orders\nVALUES (1)''')\nif conn:\n    conn.execute(input())\n",
            broken: "import psycopg\npsycopg.connect('postgresql://u:nex_contract_secret@h/d').execute(input('nex_contract_secret'))\n",
        },
    );
    contract::check(
        &PythonAnalyzer,
        &contract::Samples {
            valid: "import psycopg\npsycopg.connect().execute('SELECT 1')",
            broken: "print 'nex_contract_secret'",
        },
    );
}

// ---- Execution calls ---------------------------------------------------------------------

#[test]
fn every_way_to_run_sql_with_psycopg() {
    cases(&[
        (
            "import psycopg\nwith psycopg.connect('dbname=x') as conn:\n    conn.execute('A 1')\n    with conn.cursor() as cur:\n        cur.execute('A 2').fetchall()\n        cur.executemany('A %s', rows)\n        for row in cur.stream('A 3'): pass\n        with cur.copy('COPY orders FROM STDIN') as copy: copy.write(b'')\n",
            &["3 - postgresql: A 1", "5 - postgresql: A 2", "6 - postgresql: A $1", "7 - postgresql: A 3", "8 - postgresql: COPY orders FROM STDIN"],
        ),
        (
            "from psycopg import AsyncConnection as C\nfrom psycopg_pool import AsyncConnectionPool\nasync def f(c: C, pool: AsyncConnectionPool):\n    await c.execute('A 1')\n    async with c.cursor() as cur:\n        await cur.execute('A 2')\n    async with pool.connection() as conn, conn.cursor() as cur:\n        await cur.execute('A 3')\n    async with await C.connect() as conn:\n        await conn.execute('A 4')\n",
            &["4 f postgresql: A 1", "6 f postgresql: A 2", "8 f postgresql: A 3", "10 f postgresql: A 4"],
        ),
        (
            "import psycopg2, psycopg2.extras, psycopg2.pool\nfrom psycopg2.extras import execute_values, RealDictCursor\npool = psycopg2.pool.SimpleConnectionPool(1, 2)\ndef f(rows):\n    conn = pool.getconn()\n    cur = conn.cursor(cursor_factory=RealDictCursor)\n    execute_values(cur, 'INSERT INTO orders VALUES %s', rows)\n    psycopg2.extras.execute_batch(cur, 'UPDATE orders SET id = %s', rows)\n    cur.copy_expert('COPY orders TO STDOUT', open('x'))\n    cur.copy_from(open('x'), 'orders')\n    cur.copy_to(open('x'), table='items')\n    cur.callproc('save_order', [1, 2])\n    cur.callproc('sales.save_order', (1,))\n    cur.callproc('now')\n    cur.callproc('save_order', rows)\n    cur.callproc(rows)\n",
            &[
                "7 f postgresql: INSERT INTO orders VALUES ($1)",
                "8 f postgresql: UPDATE orders SET id = $1",
                "9 f postgresql: COPY orders TO STDOUT",
                "10 f postgresql: COPY \"orders\" FROM STDIN",
                "11 f postgresql: COPY \"items\" TO STDOUT",
                "12 f postgresql: SELECT * FROM save_order($1,$1)",
                "13 f postgresql: SELECT * FROM sales.save_order($1)",
                "14 f postgresql: SELECT * FROM now()",
                "15 f ? dynamic_sql",
                "16 f ? dynamic_sql",
            ],
        ),
    ]);
}

#[test]
fn every_way_to_run_sql_with_asyncpg() {
    cases(&[(
        "import asyncpg\nasync def f(rows):\n    pool = await asyncpg.create_pool('postgres://h/d')\n    await pool.execute('A 1')\n    async with pool.acquire() as conn:\n        async with conn.transaction():\n            await conn.fetch('A $1', 2)\n            await conn.fetchrow('A 3')\n            await conn.fetchval('A 4', column=0)\n            await conn.executemany('A 5', rows)\n        stmt = await conn.prepare('A 6')\n        await stmt.fetch(1)\n        async for r in conn.cursor(\"A 7 LIKE '%s'\"): pass\n        await conn.copy_records_to_table('orders', records=rows, schema_name='sales')\n        await conn.copy_from_table('items', output='x')\n        await conn.copy_from_query('A 8', output='x')\n    conn = await asyncpg.connect()\n    await conn.execute('A 9')\n",
        &[
            "4 f postgresql: A 1", "7 f postgresql: A $1", "8 f postgresql: A 3", "9 f postgresql: A 4",
            "10 f postgresql: A 5", "11 f postgresql: A 6", "13 f postgresql: A 7 LIKE '%s'",
            "14 f postgresql: COPY \"sales\".\"orders\" FROM STDIN", "15 f postgresql: COPY \"items\" TO STDOUT",
            "16 f postgresql: A 8", "18 f postgresql: A 9",
        ],
    )]);
}

#[test]
fn text_of_sqlalchemy_and_the_database_behind_it() {
    cases(&[
        (
            "from sqlalchemy import create_engine, text\nengine = create_engine('postgresql+psycopg://u:p@h/d')\ndef f():\n    with engine.connect() as conn:\n        conn.execute(text('A :id AND b::int = :id'), {'id': 1})\n    with engine.begin() as conn:\n        conn.scalar(text('A 2').bindparams(x=1))\n        conn.exec_driver_sql('A %s', (1,))\n",
            &["5 f postgresql: A $1 AND b::int = $1", "7 f postgresql: A 2", "8 f postgresql: A $1"],
        ),
        (
            "import sqlalchemy as sa\nfrom sqlalchemy.ext.asyncio import create_async_engine, async_sessionmaker, AsyncSession\nHOST = 'h'\nengine = create_async_engine(f'postgresql+asyncpg://{HOST}/d')\nmaker = async_sessionmaker(engine, class_=AsyncSession)\nasync def f():\n    async with maker() as s:\n        await s.execute(sa.text('A 1'))\n    async with maker.begin() as s, AsyncSession(engine) as t:\n        await s.scalars(sa.text('A 2'))\n        await t.execute(statement=sa.text('A 3'))\n",
            &["8 f postgresql: A 1", "10 f postgresql: A 2", "11 f postgresql: A 3"],
        ),
        // The program does not tell, but the binding of the source can.
        (
            "import os\nfrom sqlalchemy import create_engine, text\nfrom sqlalchemy.orm import Session, sessionmaker, scoped_session\ndef f(a: Session, b: 'Session | None' = None):\n    a.execute(text('A 1'))\n    b.execute(text('A :x'))\n    s = scoped_session(sessionmaker(bind=create_engine(os.environ['URL'])))\n    s.execute(text('A 3'))\n    s().execute(text('A 4'))\n",
            &["5 f bound: A 1", "6 f bound: A $1", "8 f bound: A 3", "9 f bound: A 4"],
        ),
        (
            "from sqlalchemy import create_engine, text, URL\ndef f():\n    create_engine('mssql+pyodbc://h/d').connect().execute(text('A :id AND x IN :ids'))\n    create_engine(url='sqlite://').connect().execute(text('A :id'))\n    create_engine(URL.create('postgresql', host='h')).connect().execute(text('A 1'))\n",
            &["3 f sqlserver: A @id AND x IN (@ids)", "4 f sqlite: A $1", "5 f postgresql: A 1"],
        ),
    ]);
}

#[test]
fn a_method_name_alone_is_no_proof_of_a_database() {
    cases(&[
        // Nothing tells what these are, but they look like it.
        (
            "def f(cur, db, task, sql):\n    cur.execute('INSERT INTO orders VALUES (1)')\n    db.run.fetchrow('SELECT 1')\n    cur.execute(sql)\n    task.execute(1)\n    task.execute()\n    task.run('SELECT 1')\n",
            &["2 f ? unknown_command", "3 f ? unknown_command", "4 f ? unknown_command"],
        ),
        // Comments and punctuation can delimit SQL keywords, even without spaces.
        (
            "def f(conn):\n    conn.execute('/* audit */ DELETE FROM orders')\n    conn.execute('SELECT* FROM orders')\n    conn.execute('-- note\\n(/* outer /* inner */ end */ select(1))')\n",
            &["2 f ? unknown_command", "3 f ? unknown_command", "4 f ? unknown_command"],
        ),
        // These asyncpg methods can take SQL without a known receiver type.
        (
            "async def f(conn, size):\n    await conn.copy_from_query('/* audit */ SELECT * FROM orders', output='out.csv')\n    conn.cursor('SELECT* FROM orders')\n    await conn.fetchmany('-- audit\\nSELECT* FROM orders')\n    conn.cursor()\n    conn.cursor('named_cursor')\n    conn.fetchmany(size)\n",
            &["2 f ? unknown_command", "3 f ? unknown_command", "4 f ? unknown_command"],
        ),
        (
            "from sqlalchemy import text\nasync def f(session):\n    await session.stream_scalars(text('/* audit */ SELECT id FROM orders'))\n    session.exec(text('SELECT* FROM orders'))\n    session.exec('run a task')\n",
            &["3 f ? unknown_command", "4 f ? unknown_command"],
        ),
        (
            "def f(conn):\n    conn.execute('/* unfinished SELECT 1')\n    conn.execute('select_order')\n    conn.execute('delete2')\n    conn.execute('select$task')\n",
            &[],
        ),
        // Classes of the project are not a database, whatever their methods are called.
        (
            "class Runner:\n    def execute(self, sql): pass\n    def go(self): self.execute('DELETE FROM orders')\nclass Child(Runner): pass\nRunner().execute('DELETE FROM orders')\nChild().execute('DELETE FROM orders')\n",
            &["3 Runner.go CALLS Runner.execute", "5 - CALLS Runner.execute", "6 - CALLS Runner.execute"],
        ),
        // What a call gets can be clear although its name is not, but not every sentence is SQL.
        (
            "from lib import execute, load\nimport lib\ndef f(x, log):\n    execute('DELETE FROM orders')\n    load('SELECT * FROM orders')\n    lib.db().rows(sql='insert into orders values (1)')\n    x.ask('UPDATE orders SET a = 1')\n    log.info('DELETE FROM orders')\n    x.ask('Select an order from the list')\n    x.ask('SELECT one')\n",
            &["4 f ? unknown_command", "5 f ? unknown_command", "6 f ? unknown_command", "7 f ? unknown_command"],
        ),
        (
            "from django.db import connections\ndef f():\n    connections['a'].cursor().execute('SELECT 1')\n",
            &["3 f ? unsupported_database_call"],
        ),
        // Something else calls the method, with a text that is not there.
        (
            "import psycopg\ndef f(texts):\n    cur = psycopg.connect().cursor()\n    list(map(cur.execute, texts))\n    run(cur.close)\n",
            &["4 f ? dynamic_sql"],
        ),
        // Libraries that nex does not analyze.
        (
            "import sqlite3, celery, pandas as pd, logging\nfrom django.db import connection\ndef f(app):\n    sqlite3.connect('x').execute('SELECT 1')\n    with connection.cursor() as c:\n        c.execute('SELECT 1')\n    pd.read_sql('SELECT 1', x)\n    celery.Task().execute(1)\n    logging.info('SELECT 1')\n    open('x').write('SELECT 1')\n",
            &["4 f ? unsupported_database_call", "6 f ? unsupported_database_call", "7 f ? unsupported_database_call"],
        ),
        // A known receiver in one of two ways.
        (
            "import psycopg\ndef f(cur=None):\n    cur = cur or psycopg.connect().cursor()\n    cur.execute('A 1')\n",
            &["4 f postgresql: A 1"],
        ),
        (
            "import psycopg\ndef f(conn):\n    if isinstance(conn, psycopg.Connection):\n        conn.execute('A 1')\n    assert isinstance(conn, psycopg.Connection)\n    conn.execute('A 2')\n",
            &["4 f postgresql: A 1", "6 f postgresql: A 2"],
        ),
    ]);
}

#[test]
fn only_the_unresolved_orm_calls_are_gaps() {
    cases(&[
        (
            "from sqlalchemy import select, Table, MetaData\nfrom sqlalchemy.orm import Session\norders = Table('orders', MetaData())\ndef f(s: Session, order):\n    s.query(order).all()\n    s.add(order)\n    s.execute(select(orders))\n    s.commit()\ndef g(s: Session):\n    s.execute(orders.insert())\n",
            &[
                "5 f ? unsupported_database_call",
                "7 f bound: SELECT * FROM \"orders\"",
                "10 g bound: INSERT INTO \"orders\" DEFAULT VALUES",
            ],
        ),
        (
            "from django.db import models\nclass Order(models.Model):\n    total = models.IntegerField()\ndef f():\n    for o in Order.objects.filter(total=1): pass\ndef g():\n    order = Order(total=1)\n    order.save()\n",
            &["5 f ? unsupported_database_call", "8 g ? unsupported_database_call"],
        ),
    ]);
}

#[test]
fn sqlalchemy_maps_schema_and_table_and_waits_for_execution() {
    cases(&[(
        r#"import sqlalchemy as sa
from sqlalchemy.orm import Session, DeclarativeBase
class Order(DeclarativeBase):
    __tablename__ = "Orders"
    __table_args__ = {"schema": "sales"}
audit = sa.Table("events", sa.MetaData(), schema="logs")
def f(s: Session):
    unused = sa.delete(Order)
    statement = sa.select(Order).limit(5)
    s.execute(statement)
    s.add(Order())
    s.execute(audit.update().values(total=3))
    s.query(Order).filter_by(total=3).delete()
    s.get(Order, 1)
"#,
        &[
            "10 f bound: SELECT * FROM \"sales\".\"Orders\"",
            "11 f bound: INSERT INTO \"sales\".\"Orders\" DEFAULT VALUES",
            "12 f bound: INSERT INTO \"logs\".\"events\" DEFAULT VALUES",
            "13 f bound: INSERT INTO \"sales\".\"Orders\" DEFAULT VALUES",
            "14 f bound: SELECT * FROM \"sales\".\"Orders\"",
        ],
    )]);
}

#[test]
fn django_uses_the_app_of_the_model_and_flags_unknown_relationships() {
    expect(
        &[
            (
                "shop/models.py",
                "from django.db import models\nclass LineItem(models.Model): pass\n",
            ),
            (
                "service.py",
                r#"from shop.models import LineItem
def f():
    LineItem.objects.filter(total=1).update(total=2)
    LineItem.objects.exclude(total=0).count()
    LineItem.objects.select_related("owner").all()
    LineItem().save()
"#,
            ),
        ],
        &[
            "service.py:3 service.f bound: INSERT INTO \"shop_lineitem\" DEFAULT VALUES",
            "service.py:4 service.f bound: SELECT * FROM \"shop_lineitem\"",
            "service.py:5 service.f ? unsupported_database_call",
            "service.py:5 service.f bound: SELECT * FROM \"shop_lineitem\"",
            "service.py:6 service.f bound: INSERT INTO \"shop_lineitem\" DEFAULT VALUES",
        ],
    );
}

#[test]
fn unresolved_schema_and_django_model_never_invent_a_table() {
    cases(&[(
        r#"from django.apps import apps
from sqlalchemy.orm import Session
class Order:
    __tablename__ = "orders"
    __table_args__ = {"schema": schema}
def f(s: Session):
    s.add(Order())
def g(name):
    apps.get_model("shop", name).objects.all()
"#,
        &[
            "7 f ? unsupported_database_call",
            "9 g ? unsupported_database_call",
        ],
    )]);
}

#[test]
fn receivers_come_from_attributes_returns_modules_and_containers() {
    cases(&[
        (
            "import psycopg\nfrom contextlib import contextmanager\nfrom typing import Optional, Iterator\n_conn: Optional[psycopg.Connection] = None\ndef open_it():\n    global _conn\n    _conn = psycopg.connect()\ndef get():\n    return psycopg.connect(), 1\n@contextmanager\ndef scope():\n    conn = psycopg.connect()\n    try:\n        yield conn\n    finally:\n        conn.close()\ndef typed() -> Iterator['psycopg.Connection']: ...\ndef f():\n    _conn.execute('A 1')\n    conn, n = get()\n    conn.execute('A 2')\n    with scope() as c:\n        c.execute('A 3')\n    for d in typed():\n        d.execute('A 4')\n",
            &[
                "19 f postgresql: A 1", "20 f CALLS get", "21 f postgresql: A 2", "22 f CALLS scope",
                "23 f postgresql: A 3", "24 f CALLS typed", "25 f postgresql: A 4",
            ],
        ),
        (
            "import psycopg\nclass Base:\n    def __init__(self, conn):\n        self.conn = conn\n        self.own = psycopg.connect()\nclass Repo(Base):\n    timeout: int = 1\n    @property\n    def cur(self): return self.own.cursor()\n    def __enter__(self): return self\n    def __exit__(self, *a): pass\n    def f(self):\n        self.cur.execute('A 1')\n        self.conn.execute('SELECT 2')\n        run = self.own.execute\n        run('A 3')\ndef g():\n    with Repo(None) as repo:\n        repo.f()\n",
            &[
                "13 Repo.f CALLS Repo.cur", "13 Repo.f postgresql: A 1", "14 Repo.f ? unknown_command",
                "16 Repo.f postgresql: A 3", "18 g CALLS Base.__init__", "18 g CALLS Repo.__enter__",
                "18 g CALLS Repo.__exit__", "19 g CALLS Repo.f",
            ],
        ),
        (
            "import psycopg\nfrom dataclasses import dataclass\n@dataclass\nclass Deps:\n    conn: psycopg.Connection\n    others: list[psycopg.Connection]\ndef f(deps: Deps, by_name: dict[str, psycopg.Connection]):\n    deps.conn.execute('A 1')\n    for c in deps.others:\n        c.execute('A 2')\n    by_name['a'].execute('A 3')\n    [c.execute('A 4') for c in by_name.values()]\n    (lambda: deps.conn.execute('A 5'))()\n",
            &[
                "8 f postgresql: A 1", "10 f postgresql: A 2", "11 f postgresql: A 3",
                "12 f postgresql: A 4", "13 f postgresql: A 5",
            ],
        ),
        // A decorator that nobody knows can return anything.
        (
            "import psycopg\nfrom lib import retry\n@retry\ndef a(): return psycopg.connect()\n@retry\ndef b() -> psycopg.Connection: return psycopg.connect()\ndef f():\n    a().execute('SELECT 1')\n    b().execute('A 2')\n",
            &["8 f ? unknown_command", "8 f CALLS a", "9 f CALLS b", "9 f postgresql: A 2"],
        ),
    ]);
}

#[test]
fn a_caller_that_passes_an_object_shows_the_type_of_a_parameter() {
    cases(&[
        (
            "import psycopg\nclass Repo:\n    def __init__(self, conn, sql='x', *, log=None):\n        self.conn = conn\n    def save(self): self.conn.execute('A 1')\n    @staticmethod\n    def put(cur, sql): cur.execute('A 2')\n    @classmethod\n    def of(cls, conn): return cls(conn=conn)\ndef f(repo, *more):\n    repo.save()\ndef g():\n    f(Repo.of(psycopg.connect()))\n    Repo.put(psycopg.connect().cursor(), 'A 3')\n    def inner(c): c.execute('A 4')\n    inner(psycopg.connect())\n",
            &[
                "5 Repo.save postgresql: A 1", "7 Repo.put postgresql: A 2", "9 Repo.of CALLS Repo.__init__",
                "11 f CALLS Repo.save", "13 g CALLS Repo.of", "13 g CALLS f", "14 g CALLS Repo.put",
                "15 g postgresql: A 4",
            ],
        ),
        // Nobody knows for which callers a text is, so it stays a gap.
        (
            "import psycopg\ndef run(conn, sql): conn.execute(sql)\nrun(psycopg.connect(), 'DELETE FROM orders')\nrun(1, 2)\n",
            &["2 run ? dynamic_sql", "3 - CALLS run", "4 - CALLS run"],
        ),
        // Objects that a class keeps for itself, and dependencies of FastAPI.
        (
            "import psycopg\nfrom fastapi import Depends\nfrom typing import Annotated\nclass Db:\n    one = None\n    def __new__(cls):\n        if cls.one is None:\n            cls.one = super().__new__(cls)\n            cls.one.conn = psycopg.connect()\n        return cls.one\n    def run(self): self.conn.execute('A 1')\ndef db():\n    yield Db()\ndef f(d=Depends(db)): d.run()\ndef g(d: Annotated[Db, Depends(db)]): d.run()\n",
            &[
                "11 Db.run postgresql: A 1", "13 db CALLS Db.__new__", "14 f CALLS Db.run", "14 f USES db",
                "15 g CALLS Db.run", "15 g USES db",
            ],
        ),
    ]);
}

// ---- Values that other code can replace -------------------------------------------

#[test]
fn a_derived_class_can_have_another_text() {
    cases(&[
        // Attributes of the class, of its objects and those that other code sets. A derived class hides what its base has, and an object of a known class has nothing of a derived one.
        (
            "import psycopg; c = psycopg.connect()\nclass Base:\n    table = 'a'\n    def run(self): c.execute(f'A {self.table}')\n    @classmethod\n    def make(cls): c.execute(f'B {cls.table}')\nclass One(Base):\n    table = 'b'\n    def own(self): c.execute(f'C {self.table} {type(self).table} {self.__class__.table}')\nclass Two(One):\n    def __init__(self): self.table = 'c'\ndef f(): c.execute(f'D {Base.table} {Base().table}')\n",
            &["4 Base.run postgresql: A a", "4 Base.run postgresql: A b", "4 Base.run postgresql: A c", "6 Base.make postgresql: B a", "6 Base.make postgresql: B b", "6 Base.make postgresql: B c", "9 One.own postgresql: C b b b", "9 One.own postgresql: C b b c", "9 One.own postgresql: C b c b", "9 One.own postgresql: C b c c", "9 One.own postgresql: C c b b", "9 One.own postgresql: C c b c", "9 One.own postgresql: C c c b", "9 One.own postgresql: C c c c", "12 f postgresql: D a a"],
        ),
        (
            "import psycopg; c = psycopg.connect()\nclass Base:\n    table = ''\n    none = None\n    def run(self):\n        c.execute(f'A {self.table}.')\n        c.execute(f'B {self.none}')\nclass One(Base):\n    table = 'b'\n    none = 'c'\n",
            &["6 Base.run postgresql: A .", "6 Base.run postgresql: A b.", "7 Base.run postgresql: B c"],
        ),
        (
            "import psycopg; c = psycopg.connect()\nclass Base: table = 'a'\ndef f(b: Base): c.execute(f'A {b.table}')\ndef g():\n    b = Base()\n    b.table = 'b'\ndef h(b: Base): setattr(b, 'table', 'c')\ndef i(b: Base): object.__setattr__(b, 'table', 'd')\n",
            &["3 f postgresql: A a", "3 f postgresql: A b", "3 f postgresql: A c", "3 f postgresql: A d"],
        ),
        // Methods and properties, also when only one of the classes has one.
        (
            "import psycopg; c = psycopg.connect()\nclass Base:\n    b = 'b'\n    def a(self): return 'a'\n    @property\n    def c(self): return 'c'\n    def run(self): c.execute(f'A {self.a()} {self.b} {self.c}')\nclass One(Base):\n    c = 'z'\n    def a(self): return 'x'\n    @property\n    def b(self): return 'y'\n",
            &["7 Base.run CALLS Base.a", "7 Base.run CALLS Base.c", "7 Base.run MAY_CALL One.b", "7 Base.run postgresql: A a b c", "7 Base.run postgresql: A a b z", "7 Base.run postgresql: A a y c", "7 Base.run postgresql: A a y z", "7 Base.run postgresql: A x b c", "7 Base.run postgresql: A x b z", "7 Base.run postgresql: A x y c", "7 Base.run postgresql: A x y z", "10 Base.a MAY_CALL One.a"],
        ),
        // A class next to it in a derived class has the attribute, and `super()` looks there too.
        (
            "import psycopg; c = psycopg.connect()\nclass Mixin:\n    def run(self):\n        c.execute(f'A {self.table} {self.where()}')\n        super().save()\nclass Orders:\n    table = 'a'\n    def save(self): pass\nclass Never:\n    def where(self): raise NotImplementedError()\nclass Repo(Mixin, Orders, Never):\n    def where(self): return 'w'\n    def sup(self): c.execute(f'B {super().table}')\n",
            &["4 Mixin.run MAY_CALL Never.where", "4 Mixin.run MAY_CALL Repo.where", "4 Mixin.run postgresql: A a w", "5 Mixin.run MAY_CALL Orders.save", "12 Never.where MAY_CALL Repo.where", "13 Repo.sup postgresql: B a"],
        ),
        // What the base does not say itself is no other possibility.
        (
            "from abc import ABC, abstractmethod\nimport psycopg; c = psycopg.connect()\nclass Base(ABC):\n    table: str\n    @abstractmethod\n    def name(self) -> str: ...\n    @property\n    def more(self): raise NotImplementedError()\n    def run(self): c.execute(f'A {self.table} {self.name()} {self.more}')\nclass One(Base):\n    table = 'a'\n    more = 'c'\n    def name(self): return 'b'\n",
            &["9 Base.run CALLS Base.more", "9 Base.run CALLS Base.name", "9 Base.run postgresql: A a b c", "13 Base.name MAY_CALL One.name"],
        ),
        // The arguments reach the method that runs.
        (
            "import psycopg; c = psycopg.connect()\nclass Base:\n    def run(self): self.save(psycopg.connect())\n    def save(self, conn): pass\nclass One(Base):\n    def save(self, conn): conn.execute('A 1')\n",
            &["3 Base.run CALLS Base.save", "6 Base.save MAY_CALL One.save", "6 One.save postgresql: A 1"],
        ),
    ]);
}

#[test]
fn a_text_that_nobody_shows_is_a_gap_next_to_the_known_ones() {
    cases(&[
        // Constructors that the project does not define set fields.
        (
            "from dataclasses import dataclass, field, replace\nfrom typing import ClassVar\nimport psycopg; c = psycopg.connect()\n@dataclass\nclass Q:\n    sql: str = 'A 1'\n    more: str = field(default_factory=lambda: 'B 1')\n    fixed: ClassVar[str] = 'C 1'\n    own: str = field(default='D 1', init=False)\n    plain = 'E 1'\ndef f(q: Q):\n    c.execute(Q(sql='A 2').sql)\n    c.execute(q.more)\n    c.execute(q.fixed); c.execute(q.own); c.execute(q.plain)\n    replace(q, sql='A 3')\n",
            &["6 f postgresql: A 1", "7 f postgresql: B 1", "8 f postgresql: C 1", "9 f postgresql: D 1", "10 f postgresql: E 1", "12 f ? dynamic_sql", "12 f postgresql: A 2", "13 f ? dynamic_sql", "14 f ? dynamic_sql", "15 f postgresql: A 3"],
        ),
        (
            "import attr, attrs, pydantic\nfrom typing import NamedTuple\nimport psycopg; c = psycopg.connect()\nclass A(pydantic.BaseModel):\n    sql: str = pydantic.Field('A 1')\nclass B(NamedTuple):\n    sql: str = 'B 1'\n@attr.s\nclass C: sql = attr.ib(default='C 1')\n@attrs.define\nclass D: sql: str = 'D 1'\nclass E(A): pass\ndef f(a: A, b: B, d: C, e: D):\n    c.execute(a.model_copy(update={'sql': x}).sql)\n    c.execute(b._replace(sql='B 2').sql)\n    c.execute(d.sql)\n    c.execute(e.sql)\n    c.execute(E(sql='A 2').sql)\n",
            &["5 f postgresql: A 1", "7 f postgresql: B 1", "9 f postgresql: C 1", "11 f postgresql: D 1", "14 f ? dynamic_sql", "15 f ? dynamic_sql", "15 f postgresql: B 2", "16 f ? dynamic_sql", "17 f ? dynamic_sql", "18 f ? dynamic_sql", "18 f postgresql: A 2"],
        ),
        // Any class can stand for a protocol, and a name need not be constant.
        (
            "from typing import Protocol\nimport psycopg; c = psycopg.connect()\nclass P(Protocol):\n    table: str = 'a'\n    def sql(self): return 'B 1'\ndef f(p: P):\n    c.execute(f'A {p.table}')\n    c.execute(p.sql())\nclass Q:\n    table = 'a'\n    def __init__(self, **all):\n        for k, v in all.items(): setattr(self, k, v)\n    def run(self): c.execute(f'C {self.table}')\nclass R:\n    table = 'a'\n    def __init__(self, **all): self.__dict__.update(all)\n    def run(self): c.execute(f'D {self.table}')\n",
            &["5 f postgresql: B 1", "7 f ? dynamic_sql", "7 f postgresql: A a", "8 f ? dynamic_sql", "8 f CALLS P.sql", "13 Q.run ? dynamic_sql", "13 Q.run postgresql: C a", "17 R.run ? dynamic_sql", "17 R.run postgresql: D a"],
        ),
        (
            "import psycopg; c = psycopg.connect()\nclass Q:\n    def __init__(self, table='a'): self.table = table\n    def run(self): c.execute(f'A {self.table}')\nclass R(Q):\n    def __init__(self): super().__init__('b')\ndef f(table: str = 'a'): c.execute(f'B {table}')\n",
            &["4 Q.run ? dynamic_sql", "4 Q.run postgresql: A a", "6 R.__init__ CALLS Q.__init__", "7 f ? dynamic_sql", "7 f postgresql: B a"],
        ),
        // Objects that a constructor gets, and one text for each row.
        (
            "from dataclasses import dataclass\nimport psycopg; c = psycopg.connect()\n@dataclass\nclass Job:\n    conn: object\n    sql: str\n    def run(self): self.conn.execute(self.sql)\nfor job in [Job(c, 'A 1'), Job(conn=c, sql='A 2')]: job.run()\n",
            &["7 Job.run ? dynamic_sql", "8 - CALLS Job.run", "8 Job.run postgresql: A 1", "8 Job.run postgresql: A 2"],
        ),
    ]);
}

#[test]
fn every_known_text_goes_into_a_format() {
    cases(&[
        (
            "from psycopg import sql\nimport psycopg; c = psycopg.connect()\ndef f(x):\n    t = 'a' if x else 'b'\n    c.execute('A %s' % t); c.execute('B %s %s' % (t, 'c')); c.execute('C %(t)s' % {'t': t})\n    c.execute('D {}'.format(t)); c.execute('E {t} {t}'.format(t=t))\n    c.execute(sql.SQL('F {}').format(sql.Identifier('s', t)))\n    t = t if x else x\n    c.execute('G {}'.format(t))\n",
            &["5 f postgresql: A a", "5 f postgresql: A b", "5 f postgresql: B a c", "5 f postgresql: B b c", "5 f postgresql: C a", "5 f postgresql: C b", "6 f postgresql: D a", "6 f postgresql: D b", "6 f postgresql: E a a", "6 f postgresql: E a b", "6 f postgresql: E b a", "6 f postgresql: E b b", "7 f postgresql: F \"s\".\"a\"", "7 f postgresql: F \"s\".\"b\"", "9 f ? dynamic_sql", "9 f postgresql: G a", "9 f postgresql: G b"],
        ),
        // So does the text of a member.
        (
            "from enum import Enum\nimport psycopg; c = psycopg.connect()\nclass Sql(Enum): LOAD = 'A 1'\nc.execute(Sql.LOAD.value)\n",
            &["3 - postgresql: A 1"],
        ),
        // These are SQL whoever gets them.
        (
            "def f(cur, x):\n    cur.copy('COPY orders FROM STDIN')\n    cur.copy_from(x, 'orders')\n    x.go('TRUNCATE orders')\n    x.go('Copy that')\n    x.copy()\n",
            &["2 f ? unknown_command", "3 f ? unknown_command", "4 f ? unknown_command"],
        ),
    ]);
}

#[test]
fn constants_of_a_class_are_no_gap() {
    cases(&[
        (
            "import enum\nfrom typing import Final, Generic, TypeVar\nT = TypeVar('T')\nimport psycopg; c = psycopg.connect()\nclass A:\n    ONE = 'A 1'\n    TWO: str = 'A 2'\n    LAST: Final = 'A 3'\nclass B(Generic[T]):\n    one: str = 'B 1'\n    def run(self): c.execute(self.one)\nclass C(B[int]): two = 'B 2'\ndef f(a: A, b: C):\n    c.execute(A.ONE); c.execute(a.TWO); c.execute(A.LAST)\n    c.execute(b.one); c.execute(C().two)\n",
            &["6 f postgresql: A 1", "7 f postgresql: A 2", "8 f postgresql: A 3", "10 B.run postgresql: B 1", "10 f postgresql: B 1", "12 f postgresql: B 2"],
        ),
    ]);
}

#[test]
fn code_that_may_run_after_an_exception_counts() {
    cases(&[
        // A `with` can hide one.
        (
            "import psycopg; c = psycopg.connect()\nfrom contextlib import suppress\ndef f(d):\n    with suppress(KeyError):\n        return d['x']\n    c.execute('A 1')\ndef g():\n    with c.transaction():\n        raise psycopg.Rollback()\n    c.execute('A 2')\nasync def h(lock):\n    async with lock:\n        if 1: return 'b'\n        else: return 'b'\n    c.execute('A 3')\n",
            &["6 f postgresql: A 1", "10 g postgresql: A 2", "15 h postgresql: A 3"],
        ),
        (
            "import psycopg; c = psycopg.connect()\nfrom contextlib import suppress\ndef f():\n    sql = 'A 1'\n    with suppress(E):\n        go()\n        sql = 'A 2'\n    c.execute(sql)\ndef g(x):\n    sql = 'B 1'\n    try:\n        if x:\n            sql = 'B 2'\n            raise E\n    except E: c.execute(sql)\ndef h():\n    sql = 'C 1'\n    try:\n        go()\n        sql = 'C 2'\n    except E:\n        sql = 'C 3'\n        raise\n    finally: c.execute(sql)\n    c.execute(sql + ' D')\n",
            &["4 f postgresql: A 1", "7 f postgresql: A 2", "10 g postgresql: B 1", "13 g postgresql: B 2", "17 h postgresql: C 1", "20 h postgresql: C 2", "20 h postgresql: C 2 D", "22 h postgresql: C 3"],
        ),
        // Neither a connection nor a file hides one, and nothing is returned after this `with`.
        (
            "import psycopg; c = psycopg.connect()\ndef f(lock):\n    with lock: return 'a'\ndef g():\n    sql = 'A 1'\n    with c.cursor(): sql = f'A {f(1)}'\n    c.execute(sql)\n",
            &["6 g CALLS f", "6 g postgresql: A a"],
        ),
        (
            "import psycopg; c = psycopg.connect()\ndef f(x):\n    try: return x\n    finally: c.execute('A 1')\n    c.execute('never')\ndef g(x):\n    match x:\n        case 1: return\n        case 2: raise E\n    c.execute('A 2')\n",
            &["4 f postgresql: A 1", "10 g postgresql: A 2"],
        ),
    ]);
}

#[test]
fn a_loop_can_end_early() {
    cases(&[
        (
            "import psycopg; c = psycopg.connect()\ndef f(all):\n    for x in all:\n        if x: break\n    else: raise E\n    c.execute('A 1')\ndef g(all):\n    for x in all:\n        if x:\n            sql = 'B 1'\n            break\n        sql = 'B 2'\n    c.execute(sql)\ndef h():\n    while True:\n        if x:\n            sql = 'C 1'\n            continue\n        sql = 'C 2'\n        break\n    c.execute(sql)\ndef i(all):\n    for x in all: pass\n    else: return\n    c.execute('never')\n",
            &["6 f postgresql: A 1", "10 g postgresql: B 1", "12 g postgresql: B 2", "17 h postgresql: C 1", "19 h postgresql: C 2"],
        ),
    ]);
}

#[test]
fn a_test_rules_out_empty_texts_and_lists() {
    cases(&[
        (
            "import psycopg; c = psycopg.connect()\ndef f(a, b):\n    parts = []\n    sql = 'A 1'\n    if a: parts.append('x')\n    if b: parts.append('y')\n    if parts: sql += ' WHERE ' + ' AND '.join(parts)\n    c.execute(sql)\n    c.execute('B 1' + (' WHERE ' + ' AND '.join(parts) if parts else ''))\n    if not parts: return\n    c.execute('C ' + ' '.join(parts))\n",
            &["4 f postgresql: A 1", "4 f postgresql: A 1 WHERE x", "4 f postgresql: A 1 WHERE x AND y", "4 f postgresql: A 1 WHERE y", "9 f postgresql: B 1", "9 f postgresql: B 1 WHERE x", "9 f postgresql: B 1 WHERE x AND y", "9 f postgresql: B 1 WHERE y", "11 f postgresql: C x", "11 f postgresql: C x y", "11 f postgresql: C y"],
        ),
    ]);
}

#[test]
fn objects_that_lead_to_a_database() {
    cases(&[
        (
            "import asyncpg, psycopg\nclass Conn(psycopg.Connection):\n    def own(self): self.execute('A 1')\nasync def f(pool: asyncpg.Pool):\n    c = await pool.acquire().__aenter__()\n    await c.execute('A 2')\ndef g():\n    with Conn.connect('') as c:\n        c.execute('A 3')\n        c.own()\n    with psycopg.Connection.connect('').__enter__() as c, c.transaction() as tx:\n        tx.connection.execute('A 4')\n",
            &["3 Conn.own postgresql: A 1", "6 f postgresql: A 2", "9 g postgresql: A 3", "10 g CALLS Conn.own", "12 g postgresql: A 4"],
        ),
        (
            "from sqlalchemy import create_engine, text, select\nfrom sqlalchemy.orm import Session, scoped_session, sessionmaker\ne = create_engine('postgresql://')\ndef f(s: Session):\n    with s.begin_nested() as n:\n        n.session.execute(text('A 1'))\n        n.connection().execute(text('A 2'))\n    with e.connect() as c:\n        c.begin().connection.execute(text('A 3'))\n        c.connection.cursor().execute('A 4')\n        c.engine.connect().execute(text('A 5'))\n    e.raw_connection().driver_connection.cursor().execute('A 6')\n    all = scoped_session(sessionmaker(e))\n    all.registry().execute(text('A 7'))\n    all.session_factory().execute(text('A 8'))\n",
            &["6 f bound: A 1", "7 f bound: A 2", "9 f postgresql: A 3", "10 f postgresql: A 4", "11 f postgresql: A 5", "12 f postgresql: A 6", "14 f postgresql: A 7", "15 f postgresql: A 8"],
        ),
        // Whatever else such an object has can run SQL.
        (
            "from sqlalchemy import create_engine, text, select\nfrom sqlalchemy.orm import Session, scoped_session, sessionmaker\nimport psycopg\ndef f(s: Session, c: psycopg.Connection):\n    s.other.execute('SELECT 1')\n    c.other().execute('SELECT 2')\n    c.run('DELETE FROM orders')\n    r = create_engine(x).raw_connection()\n    r.cursor().execute('SELECT 3')\n",
            &["5 f ? unknown_command", "6 f ? unknown_command", "7 f ? unknown_command", "9 f ? unknown_command"],
        ),
        // But not what is only data.
        (
            "from sqlalchemy import create_engine, text, select\nfrom sqlalchemy.orm import Session, scoped_session, sessionmaker\nimport psycopg\ndef f(s: Session, c: psycopg.Connection, cur: psycopg.Cursor):\n    cur.execute('A 1')\n    for r in cur.fetchall(): r['x'].strip()\n    cur.fetchone()[0].strip()\n    [d.name.strip() for d in cur.description]\n    cur.close(); c.commit(); c.rollback(); c.close(); s.flush(); s.commit()\n    s.execute(text('A 2')).scalars().all()[0].strip()\n    s.execute(text('A 3')).mappings().first()['x'].strip()\n    s.execute(select(x)).scalars().all()\n    if cur.rowcount: pass\ndef strip(): pass\ndef all(): pass\ndef first(): pass\ndef close(): pass\ndef commit(): pass\ndef flush(): pass\n",
            &["5 f postgresql: A 1", "10 f bound: A 2", "11 f bound: A 3", "12 f ? unsupported_database_call"],
        ),
        // Objects that a query gives can be of the project.
        (
            "from sqlalchemy import create_engine, text, select\nfrom sqlalchemy.orm import Session, scoped_session, sessionmaker\ndef f(s: Session): s.scalars(select(x)).first().close()\ndef close(): pass\ndef first(): pass\n",
            &["3 f ? unresolved_call", "3 f ? unsupported_database_call"],
        ),
        // Pandas writes a table without any SQL.
        (
            "def f(df, engine): df.to_sql('orders', engine)\n",
            &["1 f ? unknown_command"],
        ),
    ]);
}

#[test]
fn a_function_uses_the_dependencies_in_its_annotations() {
    let deps = "from typing import Annotated, Optional\nfrom fastapi import Depends, Security\ndef user(): return {}\ndef admin(): return {}\ndef db(): return 1\nclass Service:\n    def __init__(self, x): pass\n    def run(self): pass\nclass Check:\n    def __call__(self, x): return {}\nUser = Annotated[dict, Depends(user)]\nAdmin = Annotated[User, Security(admin, scopes=['a'])]\nMaybe = Optional[Admin]\nAService = Annotated[Service, Depends()]\nChecked = Annotated[dict, Depends(Check())]\ntype Db = Annotated[int, Depends(db)]\nby_name = Depends(user)\n";
    let api = "from typing import Annotated\nfrom fastapi import Depends\nfrom deps import *\nimport deps\ndef a(u: User): pass\ndef b(u: deps.Admin): pass\ndef c(u: 'Maybe'): pass\ndef d(s: AService): s.run()\ndef e(u: Checked, *, n: Db): pass\ndef f(u=by_name): pass\ndef g(u: User | None = None): pass\ndef h(u: Annotated[dict, by_name]): pass\ndef i(s: Service = Depends()): s.run()\ndef j(s: Annotated[Service, Depends()]): s.run()\ndef k(s: Annotated[Service, Depends(Service)]): s.run()\ndef m(u=Depends(Check())): pass\nclass Query:\n    u: User\n";
    expect(
        &[("deps.py", deps), ("api.py", api)],
        &[
            "deps.py:11 - USES deps.user",
            "deps.py:12 - USES deps.admin",
            "deps.py:15 - USES deps.Check.__call__",
            "deps.py:16 - USES deps.db",
            "deps.py:17 - USES deps.user",
            "api.py:5 api.a USES deps.user",
            "api.py:6 api.b USES deps.admin",
            "api.py:6 api.b USES deps.user",
            "api.py:7 api.c USES deps.admin",
            "api.py:7 api.c USES deps.user",
            "api.py:8 api.d CALLS deps.Service.run",
            "api.py:8 api.d USES deps.Service.__init__",
            "api.py:9 api.e USES deps.Check.__call__",
            "api.py:9 api.e USES deps.db",
            "api.py:10 api.f USES deps.user",
            "api.py:11 api.g USES deps.user",
            "api.py:12 api.h USES deps.user",
            "api.py:13 api.i CALLS deps.Service.run",
            "api.py:13 api.i USES deps.Service.__init__",
            "api.py:14 api.j CALLS deps.Service.run",
            "api.py:14 api.j USES deps.Service.__init__",
            "api.py:15 api.k CALLS deps.Service.run",
            "api.py:15 api.k USES deps.Service.__init__",
            "api.py:16 api.m USES deps.Check.__call__",
            "api.py:18 - USES deps.user",
        ],
    );
}

#[test]
fn an_unknown_value_next_to_known_ones_stays_a_gap() {
    // A fake in a test shows only what the test itself has.
    expect(&[("repo.py", "def close(conn, i): conn.execute('DELETE FROM orders', (i,))\n"),("app.py", "from repo import close\ndef handler(request): close(request.state.conn, 1)\n"),("tests/test_repo.py", "from repo import close\nclass FakeConn:\n    def execute(self, sql, params=None): ...\ndef test_close(): close(FakeConn(), 1)\n"),], &["repo.py:1 repo.close ? unknown_command","repo.py:1 repo.close MAY_CALL tests.test_repo.FakeConn.execute","app.py:2 app.handler CALLS repo.close","tests/test_repo.py:4 tests.test_repo.test_close CALLS repo.close",]);
    // Nobody but the test calls it.
    expect(&[("repo.py", "class Repo:\n    def __init__(self, conn): self.conn = conn\n    def save(self): self.conn.execute('DELETE FROM orders')\n"),("conftest.py", "from repo import Repo\nclass FakeConn:\n    def execute(self, sql): ...\ndef repo(): Repo(FakeConn()).save()\n"),], &["repo.py:3 repo.Repo.save ? unknown_command","repo.py:3 repo.Repo.save MAY_CALL conftest.FakeConn.execute","conftest.py:4 conftest.repo CALLS repo.Repo.__init__","conftest.py:4 conftest.repo CALLS repo.Repo.save",]);
    // A caller with a real connection is enough.
    expect(&[("repo.py", "import psycopg\ndef close(conn): conn.execute('A 1')\ndef go(): close(psycopg.connect())\n"),("test_repo.py", "from repo import close\nclass FakeConn:\n    def execute(self, sql): ...\ndef test_close(): close(FakeConn())\n"),], &["repo.py:2 repo.close MAY_CALL test_repo.FakeConn.execute","repo.py:2 repo.close postgresql: A 1","repo.py:3 repo.go CALLS repo.close","test_repo.py:4 test_repo.test_close CALLS repo.close",]);
    // The text of a fake is not the only one.
    expect(&[("repo.py", "import psycopg\ndef close(repo): psycopg.connect().execute(repo.query)\n"),("test_repo.py", "from repo import close\nclass Fake:\n    query = 'A 1'\ndef test_close(): close(Fake())\n"),], &["repo.py:2 repo.close ? dynamic_sql","repo.py:2 repo.close postgresql: A 1","test_repo.py:4 test_repo.test_close CALLS repo.close",]);
    cases(&[("class A:\n    def store(self): pass\ndef place(repo): repo.store()\ndef h(request): place(request.state.repo)\ndef t(): place(A())\n", &["3 place ? unresolved_call", "3 place MAY_CALL A.store", "4 h CALLS place", "5 t CALLS place"]),("class A:\n    def store(self): pass\nclass S:\n    def __init__(self, repo): self.repo = repo\n    def go(self): self.repo.store()\ndef h(request): S(request.state.repo).go()\ndef t(): S(A()).go()\n", &["5 S.go ? unresolved_call", "5 S.go MAY_CALL A.store", "6 h CALLS S.__init__", "6 h CALLS S.go", "7 t CALLS S.__init__", "7 t CALLS S.go"]),("class C:\n    async def execute(self, sql): pass\nclass Pool:\n    def acquire(self): return self\n    async def __aenter__(self): return C()\n    async def __aexit__(self, *a): pass\nasync def save(pool):\n    async with pool.acquire() as conn: await conn.execute('A 1')\nasync def go(request): await save(request.app.state.pool)\nasync def t(): await save(Pool())\n", &["8 save ? unresolved_call", "8 save CALLS Pool.__aenter__", "8 save CALLS Pool.__aexit__", "8 save MAY_CALL C.execute", "8 save MAY_CALL Pool.acquire", "9 go CALLS save", "10 t CALLS save"]),("class A:\n    def store(self): pass\ndef get(request):\n    if request.x: return request.state.repo\n    return A()\ndef h(request): get(request).store()\n", &["6 h ? unresolved_call", "6 h CALLS get", "6 h MAY_CALL A.store"]),("class A:\n    def store(self): pass\ndef h(request):\n    for r in [A(), request.state.repo]: r.store()\n    {'a': A(), 'b': request.x}[request.y].store()\n", &["4 h ? unresolved_call", "4 h MAY_CALL A.store", "5 h MAY_CALL A.store"]),("class A:\n    def store(self): pass\ndef h(request, x):\n    r = A()\n    if x: r = request.repo\n    r.store()\n", &["6 h ? unresolved_call", "6 h MAY_CALL A.store"]),
        // Any code can call a function that is given away.
("class A:\n    def store(self): pass\ndef place(repo): repo.store()\ndef t(app):\n    place(A())\n    app.add(place)\n", &["3 place ? unresolved_call", "3 place MAY_CALL A.store", "5 t CALLS place", "6 t USES place"]),
        // What stands in for a missing object shows the type.
        (
            "class A:\n    def store(self): pass\ndef a(request):\n    repo = request.repo or A()\n    repo.store()\ndef b(request, repo):\n    repo = repo if repo else A()\n    repo.store()\n",
            &["5 a CALLS A.store", "8 b CALLS A.store"],
        ),
        // A library can return what it gets.
        (
            "import lib, copy\nclass A:\n    def store(self): pass\ndef a(): lib.Proxy(A()).store()\ndef b():\n    x = copy.copy(A())\n    x.store()\n",
            &["4 a ? unresolved_call", "7 b CALLS A.store"],
        ),
        // A class that is not here can fill the method.
        (
            "class A:\n    def store(self): pass\nclass H:\n    def get(self): raise NotImplementedError\ndef f(h: H, x):\n    a = A() if x else h.get()\n    a.store()\n",
            &["6 f CALLS H.get", "7 f ? unresolved_call", "7 f MAY_CALL A.store"],
        ),
        // Two known objects need no gap.
("class A:\n    def store(self): pass\nclass B:\n    def store(self): pass\ndef place(repo): repo.store()\ndef a(): place(A())\ndef b(): place(B())\n", &["5 place MAY_CALL A.store", "5 place MAY_CALL B.store", "6 a CALLS place", "7 b CALLS place"]),
        // All callers are clear.
("import psycopg\ndef close(conn, i): conn.execute('A %s', (i,))\ndef a(): close(psycopg.connect(), 1)\ndef b(x): close(psycopg.connect(), x)\n", &["2 close postgresql: A $1", "3 a CALLS close", "4 b CALLS close"]),
        // What the function takes itself is clear, too.
("class A:\n    def store(self): pass\ndef a(repo=None):\n    repo = repo or A()\n    repo.store()\ndef b(repo=None):\n    if repo is None: repo = A()\n    repo.store()\ndef c(): a(), b()\n", &["5 a CALLS A.store", "8 b CALLS A.store", "9 c CALLS a", "9 c CALLS b"]),]);
}

#[test]
fn an_annotation_says_what_an_object_of_a_library_is() {
    cases(&[("from fastapi import Depends, Request\nfrom typing import Annotated, cast\nclass S:\n    def go(self): pass\ndef get(request: Request) -> S: return request.app.state.s\ndef a(request: Request):\n    s = get(request)\n    s.go()\ndef b(s=Depends(get)): s.go()\ndef c(request: Request):\n    s: S = request.app.state.s\n    s.go()\ndef d(request: Request):\n    s = request.app.state.s\n    assert isinstance(s, S)\n    s.go()\ndef e(request: Request): cast(S, request.app.state.s).go()\ndef f(s: Annotated[S, Depends(get)]): s.go()\ndef g(s: S = None): s.go()\ndef h(): g(lib.make())\n", &["7 a CALLS get", "8 a CALLS S.go", "9 b CALLS S.go", "9 b USES get", "12 c CALLS S.go", "16 d CALLS S.go", "17 e CALLS S.go", "18 f CALLS S.go", "18 f USES get", "19 g CALLS S.go", "20 h CALLS g"]),("from flask import current_app, g\nimport lib\nclass S:\n    def go(self): pass\nclass V:\n    a: S\n    def __init__(self):\n        self.a = current_app.extensions['s']\n        self.b: S | None = None\n        self.c: S = lib.make()\n    def start(self): self.b = g.s\n    def go1(self): self.a.go()\n    def go2(self): self.b.go()\n    def go3(self): self.c.go()\n", &["12 V.go1 CALLS S.go", "13 V.go2 CALLS S.go", "14 V.go3 CALLS S.go"]),("import lib\nclass S:\n    def go(self): pass\n_one: S | None = None\ndef init():\n    global _one\n    _one = lib.make()\ndef a(): _one.go()\nall: list[S] = []\ndef b():\n    for s in all: s.go()\ndef c(request):\n    found: dict[str, S] = request.state.found\n    found['a'].go()\ndef d(x: dict[str, S]): x.get('a').go()\n", &["8 a CALLS S.go", "11 b CALLS S.go", "14 c CALLS S.go", "15 d CALLS S.go"]),("from fastapi import Request\nimport asyncpg, psycopg\nasync def get(request: Request) -> asyncpg.Pool: return request.app.state.pool\nasync def a(request: Request):\n    pool = await get(request)\n    async with pool.acquire() as c: await c.execute('A 1')\ndef b(request: Request):\n    c: psycopg.Connection = request.state.c\n    c.execute('A 2')\n", &["5 a CALLS get", "6 a postgresql: A 1", "9 b postgresql: A 2"]),
        // A value of the project says more than the annotation.
("class S:\n    def go(self): pass\nclass T(S):\n    def go(self): pass\ndef a():\n    s: S = T()\n    s.go()\n", &["4 S.go MAY_CALL T.go", "7 a CALLS T.go"]),
        // An annotation of a stub, and one that names nothing of the project.
("class S:\n    def go(self): pass\nclass P:\n    def get(self) -> S: raise NotImplementedError\ndef a(p: P): p.get().go()\ndef b(request):\n    s: 'Any' = request.state.s\n    s.go()\n", &["5 a CALLS P.get", "5 a CALLS S.go", "8 b ? unresolved_call"]),
        // The other objects are not of the class.
("class S:\n    def go(self): pass\ndef f(): pass\ndef a():\n    for x in [f, S()]:\n        if isinstance(x, S): x.go()\n", &["5 a USES f", "6 a CALLS S.go", "6 a USES f"]),]);
}

#[test]
fn objects_that_a_library_gives_are_a_gap() {
    // A library can keep objects of the project.
    cases(&[("from flask import current_app, g\nimport lib\nclass S:\n    def place(self): pass\n    def get(self): pass\ndef a(request): request.app.state.s.place()\ndef b(): current_app.extensions['s'].place()\ndef c(): g.s.place()\ndef d(c: lib.Container): c.resolve(S).place()\ndef e(): lib.Container().s().place()\ndef f(): lib.make().place()\ndef h(): g.s.get()\n", &["6 a ? unresolved_call", "7 b ? unresolved_call", "8 c ? unresolved_call", "9 d ? unresolved_call", "10 e ? unresolved_call", "11 f ? unresolved_call", "12 h ? unresolved_call"]),
        // This is a method of the library itself, or one of a text.
("import lib, requests\nclass S:\n    def place(self): pass\n    def get(self): pass\n    def strip(self): pass\ndef a(): lib.Thing().place()\ndef b(): requests.Session().get('x')\ndef c(): lib.Thing().name.strip()\ndef d(x: lib.Thing): x.place()\n", &[]),
        // No method of the project has this name.
("import lib\ndef place(): pass\ndef a(): lib.make().place()\n", &[]),]);
}

#[test]
fn a_query_shows_that_an_object_runs_sql() {
    cases(&[("from alembic import op\nfrom sqlalchemy import column, select, table\ndef a(s): s.execute(select(x))\ndef b():\n    t = table('orders', column('a'))\n    op.execute(t.update().values(a=1))\ndef c(stmt, y): return stmt.where(y.in_(select(x)))\n", &["3 a ? unknown_command", "6 b ? unknown_command"]),]);
}

#[test]
fn rare_ways_to_a_connection_or_a_text() {
    // The kind of the database is in another file.
    expect(&[("config.py", "URL = 'postgresql://h/d'\n"),("db.py", "from config import URL\nfrom sqlalchemy import create_engine, text\nengine = create_engine(URL)\ndef f():\n    with engine.connect() as c: c.execute(text('A 1'))\n"),], &["db.py:5 db.f postgresql: A 1",]);
    cases(&[("import psycopg\ndef f():\n    d = {'a': psycopg.connect()}\n    k, c = d.popitem()\n    c.execute('A 1')\nD = {}\nD.update(a=psycopg.connect())\ndef g(x): D[x].execute('A 2')\n", &["5 f postgresql: A 1", "8 g postgresql: A 2"]),("from psycopg2.extensions import cursor as _cursor\nclass Cur(_cursor):\n    def execute(self, query, vars=None): return _cursor.execute(self, query, vars)\n    def go(self): _cursor.execute(self, 'A 1')\n", &["3 Cur.execute ? dynamic_sql", "4 Cur.go postgresql: A 1"]),("from flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\ndef f(): db.session.execute(db.text('A :a'))\ndef g(): db.session.execute(db.select(x))\n", &["3 f bound: A $1", "4 g ? unsupported_database_call"]),("import psycopg, textwrap\ndef f(c: psycopg.Connection): c.execute(textwrap.indent('A 1', '  '))\n", &["2 f postgresql:   A 1"]),("import psycopg\nfrom enum import Enum\nfrom typing import TypedDict\nclass Q(Enum):\n    ONE = 'A 1'\n    def run(self, c: psycopg.Connection): c.execute(self.value)\nclass Deps(TypedDict):\n    conn: psycopg.Connection\ndef f(d: Deps): d['conn'].execute('A 2')\ndef g(c: psycopg.Connection): Q.ONE.run(c)\n", &["6 Q.run ? dynamic_sql", "9 f postgresql: A 2", "10 g CALLS Q.run"]),("import psycopg\nclass Failed(Exception):\n    def report(self): pass\ndef f():\n    try: g()\n    except Failed as e: e.report()\n", &["6 f CALLS Failed.report"]),
        // A function without a return has the type of its annotation.
("class R:\n    def go(self): pass\ndef f(x):\n    make = get if x else x\n    r = make()\n    r.go()\ndef get() -> R: raise NotImplementedError\n", &["4 f USES get", "5 f MAY_CALL get", "6 f ? unresolved_call", "6 f MAY_CALL R.go"]),]);
}

#[test]
fn findings_do_not_show_texts_of_the_program() {
    let text = "import importlib\nfrom sqlalchemy import create_engine, text\ndef f(x):\n    getattr(x, 'S3CRET a')('SELECT * FROM t')\n    getattr(x, 'S3CRET-b')()\n    importlib.import_module('a.S3CRET')()\n    create_engine('S3CRET:x').connect().execute(text('SELECT 1'))\n";
    let result = &analyze(&[("a.py", text)])[0];
    let codes: Vec<_> = result.findings.iter().map(|f| f.code.as_str()).collect();
    assert_eq!(codes, ["unresolved_call"]);
    assert_eq!(result.fragments[0].database_kind.as_deref(), Some("other"));
    assert!(!format!("{:?}", result.findings)
        .to_lowercase()
        .contains("s3cret"));
}

/// What takes minutes when the work grows faster than the program.
#[test]
fn large_hierarchies_and_long_chains_take_no_time() {
    let count = 100;
    let diamond = |i: usize| {
        format!(
            "class A{i}(B{0}, C{0}): pass\nclass B{i}(A{i}): pass\nclass C{i}(A{i}): pass\n",
            i - 1
        )
    };
    let diamonds: String = (1..count).map(diamond).collect();
    let chain = |i: usize| format!("class A{i}(A{}):\n def m{i}(self): return self.x\n", i - 1);
    let chain: String = (1..1_500).map(chain).collect();
    let method = |i: usize| format!(" def m{i}(self): return self.x\n");
    let methods: String = (0..1_500).map(method).collect();
    let derived: String = (0..1_500)
        .map(|i| format!("class D{i}(B):\n x = '{i}'\n"))
        .collect();
    let calls: String = (0..1_500)
        .map(|i| format!("def f{i}(): return f{}()\n", i + 1))
        .collect();
    let texts = [
        format!(
            "class A0:\n def m(self): pass\nclass B0(A0): pass\nclass C0(A0): pass\n{diamonds}"
        ),
        format!("class A0:\n x = 'a'\n{chain}"),
        format!("class B:\n{methods}{derived}"),
        calls,
        format!(
            "import psycopg\npsycopg.connect().execute('{}', x)\n",
            "%(a".repeat(300_000)
        ),
        format!(
            "import psycopg\npsycopg.connect().execute('{}'.format(a='x'))\n",
            "{a}".repeat(300_000)
        ),
    ];
    for text in &texts {
        let start = std::time::Instant::now();
        analyze(&[("a.py", text)]);
        let time = start.elapsed();
        assert!(time.as_secs() < 30, "{}: {time:?}", &text[..40]);
    }
}

#[test]
fn a_value_with_more_than_the_limits_is_a_gap() {
    let run = "import psycopg\ndef run():\n    psycopg.connect().execute(get())\n";
    let several = |count: usize| {
        let texts: Vec<_> = (0..count).map(|i| format!("'A {i:02}'")).collect();
        format!(
            "{run}def get():\n    for x in ({},): return x\n",
            texts.join(", ")
        )
    };
    let found = |text: &str| {
        let result = analyze(&[("a.py", text)]).remove(0);
        (result.fragments.len(), result.findings.len())
    };
    assert_eq!(found(&several(16)), (16, 0));
    // The first ones are still known.
    assert_eq!(found(&several(17)), (16, 1));
    // The text comes through more and more functions.
    let chain = |count: usize| {
        let steps = (1..count).map(|i| format!("def g{i}(): return g{}()\n", i + 1));
        let steps: String = steps.collect();
        format!("{run}def get(): return g1()\n{steps}def g{count}(): return 'A 1'\n")
    };
    assert_eq!(found(&chain(40)), (1, 0));
    assert_eq!(found(&chain(100)), (0, 1));
    // The next derived class can have another text.
    let derived = |count: usize| {
        let all = (0..count).map(|i| format!("class C{i}(B): q = None\n"));
        let base = "class B: q = 'A 1'\n";
        let run = "def run(b: B): psycopg.connect().execute(b.q)\n";
        format!("import psycopg\n{base}{}{run}", all.collect::<String>())
    };
    assert_eq!(found(&derived(200)), (1, 0));
    assert_eq!(found(&derived(201)), (1, 1));
    // A class with more and more bases.
    let bases = |count: usize| {
        let all = (1..count).map(|i| format!("class B{i}(B{}): pass\n", i - 1));
        let all: String = all.collect();
        let base = "import psycopg\nclass B0: q = 'A 1'\n";
        format!("{base}{all}psycopg.connect().execute(B{}.q)\n", count - 1)
    };
    assert_eq!(found(&bases(100)), (1, 0));
    assert_eq!(found(&bases(101)), (0, 1));
    // Methods that only derived classes have, and functions of a list.
    let calls = |count: usize| {
        let all = (0..count)
            .map(|i| format!("class C{i}(B):\n    def go(self): pass\ndef g{i}(): pass\n"));
        let all: String = all.collect();
        let list = |name: &str| {
            (0..count)
                .map(|i| format!("{name}{i},"))
                .collect::<String>()
        };
        let functions = format!("def f():\n    for x in [{}]: x()\n", list("g"));
        format!("class B: pass\n{all}def m(b: B): b.go()\n{functions}")
    };
    assert_eq!(found(&calls(64)), (0, 0));
    assert_eq!(found(&calls(65)), (0, 2));
}

#[test]
fn classes_that_contain_each_other_come_to_an_end() {
    let a = "from b import B\nclass A(B):\n    def run(self): return self.x\n";
    let b = "from a import A\nclass B(A):\n    x = 1\nclass C(B): pass\ndef f(): C().run()\n";
    expect(
        &[("a.py", a), ("b.py", b)],
        &["b.py:5 b.f ? unresolved_call"],
    );
}

#[test]
fn a_package_imports_its_own_parts() {
    expect(
        &[
            (
                "web/__init__.py",
                "from . import db\ndef make(): db.init()\n",
            ),
            ("web/db.py", "def init(): pass\n"),
            ("run.py", "from web import db\ndef f(): db.init()\n"),
        ],
        &[
            "web/__init__.py:2 web.make CALLS web.db.init",
            "run.py:2 run.f CALLS web.db.init",
        ],
    );
}

// ---- Text --------------------------------------------------------------------------------

#[test]
fn constant_text_is_put_together_with_its_lines() {
    bodies(&[
        (
            "cur.execute('A '\n  \"1 \" r'\\d')",
            &["3 f postgresql: A 1 \\d"],
        ),
        (
            "cur.execute('''\nA 1,\n  2''')",
            &["3 f postgresql-5: |    A 1,|      2"],
        ),
        (
            "cur.execute('A 1\\nB' \\\n  'C')",
            &["3 f postgresql: A 1|BC"],
        ),
        (
            "cur.execute('A \\\n1\\n2')",
            &["3 f postgresql-4: A     1|2"],
        ),
        (
            "t = 'orders'\nsql = 'A ' + t\nsql += ' B'\ncur.execute(sql)",
            &["4 f postgresql: A orders B"],
        ),
        (
            "t = 'orders'\ncur.execute(f'A {t} {{}} {1}')",
            &["4 f postgresql: A orders {} 1"],
        ),
        (
            "cur.execute('A {} {x} {{'.format('b', x='c'))",
            &["3 f postgresql: A b c {"],
        ),
        (
            "cur.execute('A %s %d %%' % ('b', 2))",
            &["3 f postgresql: A b 2 %"],
        ),
        (
            "cur.execute('A %(t)s' % {'t': 'b'})",
            &["3 f postgresql: A b"],
        ),
        (
            "cur.execute(' '.join(['A', 'b',\n  'c']))",
            &["3 f postgresql: A b c"],
        ),
        (
            "import textwrap\ncur.execute(textwrap.dedent('''\\\n  A\n  B\n''').strip())",
            &["5 f postgresql-6: A|B"],
        ),
        (
            "cur.execute(b'A 1')\ncur.execute(str('A 2'))\ncur.execute(query='A 3')",
            &[
                "3 f postgresql: A 1",
                "4 f postgresql: A 2",
                "5 f postgresql: A 3",
            ],
        ),
        (
            "cur.execute((sql := 'A 1'))\ncur.execute(sql)",
            &["3 f postgresql: A 1"],
        ),
    ]);
}

#[test]
fn text_that_is_not_complete_is_a_gap() {
    bodies(&[
        ("cur.execute(f'SELECT * FROM {x}')", &["3 f ? dynamic_sql"]),
        ("cur.execute('SELECT ' + x)", &["3 f ? dynamic_sql"]),
        ("cur.execute('SELECT %s' % x)", &["3 f ? dynamic_sql"]),
        ("cur.execute('SELECT {}'.format(x))", &["3 f ? dynamic_sql"]),
        (
            "cur.execute('SELECT {0.a}'.format('b'))",
            &["3 f ? dynamic_sql"],
        ),
        ("cur.execute(f'{1:03}')", &["3 f ? dynamic_sql"]),
        (
            "parts = ['A']\nparts.append(x)\ncur.execute(' '.join(parts))",
            &["5 f ? dynamic_sql"],
        ),
        (
            "cur.execute(x)\ncur.execute(open('a.sql').read())\ncur.execute()",
            &[
                "3 f ? dynamic_sql",
                "4 f ? dynamic_sql",
                "5 f ? dynamic_sql",
            ],
        ),
        (
            "sql = 'A'\nfor y in x: sql += ' B'\ncur.execute(sql)",
            &["5 f ? dynamic_sql"],
        ),
    ]);
}

#[test]
fn every_branch_counts() {
    bodies(&[
        (
            "if x: sql = 'A 1'\nelse: sql = 'A 2'\ncur.execute(sql)",
            &["3 f postgresql: A 1", "4 f postgresql: A 2"],
        ),
        (
            "sql = 'A 1'\nif x: sql = x\ncur.execute(sql)",
            &["3 f postgresql: A 1", "5 f ? dynamic_sql"],
        ),
        (
            "cur.execute('A 1' if x else 'A 2')",
            &["3 f postgresql: A 1", "3 f postgresql: A 2"],
        ),
        (
            "sql = 'A 1'\ncur.execute(sql)\nsql = 'A 2'\ncur.execute(sql)",
            &["3 f postgresql: A 1", "5 f postgresql: A 2"],
        ),
        (
            "if x:\n  sql = 'A 1'\n  return\nsql = 'A 2'\ncur.execute(sql)",
            &["6 f postgresql: A 2"],
        ),
        (
            "try: sql = 'A 1'\nexcept E: sql = 'A 2'\nfinally: cur.execute(sql)",
            &["3 f postgresql: A 1", "4 f postgresql: A 2"],
        ),
        (
            "match x:\n  case 1: sql = 'A 1'\n  case _: sql = 'A 2'\ncur.execute(sql)",
            &["4 f postgresql: A 1", "5 f postgresql: A 2"],
        ),
        (
            "for sql in ('A 1', 'A 2'): cur.execute(sql)",
            &["3 f postgresql: A 1", "3 f postgresql: A 2"],
        ),
        (
            "sql = 'A 1'\nwhile x:\n  cur.execute(sql)\n  sql = 'A 2'",
            &["3 f postgresql: A 1", "6 f postgresql: A 2"],
        ),
        (
            "todo = ['A 1']\ntodo.append(x)\nfor sql in todo: cur.execute(sql)",
            &["3 f postgresql: A 1", "5 f ? dynamic_sql"],
        ),
    ]);
}

#[test]
fn composed_sql_of_psycopg() {
    cases(&[(
        "import psycopg\nfrom psycopg import sql\nT = 'Orders'\ndef f(cur: psycopg.Cursor, x):\n    cur.execute(sql.SQL('A {} {t} {}').format(sql.Identifier('s', T), sql.Placeholder(), t=sql.Literal(x)), [1])\n    cur.execute(sql.SQL(', ').join([sql.Identifier('a'), sql.SQL('b')]))\n    cur.execute(sql.SQL('A {}').format(sql.Identifier(x)))\n    q = sql.SQL('A ') + sql.Identifier('b')\n    cur.execute(q)\n",
        &[
            "5 f postgresql: A \"s\".\"Orders\" NULL $1",
            "6 f postgresql: \"a\", b",
            "7 f ? dynamic_sql",
            "8 f postgresql: A \"b\"",
        ],
    )]);
}

#[test]
fn parameters_are_replaced_and_lines_stay() {
    bodies(&[
        (
            "cur.execute('''A %s,\n  %(name)s, %b -- 100%% %s\n  LIKE '%%x%s' ''', x)",
            &["3 f postgresql-5: A $1,|      $1, $1 -- 100% $1|      LIKE '%x$1' "],
        ),
        // Without parameters psycopg leaves the text alone.
        (
            "cur.execute(\"A LIKE '%s%%'\")\ncur.execute(\"A '%%'\", None)",
            &["3 f postgresql: A LIKE '%s%%'", "4 f postgresql: A '%%'"],
        ),
        (
            "cur.execute('A IN %s AND b IS NOT %s AND c > interval %s', x)",
            &["3 f postgresql: A IN ($1) AND b IS NOT NULL AND c > interval '0'"],
        ),
        (
            "cur.execute('A %', x)\ncur.execute('B %(', x)",
            &["3 f postgresql: A %", "4 f postgresql: B %("],
        ),
    ]);
    cases(&[(
        "from sqlalchemy import text\nfrom sqlalchemy.orm import Session\ndef f(s: Session):\n    s.execute(text('''A :a, x::int, '12:30', \\\\:b,\n:c_1 IN :d'''))\n",
        &["4 f bound-5: A $1, x::int, '12:30', :b,|$1 IN ($1)"],
    )]);
}

// ---- Code --------------------------------------------------------------------------------

#[test]
fn definitions_have_full_names_and_hashes() {
    let files = [(
        "src/shop/__init__.py",
        "def a():\n    def inner(): pass\nclass B:\n    @property\n    def c(self): pass\n    class D:\n        async def e(self): pass\nif a:\n    def g(): pass\nelse:\n    def g(): return 1\n",
    )];
    let found = &analyze(&files)[0];
    let shown: Vec<_> = found
        .definitions
        .iter()
        .map(|d| format!("{} {} {}", d.line, d.kind, d.name))
        .collect();
    assert_eq!(
        shown,
        [
            "1 function src.shop.a",
            "5 method src.shop.B.c",
            "7 method src.shop.B.D.e",
            "9 function src.shop.g"
        ]
    );
    assert!(found.definitions.iter().all(|d| d.content.is_some()));
    assert!(found.surroundings.is_some());
}

#[test]
fn hashes_follow_the_code_and_not_its_layout() {
    let hashes = |text: &str| {
        let result = analyze(&[("a.py", text)]).remove(0);
        let contents: Vec<_> = result.definitions.into_iter().map(|d| d.content).collect();
        (contents, result.surroundings)
    };
    let text = "X = 1\n\n\ndef a():\n    return [1, 2]\n\n\nclass B:\n    def c(self):\n        if 1:\n            pass\n        return 2\n";
    let (contents, around) = hashes(text);
    let same = "X = 1  # one\ndef a():\n  # more\n  return [1,\n    2]\nclass B:\n\n  def c(self):\n    if 1:\n      pass\n    return 2\n";
    assert_eq!(hashes(same), (contents.clone(), around.clone()));
    // Indentation is code.
    let (moved, same_around) = hashes(&text.replace("        return 2", "            return 2"));
    assert_eq!((&moved[0], &same_around), (&contents[0], &around));
    assert_ne!(moved[1], contents[1]);
    let (same, other) = hashes(&text.replace("X = 1", "X = 2"));
    assert_eq!(same, contents);
    assert_ne!(other, around);
    // One more function concerns only itself.
    assert_eq!(hashes(&format!("def z(): pass\n{text}")).1, around);
    assert_eq!(
        hashes(&format!("{text}def z():\n  if 1:\n    pass\n")).1,
        around
    );
}

#[test]
fn imports_lead_to_the_file_that_defines_a_name() {
    let orders = "def save(): pass\nclass Repo:\n    def add(self): pass\n";
    expect(
        &[
            ("app/main.py", "from shop.api import save as keep\nimport shop.data.orders\nimport shop.data.orders as o\nfrom shop import data\nfrom shop.data import *\nfrom .helper import go\ndef run():\n    keep()\n    shop.data.orders.save()\n    o.Repo().add()\n    data.orders.save()\n    Repo().add()\n    go()\n"),
            ("app/helper.py", "def go(): pass\n"),
            ("src/shop/__init__.py", ""),
            ("src/shop/api.py", "from .data import save\n"),
            ("src/shop/data/__init__.py", "from shop.data.orders import save, Repo\n__all__ = ['save']\n"),
            ("src/shop/data/orders.py", orders),
        ],
        &[
            "app/main.py:8 app.main.run CALLS src.shop.data.orders.save",
            "app/main.py:9 app.main.run CALLS src.shop.data.orders.save",
            "app/main.py:10 app.main.run CALLS src.shop.data.orders.Repo.add",
            "app/main.py:11 app.main.run CALLS src.shop.data.orders.save",
            "app/main.py:12 app.main.run CALLS src.shop.data.orders.Repo.add",
            "app/main.py:13 app.main.run CALLS app.helper.go",
        ],
    );
}

#[test]
fn an_import_with_several_meanings_is_not_guessed() {
    // In a package the file next to it is meant. Two services do not mix.
    let service = "from app.db import save\ndef run(): save()\n";
    let db = "def save(): pass\n";
    expect(
        &[
            ("one/app/__init__.py", ""),
            ("one/app/db.py", db),
            ("one/app/main.py", service),
            ("two/app/__init__.py", ""),
            ("two/app/db.py", db),
            ("two/app/main.py", service),
            ("jobs/run.py", service),
        ],
        &[
            "one/app/main.py:2 one.app.main.run CALLS one.app.db.save",
            "two/app/main.py:2 two.app.main.run CALLS two.app.db.save",
            "jobs/run.py:2 jobs.run.run ? ambiguous",
        ],
    );
    // Both can be on the path.
    expect(
        &[
            ("job/run.py", "from db import save\ndef f(): save()\n"),
            ("db.py", db),
            ("src/db.py", db),
        ],
        &["job/run.py:2 job.run.f ? ambiguous"],
    );
    // A folder that need not be on the path, and names of libraries.
    expect(
        &[
            ("a/main.py", "from db import save, missing\nfrom shop.db import save as other\nimport redis\ndef f():\n    save()\n    missing()\n    other()\n    redis.connect()\n"),
            ("lib/shop/db.py", db),
            ("lib/db.py", db),
            ("lib/redis.py", "def wrap(): pass\n"),
        ],
        &["a/main.py:5 a.main.f ? ambiguous", "a/main.py:7 a.main.f ? ambiguous"],
    );
    expect(
        &[
            ("app/__init__.py", ""),
            ("app/a.py", "import logging\nfrom . import gone\nfrom .b import nothing\nfrom .c import broken\nfrom app.d import e\ndef f():\n    gone.x()\n    nothing()\n    broken()\n    e()\n    logging.info(1)\n"),
            ("app/logging.py", "def info(x): pass\n"),
            ("app/b.py", ""),
            ("app/c.py", "def broken(:\n"),
        ],
        &["app/a.py:7 app.a.f ? unresolved_call", "app/c.py:1 - ? parse_error"],
    );
}

#[test]
fn other_sources_provide_packages() {
    let db = "def save(): pass\n";
    let main = "from shop.db import save\ndef f(): save()\n";
    let files = [
        ("main.py", main),
        ("server::src/shop/__init__.py", ""),
        ("server::src/shop/db.py", db),
    ];
    expect(&files, &["main.py:2 main.f CALLS src.shop.db.save"]);
    assert_eq!(
        analyze(&files)[0].references[0].source.as_deref(),
        Some("server")
    );
    expect(
        &[
            files[0],
            files[1],
            files[2],
            ("other::shop/__init__.py", ""),
            ("other::shop/db.py", db),
        ],
        &["main.py:2 main.f ? ambiguous"],
    );
}

#[test]
fn calls_through_objects_and_what_may_run() {
    expect(
        &[
            ("base.py", "from abc import ABC, abstractmethod\nclass Repo(ABC):\n    @abstractmethod\n    def save(self): ...\n    def run(self):\n        self.save()\n        self.extra()\n"),
            ("pg.py", "from base import Repo\nclass PgRepo(Repo):\n    def __init__(self): super().__init__()\n    def save(self): super().run()\n    def extra(self): pass\n"),
            ("use.py", "from base import Repo\nfrom pg import PgRepo\nclass Service:\n    repo: Repo\n    def __init__(self, repo: Repo, other: 'PgRepo'):\n        self.repo = repo\n        self.other = other\n    @classmethod\n    def make(cls): return cls(PgRepo(), PgRepo())\n    def go(self):\n        self.repo.save()\n        self.other.save()\ndef main():\n    Service.make().go()\n    start(Service.go)\n"),
        ],
        &[
            "base.py:6 base.Repo.run CALLS base.Repo.save",
            "base.py:7 base.Repo.run MAY_CALL pg.PgRepo.extra",
            "pg.py:4 base.Repo.save MAY_CALL pg.PgRepo.save",
            "pg.py:4 pg.PgRepo.save CALLS base.Repo.run",
            "use.py:9 use.Service.make CALLS pg.PgRepo.__init__",
            "use.py:9 use.Service.make CALLS use.Service.__init__",
            "use.py:11 use.Service.go CALLS base.Repo.save",
            "use.py:12 use.Service.go CALLS pg.PgRepo.save",
            "use.py:14 use.main CALLS use.Service.go",
            "use.py:14 use.main CALLS use.Service.make",
            "use.py:15 use.main USES use.Service.go",
        ],
    );
    cases(&[
        (
            "from typing import Protocol\nclass Saves(Protocol):\n    def save(self): ...\nclass A:\n    def save(self): pass\nclass B:\n    def load(self): pass\ndef f(s: Saves): s.save()\n",
            &["5 Saves.save MAY_CALL A.save", "8 f CALLS Saves.save"],
        ),
        (
            "class A:\n    def save(self): pass\nclass B:\n    def save(self): pass\ndef f(x):\n    r = A() if x else B()\n    r.save()\n    x.save()\n    x.load()\n",
            &["7 f MAY_CALL A.save", "7 f MAY_CALL B.save", "8 f ? unresolved_call"],
        ),
        (
            "import functools, asyncio\ndef deco(f):\n    @functools.wraps(f)\n    def wrapper(*a): return f(*a)\n    return wrapper\n@deco\ndef a():\n    def inner(): b()\n    inner()\nasync def b(): await asyncio.gather(c(), c)\ndef c(): return functools.partial(a)()\nif __name__ == '__main__':\n    asyncio.run(b())\n",
            &[
                "6 a CALLS deco", "8 a CALLS b", "10 b CALLS c", "10 b USES c", "11 c CALLS a",
                "11 c USES a", "13 - CALLS b",
            ],
        ),
        // Values that call each other come to an end.
        (
            "import lib\nx = lib.x\ny = []\ndef f():\n    global x, y\n    x = x.a or x.b(x) or x.c[0]\n    y = [y, (x, y), {'a': y}] or y[0]\n    return f\n",
            &["8 f USES f"],
        ),
        (
            "def a(x): return b(x)\ndef b(x): return a(x)\ndef c():\n    x = 'A'\n    while 1: x = x + x\n    return x\nX = [X]\n",
            &["1 a CALLS b", "2 b CALLS a"],
        ),
    ]);
}

#[test]
fn constants_and_classes_of_other_files_give_their_text() {
    expect(
        &[
            ("queries.py", "TABLE = 'orders'\nSAVE = f'''INSERT INTO {TABLE}\nVALUES (1)'''\nclass Q:\n    LOAD = 'A 1'\n    def __init__(self): self.close = 'A 2'\ndef build(n): return 'A ' + str(3)\n"),
            ("run.py", "import psycopg, queries\nfrom queries import SAVE, Q\ndef f():\n    c = psycopg.connect()\n    c.execute(SAVE)\n    c.execute(\n        Q.LOAD)\n    c.execute(Q().close)\n    c.execute(queries.build(1))\n"),
        ],
        &[
            "run.py:5 run.f postgresql: INSERT INTO orders|VALUES (1)",
            "run.py:7 run.f postgresql: A 1",
            "run.py:8 run.f CALLS queries.Q.__init__",
            "run.py:8 run.f postgresql: A 2",
            "run.py:9 run.f CALLS queries.build",
            "run.py:9 run.f postgresql: A 3",
        ],
    );
}

// ---- Files that are not usual ------------------------------------------------------------

#[test]
fn one_bad_file_does_not_disturb_others() {
    let good = "import psycopg\r\nif 1:\r\n\tpsycopg.connect().execute('''A\r\n1''')\r\n";
    expect(
        &[
            ("old.py", "x = 1\nprint 'a'\n"),
            ("tabs.py", "if 1:\n        a = 1\n\tb = 2\n"),
            ("good.py", good),
            ("end.py", "x = '''"),
            ("null.py", "x = \0"),
        ],
        &[
            "old.py:2 - ? parse_error",
            "tabs.py:3 - ? parse_error",
            "good.py:3 - postgresql-4: A|1",
            "end.py:1 - ? parse_error",
            "null.py:1 - ? parse_error",
        ],
    );
}

#[test]
fn deep_nesting_ends_in_a_finding() {
    let deep = [
        format!("x = {}1{}\n", "(".repeat(100_000), ")".repeat(100_000)),
        format!("x = {}1\n", "-".repeat(100_000)),
        format!("x = {}1\n", "1 + ".repeat(100_000)),
        format!("x = {}1\n", "lambda: ".repeat(100_000)),
        format!("x = a{}\n", ".b()".repeat(100_000)),
        format!("x = {}1{}\n", "f'{".repeat(10_000), "}'".repeat(10_000)),
        (0..5_000)
            .map(|n| format!("{}if 1:\n", " ".repeat(n)))
            .collect::<String>()
            + &" ".repeat(5_000)
            + "pass\n",
        format!(
            "match x:\n case {}1{}: pass\n",
            "[".repeat(100_000),
            "]".repeat(100_000)
        ),
    ];
    let good = "import psycopg\npsycopg.connect().execute('A 1')\n";
    let mut files: Vec<_> = deep.iter().map(|text| ("deep.py", text.as_str())).collect();
    files.push(("good.py", good));
    let found = analyze(&files);
    for (result, (_, text)) in found.iter().zip(&files).take(deep.len()) {
        let codes: Vec<_> = result.findings.iter().map(|f| f.code.as_str()).collect();
        assert!(
            matches!(codes.as_slice(), ["analysis_failed"] | ["parse_error"]),
            "{}: {codes:?}",
            &text[..20]
        );
    }
    assert_eq!(found.last().unwrap().fragments.len(), 1);
    // What real programs have is fine.
    let usual = [
        format!("x = {}1{}\n", "(".repeat(150), ")".repeat(150)),
        format!("x = {}1\n", "1 + ".repeat(2_000)),
        format!("x = [{}]\n", "(1, 'a'), ".repeat(50_000)),
        format!("if x: pass\n{}", "elif x: pass\n".repeat(5_000)),
        format!("x = ({})\n", "'a'\n".repeat(50_000)),
    ];
    for text in &usual {
        assert_eq!(describe(&[("a.py", text)]), [""; 0], "{}", &text[..20]);
    }
}

#[test]
fn text_that_grows_with_every_line_stays_small() {
    let grow = |i: usize| format!("x{} = x{i} + 'aaaaaaaaaa'\n", i + 1);
    let lines: String = (0..40_000).map(grow).collect();
    let text = format!("import psycopg\nx0 = 'a'\n{lines}psycopg.connect().execute(x40000)\n");
    assert_eq!(describe(&[("a.py", &text)]), ["a.py:40003 - ? dynamic_sql"]);
}

#[test]
fn a_replaced_text_stays_small() {
    let (old, new) = ("x".repeat(400_000), "y".repeat(400_000));
    let text = format!(
        "import psycopg\nq = '{old}'\npsycopg.connect().execute(q.replace('x', '{new}'))\n"
    );
    assert_eq!(describe(&[("a.py", &text)]), ["a.py:3 - ? dynamic_sql"]);
}

#[test]
fn everything_below_the_limit_fits_on_the_stack() {
    let near = 9_000;
    let texts = [
        format!("x = {}1{}\n", "(".repeat(near), ")".repeat(near)),
        format!("x = {}1{}\n", "[".repeat(near), "]".repeat(near)),
        format!("x = {}1{}\n", "{1:".repeat(near), "}".repeat(near)),
        format!("x = {}1{}\n", "f(".repeat(near), ")".repeat(near)),
        format!("x = {}1\n", "not ".repeat(2 * near)),
        format!("x = {}1\n", "1 + ".repeat(near)),
        format!("x = {}1\n", "1 ** ".repeat(near)),
        format!("x = {}1\n", "lambda: ".repeat(near)),
        format!("x = {}1\n", "1 if 1 else ".repeat(near / 2)),
        format!("x = a{}\n", ".b()".repeat(near / 2)),
        format!("x = a{}\n", "[1]".repeat(near / 2)),
        format!(
            "match x:\n case {}1{}: pass\n",
            "[".repeat(near),
            "]".repeat(near)
        ),
        (0..99)
            .map(|n| format!("{}if 1:\n", " ".repeat(n)))
            .collect::<String>()
            + &" ".repeat(99)
            + "pass\n",
        (0..99)
            .map(|n| format!("{}def f():\n", " ".repeat(n)))
            .collect::<String>()
            + &" ".repeat(99)
            + "pass\n",
        (0..99)
            .map(|n| format!("{}for a in b:\n", " ".repeat(n)))
            .collect::<String>()
            + &" ".repeat(99)
            + "pass\n",
    ];
    for text in &texts {
        analyze(&[("a.py", text)]);
    }
}

#[test]
fn sqlalchemy_uses_metadata_schema_unless_the_table_overrides_it() {
    cases(&[(
        r#"from sqlalchemy import Table, MetaData, select
from sqlalchemy.orm import Session
metadata = MetaData(schema="sales")
orders = Table("orders", metadata)
events = Table("events", metadata, schema="audit")
def f(s: Session, schema):
    s.execute(select(orders))
    s.execute(events.insert())
    unknown = Table("unknown", MetaData(schema=schema))
    s.execute(select(unknown))
"#,
        &[
            "7 f bound: SELECT * FROM \"sales\".\"orders\"",
            "8 f bound: INSERT INTO \"audit\".\"events\" DEFAULT VALUES",
            "10 f ? unsupported_database_call",
        ],
    )]);
}

#[test]
fn django_relation_lookups_keep_the_base_table_and_flag_the_related_one() {
    cases(&[(
        r#"from django.db import models
class Order(models.Model):
    class Meta:
        db_table = "orders"
def f():
    Order.objects.filter(customer__name="sample").count()
def g():
    Order.objects.filter(total__gte=3).update(total=10)
def h():
    Order.objects.values("customer__email")
"#,
        &[
            "6 f ? unsupported_database_call",
            "6 f bound: SELECT * FROM \"orders\"",
            "8 g bound: INSERT INTO \"orders\" DEFAULT VALUES",
            "10 h ? unsupported_database_call",
            "10 h bound: SELECT * FROM \"orders\"",
        ],
    )]);
}

#[test]
fn django_query_rows_keep_their_model_for_writes() {
    cases(&[(
        r#"from django.db import models
class Order(models.Model):
    class Meta:
        db_table = "orders"
def purge():
    for row in Order.objects.all():
        row.delete()
def remove():
    Order.objects.filter(a=1)[0].delete()
def edit():
    for row in Order.objects.all()[:2]:
        row.save()
"#,
        &[
            "6 purge bound: SELECT * FROM \"orders\"",
            "7 purge bound: INSERT INTO \"orders\" DEFAULT VALUES",
            "9 remove bound: INSERT INTO \"orders\" DEFAULT VALUES",
            "9 remove bound: SELECT * FROM \"orders\"",
            "11 edit bound: SELECT * FROM \"orders\"",
            "12 edit bound: INSERT INTO \"orders\" DEFAULT VALUES",
        ],
    )]);
}

#[test]
fn declarative_models_inherit_metadata_and_reject_unknown_defaults() {
    cases(&[(
        r#"from sqlalchemy import MetaData, select
from sqlalchemy.orm import DeclarativeBase, declarative_base, Session
class Base(DeclarativeBase):
    metadata = MetaData(schema="sales")
class Order(Base):
    __tablename__ = "orders"
Legacy = declarative_base(metadata=MetaData(schema="legacy"))
class Item(Legacy):
    __tablename__ = "items"
class Event(Base):
    __tablename__ = "events"
    __table_args__ = {"schema": "audit"}
class Dynamic(DeclarativeBase):
    metadata = MetaData(schema=unknown)
class Missing(Dynamic):
    __tablename__ = "missing"
def lookup(s: Session):
    s.scalars(select(Order)).all()
    s.add(Item())
    s.add(Event())
    s.add(Missing())
"#,
        &[
            "18 lookup bound: SELECT * FROM \"sales\".\"orders\"",
            "19 lookup bound: INSERT INTO \"legacy\".\"items\" DEFAULT VALUES",
            "20 lookup bound: INSERT INTO \"audit\".\"events\" DEFAULT VALUES",
            "21 lookup ? unsupported_database_call",
        ],
    )]);
}

#[test]
fn multi_table_inheritance_keeps_the_child_and_reports_the_parent_gap() {
    cases(&[(
        r#"from sqlalchemy.orm import DeclarativeBase, Session
from django.db import models
class Employee(DeclarativeBase):
    __tablename__ = "employee"
class Manager(Employee):
    __tablename__ = "manager"
class Parent(models.Model): pass
class Child(Parent):
    class Meta:
        app_label = "shop"
def promote(s: Session):
    s.add(Manager())
def store():
    Child().save()
def read():
    Child.objects.all()
"#,
        &[
            "12 promote ? unsupported_database_call",
            "12 promote bound: INSERT INTO \"manager\" DEFAULT VALUES",
            "14 store ? unsupported_database_call",
            "14 store bound: INSERT INTO \"shop_child\" DEFAULT VALUES",
            "16 read ? unsupported_database_call",
            "16 read bound: SELECT * FROM \"shop_child\"",
        ],
    )]);
}

#[test]
fn statements_and_queries_report_possible_secondary_tables() {
    let models = r#"from sqlalchemy import delete, exists, select
from sqlalchemy.orm import DeclarativeBase, Session
class Order(DeclarativeBase):
    __tablename__ = "orders"
class Item(DeclarativeBase):
    __tablename__ = "items"
def f(s: Session):
"#;
    for expression in [
        "s.execute(select(Order).where(Order.id.in_(select(Item.id))))",
        "s.execute(select(Order).where(exists(select(Item))))",
        "s.execute(delete(Order).where(Order.id.in_(select(Item))))",
        "s.query(Order).filter(Order.id.in_(select(Item))).all()",
        "s.execute(select(Order).where(Order.id == Item.id))",
        "s.query(Order).filter(Order.items.any()).all()",
    ] {
        let text = format!("{models}    {expression}\n");
        let access = if expression.contains("delete(") {
            "8 f bound: INSERT INTO \"orders\" DEFAULT VALUES"
        } else {
            "8 f bound: SELECT * FROM \"orders\""
        };
        cases(&[(&text, &["8 f ? unsupported_database_call", access])]);
    }
    let local = format!("{models}    s.execute(select(Order).where(Order.id == 1))\n");
    cases(&[(&local, &["8 f bound: SELECT * FROM \"orders\""])]);
}

#[test]
fn nested_django_q_cannot_hide_relation_lookups() {
    cases(&[(
        r#"from django.db import models
from django.db.models import Q
class Order(models.Model):
    class Meta:
        db_table = "orders"
def f():
    Order.objects.filter(Q(customer__name="x"))
"#,
        &[
            "7 f ? unsupported_database_call",
            "7 f bound: SELECT * FROM \"orders\"",
        ],
    )]);
}

#[test]
fn inherited_table_args_and_session_loader_options_are_not_lost() {
    cases(&[(
        r#"from sqlalchemy.orm import DeclarativeBase, Session, joinedload
class Base(DeclarativeBase):
    __table_args__ = {"schema": "sales"}
class Order(Base):
    __tablename__ = "orders"
def direct(s: Session):
    s.get(Order, 1)
def loaded(s: Session):
    s.get(Order, 1, options=[joinedload(Order.items)])
def one(s: Session):
    s.get_one(Order, 1, options=[joinedload(Order.items)])
"#,
        &[
            "7 direct bound: SELECT * FROM \"sales\".\"orders\"",
            "9 loaded ? unsupported_database_call",
            "9 loaded bound: SELECT * FROM \"sales\".\"orders\"",
            "11 one ? unsupported_database_call",
            "11 one bound: SELECT * FROM \"sales\".\"orders\"",
        ],
    )]);
}

#[test]
fn django_get_and_aggregate_keep_gaps_for_nested_relations() {
    cases(&[(
        r#"from django.db import models
from django.db.models import Q, Sum
class Order(models.Model):
    class Meta:
        db_table = "orders"
def lookup():
    Order.objects.get(Q(customer__name="x"))
def total():
    Order.objects.aggregate(total=Sum("items__price"))
"#,
        &[
            "7 lookup ? unsupported_database_call",
            "7 lookup bound: SELECT * FROM \"orders\"",
            "9 total ? unsupported_database_call",
            "9 total bound: SELECT * FROM \"orders\"",
        ],
    )]);
}
