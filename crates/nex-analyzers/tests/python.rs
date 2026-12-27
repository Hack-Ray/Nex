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
fn queries_of_an_orm_are_a_gap_and_not_silence() {
    cases(&[
        (
            "from sqlalchemy import select, Table, MetaData\nfrom sqlalchemy.orm import Session\norders = Table('orders', MetaData())\ndef f(s: Session, order):\n    s.query(order).all()\n    s.add(order)\n    s.execute(select(orders))\n    s.commit()\ndef g(s: Session):\n    s.execute(orders.insert())\n",
            &["5 f ? unsupported_database_call", "10 g ? unsupported_database_call"],
        ),
        (
            "from django.db import models\nclass Order(models.Model):\n    total = models.IntegerField()\ndef f():\n    for o in Order.objects.filter(total=1): pass\ndef g():\n    order = Order(total=1)\n    order.save()\n",
            &["5 f ? unsupported_database_call", "8 g ? unsupported_database_call"],
        ),
    ]);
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
