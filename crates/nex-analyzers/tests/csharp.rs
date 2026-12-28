//! The real Roslyn worker. Build it, set NEX_CSHARP_WORKER, then add `-- --ignored`; see
//! README.md. Without that variable these tests fail instead of passing silently.

use nex_analyzers::{csharp, worker::Worker, CSHARP_VARIABLE};
use nex_core::analysis::{validate, Analysis, SourceAnalyzer, SqlCall, Unit};
use nex_core::contract;

fn worker() -> Worker {
    let path = std::env::var_os(CSHARP_VARIABLE)
        .unwrap_or_else(|| panic!("set {CSHARP_VARIABLE} to the built worker"));
    csharp(path.into())
}

/// Paths start with the source.
fn analyze(files: &[(&str, &str)]) -> Vec<Analysis> {
    analyze_with(files, &[])
}

fn analyze_with(files: &[(&str, &str)], calls: &[SqlCall]) -> Vec<Analysis> {
    let units: Vec<_> = files
        .iter()
        .map(|(path, text)| {
            let (source, file) = path.split_once('/').unwrap();
            Unit {
                source: source.into(),
                path: Some(format!("/work/{path}").into()),
                file: file.into(),
                text: (*text).into(),
                ..Unit::default()
            }
        })
        .collect();
    let worker = worker();
    let results = worker.analyze_with(&units, calls).unwrap();
    validate(&worker, &units, &results).unwrap();
    results
}

/// `<line> <owner> <what>`, sorted. Definitions only appear as owners.
fn describe(result: &Analysis) -> Vec<String> {
    let owner = |from: Option<usize>| {
        from.map_or("-".into(), |index| {
            let d = &result.definitions[index];
            let package = d
                .package
                .iter()
                .map(|p| format!("{p}/"))
                .collect::<String>();
            format!("{package}{}", d.name)
        })
    };
    let mut lines: Vec<(u32, String)> = Vec::new();
    for r in &result.references {
        let source = r.source.iter().map(|s| format!("{s}:")).collect::<String>();
        let package = r
            .package
            .iter()
            .map(|p| format!("{p}/"))
            .collect::<String>();
        let file = r.file.iter().map(|f| format!(" ({f})")).collect::<String>();
        let target = format!("{source}{package}{}{file}", r.name);
        let owner = owner(r.from);
        lines.push((
            r.line,
            match r.incoming {
                true => format!("{target} {} {owner}", r.kind),
                false => format!("{owner} {} {target}", r.kind),
            },
        ));
    }
    for f in &result.findings {
        lines.push((
            f.line,
            format!("{} ? {}: {}", owner(f.from), f.code, f.detail),
        ));
    }
    for f in &result.fragments {
        let kind = f.database_kind.as_deref().unwrap_or("?");
        let text = format!("{} {kind} {:?} {:?}", owner(f.from), f.text, f.lines);
        lines.push((f.lines[0], text));
    }
    lines.sort();
    let print = |(line, text)| format!("{line} {text}");
    lines.into_iter().map(print).collect()
}

/// All that must be found in the first file.
fn expect(files: &[(&str, &str)], expected: &[&str]) {
    let result = &analyze(files)[0];
    assert_eq!(describe(result), expected, "{}", files[0].1);
}

/// The project of the examples. Its packages explain names that are unknown.
const SHOP: (&str, &str) = (
    "s/Shop.csproj",
    "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><PackageReference Include=\"Some.Package\"/></ItemGroup></Project>",
);

fn project(items: &str) -> String {
    format!("<Project Sdk=\"Microsoft.NET.Sdk\">\n<ItemGroup>\n{items}\n</ItemGroup>\n</Project>")
}

fn hint(path: &str) -> String {
    format!(
        "<Reference Include=\"Shared, Version=1.0.0.0\"><HintPath>{path}</HintPath></Reference>"
    )
}

/// Code of a method in a class that has a connection `c`.
fn with_connection(body: &str) -> String {
    format!("using System.Data; using System.Data.Common; using System.Data.SqlClient;\nclass A {{ SqlConnection c; void M(bool b, string p) {{\n{body}\n}} }}")
}

#[test]
#[ignore = "needs the .NET worker"]
fn real_worker_passes_the_contract() {
    contract::check(
        &worker(),
        &contract::Samples {
            valid: "using System.Data.SqlClient;\nclass Orders\n{\n  void Save(string p)\n  {\n    new SqlCommand(@\"SELECT 1\n      FROM dbo.a\");\n    new SqlCommand(p);\n  }\n}",
            broken: "class A { string s = \"nex_contract_secret\"; void M( }",
        },
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn members_have_full_signatures() {
    let code = "namespace N;
interface I<T> { void Save(T item); int Count { get; } }
partial class Repo<T> : I<T>
{
  public Repo(int a) { }
  public void Save(T item) { }
  public void Save(int[] a, ref string b, System.Collections.Generic.List<T> c) { }
  void I<T>.Save(T item) { }
  public int Count => 1;
  public int Plain { get; set; }
  public int this[int i] => i;
  ~Repo() { }
  public static Repo<T> operator +(Repo<T> a, Repo<T> b) => a;
  class Inner { static Inner() { } U Map<U>(U x) => x; }
}
record Data(int Id);
enum E { A }";
    let result = &analyze(&[("s/A.cs", code), SHOP])[0];
    let found: Vec<_> = result
        .definitions
        .iter()
        .map(|d| {
            assert_eq!(d.package.as_deref(), Some("Shop"));
            format!("{} {} {}", d.line, d.kind, d.name)
        })
        .collect();
    assert_eq!(
        found,
        [
            "2 method N.I`1.Save(`0)",
            "2 property N.I`1.Count",
            "5 constructor N.Repo`1.#ctor(System.Int32)",
            "6 method N.Repo`1.Save(`0)",
            "7 method N.Repo`1.Save(System.Int32[],System.String@,System.Collections.Generic.List{`0})",
            "8 method N.Repo`1.N#I{T}#Save(`0)",
            "9 property N.Repo`1.Count",
            "11 property N.Repo`1.Item(System.Int32)",
            "12 method N.Repo`1.Finalize",
            "13 method N.Repo`1.op_Addition(N.Repo{`0},N.Repo{`0})",
            "14 constructor N.Repo`1.Inner.#ctor",
            "14 constructor N.Repo`1.Inner.#cctor",
            "14 method N.Repo`1.Inner.Map``1(``0)",
            "16 constructor N.Data.#ctor(System.Int32)",
        ]
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn stored_procedures_with_constant_names() {
    expect(
        &[
            (
                "s/A.cs",
                "using System.Data; using System.Data.SqlClient; using Ms = Microsoft.Data.SqlClient;
class A {
  SqlConnection c; SqlCommand field; const string Name = \"dbo.Const\";
  static readonly string Fixed = \"dbo.\" + nameof(Fixed);
  string Get { get; } = \"dbo.Get\";
  void M(SqlCommand given) {
    new SqlCommand(\"dbo.Order\", c) { CommandType = CommandType.StoredProcedure };
    using (var x = c.CreateCommand()) {
      x.CommandText =
        Name;
      x.CommandType = CommandType.StoredProcedure;
      x.CommandText = Fixed;
      x.CommandText = Get;
      x.CommandText = Other.Name + $\"_{1}\";
    }
    field.CommandText = \"[dbo].[a.b]\";
    given.CommandType = CommandType.StoredProcedure;
    given.CommandText = \"Db..x;2\";
    string late; late = \"dbo.Late\";
    Ms.SqlCommand target = new(late, null) { CommandType = CommandType.StoredProcedure };
    var adapter = new SqlDataAdapter(\"Load\", c);
    adapter.SelectCommand.CommandType = CommandType.StoredProcedure;
    System.Action run = () => new SqlCommand(string.Concat(\"dbo.\", \"Text\"), c);
  }
  void Prepare() { field.CommandType = CommandType.StoredProcedure; }
}",
            ),
            ("s/Other.cs", "class Other { public const string Name = \"dbo.Other\"; }"),
            SHOP,
        ],
        &[
            "7 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Order]\" [7]",
            "10 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Const]\" [10]",
            "12 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Fixed]\" [12]",
            "13 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Get]\" [13]",
            "14 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Other_1]\" [14]",
            "16 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[a.b]\" [16]",
            "18 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [Db]..[x];2\" [18]",
            "19 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [dbo].[Late]\" [19]",
            "21 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"EXEC [Load]\" [21]",
            // A procedure name runs without its type too.
            "23 Shop/A.M(System.Data.SqlClient.SqlCommand) sqlserver \"dbo.Text\" [23]",
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn sql_text_keeps_the_lines_of_the_source() {
    let body = "var sql = @\"SELECT *
  FROM dbo.a
  WHERE x = @x\";
new SqlCommand(sql, c);
new SqlCommand(\"SELECT 1\\nFROM dbo.b\" +
  \" WHERE \" + @\"y = 1
  AND z = 2\", c);
new SqlCommand(\"\"\"
  SELECT 2

  FROM dbo.c
  \"\"\", c);
IDbConnection i = new SqlConnection(); using var j = i.CreateCommand(); j.CommandText = $\"SELECT {3}\";
new SqlCommand(sql) { CommandType = CommandType.Text };";
    let owner = "Shop/A.M(System.Boolean,System.String) sqlserver";
    let sql = "\"SELECT *\\n  FROM dbo.a\\n  WHERE x = @x\" [3, 4, 5]";
    expect(
        &[("s/A.cs", &with_connection(body)), SHOP],
        &[
            &format!("3 {owner} {sql}"),
            &format!("3 {owner} {sql}"),
            &format!("7 {owner} \"SELECT 1\\nFROM dbo.b WHERE y = 1\\n  AND z = 2\" [7, 7, 9]"),
            &format!("11 {owner} \"SELECT 2\\n\\nFROM dbo.c\" [11, 12, 13]"),
            &format!("15 {owner} \"SELECT 3\" [15]"),
        ],
    );
    // One string per line, as many programs have it.
    let long: Vec<_> = (0..2000).map(|i| format!("\"SELECT {i} \"")).collect();
    let code = with_connection(&format!("new SqlCommand({});", long.join(" +\n")));
    let result = &analyze(&[("s/A.cs", &code), SHOP])[0];
    assert_eq!(result.fragments[0].lines, [3]);
    assert!(result.fragments[0].text.ends_with("SELECT 1999 "));
}

#[test]
#[ignore = "needs the .NET worker"]
fn sql_that_is_not_certain_is_a_gap() {
    let not_constant = "dynamic_sql: the text of SqlCommand is not constant";
    let runs = |name: &str| {
        format!("unsupported_database_call: {name} runs SQL in code that is not analyzed")
    };
    let unknown = "unknown_command: CommandText is set on an object of an unknown type";
    let cases = [
        ("new SqlCommand(p, c);", not_constant.to_owned()),
        ("new SqlCommand(p + 1, c);", not_constant.into()),
        ("new SqlCommand($\"{p}, {b}\", c);", not_constant.into()),
        (
            "new SqlCommand(\"dbo.\" + p) { CommandType = CommandType.StoredProcedure };",
            "dynamic_sql: only parts of the text of SqlCommand are constant".into(),
        ),
        (
            "var x = new SqlCommand(); x.CommandText += \"a\";",
            not_constant.into(),
        ),
        (
            "var x = new SqlCommand { CommandText = Some.Thing() };",
            not_constant.into(),
        ),
        (
            "new SqlCommand(\"SELECT nex_secret\") { CommandType = CommandType.StoredProcedure };",
            "unknown_procedure: the text of a stored procedure command is not a name".into(),
        ),
        (
            "new SqlCommand(\"Orders\") { CommandType = CommandType.TableDirect };",
            "unsupported_database_call: SqlCommand uses CommandType.TableDirect".into(),
        ),
        (
            "new SqlBulkCopy(c) { DestinationTableName = \"dbo.a\" };",
            "unsupported_database_call: SqlBulkCopy writes to a table".into(),
        ),
        ("c.Execute(\"dbo.a\");", runs("Execute")),
        (
            "Helper.Run(\"dbo.a\", CommandType.StoredProcedure);",
            runs("Run"),
        ),
        (
            "DbCommand x = Db.GetStoredProcCommand(\"dbo.a\");",
            runs("GetStoredProcCommand"),
        ),
        (
            "var x = Some.Thing(); x.CommandText = \"dbo.a\";",
            unknown.into(),
        ),
        (
            "new OracleCommand(\"BEGIN a; END;\");",
            "unknown_command: OracleCommand gets a text, but its type is unknown".into(),
        ),
    ];
    // Each in a source of its own.
    let code: Vec<_> = cases.iter().map(|c| with_connection(c.0)).collect();
    let paths: Vec<_> = (0..cases.len())
        .map(|i| (format!("s{i}/A.cs"), format!("s{i}/Shop.csproj")))
        .collect();
    let files = paths.iter().zip(&code).flat_map(|((file, project), code)| {
        [(file.as_str(), code.as_str()), (project.as_str(), SHOP.1)]
    });
    let results = analyze(&files.collect::<Vec<_>>());
    for (i, (body, expected)) in cases.iter().enumerate() {
        let gap = format!("3 Shop/A.M(System.Boolean,System.String) ? {expected}");
        assert_eq!(describe(&results[2 * i]), [gap], "{body}");
    }
    // The program does not show the database, but its SQL is known.
    let body =
        "DbCommand x = null; x.CommandText = \"SELECT 1\"; new Npgsql.NpgsqlCommand(\"dbo.a\");";
    let owner = "3 Shop/A.M(System.Boolean,System.String) ?";
    expect(
        &[("s/A.cs", &with_connection(body)), SHOP],
        &[
            &format!("{owner} \"SELECT 1\" [3]"),
            &format!("{owner} \"dbo.a\" [3]"),
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn only_real_commands_run_sql() {
    expect(
        &[
            (
                "s/A.cs",
                "using System.Data.SqlClient;
class A {
  class SqlCommand { public SqlCommand(string s) { } public string CommandText; }
  void M() { new SqlCommand(\"dbo.Fake\").CommandText = \"dbo.Fake\"; }
  // new System.Data.SqlClient.SqlCommand(\"dbo.Comment\");
  string s = \"new System.Data.SqlClient.SqlCommand(\\\"dbo.Text\\\")\";
}
class B { void M() { var name = \"dbo.Unused\"; new SqlCommand(\"\"); } }",
            ),
            SHOP,
        ],
        &["4 Shop/A.M CALLS s:Shop/A.SqlCommand.#ctor(System.String)"],
    );
    // A project of the same name takes the place of the package.
    expect(
        &[
            (
                "s/App/A.cs",
                "class A { void M() { new System.Data.SqlClient.SqlCommand(\"dbo.Fake\"); } }",
            ),
            (
                "s/App/Shop.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><ProjectReference Include=\"../Own/Own.csproj\" /></ItemGroup></Project>",
            ),
            (
                "s/Own/Own.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><AssemblyName>System.Data.SqlClient</AssemblyName></PropertyGroup></Project>",
            ),
            (
                "s/Own/Own.cs",
                "namespace System.Data.SqlClient; public class SqlCommand { public SqlCommand(string s) { } }",
            ),
        ],
        &["1 Shop/A.M CALLS s:System.Data.SqlClient/System.Data.SqlClient.SqlCommand.#ctor(System.String)"],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn calls_name_the_exact_overload() {
    expect(
        &[
            (
                "s/A.cs",
                "using System.Linq;
class A {
  readonly Repo repo = new Repo();
  void Int() { repo.Save(1); }
  void Text() { repo?.Save(\"a\"); }
  void Generic() { repo.Save(new[] { 1 }); 5.Twice(); Extensions.Twice(6); }
  void Lambda() { new[] { 1 }.ToList().ForEach(x => { void L() { repo.Save(x); } L(); }); }
  void Group() { new[] { \"\" }.ToList().ForEach(repo.Save); }
  void Data() { repo.Plain = repo[1] + repo.Sum; }
  void Operator() { var x = repo + repo; string s = x; using (x) { } }
  void Named() { var s = nameof(repo.Save) + \"repo.Save(1)\"; /* repo.Save(1) */ }
}",
            ),
            (
                "s/Repo.cs",
                "class Repo : System.IDisposable {
  public void Save(int x) { } public void Save(string x) { } public void Save<T>(T[] x) { }
  public int Plain { get; set; } public int Sum => 1; public int this[int i] => i;
  public static Repo operator +(Repo a, Repo b) => a;
  public static implicit operator string(Repo r) => null;
  public void Dispose() { }
}
static class Extensions { public static void Twice(this int x) { } }",
            ),
            SHOP,
        ],
        &[
            "2 Shop/A.#ctor USES s:Shop/A.repo",
            "3 Shop/A.repo CALLS s:Shop/Repo.#ctor",
            "4 Shop/A.Int CALLS s:Shop/Repo.Save(System.Int32)",
            "4 Shop/A.Int USES s:Shop/A.repo",
            "5 Shop/A.Text CALLS s:Shop/Repo.Save(System.String)",
            "5 Shop/A.Text USES s:Shop/A.repo",
            "6 Shop/A.Generic CALLS s:Shop/Extensions.Twice(System.Int32)",
            "6 Shop/A.Generic CALLS s:Shop/Repo.Save``1(``0[])",
            "6 Shop/A.Generic USES s:Shop/A.repo",
            "7 Shop/A.Lambda CALLS s:Shop/Repo.Save(System.Int32)",
            "7 Shop/A.Lambda USES s:Shop/A.repo",
            "8 Shop/A.Group USES s:Shop/A.repo",
            "8 Shop/A.Group USES s:Shop/Repo.Save(System.String)",
            "9 Shop/A.Data CALLS s:Shop/Repo.Item(System.Int32)",
            "9 Shop/A.Data CALLS s:Shop/Repo.Sum",
            "9 Shop/A.Data USES s:Shop/A.repo",
            "10 Shop/A.Operator CALLS s:Shop/Repo.Dispose",
            "10 Shop/A.Operator CALLS s:Shop/Repo.op_Addition(Repo,Repo)",
            "10 Shop/A.Operator CALLS s:Shop/Repo.op_Implicit(Repo)~System.String",
            "10 Shop/A.Operator USES s:Shop/A.repo",
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn interfaces_and_base_classes_may_call_what_implements_them() {
    expect(
        &[
            (
                "s/A.cs",
                "class A : Base, IRepo {
  public void Save(int id) { }
  protected override void Init() { base.Init(); }
}
class B : Base { protected new void Init() { } }",
            ),
            (
                "s/Base.cs",
                "interface IRepo { void Save(int id); }
abstract class Base { protected Base() { Init(); } protected virtual void Init() { } }
class User { public User(IRepo repo) : base() { repo.Save(1); } User() : this(new A()) { } }",
            ),
            SHOP,
        ],
        &[
            "1 Shop/A.#ctor CALLS s:Shop/Base.#ctor",
            "2 s:Shop/IRepo.Save(System.Int32) MAY_CALL Shop/A.Save(System.Int32)",
            "3 Shop/A.Init CALLS s:Shop/Base.Init",
            "3 s:Shop/Base.Init MAY_CALL Shop/A.Init",
            "5 Shop/B.#ctor CALLS s:Shop/Base.#ctor",
        ],
    );
    // An inherited method implements an interface that its own class does not know.
    let results = analyze(&[
        ("s/A.cs", "class A : Base, IRepo { }"),
        (
            "s/B.cs",
            "class Base { public void Save() { } }\ninterface IRepo { void Save(); }",
        ),
        SHOP,
    ]);
    assert_eq!(
        describe(&results[1]),
        ["1 s:Shop/IRepo.Save MAY_CALL Shop/Base.Save"]
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn unknown_calls_are_gaps_only_when_the_sources_can_be_meant() {
    let code = "using Some.Package.Json; using System.Data;
class A {
  public A(ILogger<A> log) { }
  void Known(ILogger log, Order o) { new A(log.Make()); o.Save(o, log); JsonThing.Save(o); log.Info(\"x\"); }
  void Lost(Order o) { var x = Factory.Get<Order>(); x.Save(o, null); x.Other(); Order.Two(Factory.Make()); }
  void Late(dynamic x) { x.Save(1); x.Nothing(); }
}
class Order { public void Save(Order o, ILogger log) { } public static void Two(int a) { } public static void Two(string a) { } }";
    expect(
        &[("s/A.cs", code), SHOP],
        &[
            "4 Shop/A.Known(ILogger,Order) CALLS s:Shop/A.#ctor(ILogger{A})",
            "4 Shop/A.Known(ILogger,Order) CALLS s:Shop/Order.Save(Order,ILogger)",
            "5 Shop/A.Lost(Order) ? ambiguous: Two has 2 forms; some types are unknown here",
            "5 Shop/A.Lost(Order) ? unresolved_call: nothing shows what Save means",
            "6 Shop/A.Late(System.Object) ? unresolved_call: nothing shows what Save means",
        ],
    );
    // Nothing explains these names: no package, or a namespace of another origin.
    let code =
        "using Other.Server;\nclass A { void M() { new Service().Run(); Tool.Go(); Tool.Go(); } }";
    let gap = "2 Shop/A.M ? unresolved_call: nothing shows what Run, Service, Tool.Go mean";
    let gap = gap.replace("Run", "Service.Run");
    expect(&[("s/A.cs", code), SHOP], &[&gap]);
    let code = code.replace("using Other.Server;", "");
    let plain = ("s/Shop.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"/>");
    expect(&[("s/A.cs", &code), plain], &[&gap]);
    expect(&[("s/A.cs", &code), SHOP], &[]);
    expect(&[("s/A.cs", &code)], &[&gap.replace("Shop/", "")]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn code_without_a_project_is_analyzed_and_left_out_code_is_reported() {
    // Statements of a script belong to its file.
    expect(
        &[
            (
                "s/Top.cs",
                "using System;\nRun(1);\nTool.Go();\nvoid Run(int x) { Tool.Go(); }",
            ),
            (
                "s/Tool.cs",
                "static class Tool { public static void Go() { } }",
            ),
            (
                "t/Tool.cs",
                "static class Tool { public static void Go() { } }",
            ),
        ],
        &["3 - CALLS s:Tool.Go", "4 - CALLS s:Tool.Go"],
    );
    let conditional = "conditional_code: this code needs other #if symbols; it is not analyzed";
    let code = "class A { void M() {
#if NET48
    Old(1);
#elif NET8_0_OR_GREATER && CUSTOM
    New();
#endif
#if DEBUG
    Debug();
#endif
} void New() { } }";
    let project = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks><DefineConstants>$(DefineConstants);CUSTOM</DefineConstants></PropertyGroup><ItemGroup><Compile Remove=\"old/**\"/></ItemGroup></Project>";
    let files = [
        ("s/A.cs", code),
        ("s/Shop.csproj", project),
        ("s/old/B.cs", "class B { void M() { new A(); } }"),
    ];
    let results = analyze(&files);
    assert_eq!(
        describe(&results[0]),
        [
            &format!("3 - ? {conditional}"),
            "5 Shop/A.M CALLS s:Shop/A.New",
            &format!("8 - ? {conditional}"),
        ]
    );
    let left_out = "1 - ? not_compiled: no project compiles this file; it is not analyzed";
    assert_eq!(describe(&results[2]), [left_out]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn a_broken_file_only_affects_itself() {
    let files = [
        (
            "s/Broken.cs",
            "class Broken { public void M() { \"nex_secret\n } }",
        ),
        (
            "s/A.cs",
            "class A { void M() { new Broken().M(); N(); } void N() { } }",
        ),
        ("s/Broken.props", "<Project><nex_secret"),
        (
            "s/Lines.cs",
            "class L { /*\u{2028}\u{85}*/ void M() {\u{2028} N(); }\r void N() { } }",
        ),
        (
            "s/Deep.cs",
            &format!(
                "class D {{ int x = {}1{}; void M() {{ M(); }} }}",
                "(".repeat(5000),
                ")".repeat(5000)
            ),
        ),
        SHOP,
    ];
    let results = analyze(&files);
    assert_eq!(
        describe(&results[0]),
        ["1 - ? parse_error: syntax error CS1010; this file is not analyzed"]
    );
    assert_eq!(describe(&results[1])[0], "1 Shop/A.M CALLS s:Shop/A.N");
    assert!(describe(&results[2]).is_empty(), "nothing imports it");
    assert_eq!(describe(&results[3]), ["1 Shop/L.M CALLS s:Shop/L.N"]);
    assert_eq!(results[4].definitions.len() + results[4].findings.len(), 2);

    // The order of the files does not matter.
    let mut reversed: Vec<_> = files.to_vec();
    reversed.reverse();
    let mut again = analyze(&reversed);
    again.reverse();
    assert_eq!(again, results);
}

#[test]
#[ignore = "needs the .NET worker"]
fn equal_names_in_different_projects_stay_apart() {
    let main = "class Program { static void Main() { Run(); } public static void Run() { } }";
    let named = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><AssemblyName>Tool</AssemblyName></PropertyGroup></Project>";
    let use_project = project("<ProjectReference Include=\"..\\b\\b.csproj\" />");
    let use_name = project("<Reference Include=\"tool\" />");
    let run = "class C { void M() { Program.Run(); } }";
    let results = analyze(&[
        ("s/a/A.cs", main),
        ("s/a/a.csproj", named),
        ("s/b/B.cs", main),
        ("s/b/b.csproj", named),
        ("s/c/C.cs", run),
        ("s/c/c.csproj", &use_project),
        ("t/d/D.cs", run),
        ("t/d/d.csproj", &use_name),
    ]);
    let calls = |i: usize| describe(&results[i]);
    let a = "1 Tool (a/a.csproj)/Program.Main CALLS s:Tool (a/a.csproj)/Program.Run";
    assert_eq!(calls(0), [a]);
    assert_eq!(calls(2), [a.replace("a/a", "b/b")]);
    assert_eq!(calls(4), ["1 c/C.M CALLS s:Tool (b/b.csproj)/Program.Run"]);
    let several = "may be from a/a.csproj or b/b.csproj";
    assert_eq!(
        calls(6),
        [format!(
            "1 d/C.M ? ambiguous: Program.Run in Tool {several}"
        )]
    );
    assert_eq!(
        calls(7),
        [format!("3 d/d.csproj ? ambiguous: tool {several}")]
    );

    // Two sources: nex knows their names and reports it.
    let results = analyze(&[
        ("c/C.cs", run),
        ("c/c.csproj", &use_name),
        ("s/A.cs", main),
        ("s/a.csproj", named),
        ("t/A.cs", main),
        ("t/a.csproj", named),
    ]);
    assert_eq!(describe(&results[0]), ["1 c/C.M CALLS Tool/Program.Run"]);
}

/// Every way in which a project can name a library or another project.
#[test]
#[ignore = "needs the .NET worker"]
fn projects_are_build_candidates_of_what_they_use() {
    let old = "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<Project ToolsVersion=\"15.0\" xmlns=\"http://schemas.microsoft.com/developer/msbuild/2003\">
  <ItemGroup>
    <Reference Include=\"System.Web\" />
    <Reference Include=\"Shared, Version=1.0.0.0, Culture=neutral\">
      <HintPath>$(SolutionDir)LIBS\\shared.DLL</HintPath>
    </Reference>
    <Reference Include=\"Json\"><HintPath>..\\packages\\Json.13.0.1\\lib\\net45\\Json.dll</HintPath></Reference>
  </ItemGroup>
  <Import Project=\"$(MSBuildToolsPath)\\Microsoft.CSharp.targets\" />
</Project>";
    let above = "<Project><Import Project=\"$([MSBuild]::GetPathOfFileAbove('Directory.Build.props', '$(MSBuildThisFileDirectory)../'))\" /></Project>";
    let props = format!("<Project>\n<PropertyGroup><Libs>$(MSBuildThisFileDirectory)libs\\</Libs></PropertyGroup>\n<ItemGroup Condition=\"$(MSBuildProjectName.StartsWith('T')) or '$(MSBuildProjectName)' == 'props'\">\n{}\n</ItemGroup></Project>", hint("$(Libs)Shared.dll"));
    let shared = "s:libs/Shared.dll";
    let cases = [
        (hint("..\\..\\libs\\Shared.dll"), vec![format!("3 {{}} BUILD_CANDIDATE {shared}")]),
        (hint("../../LIBS/sub/../shared.dll"), vec![format!("3 {{}} BUILD_CANDIDATE {shared}")]),
        (hint("$(Libs)Shared.dll"), vec![format!("3 {{}} BUILD_CANDIDATE {shared}")]),
        (
            "<Reference Include=\"..\\..\\libs\\v2\\Shared.dll\" />".into(),
            vec!["3 {} BUILD_CANDIDATE s:libs/v2/Shared.dll".into()],
        ),
        (
            "<Reference Include=\"..\\..\\libs\\v*\\*.dll\" />".into(),
            vec!["3 {} BUILD_CANDIDATE s:libs/v2/Shared.dll".into()],
        ),
        (
            hint("..\\..\\libs\\$(Configuration)\\Shared.dll"),
            vec!["3 {} BUILD_CANDIDATE s:libs/Debug/Shared.dll".into()],
        ),
        (
            hint("..\\..\\libs\\Shared.dll").replace("<Reference", "<Reference Condition=\"'$(Configuration)' == 'Debug'\""),
            vec![format!("3 {{}} BUILD_CANDIDATE {shared}")],
        ),
        (
            hint("..\\..\\libs\\Shared.dll").replace("<Reference", "<Reference Condition=\"'$(UseIt)' == 'true'\""),
            vec![
                "3 {} ? conditional_reference: Shared is only used under a condition that nex cannot evaluate".into(),
                format!("3 {{}} BUILD_CANDIDATE {shared}"),
            ],
        ),
        (
            hint("..\\..\\libs\\Shared.dll").replace("<Reference", "<Reference Condition=\"'$(Libs)' == ''\""),
            vec![],
        ),
        (
            hint("$(Unknown)\\Shared.dll"),
            vec!["3 {} ? unresolved_property: Shared; its path uses $(Unknown)".into()],
        ),
        (
            hint("C:\\Users\\nex_secret\\Shared.dll"),
            vec!["3 {} ? not_found: Shared; the library is not in any source".into()],
        ),
        (
            "<ProjectReference Include=\"..\\Old\\Old.csproj;..\\Vb\\Vb.vbproj\" />".into(),
            vec![
                "3 {} ? not_found: Vb; the project is not in any source".into(),
                "3 {} BUILD_CANDIDATE s:src/Old/Old.csproj".into(),
            ],
        ),
        (
            "<PackageReference Include=\"old\" /><PackageReference Include=\"Json\" />".into(),
            vec!["3 {} BUILD_CANDIDATE s:src/Old/Old.csproj".into()],
        ),
    ];
    let paths: Vec<_> = (0..cases.len())
        .map(|i| format!("s/src/P{i}/P{i}.csproj"))
        .collect();
    let projects: Vec<_> = cases.iter().map(|(items, _)| project(items)).collect();
    let mut files: Vec<_> = paths
        .iter()
        .map(String::as_str)
        .zip(projects.iter().map(String::as_str))
        .collect();
    files.extend([
        ("s/src/Old/Old.csproj", old),
        (
            "s/src/props/props.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk\"/>",
        ),
        ("s/Directory.Build.props", &props),
        ("s/src/Directory.Build.props", above),
        (
            "s/All.sln",
            "Project(\"{A}\") = \"Old\", \"src\\Old\\Old.csproj\", \"{B}\"\nEndProject",
        ),
        ("s/libs/Shared.dll", ""),
        ("s/libs/v2/Shared.dll", ""),
        ("s/libs/Debug/Shared.dll", ""),
    ]);
    let results = analyze(&files);
    for (i, (items, expected)) in cases.iter().enumerate() {
        // The other condition of the props file cannot be evaluated: it uses a function.
        let found: Vec<_> = describe(&results[i])
            .into_iter()
            .filter(|l| !l.contains("(Directory.Build.props)") && !l.starts_with("1 "))
            .collect();
        let name = format!("src/P{i}/P{i}.csproj");
        let expected: Vec<_> = expected.iter().map(|e| e.replace("{}", &name)).collect();
        assert_eq!(found, expected, "{items}");
    }
    assert_eq!(
        describe(&results[cases.len()]),
        [format!("6 src/Old/Old.csproj BUILD_CANDIDATE {shared}")]
    );
}

/// `<file> <line> <owner> <code>` of all gaps.
fn gaps<'a>(files: &[(&'a str, &str)]) -> Vec<(&'a str, String)> {
    let results = analyze(files);
    let gaps = files.iter().zip(&results).flat_map(|((file, _), result)| {
        let lines = describe(result).into_iter();
        lines.filter(|l| l.contains(" ? ")).map(|l| (*file, l))
    });
    gaps.collect()
}

/// The paths only exist in the request, so no system limits their length.
#[test]
#[ignore = "needs the .NET worker"]
fn wildcards_work_in_long_paths() {
    let folder = format!(
        "s/{}/App",
        ["A long folder (name) + more"; 20].join("/deeper/")
    );
    assert!(folder.len() > 600);
    let names = [
        "src/One.cs",
        "src/Two.CS",
        "src/sub/Three.cs",
        "src/sub/deep/Four.cs",
        "src/sub/deep/x.Designer.cs",
        "Migrations/Archive/2020/Old.cs",
        "Root.cs",
        "../Next/Shared.cs",
    ];
    let paths = names.map(|n| match n.strip_prefix("../") {
        Some(next) => format!("{}/{next}", folder.rsplit_once('/').unwrap().0),
        None => format!("{folder}/{n}"),
    });
    let long = "*a".repeat(3000);
    let cases: [(&str, &[usize]); 20] = [
        ("**\\*.cs", &[0, 1, 2, 3, 4, 5, 6]),
        ("**/*", &[0, 1, 2, 3, 4, 5, 6]),
        ("src/**", &[0, 1, 2, 3, 4]),
        ("SRC\\*.cs", &[0, 1]),
        ("src/**/*.cs", &[0, 1, 2, 3, 4]),
        ("src\\**/deep\\**\\*.cs", &[3, 4]),
        ("**/sub/**/Four.cs", &[3]),
        ("**/**/sub/*.cs", &[2]),
        ("src/*/*.cs", &[2]),
        ("src/???.cs", &[0, 1]),
        ("src/?.cs", &[]),
        ("**/*.*.cs", &[4]),
        ("*.*", &[6]),
        ("src/**/*e*e*.cs", &[2, 4]),
        ("src\\..\\**\\Old.cs", &[5]),
        ("..\\**\\S*.cs", &[7]),
        ("..\\Next\\*.cs", &[7]),
        ("**/Archive/**/20?0/*.cs", &[5]),
        ("**/One.cs/**", &[]),
        (&long, &[]),
    ];
    for (pattern, expected) in cases {
        let text = format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><EnableDefaultItems>false</EnableDefaultItems></PropertyGroup><ItemGroup><Compile Include=\"{pattern}\"/></ItemGroup></Project>");
        let project = format!("{folder}/App.csproj");
        let mut files: Vec<_> = paths.iter().map(|p| (&**p, "class A { }")).collect();
        files.push((&project, &text));
        let results = analyze(&files);
        assert_eq!(describe(&results[names.len()]), [""; 0], "{pattern}");
        // Code that no project has around it is analyzed on its own.
        let found: Vec<_> = (0..names.len())
            .filter(|i| results[*i].definitions.iter().any(|d| d.package.is_some()))
            .collect();
        assert_eq!(found, expected, "{pattern}");
    }

    // What the project removes is not compiled, the rest is.
    let project = "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><Compile Remove=\"Migrations\\Archive\\**\\*.cs\" /></ItemGroup></Project>";
    let file = format!("{folder}/App.csproj");
    let files = [
        (&*paths[0], "class A { }"),
        (&paths[5], "class B { }"),
        (&file, project),
    ];
    let left_out = "1 - ? not_compiled: no project compiles this file; it is not analyzed";
    assert_eq!(gaps(&files), [(&*paths[5], left_out.to_owned())]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn a_broken_project_only_affects_itself() {
    let sdk = |text: &str| format!("<Project Sdk=\"Microsoft.NET.Sdk\">{text}</Project>");
    let group = |text: &str| sdk(&format!("<PropertyGroup>{text}</PropertyGroup>"));
    let work = "analysis_failed: the properties and items of the project are too large";
    let depth = "analysis_failed: a condition is nested too deeply";
    let condition = |open: &str, close: &str| {
        let (open, close) = (open.repeat(100_000), close.repeat(100_000));
        sdk(&format!(
            "<PropertyGroup Condition=\"{open}'a'=='a'{close}\"/>"
        ))
    };
    let cases = [
        (
            group(&format!(
                "<A>nex_secret</A>{}",
                "<A>$(A)$(A)</A>".repeat(60)
            )),
            Some(work),
        ),
        (
            group(&format!(
                "<A>{}</A>{}",
                "x".repeat(50_000),
                "<B>$(A)</B>".repeat(50_000)
            )),
            Some(work),
        ),
        (condition("(", ")"), Some(depth)),
        (condition("!(", ")"), Some(depth)),
        (condition("!", ""), None),
        (
            sdk(&format!(
                "{}{}",
                "<Choose><When>".repeat(50_000),
                "</When></Choose>".repeat(50_000)
            )),
            Some("analysis_failed: the project file is nested too deeply"),
        ),
        (
            sdk(&format!("<!--{}-->", "x".repeat(5_000_000))),
            Some("analysis_failed: the project file is too large"),
        ),
        // Neither makes the comparison with a pattern slow.
        (group(&format!("<A>{}</A>", "$(x(".repeat(200_000))), None),
        (
            sdk(&format!(
                "<ItemGroup><Compile Include=\"{}x.cs\"/></ItemGroup>",
                "**/*/".repeat(20_000)
            )),
            None,
        ),
        // Digits, but not those of a version.
        (
            group("<TargetFramework>net\u{ff18}.0</TargetFramework>"),
            None,
        ),
        (group("<AssemblyName>a/b\\%00,x=\"</AssemblyName>"), None),
    ];
    let paths: Vec<_> = (0..cases.len())
        .map(|i| [format!("s/P{i}/P{i}.csproj"), format!("s/P{i}/A.cs")])
        .collect();
    let code: Vec<_> = (0..cases.len())
        .map(|i| format!("class A{i} {{ void M() {{ M(); }} }}"))
        .collect();
    let user = project("<PackageReference Include=\"Some.Package\"/><ProjectReference Include=\"../P0/P0.csproj\"/><ProjectReference Include=\"../Lib/Lib.csproj\"/>");
    let mut files: Vec<_> = paths
        .iter()
        .zip(cases.iter().zip(&code))
        .flat_map(|(p, ((text, _), code))| [(&*p[0], &**text), (&*p[1], &**code)])
        .collect();
    // Imported by a project: only the import is broken.
    let import = sdk("<Import Project=\"../deep.props\"/>");
    files.extend([
        ("s/User/User.csproj", &*user),
        (
            "s/User/User.cs",
            "class User { void M() { new Lib().M(); new Lost().M(); } }",
        ),
        ("s/Lib/Lib.csproj", &*import),
        ("s/Lib/Lib.cs", "public class Lib { public void M() { } }"),
        ("s/deep.props", &*cases[5].0),
    ]);
    let results = analyze(&files);
    for (i, (_, gap)) in cases.iter().enumerate() {
        let expected: Vec<_> = gap.iter().map(|g| format!("1 - ? {g}")).collect();
        assert_eq!(describe(&results[2 * i]), expected, "project {i}");
        let calls = describe(&results[2 * i + 1]);
        assert!(matches!(&calls[..], [one] if one.contains("CALLS")), "{i}");
    }
    let rest: Vec<_> = results[2 * cases.len()..].iter().map(describe).collect();
    assert_eq!(rest[0].len(), 2, "both references: {:?}", rest[0]);
    assert_eq!(
        rest[1],
        [
            "1 User/User.M ? unresolved_call: nothing shows what Lost.M, Lost mean",
            "1 User/User.M CALLS s:Lib/Lib.#ctor",
            "1 User/User.M CALLS s:Lib/Lib.M",
        ]
    );
    let deep = "1 - ? analysis_failed: the project file is nested too deeply";
    assert_eq!(rest[4], [deep]);
}

/// Every configuration that a project knows can use a library.
#[test]
#[ignore = "needs the .NET worker"]
fn references_of_every_configuration_count() {
    let uses = |library: &str| format!("BUILD_CANDIDATE s:libs/{library}/Shared.dll");
    let when = |condition: &str, name: &str, value: &str| {
        format!("<PropertyGroup Condition=\"{condition}\"><{name}>{value}</{name}></PropertyGroup>")
    };
    let choose = |condition: &str| {
        let item = |path: &str| format!("<ItemGroup>{}</ItemGroup>", hint(path));
        format!(
            "<Choose><When Condition=\"{condition}\">{}</When><Otherwise>{}</Otherwise></Choose>",
            item("libs\\Debug\\Shared.dll"),
            item("libs\\Release\\Shared.dll")
        )
    };
    let item = |path: &str| format!("<ItemGroup>{}</ItemGroup>", hint(path));
    let debug = "'$(Configuration)' == 'Debug'";
    let both = vec![uses("Debug"), uses("Release")];
    let cases = [
        // A variable that only some configurations define, or define differently.
        (
            when(debug, "Dir", "Debug")
                + &when("'$(Configuration)' != 'Debug'", "Dir", "Release")
                + &item("libs\\$(Dir)\\Shared.dll"),
            both.clone(),
        ),
        (
            when(debug, "UseIt", "true")
                + &item("libs\\Debug\\Shared.dll").replace(
                    "<Reference",
                    "<Reference Condition=\"'$(UseIt)' == 'true'\"",
                ),
            vec![uses("Debug")],
        ),
        (
            when("'$(Configuration)|$(Platform)' == 'Special|x64'", "Dir", "Debug")
                + &when("'$(Dir)' == ''", "Dir", "Release")
                + &item("libs\\$(Dir)\\Shared.dll"),
            both.clone(),
        ),
        (
            "<PropertyGroup><Configurations>Release;Staging</Configurations></PropertyGroup>"
                .to_owned()
                + &item("libs\\$(Configuration)\\Shared.dll"),
            vec![uses("Debug"), uses("Release"), uses("Staging")],
        ),
        // Nobody builds Release for x64, so what is missing there is no gap.
        (
            when("'$(Configuration)|$(Platform)' == 'Debug|x64'", "Dir", "Debug")
                + &when("'$(Configuration)|$(Platform)' == 'Release|AnyCPU'", "Dir", "Release")
                + &item("libs\\$(Dir)\\Shared.dll")
                + "<Import Project=\"$(Dir).props\" Condition=\"'$(Dir)' != 'Debug' and '$(Dir)' != 'Release'\" />",
            both.clone(),
        ),
        // But a value that cannot be evaluated is one.
        (
            when(debug, "Dir", "$([System.IO.Path]::GetTempPath())")
                + &when("'$(Configuration)' == 'Release'", "Dir", "Release")
                + &item("libs\\$(Dir)\\Shared.dll"),
            vec![
                "? unresolved_property: Shared; its path uses $(Dir)".into(),
                uses("Release"),
            ],
        ),
        (
            when(debug, "Dir", "$([System.IO.Path]::GetTempPath())")
                + &when("'$(Configuration)' == 'Special'", "Dir", "Debug")
                + &item("libs\\$(Dir)\\Shared.dll"),
            vec![
                "? unresolved_property: Shared; its path uses $(Dir)".into(),
                uses("Debug"),
            ],
        ),
        (choose(debug), both.clone()),
        // A build can set another platform than the project.
        (
            "<PropertyGroup><Platform>AnyCPU</Platform></PropertyGroup>".to_owned()
                + &choose("'$(Platform)' == 'x64'"),
            both.clone(),
        ),
        (choose("'$(Platform)' == 'ARM'"), both.clone()),
        // One target of several, or none of them.
        (
            "<PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks></PropertyGroup>"
                .to_owned()
                + &choose("'$(TargetFramework)' == 'net48'"),
            both.clone(),
        ),
        (
            "<PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks></PropertyGroup>"
                .to_owned()
                + &choose("'$(TargetFramework)' == 'net6.0'"),
            vec![uses("Release")],
        ),
        // Only one configuration removes it.
        (
            item("libs\\Debug\\Shared.dll")
                + "<ItemGroup><Reference Remove=\"Shared\" Condition=\"'$(Configuration)' == 'Release'\" /></ItemGroup>",
            vec![uses("Debug")],
        ),
        // Nothing tells the position of this switch.
        (
            choose("'$(Switch)' == 'on'"),
            vec![
                "? conditional_reference: Shared is only used under a condition that nex cannot evaluate".into(),
                both[0].clone(),
                both[1].clone(),
            ],
        ),
        (
            (0..70)
                .map(|i| when(&format!("'$(Configuration)' == 'C{i}'"), "Dir", "Debug"))
                .collect(),
            vec!["? conditional_reference: the project has too many configurations to read its references for all".into()],
        ),
    ];
    for (body, expected) in cases {
        let text = format!("<Project Sdk=\"Microsoft.NET.Sdk\">{body}</Project>");
        let results = analyze(&[
            ("s/P.csproj", &text),
            ("s/libs/Debug/Shared.dll", ""),
            ("s/libs/Release/Shared.dll", ""),
            ("s/libs/Staging/Shared.dll", ""),
        ]);
        let mut found: Vec<_> = describe(&results[0])
            .iter()
            .map(|l| l.splitn(3, ' ').last().unwrap().to_owned())
            .collect();
        found.dedup();
        assert_eq!(found, expected, "{body}");
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn conditions_use_the_first_target() {
    // The file around comes first and already needs the target.
    let props = "<Project><PropertyGroup Condition=\"'$(TargetFramework)' == 'net48'\"><DefineConstants>$(DefineConstants);OLD</DefineConstants></PropertyGroup><PropertyGroup Condition=\"$(TargetFramework) == 'net8.0'\"><DefineConstants>$(DefineConstants);NEW</DefineConstants></PropertyGroup></Project>";
    let project = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFrameworks>net8.0;net48</TargetFrameworks></PropertyGroup><ItemGroup Condition=\"'$(TargetFramework)' == 'net48'\"><Compile Remove=\"New.cs\" /></ItemGroup><Import Project=\"$(TargetFramework).props\" /></Project>";
    let code =
        "class A { void M() {\n#if NEW\nNew.Go();\n#elif OLD || !NEW\nM();\n#endif\n#if OLD\nM();\n#endif\n} }";
    let results = analyze(&[
        ("s/A.cs", code),
        ("s/New.cs", "class New { public static void Go() { } }"),
        ("s/Shop.csproj", project),
        ("s/Directory.Build.props", props),
        ("s/net8.0.props", "<Project/>"),
    ]);
    let other = "conditional_code: this code needs other #if symbols; it is not analyzed";
    assert_eq!(
        describe(&results[0]),
        [
            "3 Shop/A.M CALLS s:Shop/New.Go".to_owned(),
            format!("5 - ? {other}"),
            format!("8 - ? {other}"),
        ]
    );
    assert_eq!(describe(&results[1]), [""; 0]);
    // The other target needs a file that is not here.
    assert_eq!(
        describe(&results[2]),
        ["1 - ? not_found: an imported project file is not in any source"]
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn friends_of_a_project_see_what_is_internal() {
    let library =
        "public class T { internal static void Go(int x) { } public static void Go(object x) { } }";
    let user = project("<ProjectReference Include=\"../Lib/Lib.csproj\"/>");
    let attribute =
        "[assembly: System.Runtime.CompilerServices.InternalsVisibleTo(\"User\")]\n".to_owned();
    let cases = [
        (String::new(), "", "Object"),
        (attribute.clone() + library, "", "Int32"),
        // Nothing here is signed.
        (
            attribute.replace("User", &format!("User, PublicKey={}", "00".repeat(160))) + library,
            "",
            "Int32",
        ),
        (String::new(), "<InternalsVisibleTo Include=\"Other;User\" />", "Int32"),
        (String::new(), "<InternalsVisibleTo Include=\"Us$(End)\" Key=\"0024\" />", "Int32"),
        (
            String::new(),
            "<AssemblyAttribute Include=\"System.Runtime.CompilerServices.InternalsVisibleTo\"><_Parameter1>User</_Parameter1></AssemblyAttribute>",
            "Int32",
        ),
        (String::new(), "<InternalsVisibleTo Include=\"$(AssemblyName).Tests\" />", "Object"),
    ];
    for (code, items, expected) in cases {
        let code = if code.is_empty() { library } else { &code };
        let text = format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><End>er</End></PropertyGroup><ItemGroup>{items}</ItemGroup></Project>");
        expect(
            &[
                ("s/User/A.cs", "class A { void M() { T.Go(1); } }"),
                ("s/User/User.csproj", &user),
                ("s/Lib/T.cs", code),
                ("s/Lib/Lib.csproj", &text),
            ],
            &[&format!("1 User/A.M CALLS s:Lib/T.Go(System.{expected})")],
        );
    }
    let unknown = project("<InternalsVisibleTo Include=\"$(Unknown).Tests\" />");
    assert_eq!(
        gaps(&[("s/Lib/Lib.csproj", &unknown)]),
        [(
            "s/Lib/Lib.csproj",
            "3 - ? unresolved_property: the name of a friend assembly uses $(Unknown)".to_owned()
        )]
    );
}

/// Classes of an application that uses Entity Framework, without the package.
const CONTEXT: &str = "using System.Linq; using Microsoft.EntityFrameworkCore; using Dapper;
class Order { }
class Shop : DbContext { public DbSet<Order> Orders { get; set; } }
";

#[test]
#[ignore = "needs the .NET worker"]
fn sql_that_packages_run_is_a_gap() {
    let cases = [
        ("db.Database.ExecuteSqlRaw(\"EXEC dbo.a\");", "ExecuteSqlRaw"),
        ("db.Database.ExecuteSqlInterpolated($\"EXEC dbo.a {p}\");", "ExecuteSqlInterpolated"),
        ("db.Database.ExecuteSql($\"EXEC dbo.a\");", "ExecuteSql"),
        ("await db.Database.ExecuteSqlRawAsync(\"EXEC dbo.a\");", "ExecuteSqlRawAsync"),
        ("await db.Database.ExecuteSqlInterpolatedAsync($\"EXEC dbo.a\");", "ExecuteSqlInterpolatedAsync"),
        ("await db.Database.ExecuteSqlAsync($\"EXEC dbo.a\");", "ExecuteSqlAsync"),
        ("db.Orders.FromSqlRaw(\"EXEC dbo.a\").ToList();", "FromSqlRaw"),
        ("db.Orders.FromSqlInterpolated($\"EXEC dbo.a\").ToList();", "FromSqlInterpolated"),
        ("db.Orders.FromSql($\"EXEC dbo.a\").ToList();", "FromSql"),
        ("db.Set<Order>().FromSql($\"EXEC dbo.a\").ToList();", "FromSql"),
        ("IQueryable<Order> q = db.Orders; q.FromSql(\"EXEC dbo.a\");", "FromSql"),
        ("db.Database.SqlQuery<int>($\"EXEC dbo.a\");", "SqlQuery"),
        ("db.Database.SqlQueryRaw<int>(\"EXEC dbo.a\");", "SqlQueryRaw"),
        ("db.Database.SqlQuery(typeof(Order), \"EXEC dbo.a\");", "SqlQuery"),
        ("db.Orders.SqlQuery(\"EXEC dbo.a\").ToList();", "SqlQuery"),
        ("db.Database.ExecuteSqlCommand(\"EXEC dbo.a\");", "ExecuteSqlCommand"),
        ("await db.Database.ExecuteSqlCommandAsync(Names.Get());", "ExecuteSqlCommandAsync"),
        ("RelationalDatabaseFacadeExtensions.ExecuteSqlRaw(db.Database, \"EXEC dbo.a\");", "ExecuteSqlRaw"),
        // `?.` changes nothing.
        ("db?.Database.ExecuteSqlRaw(\"EXEC dbo.a\");", "ExecuteSqlRaw"),
        ("db?.Database?.ExecuteSqlRaw(\"EXEC dbo.a\");", "ExecuteSqlRaw"),
        ("c?.Execute(\"EXEC dbo.a\");", "Execute"),
        ("this.c?.Query<Order>(\"EXEC dbo.a\");", "Query"),
        // Dapper
        ("SqlMapper.Execute(c, \"EXEC dbo.a\");", "Execute"),
        ("using var x = Some.Open(); x.Execute(\"EXEC dbo.a\");", "Execute"),
        ("c.Execute(new CommandDefinition(\"dbo.a\", commandType: CommandType.StoredProcedure));", "CommandDefinition"),
        ("CommandDefinition d = new(\"dbo.a\"); c.Query<Order>(d);", "CommandDefinition"),
        ("c.Execute(new CommandDefinition(parameters: null, commandText: p));", "CommandDefinition"),
        // Factory methods instead of explicit receiver types or namespace imports.
        ("var x = DatabaseFactory.CreateDatabase(); var cmd = x.GetStoredProcCommand(p); x.ExecuteNonQuery(cmd);", "GetStoredProcCommand"),
        ("var x = factory.OpenSession(); x?.CreateSQLQuery(p);", "CreateSQLQuery"),
        ("NHibernate.ISessionFactory f = null; var x = f.OpenSession(); x.CreateSQLQuery(p);", "CreateSQLQuery"),
        ("var x = Microsoft.Practices.EnterpriseLibrary.Data.DatabaseFactory.CreateDatabase(); x.GetStoredProcCommand(p);", "GetStoredProcCommand"),
        // Helpers of a package, without any type of a database.
        ("SqlHelper.ExecuteNonQuery(\"connection\", \"dbo.a\", 1);", "ExecuteNonQuery"),
        ("SqlHelper.ExecuteDataset(Settings.Text, Names.Save, 1);", "ExecuteDataset"),
        ("var x = DatabaseFactory.CreateDatabase(); x.ExecuteScalar(\"dbo.a\", 1);", "ExecuteScalar"),
    ];
    let own = [
        // Names that are used for other things, and commands with no text.
        "SqlParser.FromSql(\"a\"); SqlParser x = null; x.FromSql(\"a\"); x.SqlQuery(p);",
        "var x = Some.Thing(); x.ExecuteNonQuery(); x.ExecuteReader(CommandBehavior.CloseConnection); x.FromSqlRaw();",
        "var x = Some.Thing(); x.ExecuteReaderAsync(Some.Token);",
        "Order o = null; o.FromSql(\"a\"); \"a\".ExecuteSql(\"b\"); var x = nameof(db.Database.ExecuteSqlRaw);",
        "db.Orders.Where(o => o != null).ToList(); db.SaveChanges(); db.Database.Migrate(\"a\");",
        "new CommandDefinition();",
        "Other.WorkFactory factory = null; var work = factory.OpenSession(); work.CreateSQLQuery(\"x\");",
        "var work = Other.WorkFactory.OpenSession(); work.CreateSQLQuery(\"x\");",
        "var database = Other.GameFactory.CreateDatabase(); database.GetStoredProcCommand(\"x\");",
        "var database = Other.DatabaseFactory.CreateDatabase(); database.GetStoredProcCommand(\"x\");",
    ];
    let code = |body: &str| {
        format!("{CONTEXT}class A {{ System.Data.SqlClient.SqlConnection c; Shop db;\nasync System.Threading.Tasks.Task M(string p) {{\n{body}\n}} }}")
            .replace("using Dapper;", "using Dapper; using System.Data;")
    };
    let packages = SHOP.1.replace("Some.Package", "Dapper");
    let bodies = cases.iter().map(|c| c.0).chain(own);
    let files: Vec<_> = bodies
        .enumerate()
        .map(|(i, body)| {
            (
                format!("s{i}/A.cs"),
                format!("s{i}/Shop.csproj"),
                code(body),
            )
        })
        .collect();
    let files: Vec<_> = files
        .iter()
        .flat_map(|(file, project, code)| [(&**file, &**code), (&**project, &*packages)])
        .collect();
    let results = analyze(&files);
    for (i, (body, name)) in cases.iter().enumerate() {
        let gap = format!("6 Shop/A.M(System.String) ? unsupported_database_call: {name} runs SQL in code that is not analyzed");
        assert_eq!(describe(&results[2 * i]), [gap], "{body}");
    }
    for (i, body) in own.iter().enumerate() {
        let found = describe(&results[2 * (cases.len() + i)]);
        assert_eq!(found, [""; 0], "{body}");
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn missing_database_packages_are_gaps_even_with_local_namesakes() {
    // Given missing packages and local methods with exactly the same names.
    let packages = project(
        r#"<PackageReference Include="Dapper"/>
<PackageReference Include="NHibernate"/>
<PackageReference Include="EnterpriseLibrary.Data"/>"#,
    );
    let own = "class Generated : System.Data.Linq.DataContext { }
class Repo {
public object GetStoredProcCommand(string s) => null;
public void Execute(string s) { }
public void ExecuteCommand(string s) { }
public void ExecuteQuery(string s) { }
public void CreateSQLQuery(string s) { }
}";
    // When the calls target a package, our own code, or an unrelated API.
    let code = r#"using Dapper;
using Microsoft.Practices.EnterpriseLibrary.Data;
using System.Data.Linq;
using NHibernate;
class A {
Database db; FbConnection c; DataContext ctx; ISession session; Other.Tool tool; Generated derived;
void M(Repo r) {
var cmd = db.GetStoredProcCommand("dbo.p");
db.ExecuteNonQuery(cmd);
c.Execute("EXEC dbo.p");
ctx.ExecuteCommand("EXEC dbo.p");
ctx.ExecuteQuery<int>("EXEC dbo.p");
session.CreateSQLQuery("EXEC dbo.p");
r.GetStoredProcCommand("a");
r.Execute("b");
r.ExecuteCommand("c");
r.ExecuteQuery("d");
r.CreateSQLQuery("e");
tool.GetStoredProcCommand("a"); tool.Execute("b");
tool.ExecuteCommand("c"); tool.ExecuteQuery<int>("d"); tool.CreateSQLQuery("e");
derived.ExecuteQuery<int>("EXEC dbo.p");
Other.Database otherDb = null; otherDb.GetStoredProcCommand("a");
Other.DataContext otherCtx = null; otherCtx.ExecuteCommand("b"); otherCtx.ExecuteQuery<int>("c");
Other.ISession otherSession = null; otherSession.CreateSQLQuery("d");
Other.ChatConnection chat = null; chat.Execute("x");
FirebirdSql.Data.FirebirdClient.FbConnection fb = null; fb.Execute("EXEC dbo.p");
Other.Data.ChatConnection chat2 = null; chat2.Execute("x");
Other.Data.FbConnection notFirebird = null; notFirebird.Execute("x");
} }"#;

    // Then only the database APIs produce gaps. Never guess an EXECUTES target.
    let names = [
        "GetStoredProcCommand",
        "Execute",
        "ExecuteCommand",
        "ExecuteQuery",
        "CreateSQLQuery",
    ];
    let mut expected = Vec::new();
    for (line, name) in [8, 10, 11, 12, 13].into_iter().zip(names) {
        expected.push(format!(
            "{line} Shop/A.M(Repo) ? unsupported_database_call: {name} runs SQL in code that is not analyzed"
        ));
    }
    for (line, name) in (14..).zip(names) {
        expected.push(format!(
            "{line} Shop/A.M(Repo) CALLS s:Shop/Repo.{name}(System.String)"
        ));
    }
    expected.push(
        "21 Shop/A.M(Repo) ? unsupported_database_call: ExecuteQuery runs SQL in code that is not analyzed"
            .into(),
    );
    expected.push(
        "26 Shop/A.M(Repo) ? unsupported_database_call: Execute runs SQL in code that is not analyzed"
            .into(),
    );
    let results = analyze(&[
        ("s/A.cs", code),
        ("s/Repo.cs", own),
        ("s/Shop.csproj", &packages),
    ]);
    assert_eq!(describe(&results[0]), expected);
}

#[test]
#[ignore = "needs the .NET worker"]
fn implicit_linq_to_sql_receiver_respects_local_methods() {
    let code = r#"using System.Data.Linq;
class Derived : DataContext {
void M() { ExecuteCommand("x"); ExecuteQuery<int>("x"); }
}
class Local : DataContext {
void ExecuteCommand(string text) { }
void M() { ExecuteCommand("x"); }
}"#;
    expect(
        &[("s/A.cs", code), SHOP],
        &[
            "3 Shop/Derived.M ? unsupported_database_call: ExecuteCommand runs SQL in code that is not analyzed",
            "3 Shop/Derived.M ? unsupported_database_call: ExecuteQuery runs SQL in code that is not analyzed",
            "7 Shop/Local.M CALLS s:Shop/Local.ExecuteCommand(System.String)",
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn imports_do_not_turn_other_factories_into_database_packages() {
    let packages = project(
        r#"<PackageReference Include="Dapper"/>
<PackageReference Include="NHibernate"/>
<PackageReference Include="EnterpriseLibrary.Data"/>
<PackageReference Include="Other"/>"#,
    );
    let code = r#"using NHibernate;
using Microsoft.Practices.EnterpriseLibrary.Data;
using Dapper;
class A {
Other.WorkFactory factory;
Other.Data.ChatConnection chat;
void M() {
var work = factory.MakeWorkSession(); work.CreateSQLQuery("x");
var other = Other.WorkFactory.Create(); other.CreateSQLQuery("x");
var game = Other.GameFactory.NewGame(); game.GetStoredProcCommand("x");
chat.Execute("x");
} }"#;
    expect(&[("s/A.cs", code), ("s/Shop.csproj", &packages)], &[]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn own_methods_with_names_of_packages_are_calls() {
    let own = "using System.Data;
static class SqlHelper { public static void ExecuteNonQuery(string c, CommandType t, string s) { } public static void ExecuteNonQuery(string c, string s) { } }
class Repo { public void ExecuteSqlRaw(string s) { } public void SqlQuery(string s) { } }
class CommandDefinition { public CommandDefinition(string s) { } }
static class More { public static void Execute(this IDbConnection c, string s) { } public static void FromSqlRaw(this System.Linq.IQueryable<int> q, string s) { } }";
    let code = "class A { System.Data.SqlClient.SqlConnection c; System.Linq.IQueryable<int> q; Unknown.Thing db; void M(Repo r) {
SqlHelper.ExecuteNonQuery(\"c\", System.Data.CommandType.StoredProcedure, \"dbo.a\");
SqlHelper.ExecuteNonQuery(\"c\", \"dbo.a\");
r.ExecuteSqlRaw(\"a\"); r?.SqlQuery(\"a\");
new CommandDefinition(\"a\");
c.Execute(\"a\"); c?.Execute(\"a\");
q.FromSqlRaw(\"a\");
SqlHelper.ExecuteNonQuery(db.Text, System.Data.CommandType.Text, db.Text, 4);
db.Database.ExecuteSqlRaw(\"a\");
db.Orders.SqlQuery(\"a\");
Other.SqlQuery(\"a\");
OtherContext.SqlQuery(\"a\");
} }";
    let gap = |text: &str| format!("Shop/A.M(Repo) ? {text}");
    let runs = |name: &str| {
        gap(&format!(
            "unsupported_database_call: {name} runs SQL in code that is not analyzed"
        ))
    };
    let calls = |name: &str| format!("Shop/A.M(Repo) CALLS s:Shop/{name}");
    expect(
        &[("s/A.cs", code), ("s/Own.cs", own), SHOP],
        &[
            &format!("2 {}", calls("SqlHelper.ExecuteNonQuery(System.String,System.Data.CommandType,System.String)")),
            &format!("3 {}", calls("SqlHelper.ExecuteNonQuery(System.String,System.String)")),
            &format!("4 {}", calls("Repo.ExecuteSqlRaw(System.String)")),
            &format!("4 {}", calls("Repo.SqlQuery(System.String)")),
            &format!("5 {}", calls("CommandDefinition.#ctor(System.String)")),
            &format!("6 {}", calls("More.Execute(System.Data.IDbConnection,System.String)")),
            &format!("7 {}", calls("More.FromSqlRaw(System.Linq.IQueryable{System.Int32},System.String)")),
            &format!("8 {}", gap("ambiguous: ExecuteNonQuery has 2 forms; some types are unknown here")),
            // The first cannot be an own method, the second can.
            &format!("9 {}", runs("ExecuteSqlRaw")),
            &format!("10 {}", gap("unresolved_call: nothing shows what SqlQuery means")),
            &format!("12 {}", runs("SqlQuery")),
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn a_method_of_an_unknown_base_class_can_be_meant() {
    // The argument is unknown. Only without a base class nothing else can fit.
    let code = "class A { void M(Known k, Lost l) { k.Save(Some.Make()); l.Save(Some.Make()); } }";
    let own = "class Known { public void Save(int id) { } }
class Lost : Middle { public void Save(int id) { } }
class Middle : Some.Base { }";
    expect(
        &[("s/A.cs", code), ("s/Own.cs", own), SHOP],
        &[
            "1 Shop/A.M(Known,Lost) ? unresolved_call: nothing shows what Save means",
            "1 Shop/A.M(Known,Lost) CALLS s:Shop/Known.Save(System.Int32)",
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn conditions_and_await_call_what_they_need() {
    let own = "using System.Runtime.CompilerServices;
class Flag { public static implicit operator bool(Flag f) => true; }
class Job { public Waiter GetAwaiter() => null; }
class Waiter : INotifyCompletion { public bool IsCompleted => true; public void GetResult() { } public void OnCompleted(System.Action a) { } }";
    let code = "class A { Flag f;
void If() { if (f) { } }
int Choose() => f ? 1 : 2;
void Loop() { while (!f && f) { } }
async void Wait() { await new Job(); }
}";
    let flag = "Shop/Flag.op_Implicit(Flag)~System.Boolean";
    expect(
        &[("s/A.cs", code), ("s/Own.cs", own), SHOP],
        &[
            &format!("2 Shop/A.If CALLS s:{flag}"),
            &format!("3 Shop/A.Choose CALLS s:{flag}"),
            &format!("4 Shop/A.Loop CALLS s:{flag}"),
            "5 Shop/A.Wait CALLS s:Shop/Job.#ctor",
            "5 Shop/A.Wait CALLS s:Shop/Job.GetAwaiter",
            "5 Shop/A.Wait CALLS s:Shop/Waiter.GetResult",
            "5 Shop/A.Wait CALLS s:Shop/Waiter.IsCompleted",
        ],
    );
}

/// Names of the definitions of the first file whose hash differs after an edit of any file,
/// and `*` for the rest of the first file.
fn changed(files: &[(&str, &str)], from: &str, to: &str) -> Vec<String> {
    let edited: Vec<_> = files
        .iter()
        .map(|(path, text)| (*path, text.replace(from, to)))
        .collect();
    let edited: Vec<_> = edited.iter().map(|(p, t)| (*p, t.as_str())).collect();
    assert_ne!(files, edited, "{from}");
    let (before, after) = (&analyze(files)[0], &analyze(&edited)[0]);
    assert_eq!(before.definitions.len(), after.definitions.len());
    let mut names = Vec::new();
    for (a, b) in before.definitions.iter().zip(&after.definitions) {
        assert!(a.content.is_some() && a.name == b.name, "{}", a.name);
        if a.content != b.content {
            names.push(a.name.clone());
        }
    }
    if before.surroundings != after.surroundings {
        names.push("*".into());
    }
    names
}

#[test]
#[ignore = "needs the .NET worker"]
fn hashes_tell_which_member_of_a_file_changed() {
    let code = "using System;
class A
{
    const string Proc = \"dbo.One\";
    int Plain { get; set; }
    object field = Make();
    static object Make() => null;
    // why
    void Save(int id)
    {
        Console.WriteLine(\"a  b\");
#if DEBUG
        Console.WriteLine(1);
#endif
    }
}
";
    let files = [("s/A.cs", code), SHOP];
    let none: [&str; 0] = [];
    let to = |from: &str, to: &str| changed(&files, from, to);
    assert_eq!(to("// why", "/// <summary>because</summary>"), none);
    assert_eq!(to("    ", "\t"), none);
    assert_eq!(to("\n", "\r\n"), none);
    assert_eq!(to("    // why", "#region x\n#endregion"), none);
    assert_eq!(to("a  b", "a b"), ["A.Save(System.Int32)"]);
    // Code for other symbols is compiled somewhere.
    assert_eq!(to("WriteLine(1)", "WriteLine(2)"), ["A.Save(System.Int32)"]);
    assert_eq!(to("=> null", "=> 1"), ["A.Make"]);
    assert_eq!(to("= Make()", "= Make() ?? 1"), ["A.field"]);
    for outside in ["dbo.One", "Plain", "using System;"] {
        let other = outside
            .replace("dbo.One", "dbo.Two")
            .replace("Plain", "Other");
        let other = other.replace("using System;", "using System; using System.IO;");
        assert_eq!(to(outside, &other), ["*"], "{outside}");
    }
    assert_eq!(to("class A\n", "class A : IDisposable\n"), ["*"]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn the_hash_of_a_project_has_all_files_that_it_imports() {
    let import = "<Project Sdk=\"Microsoft.NET.Sdk\"><Import Project=\"../more.props\" Condition=\"'$(Configuration)' == 'Debug'\"/><!-- x --></Project>";
    let props = "<Project><PropertyGroup><One>1</One></PropertyGroup></Project>";
    let files = [
        ("s/a/A.csproj", import),
        ("s/Directory.Build.props", props),
        (
            "s/more.props",
            "<Project><PropertyGroup><Two>2</Two></PropertyGroup></Project>",
        ),
        (
            "s/other.props",
            "<Project><PropertyGroup><Three>3</Three></PropertyGroup></Project>",
        ),
    ];
    let none: [&str; 0] = [];
    let to = |from: &str, to: &str| {
        // Nothing but the project defines something here, so only its hash counts.
        let mut names = changed(&files, from, to);
        names.retain(|name| name != "*");
        names
    };
    assert_eq!(to("<One>1", "<One>5"), ["a/A.csproj"]);
    assert_eq!(to("<Two>2", "<Two>5"), ["a/A.csproj"]);
    assert_eq!(
        to("Microsoft.NET.Sdk", "Microsoft.NET.Sdk.Web"),
        ["a/A.csproj"]
    );
    assert_eq!(to("<Three>3", "<Three>5"), none);
    assert_eq!(to("<!-- x -->", "\n  <!-- y -->\n"), none);
}

/// .NET 9 and 10 have members with the names of these. Projects for an older .NET mean their
/// own, and a newer .NET inside of the worker must not change what is found.
#[test]
#[ignore = "needs the .NET worker"]
fn the_net_of_the_worker_does_not_change_the_results() {
    let own = "using System; using System.Collections.Generic;
namespace My {
public static class Extensions {
  public static IEnumerable<T> Shuffle<T>(this IEnumerable<T> all) => all;
  public static IEnumerable<T> Index<T>(this IEnumerable<T> all) => all;
  public static void TrimExcess(this Queue<int> queue, int size) { }
}
public class Lock { public void Take() { } } }";
    let code =
        "using System.Collections.Generic; using System.Linq; using System.Threading; using My;
class A {
  void Extend(List<int> list) { list.Shuffle().ToList(); list.Index(); }
  void Instance(Queue<int> queue) => queue.TrimExcess(3);
  void Type(Lock l) => l.Take();
}";
    let ids = "System.Collections.Generic.IEnumerable{``0}";
    for framework in ["net48", "net8.0", "net10.0"] {
        let project = format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>{framework}</TargetFramework></PropertyGroup></Project>");
        expect(
            &[("s/A.cs", code), ("s/My.cs", own), ("s/A.csproj", &project)],
            &[
                &format!("3 A/A.Extend(System.Collections.Generic.List{{System.Int32}}) CALLS s:A/My.Extensions.Index``1({ids})"),
                &format!("3 A/A.Extend(System.Collections.Generic.List{{System.Int32}}) CALLS s:A/My.Extensions.Shuffle``1({ids})"),
                "4 A/A.Instance(System.Collections.Generic.Queue{System.Int32}) CALLS s:A/My.Extensions.TrimExcess(System.Collections.Generic.Queue{System.Int32},System.Int32)",
                "5 A/A.Type(My.Lock) CALLS s:A/My.Lock.Take",
            ],
        );
    }
}

/// Only a library that the worker itself needs may stop the scan. Those of the user can be
/// missing or damaged in every way.
#[test]
#[ignore = "needs the .NET worker"]
fn damaged_libraries_of_a_project_only_affect_its_calls() {
    use std::{env, fs, path::Path};
    let folder = env::temp_dir().join(format!("nex-damaged-{}", std::process::id()));
    fs::create_dir(&folder).unwrap();
    let installed = env::var_os(CSHARP_VARIABLE).unwrap();
    let real = fs::read(Path::new(&installed).with_file_name("nex-csharp-worker.dll")).unwrap();
    let mut damaged = vec![Vec::new(), b"not a library".to_vec()];
    for part in 1..20 {
        let at = real.len() * part / 20;
        damaged.push(real[..at].to_vec());
        let mut hole = real.clone();
        hole[at - 2000..at].fill(0xAB);
        damaged.push(hole);
    }
    let mut units = Vec::new();
    // The last two are missing and a folder.
    for i in 0..damaged.len() + 2 {
        let library = folder.join(format!("L{i}.dll"));
        match damaged.get(i) {
            Some(bytes) => fs::write(&library, bytes).unwrap(),
            None if i == damaged.len() => {}
            None => fs::create_dir(&library).unwrap(),
        }
        let code = format!(
            "class C{i} : Nex.CSharp.Glob {{ void F() {{ new Nex.CSharp.Glob(null).IsMatch(null); G(); }} void G() {{ }} }}"
        );
        for (path, text) in [
            (
                folder.join(format!("P{i}/P{i}.csproj")),
                project(&hint(&format!("../L{i}.dll"))),
            ),
            (folder.join(format!("P{i}/C{i}.cs")), code),
            (library, String::new()),
        ] {
            let file = path.strip_prefix(&folder).unwrap().to_str().unwrap();
            units.push(Unit {
                source: "s".into(),
                file: file.replace('\\', "/"),
                path: Some(path),
                text,
                ..Unit::default()
            });
        }
    }
    let results = worker().analyze(&units);
    fs::remove_dir_all(&folder).unwrap();
    for (unit, result) in units.iter().zip(&results.unwrap()) {
        if unit.file.ends_with(".cs") {
            let own = result.references.iter().any(|r| r.name.contains(".G"));
            assert!(own, "{}: {:?}", unit.file, describe(result));
        }
    }
}

fn declare(r#type: &str, methods: &[&str], sql_argument: u8) -> SqlCall {
    SqlCall {
        r#type: r#type.into(),
        methods: methods.iter().map(|m| (*m).to_owned()).collect(),
        sql_argument,
    }
}

/// What every body gives at line 2, each in a project of its own. `more` is another file.
fn declared(more: &str, calls: &[SqlCall], cases: &[(&str, &str, &[&str])]) {
    let files: Vec<_> = (0..)
        .zip(cases)
        .map(|(i, (using, body, _))| {
            let code = format!("{using} class A {{ void M(string p, int id) {{\n{body}\n}} }}")
                .replace("List<", "System.Collections.Generic.List<");
            (format!("s{i}"), code)
        })
        .collect();
    let paths: Vec<_> = files
        .iter()
        .map(|(s, _)| ["A.cs", "Shop.csproj", "More.cs"].map(|file| format!("{s}/{file}")))
        .collect();
    let all: Vec<_> = files
        .iter()
        .zip(&paths)
        .flat_map(|((_, code), [a, b, c])| [(&**a, &**code), (&**b, SHOP.1), (&**c, more)])
        .collect();
    let results = analyze_with(&all, calls);
    for (i, (using, body, expected)) in cases.iter().enumerate() {
        let found = describe(&results[3 * i]);
        let found: Vec<_> = found
            .iter()
            // A type that is not here stays a gap of its own when other names are unknown too.
            .filter(|line| !line.contains("? unresolved_call: "))
            .map(|line| line.replace("2 Shop/A.M(System.String,System.Int32) ", ""))
            .map(|line| line.replace(&format!("s{i}:"), ""))
            .collect();
        assert_eq!(found, *expected, "{using} {body}");
    }
}

/// Not declared, but the text shows that it is SQL.
const UNDECLARED: &str =
    "? unsupported_database_call: RunSql gets SQL, but its code is not analyzed";
const SELECT: &str = "sqlserver \"SELECT 1\" [2]";
const NO_TEXT: &str = "? dynamic_sql: nothing shows the text that RunSql gets";
const DYNAMIC: &str = "? dynamic_sql: the text of RunSql is not constant";
const PART: &str = "? dynamic_sql: only parts of the text of RunSql are constant";

#[test]
#[ignore = "needs the .NET worker"]
fn declared_methods_of_a_missing_library_run_sql() {
    let simple = [declare("DbHelper", &["RunSql", "LoadTable"], 0)];
    declared(
        "class Other { public static void RunSql(string s) { } }",
        &simple,
        &[
            ("", "DbHelper.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "Data.DbHelper.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "global::Data.DbHelper.RunSql(\"SELECT 1\", id);", &[SELECT]),
            ("", "DbHelper.LoadTable<int>(\"SELECT 1\");", &[SELECT]),
            ("", "new DbHelper().RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "DbHelper h = null; h?.RunSql(\"SELECT 1\");", &[SELECT]),
            ("using H = Data.DbHelper;", "H.RunSql(\"SELECT 1\");", &[SELECT]),
            ("using static Data.DbHelper;", "RunSql(\"SELECT 1\");", &[SELECT]),
            ("class B : DbHelper { }", "B.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "DbHelper? h = null; h.RunSql(\"SELECT 1\"); h!.RunSql(\"SELECT 1\");", &[SELECT, SELECT]),
            ("", "DbHelper? h = null; h?.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "void F<T>(T h) where T : DbHelper { h.RunSql(\"SELECT 1\"); }", &[SELECT]),
            // Only a name runs that procedure, which the analyzer for SQL decides.
            ("", "DbHelper.RunSql(\"dbo.SaveOrder\");", &["sqlserver \"dbo.SaveOrder\" [2]"]),
            ("", "var s = \"SELECT \" + 1; DbHelper.RunSql(s);", &[SELECT]),
            // What cannot be known is never silent.
            ("", "DbHelper.RunSql(p);", &[DYNAMIC]),
            ("", "DbHelper.RunSql($\"SELECT {id}\");", &[PART, "sqlserver \"SELECT \\u{fdd1}\" [2]"]),
            ("", "DbHelper.RunSql(Names.Get());", &[DYNAMIC]),
            ("", "DbHelper.RunSql(sql: \"SELECT 1\");", &[NO_TEXT]),
            ("", "DbHelper.RunSql();", &[NO_TEXT]),
            (
                "",
                "DbHelper.RunSql(id, \"SELECT 1\");",
                &["? unsupported_database_call: RunSql is declared to run SQL, but the declared argument is no text here"],
            ),
            (
                "",
                "DbHelper.RunSql(id, Names.Get());",
                &["? unsupported_database_call: RunSql is declared to run SQL, but the declared argument is no text here"],
            ),
            ("", "var h = new DbHelper(); h.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "foreach (var h in new List<DbHelper>()) h.RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "List<DbHelper> h = null; h[0].RunSql(\"SELECT 1\");", &[SELECT]),
            ("", "((DbHelper)p).RunSql(\"SELECT 1\");", &[SELECT]),
            // Other classes, other methods and other values with that name.
            ("using DbHelper = Other.Tool;", "DbHelper.RunSql(\"SELECT 1\");", &[UNDECLARED]),
            ("", "Other.RunSql(\"SELECT 1\");", &["CALLS Shop/Other.RunSql(System.String)"]),
            ("", "Unknown.RunSql(\"SELECT 1\");", &[UNDECLARED]),
            // `Other` has that method too, so this one is an `unresolved_call`.
            ("", "Unknown.DbHelper2.RunSql(\"SELECT 1\");", &[]),
            ("", "DbHelper.Other(p); DbHelper.runsql(p);", &[]),
            ("", "void RunSql(string s) { } RunSql(\"SELECT 1\");", &[]),
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_namespaces_tell_equal_names_apart() {
    declared(
        "",
        &[declare("Shop.Data.DbHelper", &["RunSql"], 0)],
        &[
            (
                "using Shop.Data;",
                "DbHelper.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            ("", "Shop.Data.DbHelper.RunSql(\"SELECT 1\");", &[SELECT]),
            (
                "",
                "Shop.Data.DbHelper h = null; h.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using H = Shop.Data.DbHelper;",
                "H.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using Shop.Data; class B : DbHelper { }",
                "B.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using D = Shop.Data;",
                "D.DbHelper.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using D = Shop.Data;",
                "D::DbHelper.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using D = Shop;",
                "D.Data.DbHelper.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using D = Shop.Data;",
                "D.DbHelper h = null; h.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "global using D = Shop.Data;",
                "D.DbHelper.RunSql(\"SELECT 1\");",
                &[SELECT],
            ),
            (
                "using Shop.Data; using DbHelper = Other.DbHelper;",
                "DbHelper.RunSql(\"SELECT 1\"); DbHelper h = null; h.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
            (
                "using D = Other.Data;",
                "D.DbHelper.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
            (
                "using Other.Data;",
                "DbHelper.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
            ("", "DbHelper.RunSql(\"SELECT 1\");", &[UNDECLARED]),
            (
                "",
                "Other.Data.DbHelper.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
            (
                "using Shop;",
                "Data.DbHelper.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
            (
                "using Shop;",
                "global::Data.DbHelper.RunSql(\"SELECT 1\");",
                &[UNDECLARED],
            ),
        ],
    );
    // The namespace around the code, and an import for the whole project.
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    let results = analyze_with(
        &[
            (
                "s/A.cs",
                "namespace Shop.Orders { class A { void M() {\nData.DbHelper.RunSql(\"SELECT 1\");\n} } }",
            ),
            ("s/B.cs", "class B { void M() {\nDbHelper.RunSql(\"SELECT 1\");\n} }"),
            ("s/Usings.cs", "global using Shop.Data;"),
            SHOP,
        ],
        &calls,
    );
    let sql = "2 Shop/Shop.Orders.A.M sqlserver \"SELECT 1\" [2]".to_owned();
    assert!(describe(&results[0]).contains(&sql));
    let sql = "2 Shop/B.M sqlserver \"SELECT 1\" [2]".to_owned();
    assert!(describe(&results[1]).contains(&sql));
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_methods_of_the_sources_run_sql_and_are_called() {
    let helper = "using System.Data.SqlClient;
namespace Shop.Data {
public class Base { public void Inherited(string s) { } public virtual void Changed(string s) { } }
public class DbHelper : Base {
public static void RunSql(string sql) { }
public static void RunSql(SqlConnection c, string sql) { }
public static void RunSql(SqlCommand c) { }
public static void RunSql(int timeout, string sql = \"\") { }
public static void Fill(object target, string sql, params object[] values) { }
public static void Batch(params string[] sql) { }
public override void Changed(string s) { }
}
public class OrderHelper : DbHelper { public override void Changed(string s) { } }
public interface IWorker { void Do(string s); }
public class Worker : IWorker { public void Do(string s) { } public void Other(string s) { } }
public static class Extensions { public static void Go(this SqlConnection c, string sql) { } }
}
namespace Other { public class DbHelper { public static void RunSql(string sql) { } } }";
    let calls = |name: &str| format!("CALLS Shop/Shop.Data.{name}");
    let run = calls("DbHelper.RunSql(System.String)");
    let on = calls("DbHelper.RunSql(System.Data.SqlClient.SqlConnection,System.String)");
    let command = calls("DbHelper.RunSql(System.Data.SqlClient.SqlCommand)");
    let fill = calls("DbHelper.Fill(System.Object,System.String,System.Object[])");
    let batch = calls("DbHelper.Batch(System.String[])");
    let inherited = calls("Base.Inherited(System.String)");
    let changed = calls("OrderHelper.Changed(System.String)");
    let go = calls("Extensions.Go(System.Data.SqlClient.SqlConnection,System.String)");
    let using = "using Shop.Data; using System.Data.SqlClient;";
    declared(
        helper,
        &[
            declare("Shop.Data.DbHelper", &["RunSql", "Batch", "Inherited", "Changed"], 0),
            declare("DbHelper", &["Fill"], 1),
            declare("Extensions", &["Go"], 1),
            declare("Shop.Data.IWorker", &["Do", "Other"], 0),
        ],
        &[
            (using, "DbHelper.RunSql(\"SELECT 1\");", &[&run, SELECT]),
            (using, "OrderHelper.RunSql(\"SELECT 1\");", &[&run, SELECT]),
            (using, "DbHelper.RunSql(sql: \"SELECT 1\");", &[&run, SELECT]),
            (using, "DbHelper.Fill(sql: \"SELECT 1\", target: p);", &[&fill, SELECT]),
            (using, "DbHelper.Fill(p, \"SELECT 1\", 1, 2, \"x\");", &[&fill, SELECT]),
            (using, "DbHelper.Fill(p, p, \"SELECT 1\");", &["? dynamic_sql: the text of Fill is not constant", &fill]),
            // Only the declared argument of a list counts.
            (using, "DbHelper.Batch(\"SELECT 1\", \"x\");", &[&batch, SELECT]),
            (using, "DbHelper.Batch(new[] { \"SELECT 1\" });", &["? dynamic_sql: the text of Batch is not constant", &batch]),
            (using, "DbHelper.Batch();", &["? dynamic_sql: nothing shows the text that Batch gets", &batch]),
            // Another form of the method: its command has the text, or another argument.
            (using, "DbHelper.RunSql(new SqlCommand(\"SELECT 1\"));", &[&command, SELECT]),
            (
                using,
                "DbHelper.RunSql(new SqlConnection(), \"SELECT 1\");",
                &["? unsupported_database_call: RunSql is declared to run SQL, but the declared argument is no text here", &on],
            ),
            (using, "DbHelper h = null; h.Inherited(\"SELECT 1\");", &[&inherited, SELECT]),
            (using, "Base h = null; h.Inherited(\"SELECT 1\");", &[&inherited]),
            (using, "OrderHelper h = null; h.Changed(\"SELECT 1\");", &[&changed, SELECT]),
            (using, "new SqlConnection().Go(\"SELECT 1\");", &[&go, SELECT]),
            (using, "Extensions.Go(new SqlConnection(), \"SELECT 1\");", &[&go, SELECT]),
            (using, "Worker w = null; w.Do(\"SELECT 1\");", &["CALLS Shop/Shop.Data.Worker.Do(System.String)", SELECT]),
            (using, "Worker w = null; w.Other(\"SELECT 1\");", &["CALLS Shop/Shop.Data.Worker.Other(System.String)"]),
            ("using Other;", "DbHelper.RunSql(\"SELECT 1\");", &["CALLS Shop/Other.DbHelper.RunSql(System.String)"]),
        ],
    );
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_sql_keeps_its_lines_and_nothing_changes_without_a_declaration() {
    let files = [
        (
            "s/A.cs",
            "class A { void M() {\nDbHelper.RunSql(\n@\"SELECT Id\nFROM dbo.Orders\nWHERE Id = @Id\", 1);\nDbHelper.ExecuteScalar(\"SELECT 1\");\n} }",
        ),
        SHOP,
    ];
    let builtin = "6 Shop/A.M ? unsupported_database_call: ExecuteScalar runs SQL in code that is not analyzed";
    let gap =
        "2 Shop/A.M ? unsupported_database_call: RunSql gets SQL, but its code is not analyzed";
    assert_eq!(describe(&analyze(&files)[0]), [gap, builtin]);
    let other = [declare("Other", &["RunSql", "ExecuteScalar"], 0)];
    assert_eq!(describe(&analyze_with(&files, &other)[0]), [gap, builtin]);
    let calls = [declare("DbHelper", &["RunSql", "ExecuteScalar"], 0)];
    let results = analyze_with(&files, &calls);
    assert_eq!(
        describe(&results[0]),
        [
            "3 Shop/A.M sqlserver \"SELECT Id\\nFROM dbo.Orders\\nWHERE Id = @Id\" [3, 4, 5]",
            "6 Shop/A.M sqlserver \"SELECT 1\" [6]",
        ]
    );
    assert_eq!(results[0].fragments[0].parameters, "@name");
}

/// Runs each body as `void M(bool b, string p)` in a project of its own.
fn sql_of(cases: &[(&str, &[&str])]) {
    let code: Vec<_> = cases.iter().map(|c| with_connection(c.0)).collect();
    let paths: Vec<_> = (0..cases.len())
        .map(|i| (format!("s{i}/A.cs"), format!("s{i}/Shop.csproj")))
        .collect();
    let files = paths.iter().zip(&code).flat_map(|((file, project), code)| {
        [(file.as_str(), code.as_str()), (project.as_str(), SHOP.1)]
    });
    let results = analyze(&files.collect::<Vec<_>>());
    for (i, (body, expected)) in cases.iter().enumerate() {
        let owner = "Shop/A.M(System.Boolean,System.String) ";
        let found: Vec<_> = describe(&results[2 * i])
            .iter()
            .map(|line| {
                line.replace(owner, "")
                    .replace("\\u{fdd0}", "?")
                    .replace("\\u{fdd1}", "#")
            })
            .collect();
        assert_eq!(found, *expected, "{body}");
    }
}

const PARTS: &str = "? dynamic_sql: only parts of the text of SqlCommand are constant";

#[test]
#[ignore = "needs the .NET worker"]
fn sql_that_a_method_puts_together() {
    let parts = |line: u32| format!("{line} {PARTS}");
    let (three, four, five) = (parts(3), parts(4), parts(5));
    sql_of(&[
        (
            "var sql = \"SELECT Id FROM dbo.Orders\";
sql += \" WHERE Status = 1\";
new SqlCommand(sql, c);",
            &["3 sqlserver \"SELECT Id FROM dbo.Orders\\nWHERE Status = 1\" [3, 4]"],
        ),
        (
            "var call = \"EXEC dbo.SaveOrder '\" + p + \"'\";
new SqlCommand(call, c);",
            &["3 sqlserver \"EXEC dbo.SaveOrder '?'\" [3]", &four],
        ),
        (
            "var query = string.Format(\"SELECT Id FROM dbo.Orders WHERE Id = {0} AND X = '{{{1}}}'\", p, 5);
new SqlCommand(query, c);",
            &["3 sqlserver \"SELECT Id FROM dbo.Orders WHERE Id = ? AND X = '{5}'\" [3]", &four],
        ),
        (
            "new SqlCommand($\"SELECT * FROM dbo.Orders_{p}\", c);",
            &[&three, "3 sqlserver \"SELECT * FROM dbo.Orders_?\" [3]"],
        ),
        // Only what was written before the command.
        (
            "string sql; sql = \"SELECT 1\"; new SqlCommand(sql, c); sql = \"SELECT 2\"; new SqlCommand(sql, c);",
            &["3 sqlserver \"SELECT 1\" [3]", "3 sqlserver \"SELECT 2\" [3]"],
        ),
        // Each way through a branch.
        (
            "var s = \"SELECT * FROM dbo.a\";
if (b) s = \"SELECT * FROM dbo.b\";
new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT * FROM dbo.a\" [3]", "4 sqlserver \"SELECT * FROM dbo.b\" [4]"],
        ),
        (
            "new SqlCommand(b ? \"dbo.a\" : \"dbo.b\", c);",
            &["3 sqlserver \"dbo.a\" [3]", "3 sqlserver \"dbo.b\" [3]"],
        ),
        (
            "string s = \"SELECT 1\"; try { s = \"SELECT 2\"; c.Open(); s = \"SELECT 3\"; } catch { new SqlCommand(s, c); }",
            &[ "3 sqlserver \"SELECT 1\" [3]", "3 sqlserver \"SELECT 2\" [3]", "3 sqlserver \"SELECT 3\" [3]"],
        ),
        // What others can change is not known.
        (
            "var s = \"SELECT 1\"; Some.Change(ref s); s += \" FROM dbo.a\"; new SqlCommand(s, c);",
            &["3 ? dynamic_sql: the text of SqlCommand is not constant"],
        ),
        (
            "var s = \"SELECT 1\"; System.Action f = () => s = p; f(); new SqlCommand(s, c);",
            &["3 ? dynamic_sql: the text of SqlCommand is not constant"],
        ),
        (
            "p += \" FROM dbo.a\"; new SqlCommand(\"SELECT 1\" + p, c);",
            &[&three, "3 sqlserver \"SELECT 1? FROM dbo.a\" [3]"],
        ),
        // Several statements, with the line of each.
        (
            "var s = \"DELETE FROM dbo.a; \" +
  \"DELETE FROM dbo.b WHERE x = \" + p;
new SqlCommand(s, c);",
            &["3 sqlserver \"DELETE FROM dbo.a;\\nDELETE FROM dbo.b WHERE x = ?\" [3, 4]", &five],
        ),
        // Without a space between them, or in the middle of a quoted text.
        (
            "var s = \"DELETE FROM dbo.a;\";
s += \"DELETE FROM dbo.b\";
new SqlCommand(s, c);",
            &["3 sqlserver \"DELETE FROM dbo.a;\\nDELETE FROM dbo.b\" [3, 4]"],
        ),
        (
            "var s = \"SELECT * FROM dbo.a,\";
s += \"dbo.b WHERE x IN (\";
s += \"SELECT x FROM dbo.c)\";
new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT * FROM dbo.a,\\ndbo.b WHERE x IN (\\nSELECT x FROM dbo.c)\" [3, 4, 5]"],
        ),
        (
            "var s = \"SELECT * FROM dbo.a WHERE n = '\" + p;
s += \"' AND x IN (SELECT x FROM dbo.b)\";
new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT * FROM dbo.a WHERE n = '?'\\nAND x IN (SELECT x FROM dbo.b)\" [3, 4]", &five],
        ),
        (
            "var s = \"SELECT * FROM dbo.a WHERE n = '\" + p;
s += @\"' AND x = 1
AND y IN (SELECT y FROM dbo.b)\";
new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT * FROM dbo.a WHERE n = '?'\\nAND x = 1\\nAND y IN (SELECT y FROM dbo.b)\" [3, 4, 5]", &parts(6)],
        ),
        // The value of the caller is still possible.
        (
            "if (p == null) p = \"SELECT 1\";
new SqlCommand(p, c);",
            &["3 sqlserver \"SELECT 1\" [3]", &four],
        ),
        (
            "while (b) { if (c == null) p = \"SELECT 1\"; new SqlCommand(p, c); }",
            &[&three, "3 sqlserver \"SELECT 1\" [3]"],
        ),
        (
            "try { p = \"SELECT 1\"; } catch { } new SqlCommand(p, c);",
            &[&three, "3 sqlserver \"SELECT 1\" [3]"],
        ),
        (
            "System.Action<string> f = z => { if (z == null) z = \"SELECT 1\"; new SqlCommand(z, c); };",
            &[&three, "3 sqlserver \"SELECT 1\" [3]"],
        ),
        (
            "if (b) p = \"SELECT 1\"; else p = \"SELECT 2\"; new SqlCommand(p, c);",
            &["3 sqlserver \"SELECT 1\" [3]", "3 sqlserver \"SELECT 2\" [3]"],
        ),
        // The text gets the name of an enum value, not its number.
        (
            "new SqlCommand(string.Format(\"SELECT * FROM dbo.a{0}\", System.DayOfWeek.Monday), c);",
            &[&three, "3 sqlserver \"SELECT * FROM dbo.a?\" [3]"],
        ),
        (
            "new SqlCommand(\"SELECT * FROM dbo.a\" + System.DayOfWeek.Monday, c);",
            &[&three, "3 sqlserver \"SELECT * FROM dbo.a?\" [3]"],
        ),
        // The first argument may be the format or a culture.
        (
            "new SqlCommand(string.Format(Missing.Sql, \"SELECT * FROM dbo.a\", p), c);",
            &["3 ? dynamic_sql: the text of SqlCommand is not constant"],
        ),
        (
            "new SqlCommand(string.Format(null, Missing.Sql), c);",
            &["3 ? dynamic_sql: the text of SqlCommand is not constant"],
        ),
        (
            "System.DayOfWeek d = 0; new SqlCommand(\"SELECT * FROM dbo.T\" + d, c);",
            &["3 ? dynamic_sql: only parts of the text of SqlCommand are constant", "3 sqlserver \"SELECT * FROM dbo.T?\" [3]"],
        ),
        (
            "new SqlCommand(string.Format(null, \"SELECT {0}\", 1), c);",
            &["3 sqlserver \"SELECT 1\" [3]"],
        ),
        (
            "new SqlCommand(\"SELECT * FROM dbo.a\" + System.Environment.NewLine + \"WHERE x = 1\", c);",
            &["3 sqlserver \"SELECT * FROM dbo.a\\nWHERE x = 1\" [3, 3]"],
        ),
        // The first argument runs before the second one.
        (
            "var s = \"SELECT 1\"; string.Concat(s += \", 2\", new SqlCommand(s, c));",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        // The same text in another form.
        (
            "string s = \"SELECT 1\"; new SqlCommand(s!, c); new SqlCommand((string)s, c); new SqlCommand(s as string, c);",
            &["3 sqlserver \"SELECT 1\" [3]", "3 sqlserver \"SELECT 1\" [3]", "3 sqlserver \"SELECT 1\" [3]"],
        ),
        (
            "string s = \"SELECT 1\"; s += \", 2\"; new SqlCommand(s!, c); new SqlCommand((string)s, c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]", "3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        (
            "object o = p; new SqlCommand(\"SELECT 1 \" + (string)o, c);",
            &[&three, "3 sqlserver \"SELECT 1 ?\" [3]"],
        ),
        // A number brings no clause, also as text. A format can.
        (
            "int n = p.Length; long? m = n; new SqlCommand(\"UPDATE a SET x = @x\" + n + \" WHERE i = @i\" + m + n.ToString(), c);",
            &[&three, "3 sqlserver \"UPDATE a SET x = @x# WHERE i = @i#\" [3]"],
        ),
        (
            "new SqlCommand($\"SELECT {p.Length} {p.Length:N0} {p.Length.ToString(p)} {System.DayOfWeek.Monday} {b}\", c);",
            &[&three, "3 sqlserver \"SELECT # ? ? ? ?\" [3]"],
        ),
        // Next to another unknown part it is no number.
        (
            "new SqlCommand(\"SELECT 1 WHERE 1 = 1\" + p.Length + p + \" AND x = \" + p + p.Length, c);",
            &[&three, "3 sqlserver \"SELECT 1 WHERE 1 = 1? AND x = ?\" [3]"],
        ),
        // The left side is read before the right one runs.
        (
            "var s = \"SELECT 1\"; s += (s = \", 2\"); new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; s = s + (s = \", 2\"); new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; new SqlCommand(s + (s = \", 2\"), c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; s += (s = b ? \", 2\" : \", 3\"); new SqlCommand(s, c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]", "3 sqlserver \"SELECT 1, 3\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; string t = s = s + \", 2\"; new SqlCommand(t, c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; new SqlCommand(s = s + \", 2\", c);",
            &["3 sqlserver \"SELECT 1, 2\" [3]"],
        ),
        // What it is in between is not followed.
        (
            "var s = \"SELECT 1\"; s = (s = \"SELECT 2\") + s; new SqlCommand(s, c);",
            &[&three, "3 sqlserver \"SELECT 2?\" [3]"],
        ),
        (
            "var s = \"SELECT 1\"; s += b ? (s = \", 2\") : (s = \", 3\"); new SqlCommand(s, c);",
            &["3 ? dynamic_sql: the text of SqlCommand is not constant"],
        ),
    ]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn sql_with_too_many_forms_is_a_gap() {
    let bodies = [
        "var s = \"SELECT * FROM dbo.a WHERE 1 = 1\"; while (b) s += \" OR x = 1\"; new SqlCommand(s, c);".to_owned(),
        format!(
            "var s = \"SELECT * FROM dbo.a WHERE 1 = 1\"; {} new SqlCommand(s, c);",
            (0..6).map(|i| format!("if (b) s += \" AND x{i} = 1\";")).collect::<String>(),
        ),
    ];
    for body in bodies {
        let result = &analyze(&[("s/A.cs", &with_connection(&body)), SHOP])[0];
        assert_eq!(result.fragments.len(), 16, "{body}");
        let findings: Vec<_> = result
            .findings
            .iter()
            .map(|f| (&*f.code, &*f.detail))
            .collect();
        let detail = "the text of SqlCommand has too many forms; only some are analyzed";
        assert_eq!(findings, [("dynamic_sql", detail)], "{body}");
    }
}

/// Every kind of code that can hold a command, also code with names that are unknown.
#[test]
#[ignore = "needs the .NET worker"]
fn sql_is_put_together_in_every_kind_of_code() {
    let code = "using System; using System.Collections.Generic; using System.Data.SqlClient; using System.Threading.Tasks;
class B { public B(object o) { } }
class P(string x) : B(new SqlCommand(\"SELECT 3\" + x)) { }
class A : B {
  string x; SqlConnection c;
  SqlCommand field = new SqlCommand(\"SELECT 6 \" + Get());
  SqlCommand Auto { get; } = new SqlCommand(\"SELECT 7 \" + Get());
  SqlCommand Short => new SqlCommand(\"SELECT 8 \" + x, c);
  SqlCommand Full { get { var s = \"SELECT 9 \"; s += x; return new SqlCommand(s, c); } set { } }
  Func<string, SqlCommand> lambda = y => { var s = \"SELECT 10 \"; s += y; return new SqlCommand(s); };
  A(string y) : base(new SqlCommand(\"SELECT 11 \" + y)) { }
  ~A() { var s = \"SELECT 12 \"; s += x; new SqlCommand(s); }
  static string Get() => null;
  public static SqlCommand operator +(A a, A b) => new SqlCommand(\"SELECT 14 \" + a.x);
  async Task T(int k) { var s = \"SELECT 15 \"; await Task.Yield(); s += k; new SqlCommand(s); }
  IEnumerable<int> I() { var s = \"SELECT 16 \"; s += x; yield return 1; new SqlCommand(s); }
  void Local() { void L(string z) { var s = \"SELECT 17 \"; s += z; new SqlCommand(s); } L(x); }
  void Nested() { Action a = () => { Action b = () => { var s = \"SELECT 18 \"; s += x; new SqlCommand(s); }; }; }
  void Switch(int k) { string s; switch (k) { case 1: s = \"SELECT 19\"; break; default: s = \"SELECT 190\"; break; } new SqlCommand(s); }
  void Goto() { var s = \"SELECT 20 \"; if (x == null) goto end; s += x; end: new SqlCommand(s); }
  void Using() { var s = \"SELECT 21 \"; s += x; using (var d = new SqlCommand(s, c)) { } lock (c) { } }
  void Broken() { var s = \"SELECT 22 \"; s += Missing.Thing(); s += new Nothing(); new SqlCommand(s); }
  void Out() { string s; if (Try(out s)) new SqlCommand(\"SELECT 23 \" + s); }
  bool Try(out string s) { s = \"\"; return new SqlCommand(\"SELECT 24 \" + x) != null; }
  void Pattern(object o) { if (o is string s) { new SqlCommand(\"SELECT 25 \" + s); } }
  void Each() { foreach (var s in new[] { x }) { new SqlCommand(\"SELECT 26 \" + s); } }
  void Default(string s = \"SELECT 27\") { new SqlCommand(s); }
}
";
    let top = "using System.Data.SqlClient;
var s = \"SELECT 2 \"; s += args[0]; new SqlCommand(s);
void F(string z) { var t = \"SELECT 3 \"; t += z; new SqlCommand(t); }
";
    let results = analyze(&[
        ("s/A.cs", code),
        SHOP,
        ("t/P.cs", top),
        ("t/T.csproj", SHOP.1),
    ]);
    let found = |result: &Analysis| -> Vec<u32> {
        assert!(result.findings.iter().all(|f| f.code != "analysis_failed"));
        let mut lines: Vec<_> = result.fragments.iter().map(|f| f.lines[0]).collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    };
    let expected = [
        3, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    ];
    assert_eq!(found(&results[0]), expected, "{:?}", results[0].findings);
    assert_eq!(found(&results[2]), [2, 3]);
}

/// The name of a missing type means what it means in the file that writes it.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_names_count_where_they_are_written() {
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    let run = "RunSql(\"SELECT 1\");";
    let member = |using: &str| {
        format!("{using} class Session {{ public DbHelper Field, Other; public DbHelper Property {{ get; set; }} public static DbHelper Make() => null; public static (DbHelper, int) Pair() => default; public static System.Collections.Generic.List<(DbHelper, int)> Pairs() => null; public static System.Collections.Generic.List<DbHelper> All() => null; public static void Out(out DbHelper h) => h = null; public static System.Func<DbHelper> Lazy() => null; }} class Base : DbHelper {{ protected DbHelper Own; }} interface IBase : DbHelper {{ }}")
    };
    let bodies = [
        format!("new Session().Field.{run}"),
        format!("Session s = null; s.Property.{run}"),
        format!("Session s = null; s?.Property.{run}"),
        format!("Session.Make().{run}"),
        format!("var h = Session.Make(); h.{run}"),
        format!("var s = new Session(); var h = s.Other; h.{run}"),
        format!("Base b = null; b.{run}"),
        format!("var (h, n) = Session.Pair(); h.{run}"),
        format!("foreach (var (h, n) in Session.Pairs()) h.{run}"),
        format!("var all = from h in Session.All() select h.{run}"),
        format!("var all = from n in new[] {{ 1 }} let h = Session.Make() select h.{run}"),
        format!("var all = from n in new[] {{ 1 }} join h in Session.All() on n equals 1 select h.{run}"),
        format!("Session.All().ForEach(h => h.{});", run.trim_end_matches(';')),
        format!("Session.Out(out var h); h.{run}"),
        format!("Session.Lazy()().{run}"),
        format!("IBase b = null; b.{run}"),
        format!("void F<T>(T b) where T : Base {{ b.{run} }}"),
    ];
    let mut cases = Vec::new();
    for body in &bodies {
        cases.push(("", "using Shop.Data;", body.clone(), true));
        cases.push(("using Shop.Data;", "using Other.Data;", body.clone(), false));
    }
    let count = cases.len();
    let mut files = Vec::new();
    for (i, (own, other, body, _)) in cases.iter().enumerate() {
        files.push((
            format!("s{i}/A.cs"),
            format!("using System.Linq; {own} class A {{ void M() {{\n{body}\n}} }}"),
        ));
        files.push((format!("s{i}/Session.cs"), member(other)));
        files.push((format!("s{i}/Shop.csproj"), SHOP.1.to_owned()));
    }
    let single = [
        // Inherited, without naming the object.
        (format!("class A : Base {{ void M() {{\n{run}\n}} }}"), "using Shop.Data;", true),
        (format!("using Shop.Data; class A : Base {{ void M() {{\nOwn.{run}\n}} }}"), "using Other.Data;", false),
        // The name already belongs to a class of the sources.
        (format!("using Shop.Data; namespace App {{ class DbHelper : Vendor.Missing {{ }} class A {{ void M() {{\nDbHelper.{run}\n}} }} }}"), "", false),
        (format!("using DbHelper = Shop.Data.DbHelper; namespace App {{ class DbHelper : Vendor.Missing {{ }} class A {{ void M() {{\nDbHelper.{run}\n}} }} }}"), "", false),
        // Another block has other directives.
        (format!("namespace P {{ using Shop.Data; }} namespace Q {{ using Other.Data; class A {{ void M() {{\nDbHelper.{run}\n}} }} }}"), "", false),
        (format!("namespace P {{ using static Shop.Data.DbHelper; }} namespace Q {{ class A {{ void M() {{\n{run}\n}} }} }}"), "", false),
        (format!("namespace Q {{ using Shop.Data; class A {{ void M() {{\nDbHelper.{run}\n}} }} }}"), "", true),
    ];
    for (i, (code, using, _)) in single.iter().enumerate() {
        files.push((format!("t{i}/A.cs"), code.clone()));
        files.push((format!("t{i}/Session.cs"), member(using)));
        files.push((format!("t{i}/Shop.csproj"), SHOP.1.to_owned()));
    }
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, &calls);
    let expected = cases.iter().map(|c| c.3).chain(single.iter().map(|c| c.2));
    for (i, is_sql) in expected.enumerate() {
        let texts: Vec<_> = results[3 * i].fragments.iter().map(|f| &*f.text).collect();
        let wanted: &[&str] = if is_sql { &["SELECT 1"] } else { &[] };
        assert_eq!(texts, wanted, "{} {}", i >= count, files[3 * i].1);
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_text_from_a_value_type_is_a_gap() {
    declared(
        "struct Text { public static implicit operator string(Text t) => null; }
static class Local { public static void RunSql(string s) { } }
interface IWorker { void Do(string s); } class Worker<T> : IWorker { public virtual void Do(string s) { } }",
        &[declare("Local", &["RunSql"], 0), declare("IWorker", &["Do"], 0)],
        &[
            ("", "void F(Missing? m) => Local.RunSql(m);", &[DYNAMIC, "CALLS Shop/Local.RunSql(System.String)"]),
            (
                "",
                "void F(Text t) => Local.RunSql(t);",
                &[DYNAMIC, "CALLS Shop/Local.RunSql(System.String)", "CALLS Shop/Text.op_Implicit(Text)~System.String"],
            ),
            ("", "Worker<int> w = null; w.Do(\"SELECT 1\");", &["CALLS Shop/Worker`1.Do(System.String)", SELECT]),
        ],
    );
}

/// `Lib` is not in the sources.
#[test]
#[ignore = "needs the .NET worker"]
fn sql_for_a_method_that_is_not_here_is_a_gap() {
    let gap = "3 Shop/A.M(System.Boolean,System.String) ? unsupported_database_call: Run gets SQL, but its code is not analyzed";
    let sql = [
        "SELECT Id FROM dbo.Orders",
        "select id from orders",
        "Select Id From Orders",
        "Select * from Orders",
        "SELECT a FROM dbo.x a WHERE a.i = 1",
        "SELECT 1",
        "SELECT @@VERSION",
        "SELECT dbo.Total(1)",
        " /* why */ -- how\\n (SELECT TOP 5 Id FROM Orders)",
        "SELECT Id FROM Orders WHERE Name = 'select the item'",
        "INSERT INTO Orders (Id) VALUES (1)",
        "INSERT Orders SELECT 1",
        "UPDATE Orders SET Id = 1",
        "DELETE FROM Orders",
        "DELETE o FROM dbo.Orders o",
        "DELETE Orders WHERE Id = 1",
        "MERGE INTO Orders o USING x ON o.i = x.i WHEN MATCHED THEN DELETE;",
        "WITH c AS (SELECT 1 x) SELECT * FROM c",
        "EXEC SaveOrder 1",
        "EXEC (@sql)",
        "CREATE TABLE #t (i int)",
        "DROP PROCEDURE dbo.SaveOrder",
        "TRUNCATE TABLE Orders",
        "DECLARE @i int = 1; SELECT @i",
        "SET NOCOUNT ON; DELETE FROM Orders",
        "IF EXISTS (SELECT 1) SELECT 2",
        "IF OBJECT_ID('dbo.T') IS NOT NULL DROP TABLE dbo.T",
        "IF @x = 1 DELETE FROM Orders",
        "SET IDENTITY_INSERT dbo.Orders ON; INSERT INTO Orders (Id) VALUES (1)",
        "BEGIN UPDATE Orders SET Id = 1 END",
        "USE Shop; DELETE FROM Orders",
        "Insert into Orders (Id) values (1)",
        "Select Id, Name from Orders order by Name",
        "INSERT INTO Orders WITH (TABLOCK) (Id) SELECT 1",
        "INSERT INTO Orders (Id) -- cols\\n VALUES (1)",
        "UPDATE dbo.Orders -- only one\\nSET Id = 1",
        "SELECT Id FROM /* t */ dbo.Orders",
        "DELETE -- all\\n FROM Orders",
        "EXEC /* x */ dbo.SaveOrder",
        "WITH c AS -- first\\n (SELECT 1 x) SELECT * FROM c",
        "CREATE VIEW dbo.V (Id) AS SELECT 1 x",
        "USE Shop\\nGO\\nSELECT Id FROM Orders",
        "WHILE 1=1 DELETE TOP (100) FROM Orders",
        "IF (SELECT COUNT(*) FROM Orders) > 0 SELECT 1",
        "SET ROWCOUNT 10; DELETE FROM Orders",
        "INSERT INTO a (Id) (SELECT 1)",
        "INSERT INTO a SELECT 1",
        "BULK INSERT Orders FROM 'f'",
        "DECLARE c CURSOR FOR SELECT Id FROM Orders",
        "WITH XMLNAMESPACES ('x' AS a) SELECT Id FROM Orders",
        "{call dbo.SaveOrder(?)}",
        "exec dbo.SaveOrder :id",
        "DELETE Orders WITH (ROWLOCK) WHERE Id = 1",
        "IF (NOT EXISTS (SELECT 1 FROM Orders)) SELECT 1",
        "USE Shop\\nDELETE FROM Orders",
        "EXEC dbo.SaveOrder :id, :name",
        "Select count(1) from Orders",
        "WITH RECURSIVE c AS (SELECT 1 x) SELECT x FROM c",
        "CALL save_order(1)",
        "CREATE TEMP TABLE t (id int)",
        "CREATE TEMPORARY TABLE t (id int)",
        "UPDATE orders AS o SET x = 1 WHERE o.id = 1",
        "UPDATE orders o SET x = 1 WHERE o.id = 1",
    ];
    let text = [
        "Select a file",
        "Select a file from the list",
        "Select an order from the list",
        "select a file from the list",
        "Select file from list",
        "Select (optional)",
        "Update failed",
        "Update the set of files = done",
        "Update settings",
        "Delete failed",
        "Delete file from server",
        "Insert card (required)",
        "Insert into slot",
        "Create table failed",
        "Drop table failed",
        "Execute failed",
        "Execute failed: System.Exception",
        "Execute failed:",
        "Call me later",
        "Call me(later)",
        "Create temp table failed",
        "With recursive calls (as before)",
        "Update files and set x = 1",
        "While 5 files remain",
        "If (needed) select more",
        "Declare your cursor",
        "Bulk insert failed",
        "Executing Shop.Import",
        "Executing batch = 1",
        "Execution finished; 5 rows",
        "executing order",
        "Executor.Run",
        "Delete fromage.x",
        "Create view model for Shop.Web",
        "Begin update of dbo.Orders",
        "Use Shop.Web; then restart",
        "With as much as possible",
        "Set value = 1",
        "Merge failed",
        "Begin",
        "If exists",
        "SELECT",
        "selected from dbo.Orders",
        "Please SELECT Id FROM dbo.Orders",
        "dbo.SaveOrder",
        "",
    ];
    let quoted = |text: &str| format!("Lib.Run(\"{text}\");");
    let calls = sql.iter().map(|t| (quoted(t), true));
    let calls = calls.chain(text.iter().map(|t| (quoted(t), false)));
    let one = "SELECT Id FROM dbo.Orders";
    let others = [
        (format!("Lib.Run(1, name: \"{one}\");"), true),
        (
            format!("var s = \"{one}\"; s += \" WHERE Id = \" + p; Lib.Run(s);"),
            true,
        ),
        (format!("Lib.Run($\"{one}{{p}}\");"), true),
        (format!("Some.Factory.Create().Run(\"{one}\");"), true),
        (format!("Lib.Instance?.Run(\"{one}\");"), true),
        (format!("\"{one}\".Run();"), true),
        (format!("var s = \"{one}\"; s?.Run();"), true),
        (
            "Lib.Run(\"INSERT INTO Orders (Id) VALUES \" + p);".into(),
            true,
        ),
        ("Lib.Run($\"INSERT INTO Orders VALUES {p}\");".into(), true),
        ("Lib.Run(\"UPDATE Orders SET \" + p);".into(), true),
        ("Lib.Run(\"INSERT INTO Orders (Id) \" + p);".into(), true),
        ("Lib.Run(\"SELECT \" + p);".into(), false),
        ("Lib.Run(\"Insert into slot \" + p);".into(), false),
        (
            "Lib.Run(\"UPDATE Orders SET \" + p + \" WHERE Id IN (1, 2)\");".into(),
            true,
        ),
        ("Lib.Run(\"Update failed \" + p);".into(), false),
        ("Lib.Run(\"Insert failed, values \" + p);".into(), false),
        ("Lib.Run(p);".into(), false),
        ("Lib.Run(\"EXEC dbo.SaveOrder :\" + p);".into(), true),
        ("Lib.Run(\"Execute failed:\" + p);".into(), false),
        ("Lib.Run(\"Execute failed: \" + p);".into(), false),
        (
            format!("Lib.Run(\"{one}\".Replace(\"1\", p).Trim());"),
            true,
        ),
        (
            format!("var s = \"{one}\"; s += p; Lib.Run(s.Replace(\"1\", p));"),
            true,
        ),
        (format!("Lib.Run(p.Replace(\"1\", \"{one}\"));"), false),
        (format!("var s = \"{one}\"; Lib.Run((string)s);"), true),
        (format!("var s = \"{one}\"; Lib.Run(s!);"), true),
        (format!("var s = \"{one}\"; Lib.Run((s as string)!);"), true),
        (
            format!("var s = \"{one}\"; s += p; Lib.Run((string)s!);"),
            true,
        ),
        // The conversion can make any text.
        (format!("Lib.Run((string)new Text(\"{one}\"));"), false),
        (format!("System.Console.WriteLine(\"{one}\");"), false),
        (format!("string.Format(\"{one} {{0}}\", p).Trim();"), false),
        (
            format!("System.Console.WriteLine(\"{one}\", new Missing());"),
            false,
        ),
        (format!("Own(\"{one}\");"), false),
        (format!("Own(\"{one}\", new Missing());"), false),
        (
            format!("System.Action<string> f = null; f(\"{one}\");"),
            false,
        ),
        (format!("_ = nameof(System.String) + \"{one}\";"), false),
    ];
    let cases: Vec<_> = calls.chain(others).collect();
    let code = |body: &str| {
        with_connection(body).replace(
            "SqlConnection c;",
            "SqlConnection c; class Text { public Text(string s) { } public static explicit operator string(Text t) => null; } void Own(string s, int i = 0) { }",
        )
    };
    let code: Vec<_> = cases.iter().map(|(body, _)| code(body)).collect();
    let paths: Vec<_> = (0..cases.len())
        .map(|i| (format!("s{i}/A.cs"), format!("s{i}/Shop.csproj")))
        .collect();
    let files = paths.iter().zip(&code).flat_map(|((file, project), code)| {
        [(file.as_str(), code.as_str()), (project.as_str(), SHOP.1)]
    });
    let results = analyze(&files.collect::<Vec<_>>());
    for (i, (body, is_gap)) in cases.iter().enumerate() {
        let mut found = describe(&results[2 * i]);
        found.retain(|line| line.contains("unsupported_database_call"));
        let expected: &[&str] = if *is_gap { &[gap] } else { &[] };
        assert_eq!(found, expected, "{body}");
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_types_use_the_declaration_scope() {
    let calls = [declare("Shop.Data.FullHelper", &["RunSql"], 0)];
    let results = analyze_with(
        &[
            (
                "s/Report.cs",
                "using Shop.Data; class Report { void M(Session s) { s.Db.RunSql(\"SELECT 1\"); new Repo().RunSql(\"SELECT 2\"); } }",
            ),
            (
                "s/Session.cs",
                "using Other.Data; class Session { public FullHelper Db { get; set; } } class Repo : FullHelper { }",
            ),
            (
                "s/Orders.cs",
                "class Orders : Base { void M() { Db.RunSql(\"SELECT 3\"); } }",
            ),
            (
                "s/Base.cs",
                "using Shop.Data; class Base { protected FullHelper Db; }",
            ),
            (
                "s/App.cs",
                "using Shop.Data; using Vendor.Missing; namespace App { class FullHelper { } class A { void M() { FullHelper.RunSql(\"SELECT 4\"); } } }",
            ),
            (
                "s/Siblings.cs",
                "namespace P { using Shop.Data; class Z { } } namespace Q { using Other.Data; class A { void M() { FullHelper.RunSql(\"SELECT 5\"); } } }",
            ),
            SHOP,
        ],
        &calls,
    );
    for index in [0, 4, 5] {
        assert!(
            results[index].fragments.is_empty(),
            "{:?}",
            describe(&results[index])
        );
    }
    assert_eq!(results[2].fragments[0].text, "SELECT 3");
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_converted_and_unknown_nullable_sql_report_dynamic_sql() {
    let calls = [declare("Local", &["Exec"], 0)];
    let results = analyze_with(
        &[
            (
                "s/A.cs",
                "class Local { public static void Exec(string s) { } }
struct Text { public static implicit operator string(Text t) => \"\"; }
class A { void M(Missing? m, Text t) {
    Local.Exec(m);
    Local.Exec(t);
} }",
            ),
            SHOP,
        ],
        &calls,
    );
    let lines: Vec<_> = results[0]
        .findings
        .iter()
        .filter(|finding| finding.code == "dynamic_sql")
        .map(|finding| finding.line)
        .collect();
    assert_eq!(lines, [4, 5]);
}

/// Every way to get a value has the type that the compiler would give it with the library.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_whole_names_mean_what_the_compiler_says() {
    const SHOP_FILE: &str = "using Shop.Data; ";
    const OTHER_FILE: &str = "using Other.Data; ";
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    // The first file has `using Shop.Data`. `RUN` is the call.
    let body = |body: &str| {
        format!("{SHOP_FILE}class A {{ DbHelper own; void M(object o) {{ {body} }} }}")
    };
    let wrap = "static class Wrap { public static DbHelper Old(object h) => null; public static T Get<T>() => default; public static void Out(Shop.Data.DbHelper a, out Other.Data.DbHelper b) => b = null; public static Shop.Data.DbHelper Both(out Other.Data.DbHelper b) { b = null; return null; } public static (Shop.Data.DbHelper n, Other.Data.DbHelper o) Pair() => default; } class Session { public Session(object o) { } public DbHelper Db; }";
    let other = format!("{OTHER_FILE}{wrap}");
    let shop = format!("{SHOP_FILE}{wrap}");
    let more = "class BasePage<T> { protected T Db; } class Runner<T> { public Runner(System.Action<T> a) { } } class Tasks { public static System.Threading.Tasks.Task<Shop.Data.DbHelper> Make() => null; } delegate Shop.Data.DbHelper Maker();";
    let cases: Vec<(String, &str, bool)> = vec![
        (body("var h = new DbHelper(); h.RUN"), "", true),
        (
            body("var h = new DbHelper(\"x\") { Timeout = 3 }; h.RUN"),
            "",
            true,
        ),
        (body("new DbHelper().RUN"), "", true),
        (body("using var h = new DbHelper(); h.RUN"), "", true),
        (body("using (var h = new DbHelper()) h.RUN"), "", true),
        (body("(own ??= new DbHelper()).RUN"), "", true),
        (body("if (o is DbHelper { } h) h.RUN"), "", true),
        (body("if (own is { } h) h.RUN"), "", true),
        (body("switch (own) { case var h: h.RUN break; }"), "", true),
        (body("System.Action<DbHelper> f = h => h.RUN"), "", true),
        (body("new Runner<DbHelper>(h => h.CALL);"), more, true),
        (body("Maker make = null; make().RUN"), more, true),
        (
            format!("{SHOP_FILE}class A : BasePage<DbHelper> {{ void M() {{ Db.RUN }} }}"),
            more,
            true,
        ),
        (
            "class A { async void M() { var h = await Tasks.Make(); h.RUN } }".to_owned(),
            more,
            true,
        ),
        (
            format!("{SHOP_FILE}class A : DbHelper {{ void M() {{ base.RUN }} }}"),
            "",
            true,
        ),
        (
            format!("{SHOP_FILE}class A : DbHelper {{ void M() {{ RUN }} }}"),
            "",
            true,
        ),
        (
            "namespace Shop.Data { class A { void M() { new DbHelper().RUN } } }".to_owned(),
            "",
            true,
        ),
        // Two classes with the same short name in one expression.
        (body("Wrap.Old(own).RUN"), &other, false),
        (body("Wrap.Old((DbHelper)o).RUN"), &other, false),
        (body("Wrap.Old(new DbHelper()).RUN"), &other, false),
        (body("Wrap.Old(Wrap.Get<DbHelper>()).RUN"), &other, false),
        (body("new Session(typeof(DbHelper)).Db.RUN"), &other, false),
        (body("Wrap.Out(null, out var h); h.RUN"), &other, false),
        (body("Wrap.Both(out var h); h.RUN"), &other, false),
        (body("var (n, h) = Wrap.Pair(); h.RUN"), &other, false),
        (body("var (h, n) = Wrap.Pair(); h.RUN"), &other, true),
        (
            body("Wrap.Old((DbHelper)o).RUN").replace(SHOP_FILE, OTHER_FILE),
            &shop,
            true,
        ),
    ];
    let mut files = Vec::new();
    for (i, (code, second, _)) in cases.iter().enumerate() {
        let code = code
            .replace("RUN", "RunSql(\"SELECT 1\");")
            .replace("CALL", "RunSql(\"SELECT 1\")");
        files.push((format!("s{i}/A.cs"), code));
        files.push((format!("s{i}/B.cs"), (*second).to_owned()));
        files.push((format!("s{i}/Shop.csproj"), SHOP.1.to_owned()));
    }
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, &calls);
    for (i, (_, _, is_sql)) in cases.iter().enumerate() {
        let count = results[3 * i].fragments.len();
        assert_eq!(count, usize::from(*is_sql), "{}", files[3 * i].1);
    }
}

/// The time for a long chain once doubled with every lambda.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_calls_after_a_long_chain_take_no_time() {
    let steps: String = (0..60)
        .map(|i| format!("\n.Where(x => x.A{i} == x.B{i})"))
        .collect();
    let code =
        format!("class A {{ void M() {{ var q = Lib.Start(){steps}; q.RunSql(\"SELECT 1\"); }} }}");
    let start = std::time::Instant::now();
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    let results = analyze_with(&[("s/A.cs", &code), SHOP], &calls);
    assert!(results[0].fragments.is_empty());
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
}

/// Declared types that are missing for one project never hide what another name means.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_types_do_not_hide_known_ones() {
    let project = |references: &[&str]| {
        let all: String = references
            .iter()
            .map(|name| format!("<ProjectReference Include=\"../{name}/{name}.csproj\" />"))
            .collect();
        SHOP.1.replace(
            "</Project>",
            &format!("<ItemGroup>{all}</ItemGroup></Project>"),
        )
    };
    let calls = [
        declare("Shop.Data.DbHelper", &["RunSql"], 0),
        declare("Shop.Outer.Sql", &["Go"], 0),
    ];
    let known = "namespace Other.Data { public class DbHelper { public static void RunSql(string s) { } public void Do() { } } }
namespace Shop { public class Outer { public class Sql { public static void Go(string s) { } } } }";
    let cases = [
        // The namespace around the code has the missing class, but this project does not.
        ("using Other.Data; namespace Shop.Data.Reports { class A { void M() { DbHelper.RUN } } }", false),
        ("using Other.Data; namespace Shop.Data { class R : DbHelper { void M() { RUN this.RUN } } }", false),
        ("using Other.Data; namespace Shop.Data { class A { void M<T>(T t) where T : DbHelper { t.RUN } } }", false),
        ("class A { void M() { Shop.Outer.Sql.Go(\"SELECT 1\"); } }", true),
        ("using Shop; class A { void M() { Outer.Sql.Go(\"SELECT 1\"); } }", true),
        ("using Shop.Data; class A { DbHelper h; void M() { h.RUN } }", true),
    ];
    let mut files = vec![
        ("known/Known.cs".to_owned(), known.to_owned()),
        ("known/known.csproj".to_owned(), project(&[])),
    ];
    for (i, (code, _)) in cases.iter().enumerate() {
        files.push((
            format!("s{i}/A.cs"),
            code.replace("RUN", "RunSql(\"SELECT 1\");"),
        ));
        files.push((format!("s{i}/s{i}.csproj"), project(&["known"])));
    }
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, &calls);
    for (i, (code, is_sql)) in cases.iter().enumerate() {
        let count = results[2 + 2 * i].fragments.len();
        assert_eq!(count, usize::from(*is_sql), "{code}");
    }
}

/// An import for the whole project is written in another file.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_calls_with_a_static_import_of_another_file() {
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    let code = "using System.Data.SqlClient; class A { void M(SqlConnection c) { RunSql(\"SELECT 1\"); new SqlCommand(\"SELECT 2\", c); } }";
    let import =
        "<ItemGroup><Using Include=\"System.Math\" Static=\"true\" /></ItemGroup></Project>";
    let generated = SHOP.1.replace("</Project>", import);
    let results = analyze_with(
        &[
            ("a/A.cs", code),
            ("a/G.cs", "global using static System.Math;"),
            ("a/a.csproj", SHOP.1),
            ("b/A.cs", code),
            ("b/G.cs", "global using static Shop.Data.DbHelper;"),
            ("b/b.csproj", SHOP.1),
            ("c/A.cs", code),
            ("c/c.csproj", &generated),
        ],
        &calls,
    );
    let texts = |i: usize| -> Vec<_> { results[i].fragments.iter().map(|f| &*f.text).collect() };
    assert_eq!(texts(0), ["SELECT 2"], "{:?}", results[0].findings);
    assert_eq!(texts(3), ["SELECT 1", "SELECT 2"]);
    assert_eq!(texts(6), ["SELECT 2"], "{:?}", results[6].findings);
}

/// Nothing tells whether a missing type is a class. An interface can be anywhere in a list.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_interfaces_and_derived_classes_with_their_own_forms() {
    let calls = [declare("Shop.Data.IDb", &["RunSql"], 0)];
    let known = "class Known { } interface IKnown { void RunSql(int id); } interface IBoth : IKnown, IDb { } class Dao : IDb { public void RunSql(int id) { } } static class Tools { public static void RunSql(this IDb db, int id) { } public static T Same<T>(T value) => value; }";
    let constraints = [
        "IDb",
        "IDb, new()",
        "class, IDb",
        "class, IDb, new()",
        "struct, IDb",
        "IKnown, IDb",
        "Known, IDb",
    ];
    let mut bodies: Vec<_> = constraints
        .iter()
        .map(|all| format!("void M<T>(T value) where T : {all} {{ value.RUN }}"))
        .collect();
    bodies.extend(
        [
            "void M(IBoth value) { value.RUN }",
            "void M(Dao value) { value.RUN }",
            "void M(IDb value) { value.RUN }",
            "void M(IDb value) { Tools.Same(value).RUN }",
        ]
        .map(str::to_owned),
    );
    let mut files = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        let body = body.replace("RUN", "RunSql(\"SELECT 1\");");
        files.push((
            format!("s{i}/A.cs"),
            format!("using Shop.Data; {known} class A {{ {body} }}"),
        ));
        files.push((format!("s{i}/Shop.csproj"), SHOP.1.to_owned()));
    }
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, &calls);
    for (i, body) in bodies.iter().enumerate() {
        // Nothing tells whether the method that is here is meant.
        let is_unclear = ["IKnown, IDb", "IBoth value", "Dao value"]
            .iter()
            .any(|own| body.contains(own));
        assert_eq!(
            results[2 * i].fragments.len(),
            usize::from(!is_unclear),
            "{body}"
        );
        if is_unclear {
            let findings = &results[2 * i].findings;
            assert!(
                findings.iter().any(|f| f.code == "unresolved_call"),
                "{body}: {findings:?}"
            );
        }
    }
}

/// The compiler takes the method that is here. A type that is not may have one that fits better.
#[test]
#[ignore = "needs the .NET worker"]
fn a_missing_constraint_can_have_the_method_that_is_called() {
    let known = "interface IKnown { void Run(object o); void Run(string s, object o); void Exact(string s); void Exact(); void Any<T>(T t); void Many(params string[] s); } interface ILeft { void Run(object o); } interface IRight { } interface IBoth : ILeft, Vendor.IDb { } interface IOwn : Vendor.IDb { void Run(object o); } class Known { public void Run(object o) { } } class Child : Vendor.Base { public void Run(object o) { } }";
    let of = |constraints: &str, call: &str| {
        format!("void M<T>(T t) where T : {constraints} {{ t.{call}; }}")
    };
    let mut cases = Vec::new();
    for constraints in [
        "IKnown, Vendor.IDb",
        "Vendor.IDb, IKnown",
        "class, IKnown, Vendor.IDb<int>, new()",
        "IRight, Vendor.IDb, IKnown",
        "IKnown, Vendor.IDb?",
    ] {
        for call in [
            "Run(\"a\")",
            "Run(\"a\", 1)",
            "Run(Vendor.Lib.Get())",
            "Any(\"a\")",
            "Many(\"a\")",
            "Exact(\"a\")",
            "Exact()",
        ] {
            cases.push((of(constraints, call), false));
        }
    }
    let run = "Run(\"a\")";
    cases.extend([
        (of("Known, Vendor.IDb", run), false),
        (of("IBoth", run), false),
        (format!("void M(IBoth t) {{ t.{run}; }}"), false),
        (
            format!("void M<T, U>(U t) where T : IKnown, Vendor.IDb where U : T {{ t.{run}; }}"),
            false,
        ),
        (
            format!("void M<T>(T t) where T : IKnown, Vendor.IDb {{ t?.{run}; }}"),
            false,
        ),
        (format!("abstract class B {{ public abstract void M<U>(U t) where U : IKnown, Vendor.IDb?; }} class D : B {{ public override void M<T>(T t) {{ t.{run}; }} }}"), false),
        (format!("abstract class B<X> {{ public abstract void M<U>(U t) where U : X; }} class D : B<IBoth> {{ public override void M<T>(T t) {{ t.{run}; }} }}"), false),
        (format!("abstract class B<X> {{ public abstract void M<U>(U t) where U : X, IKnown; }} class D : B<Vendor.IDb> {{ public override void M<T>(T t) {{ t.{run}; }} }}"), false),
        (format!("interface IB {{ void M<U>(U t) where U : IKnown, Vendor.IDb?; }} class D : IB {{ void IB.M<T>(T t) {{ t.{run}; }} }}"), false),
        (format!("interface IInner : IKnown, Vendor.IDb {{ void M() {{ {run}; }} }}"), false),
        // Nothing is missing next to the method.
        (of("IKnown", run), true),
        (format!("abstract class B<X> {{ public abstract void M<U>(U t) where U : X; }} class D : B<IKnown> {{ public override void M<T>(T t) {{ t.{run}; }} }}"), true),
        (format!("abstract class B<X> {{ public abstract void M<U>(U t) where U : X; }} class D : B<Child> {{ public override void M<T>(T t) {{ t.{run}; }} }}"), true),
        (of("IKnown, IRight", run), true),
        (of("class, IKnown, new()", run), true),
        (of("notnull, IKnown", run), true),
        (of("unmanaged, IKnown", run), true),
        (of("notnull, IKnown, Vendor.IDb", run), false),
        (format!("abstract class B {{ public abstract void M<U>(U t) where U : notnull, IKnown; }} class D : B {{ public override void M<T>(T t) {{ t.{run}; }} }}"), true),
        (of("IOwn", run), true),
        (of("Child", run), true),
        (format!("void M(IOwn t) {{ t.{run}; }}"), true),
        (format!("void M(Child t) {{ t.{run}; }}"), true),
    ]);
    let files: Vec<_> = cases
        .iter()
        .enumerate()
        .flat_map(|(i, (body, _))| {
            [
                (
                    format!("s{i}/A.cs"),
                    format!("{known} class A {{ {body} }}"),
                ),
                (format!("s{i}/Shop.csproj"), SHOP.1.to_owned()),
            ]
        })
        .collect();
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, &[]);
    let mut wrong = Vec::new();
    for (i, (body, is_sure)) in cases.iter().enumerate() {
        let one = &results[2 * i];
        let calls = one
            .references
            .iter()
            .filter(|r| r.kind == "CALLS" && !r.name.contains("#ctor"))
            .count();
        let gaps = one
            .findings
            .iter()
            .filter(|f| f.code == "unresolved_call")
            .count();
        if (calls == 1, gaps == 1) != (*is_sure, !is_sure) {
            wrong.push(format!("{body}: {calls} calls, {:?}", one.findings));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The order of the constraints means nothing.
#[test]
#[ignore = "needs the .NET worker"]
fn declared_interfaces_next_to_others_in_any_order() {
    let known = "interface IKnown { void RunSql(TYPE value); }";
    for name in ["IDb", "Shop.Data.IDb"] {
        let calls = [declare(name, &["RunSql"], 0)];
        for kind in ["object", "int", "string"] {
            for constraints in ["IKnown, IDb", "IDb, IKnown"] {
                let code = format!("using Shop.Data; {} class A {{ void M<T>(T t) where T : {constraints} {{ t.RunSql(\"SELECT 1\"); }} }}", known.replace("TYPE", kind));
                let results = analyze_with(&[("s/A.cs", &code), SHOP], &calls);
                let gaps = results[0]
                    .findings
                    .iter()
                    .filter(|f| f.code == "unresolved_call");
                let what = format!("{name} {constraints} {kind}: {:?}", results[0].findings);
                assert!(results[0].fragments.is_empty(), "{what}");
                assert_eq!(gaps.count(), 1, "{what}");
            }
        }
    }
}

/// All types are here but that of an argument.
#[test]
#[ignore = "needs the .NET worker"]
fn a_declared_interface_next_to_one_with_another_number_of_parameters() {
    let calls = [declare("IDb", &["Execute"], 0)];
    let types = "interface IDb { int Execute(string sql, object args); } interface ICommand { void Execute(); }";
    for constraints in ["IDb, ICommand", "ICommand, IDb", "class, IDb, ICommand"] {
        let code = format!("{types} class A {{ void M<T>(T t) where T : {constraints} {{ t.Execute(\"SELECT 1\", new Vendor.Values()); }} }}");
        let results = analyze_with(&[("s/A.cs", &code), SHOP], &calls);
        assert_eq!(results[0].fragments.len(), 1, "{constraints}");
    }
    // The class gives the method of the interface its body.
    let code = "interface IRun { void Execute(string s); } class IDb : IRun { void IRun.Execute(string s) { } } class A { void M<T>(T t) where T : IDb, IRun { t.Execute(\"SELECT 1\"); } }";
    let results = analyze_with(&[("s/A.cs", code), SHOP], &calls);
    assert_eq!(results[0].fragments.len(), 1);
}

/// A method of .NET is no relation, but it can hide the SQL of the declared one.
#[test]
#[ignore = "needs the .NET worker"]
fn a_declared_interface_next_to_one_of_dotnet() {
    let calls = [declare("IDb", &["Add"], 0)];
    for (constraints, count) in [
        ("IDb, System.Collections.Generic.ICollection<string>", 1),
        ("System.Collections.Generic.ICollection<string>, IDb", 1),
        ("System.Collections.Generic.ICollection<string>", 0),
    ] {
        let code = format!(
            "class A {{ void M<T>(T t) where T : {constraints} {{ t.Add(\"SELECT 1\"); }} }}"
        );
        let results = analyze_with(&[("s/A.cs", &code), SHOP], &calls);
        let found = &results[0].findings;
        let gaps = found.iter().filter(|f| f.code == "unresolved_call").count();
        assert_eq!(
            (results[0].fragments.len(), gaps),
            (0, count),
            "{constraints}: {found:?}"
        );
    }
}

/// Each code is a project with `using Shop.Data`. `Vendor` is missing too.
fn declared_in(calls: &[SqlCall], cases: &[(&str, usize)]) {
    let files: Vec<_> = cases
        .iter()
        .enumerate()
        .flat_map(|(i, (code, _))| {
            [
                (format!("s{i}/A.cs"), format!("using Shop.Data; {code}")),
                (format!("s{i}/Shop.csproj"), SHOP.1.to_owned()),
            ]
        })
        .collect();
    let files: Vec<_> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
    let results = analyze_with(&files, calls);
    for (i, (code, count)) in cases.iter().enumerate() {
        assert_eq!(results[2 * i].fragments.len(), *count, "{code}");
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_methods_come_after_those_of_a_derived_class() {
    let cases = [
        // It may fit, since nothing tells the type of the second argument.
        ("class Dao : DbHelper { public void RunSql(string name, object o) { } } class A { void M() { new Dao().RunSql(\"SELECT 1\", Vendor.Make()); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, object o) { } void M() { RunSql(\"SELECT 1\", Vendor.Make()); } }", 0),
        ("class Dao : DbHelper { public void RunSql<T>(string name, T o) { } void M() { RunSql(\"SELECT 1\", Vendor.Make()); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, params int[] o) { } void M() { RunSql(\"SELECT 1\", 1, Vendor.Make()); } }", 0),
        ("class Dao : DbHelper { void M() { RunSql(\"SELECT 1\", Vendor.Make()); void RunSql(string name, object o) { } } }", 0),
        // These hide the others even if they do not fit.
        ("class Dao : DbHelper { void M() { RunSql(\"SELECT 1\"); void RunSql(int id) { } } }", 0),
        ("class Dao : DbHelper { class In { void RunSql(int id) { } void M() { RunSql(\"SELECT 1\"); } } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, int id, out string error) { error = null; } void M() { RunSql(\"SELECT 1\", Vendor.Id, out var e); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, int id, out string error) { error = null; } void M() { RunSql(\"SELECT 1\", Vendor.Id, out string e); } }", 0),
        ("class Dao : DbHelper { public void RunSql(System.FormattableString name, int id) { } void M() { RunSql($\"SELECT 1\", Vendor.Id); } }", 0),
        ("class Scope : Vendor.Base { } class Dao : DbHelper { public void RunSql(string name, System.IDisposable o) { } void M() { RunSql(\"SELECT 1\", new Scope()); } }", 0),
        ("class Scope : Vendor.Base { } class Dao : DbHelper { public void RunSql(string name, System.Collections.Generic.IEnumerable<System.IDisposable> o) { } void M() { RunSql(\"SELECT 1\", new Scope[0]); } }", 0),
        ("class Dao : DbHelper { public void RunSql(params System.Collections.Generic.List<string> names) { } void M() { RunSql(\"SELECT 1\", Vendor.Name); } }", 0),
        // Nobody guesses which one is meant, even if this one cannot fit.
        ("class Dao : DbHelper { public void RunSql(int id) { } void M() { RunSql(\"SELECT 1\"); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, object o) { } void M() { RunSql(\"SELECT 1\"); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, int id) { } void M() { RunSql(\"SELECT 1\", \"x\"); } }", 0),
        ("class Dao : DbHelper { public void RunSql(string name, int id) { } void M() { RunSql(\"SELECT 1\", other: 1); } }", 0),
        ("class Dao : DbHelper { class In { void M() { RunSql(\"SELECT 1\"); } } }", 1),
        ("class Base<T> : DbHelper { public void RunSql(T id) { } } class A { void M() { new Base<int>().RunSql(\"SELECT 1\"); } }", 0),
        ("class Dao : DbHelper { private void RunSql(string name) { } } class A { void M() { new Dao().RunSql(\"SELECT 1\"); } }", 0),
        // The missing base of the inner class comes before the class around it.
        ("class Outer { static void RunSql(string name) { } class In : DbHelper { void M() { RunSql(\"SELECT 1\"); } } }", 1),
        ("class Outer { void RunSql(int id) { } class In : DbHelper { void M() { RunSql(\"SELECT 1\"); } } }", 1),
    ];
    for name in ["Shop.Data.DbHelper", "DbHelper"] {
        declared_in(&[declare(name, &["RunSql"], 0)], &cases);
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_types_in_nullable_constraints_and_in_other_types() {
    let calls = [
        declare("Shop.Data.DbHelper", &["RunSql"], 0),
        declare("Shop.Outer", &["RunSql"], 0),
        declare("Shop.Outer.Sql", &["RunSql"], 0),
        declare("Shop.Outer.Deep.Sql", &["RunSql"], 0),
    ];
    let run = "RunSql(\"SELECT 1\");";
    let codes = [
        format!("class A {{ void M<T>(T t) where T : DbHelper? {{ t.{run} }} }}"),
        format!("class A {{ void M<T>(T t) where T : class, DbHelper? {{ t.{run} }} }}"),
        format!("class A {{ void M<T>(T t) where T : Shop.Data.DbHelper? {{ t.{run} }} }}"),
        format!("class B {{ public virtual void M<T>(T t) where T : class, DbHelper {{ }} }} class A : B {{ public override void M<T>(T t) {{ t.{run} }} }}"),
        format!("class A {{ void M() {{ Shop.Outer.{run} }} }}"),
        format!("class A {{ void M() {{ Shop.Outer.Sql.{run} }} }}"),
        format!("class A {{ void M() {{ Shop.Outer.Deep.Sql.{run} }} }}"),
        format!("class A {{ void M(Shop.Outer.Sql s) {{ s.{run} }} }}"),
    ];
    let cases: Vec<_> = codes.iter().map(|code| (code.as_str(), 1)).collect();
    declared_in(&calls, &cases);
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_methods_of_a_missing_class_that_are_overridden() {
    let dao = "class Dao : DbHelper { public override void RunSql(string s) { } }";
    let more = "class Dao : DbHelper { public override void RunSql(string s, object o) { } } class Last : Dao { public override void RunSql(string s, object o) { } }";
    let codes = [
        (
            format!("{dao} class A {{ void M(Dao d) {{ d.RunSql(\"SELECT 1\"); }} }}"),
            1,
        ),
        (
            format!("{dao} class A : Dao {{ void M() {{ RunSql(\"SELECT 1\"); }} }}"),
            1,
        ),
        (
            format!("{more} class A {{ void M(Last d) {{ d.RunSql(\"SELECT 1\", 1); }} }}"),
            1,
        ),
        (
            format!(
                "{more} class A {{ void M(Last d) {{ d.RunSql(\"SELECT 1\", Vendor.Make()); }} }}"
            ),
            1,
        ),
        (format!("{dao} class Low : Dao {{ public override void RunSql(string s) {{ }} }} class A {{ void M(Low d) {{ d.RunSql(\"SELECT 1\"); }} }}"), 1),
        // Not the declared class, and not an override.
        (
            format!(
                "{} class A {{ void M(Dao d) {{ d.RunSql(\"SELECT 1\"); }} }}",
                dao.replace("DbHelper", "Other.Data.DbHelper")
            ),
            0,
        ),
        (
            format!(
                "{} class A {{ void M(Dao d) {{ d.RunSql(\"SELECT 1\"); }} }}",
                dao.replace("override", "new")
            ),
            0,
        ),
    ];
    let cases: Vec<_> = codes.iter().map(|(code, n)| (code.as_str(), *n)).collect();
    let calls = [declare("Shop.Data.DbHelper", &["RunSql"], 0)];
    declared_in(&calls, &cases);
    declared_in(&[declare("DbHelper", &["RunSql"], 0)], &cases[..5]);

    // A text that is not known is a gap at the call.
    let code = format!(
        "using Shop.Data; {dao} class A {{ void M(Dao d, string p) {{\nd.RunSql(p);\n}} }}"
    );
    let results = analyze_with(&[("s/A.cs", &code), SHOP], &calls);
    let gaps: Vec<_> = results[0]
        .findings
        .iter()
        .map(|f| (f.code.as_str(), f.line))
        .collect();
    assert_eq!(gaps, [("dynamic_sql", 2)]);
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_methods_next_to_others_of_a_derived_class_are_gaps() {
    let over = "public override void RunSql(string s) { }";
    let call = "class A { void M(Dao d) { d.RunSql(\"SELECT 1\"); } }";
    let one = |more: &str| format!("class Dao : DbHelper {{ {over} {more} }} {call}");
    let codes = [
        one("public void RunSql(string s, int timeout = 30) { }"),
        one("public void RunSql(string s, params object[] all) { }"),
        one("public void RunSql(object o) { }"),
        one("public void RunSql(int id) { }"),
        format!("class Mid : DbHelper {{ public void RunSql(object o) {{ }} }} class Dao : Mid {{ {over} }} {call}"),
        format!("class Dao : DbHelper {{ {over} public void RunSql(object o) {{ }} void M() {{ RunSql(\"SELECT 1\"); }} }}"),
        format!("class Dao : DbHelper {{ public void RunSql(int id) {{ }} }} {call}"),
        format!("class Dao : DbHelper {{ private void RunSql(string s) {{ }} }} {call}"),
        format!("class Order {{ }} class Dao : DbHelper {{ public void RunSql(Order o) {{ }} }} {call}"),
        // Overridden twice, with another form in between.
        format!("class Mid : DbHelper {{ {over} public void RunSql(string s, int timeout = 30) {{ }} }} class Dao : Mid {{ {over} }} {call}"),
        format!("class Mid : DbHelper {{ {over} public void RunSql(string s, params object[] all) {{ }} }} class Low : Mid {{ {over} }} class Dao : Low {{ {over} }} {call}"),
        // The method of the interface does not tell whether the base has one.
        "using static Tools; static class Tools { public static void RunSql(string s) { } } interface IKnown { void RunSql(string s); } class Dao : DbHelper, IKnown { void IKnown.RunSql(string s) { } void M() { RunSql(\"SELECT 1\"); } }".to_owned(),
    ];
    for name in ["Shop.Data.DbHelper", "DbHelper"] {
        for code in &codes {
            let code = format!("using Shop.Data; {code}");
            let results =
                analyze_with(&[("s/A.cs", &code), SHOP], &[declare(name, &["RunSql"], 0)]);
            assert!(results[0].fragments.is_empty(), "{code}");
            let gaps: Vec<_> = results[0]
                .findings
                .iter()
                .map(|f| f.code.as_str())
                .collect();
            assert_eq!(gaps, ["unresolved_call"], "{code}");
        }
    }
}

#[test]
#[ignore = "needs the .NET worker"]
fn declared_types_that_are_here_do_not_hide_what_a_call_means() {
    let tools = "public static class Tools { public static void RunSql(string s) { } }";
    let call = "void M() { RunSql(\"SELECT 1\"); }";
    let cases = [
        // Everything is here.
        (format!("using static Tools; {tools} namespace Shop.Data {{ public interface IDb {{ void RunSql(string s); }} }} class Rep : Shop.Data.IDb {{ void Shop.Data.IDb.RunSql(string s) {{ }} {call} }}"), 0),
        (format!("using static Tools; {tools} namespace Shop.Data {{ public class DbHelper {{ private void RunSql(string s) {{ }} }} }} class Dao : Shop.Data.DbHelper {{ {call} }}"), 0),
        (format!("using static Tools; {tools} namespace Shop.Data {{ public class DbHelper {{ }} }} class Dao : Shop.Data.DbHelper {{ {call} }}"), 0),
        (format!("namespace Shop.Data {{ public class DbHelper {{ public void RunSql(string s) {{ }} }} }} class Dao : Shop.Data.DbHelper {{ public void RunSql(int id) {{ }} {call} }}"), 1),
        // The interface is missing.
        (format!("class Outer {{ static void RunSql(string s) {{ }} class In : Shop.Data.IDb {{ void Shop.Data.IDb.RunSql(string s) {{ }} {call} }} }}"), 0),
    ];
    for names in [["Shop.Data.DbHelper", "Shop.Data.IDb"], ["DbHelper", "IDb"]] {
        let calls = names.map(|name| declare(name, &["RunSql"], 0));
        for (code, count) in &cases {
            let results = analyze_with(&[("s/A.cs", code), SHOP], &calls);
            assert_eq!(results[0].fragments.len(), *count, "{code}");
        }
    }
}
