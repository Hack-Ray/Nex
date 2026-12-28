//! From a table to its callers across three repositories, with the real .NET workers.
//! Run with `-- --ignored` after building them; see README.md.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const WORKERS: [&str; 2] = ["NEX_SQL_WORKER", "NEX_CSHARP_WORKER"];

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    /// A workspace in `Client` with the sources `server` and `db`.
    fn new() -> Self {
        for worker in WORKERS {
            assert!(
                env::var_os(worker).is_some(),
                "set {worker} to the built worker"
            );
        }
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let sandbox = Self(env::temp_dir().join(format!("nex-csharp-{}-{id}", process::id())));
        for folder in ["Client", "Server", "Database"] {
            fs::create_dir_all(sandbox.0.join(folder)).unwrap();
        }
        sandbox.ok(&["init"]);
        for (path, alias) in [("../Server", "server"), ("../Database", "db")] {
            sandbox.ok(&["add", path, "--as", alias, "--allow-external"]);
        }
        sandbox
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(self.0.join("Client"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {error}");
        // Diagnostics of a worker mean that it could not process a file.
        assert_eq!(error, "");
        String::from_utf8(out.stdout).unwrap()
    }

    /// `<source> <file>:<line> <code>: <detail>`
    fn scan(&self) -> Vec<String> {
        let json = self.ok(&["scan", "--json"]);
        let folder = self.0.file_name().unwrap().to_str().unwrap();
        assert!(!json.contains(folder), "an absolute path is shown: {json}");
        let report: Value = serde_json::from_str(&json).unwrap();
        let gap = |g: &Value| {
            let text = |key: &str| g[key].as_str().unwrap().to_owned();
            let place = format!("{} {}:{}", text("source"), text("file"), g["line"]);
            format!("{place} {}: {}", text("code"), text("detail"))
        };
        report["gaps"].as_array().unwrap().iter().map(gap).collect()
    }

    /// `<distance> <from> <kind> <to> <file>:<line>`, with the package and name of objects.
    fn refs(&self, args: &[&str]) -> Vec<String> {
        let out = self.ok(&[&["refs"], args].concat());
        let name = |id: &str| {
            let parts: Vec<_> = id.split(':').collect();
            match parts[5] {
                "" => parts[6].to_owned(),
                package => format!("{package}/{}", parts[6]),
            }
        };
        out.lines()
            .map(|line| {
                let columns: Vec<_> = line.split('\t').collect();
                let (from, to) = (name(columns[1]), name(columns[3]));
                format!("{} {from} {} {to} {}", columns[0], columns[2], columns[4])
            })
            .collect()
    }
}

/// The public key of Microsoft.Data.SqlClient.
#[rustfmt::skip]
const PROVIDER_KEY: [u8; 160] = [
    0x00, 0x24, 0x00, 0x00, 0x04, 0x80, 0x00, 0x00, 0x94, 0x00, 0x00, 0x00, 0x06, 0x02, 0x00, 0x00,
    0x00, 0x24, 0x00, 0x00, 0x52, 0x53, 0x41, 0x31, 0x00, 0x04, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
    0xc1, 0x4c, 0x6d, 0x7e, 0xe3, 0x98, 0xf4, 0x91, 0x0f, 0x84, 0x9a, 0x95, 0x11, 0xec, 0x66, 0xbb,
    0xb6, 0x21, 0xe7, 0xff, 0xf7, 0xe0, 0x80, 0x28, 0x60, 0xe2, 0x83, 0xaa, 0xa4, 0xf3, 0xb7, 0xfa,
    0xd0, 0x6a, 0x3a, 0xfa, 0x95, 0x62, 0x8d, 0x89, 0x07, 0x17, 0x6d, 0x3c, 0x61, 0xe3, 0xf4, 0xdf,
    0x84, 0x5c, 0xdd, 0x82, 0x1b, 0x37, 0x51, 0xa9, 0x91, 0x7f, 0xc7, 0xa5, 0xec, 0x2f, 0x19, 0x1c,
    0x88, 0x7a, 0xaf, 0x72, 0x73, 0x2b, 0x5f, 0xd8, 0x5f, 0x6d, 0x82, 0xde, 0x84, 0x61, 0xbc, 0xba,
    0x93, 0xec, 0xce, 0x72, 0x47, 0x37, 0xd4, 0x86, 0x83, 0xa6, 0x20, 0x89, 0x59, 0x7d, 0xe4, 0xea,
    0x24, 0xf2, 0x63, 0xfb, 0x9a, 0x70, 0xb0, 0x4d, 0xd3, 0xf4, 0xb9, 0xa0, 0x03, 0xce, 0x88, 0x3d,
    0xac, 0x51, 0xde, 0x59, 0xa6, 0xdb, 0x2b, 0xaf, 0x42, 0x9a, 0x42, 0xbc, 0xd7, 0x21, 0x12, 0xee,
];

const TABLES: &str = "CREATE TABLE dbo.Orders (Id int, Total money)
";

const SAVE_ORDER: &str = "CREATE PROCEDURE dbo.SaveOrder
  @id int, @total money AS
BEGIN
  SET NOCOUNT ON
  UPDATE dbo.Orders
  SET Total = @total WHERE Id = @id
END
";

const ORDER: &str = "namespace Shop;

public record Order(int Id, decimal Total);
";

const ORDER_SERVICE: &str = "using System.Data;
using Microsoft.Data.SqlClient;

namespace Shop;

public class OrderService
{
    private readonly SqlConnection _connection = new(\"\");

    public void Save(Order order)
    {
        using var command = _connection.CreateCommand();
        command.CommandType = CommandType.StoredProcedure;
        command.CommandText = \"dbo.SaveOrder\";
        command.Parameters.AddWithValue(\"@id\", order.Id);
        command.ExecuteNonQuery();
    }

    public void Save(int id) { }
}
";

const SERVER: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">
  <PropertyGroup>
    <TargetFramework>net8.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
    <AssemblyName>Shop.Server</AssemblyName>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include=\"Microsoft.Data.SqlClient\" Version=\"5.1.5\" />
  </ItemGroup>
</Project>
";

const CHECKOUT: &str = "using Shop;

namespace Web;

public class Checkout
{
    // new OrderService().Save(1) in a comment is no call.
    public void Submit(Order order) =>
        new OrderService().Save(order);
}
";

fn client(reference: &str) -> String {
    format!("<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>\n  <ItemGroup>\n    {reference}\n  </ItemGroup>\n</Project>\n")
}

fn shop() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.write("Database/tables.sql", TABLES);
    sandbox.write("Database/procs/SaveOrder.sql", SAVE_ORDER);
    sandbox.write("Server/src/Order.cs", ORDER);
    sandbox.write("Server/src/OrderService.cs", ORDER_SERVICE);
    sandbox.write("Server/src/Server.csproj", SERVER);
    sandbox.write("Client/Web/Checkout.cs", CHECKOUT);
    sandbox.ok(&["bind", "server", "db"]);
    sandbox
}

/// Build a library for a test. nex itself never does that.
fn build(folder: &Path, name: &str, code: &str, output: &Path) {
    build_with(folder, name, code, output, "");
}

fn build_with(folder: &Path, name: &str, code: &str, output: &Path, more: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("Code.cs"), code).unwrap();
    let project = folder.join(format!("{name}.csproj"));
    let text = format!("<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>{more}</Project>");
    fs::write(&project, text).unwrap();
    let out = Command::new("dotnet")
        // No server may stay behind: it could keep the output open.
        .args(["build", "--nologo", "-nodeReuse:false"])
        .args(["-p:UseSharedCompilation=false", "--output"])
        .arg(output)
        .arg(&project)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{log}");
}

const TRACE: [&str; 3] = [
    "1 dbo/saveorder WRITES dbo/orders procs/SaveOrder.sql:5",
    "2 Shop.Server/Shop.OrderService.Save(Shop.Order) EXECUTES dbo/saveorder src/OrderService.cs:14",
    "3 Web/Web.Checkout.Submit(Shop.Order) CALLS Shop.Server/Shop.OrderService.Save(Shop.Order) Web/Checkout.cs:9",
];

fn trace(sandbox: &Sandbox) -> Vec<String> {
    sandbox.refs(&["db::dbo.Orders", "--depth", "3"])
}

#[test]
#[ignore = "needs the .NET workers"]
fn a_table_leads_to_its_callers_in_other_repositories() {
    let sandbox = shop();
    let library = "<Reference Include=\"Shop.Server\"><HintPath>..\\libs\\Shop.Server.dll</HintPath></Reference>";
    // The library is missing first, as it is when nobody commits it. The source has it all.
    for reference in [
        "<ProjectReference Include=\"..\\..\\Server\\src\\Server.csproj\" />",
        "<PackageReference Include=\"Shop.Server\" Version=\"1.0.0\" />",
        library,
    ] {
        sandbox.write("Client/Web/Web.csproj", &client(reference));
        assert_eq!(sandbox.scan(), [""; 0], "{reference}");
        assert_eq!(trace(&sandbox), TRACE, "{reference}");
        assert_eq!(
            sandbox.refs(&["Server.csproj"]),
            ["1 Web/Web.csproj BUILD_CANDIDATE src/Server.csproj Web/Web.csproj:4"]
        );
    }

    // Only the compiled library names the methods. Its last one is not in the source.
    let code = "namespace Shop;
public record Order(int Id, decimal Total);
public class OrderService { public void Save(Order order) { } public void Save(int id) { } public void Old() { } }";
    let libs = sandbox.0.join("Client/libs");
    build(&sandbox.0.join("build"), "Shop.Server", code, &libs);
    let more = "class Old { void M() { new Shop.OrderService().Old(); } }\n";
    sandbox.write("Client/Web/Old.cs", more);
    let missing = "local Web/Old.cs:1 not_found: Shop.OrderService.Old in Shop.Server".to_owned();
    assert_eq!(sandbox.scan(), [missing]);
    assert_eq!(trace(&sandbox), TRACE);
    assert_eq!(
        sandbox.refs(&["Server.csproj", "--depth", "9"]),
        [
            "1 libs/Shop.Server.dll BUILD_CANDIDATE src/Server.csproj libs/Shop.Server.dll:1",
            "2 Web/Web.csproj BUILD_CANDIDATE libs/Shop.Server.dll Web/Web.csproj:4",
        ]
    );

    // A second source that builds the same assembly: nothing tells which one is meant.
    sandbox.write("Copy/Copy.csproj", SERVER);
    sandbox.ok(&["add", "../Copy", "--as", "copy", "--allow-external"]);
    let gaps = sandbox.scan();
    let several = "Shop.OrderService.Save(Shop.Order) in Shop.Server may be from";
    assert!(
        !gaps.iter().any(|g| g.contains(several)),
        "no code of the copy defines the package: {gaps:?}"
    );
    sandbox.write(
        "Copy/OrderService.cs",
        "namespace Shop; class Unrelated { void M() { } }",
    );
    let gaps = sandbox.scan();
    let gap = format!("local Web/Checkout.cs:9 ambiguous: {several} copy or server");
    assert!(gaps.contains(&gap), "{gaps:?}");
    assert_eq!(trace(&sandbox), TRACE[..2]);

    // Without any source of the library its callers are unknown, which is a gap.
    sandbox.ok(&["remove", "copy"]);
    sandbox.ok(&["remove", "server"]);
    let gaps = sandbox.scan();
    let gap = "local Web/Checkout.cs:9 unknown_package: Shop.Server; no source defines it";
    assert!(gaps.contains(&gap.to_owned()), "{gaps:?}");
    assert_eq!(gaps.len(), 2, "one per caller: {gaps:?}");
    fs::remove_dir_all(&libs).unwrap();
    let gaps = sandbox.scan();
    assert_eq!(
        gaps,
        [
            "local Web/Checkout.cs:9 unresolved_call: nothing shows what OrderService.Save, OrderService mean",
            "local Web/Old.cs:1 unresolved_call: nothing shows what OrderService.Old, OrderService mean",
            "local Web/Web.csproj:4 not_found: Shop.Server; the library is not in any source",
        ]
    );
}

/// A helper that runs SQL is a method like any other. Whether its library is there or not
/// changes nothing, because its code is known.
#[test]
#[ignore = "needs the .NET workers"]
fn helpers_in_a_shared_library_lead_to_their_callers() {
    let sandbox = shop();
    let helper = "using System.Data;
using System.Data.Common;
using Client = Microsoft.Data.SqlClient;
namespace Common;
public static class SqlHelper
{
    public static int ExecuteNonQuery(string connection, CommandType type, string text) => 0;
    public static int ExecuteNonQuery(Client.SqlConnection connection, CommandType type, string text) => 0;
    public static int ExecuteNonQuery(Client.SqlTransaction transaction, CommandType type, string text) => 0;
    public static int Run(this DbConnection connection, string text) => 0;
    public static DbCommand Create(string text) => null;
}
";
    sandbox.write("Server/Common/SqlHelper.cs", helper);
    sandbox.write("Server/Common/Common.Data.csproj", &client(""));
    let library = "<Reference Include=\"Common.Data\"><HintPath>..\\libs\\Common.Data.dll</HintPath></Reference>";
    sandbox.write("Client/Data/Data.csproj", &client(library));
    let server = "<ProjectReference Include=\"..\\..\\Server\\src\\Server.csproj\" />";
    sandbox.write("Client/Web/Web.csproj", &client(server));
    let code = "using System.Data;
using Common;
class U
{
    Microsoft.Data.SqlClient.SqlConnection c;
    void A() { SqlHelper.ExecuteNonQuery(\"\", CommandType.StoredProcedure, \"dbo.SaveOrder\"); }
    void B() { SqlHelper.ExecuteNonQuery(c, CommandType.StoredProcedure, \"dbo.SaveOrder\"); }
    void C() { c.Run(\"dbo.SaveOrder\"); c?.Run(\"dbo.SaveOrder\"); }
    void D() { IDbCommand command = SqlHelper.Create(\"dbo.SaveOrder\"); }
}
";
    sandbox.write("Client/Data/U.cs", code);
    let callers = [
        ("A", 6, "ExecuteNonQuery(System.String,System.Data.CommandType,System.String)"),
        ("B", 7, "ExecuteNonQuery(Microsoft.Data.SqlClient.SqlConnection,System.Data.CommandType,System.String)"),
        ("C", 8, "Run(System.Data.Common.DbConnection,System.String)"),
        ("D", 9, "Create(System.String)"),
    ];
    let check = |state: &str| {
        assert_eq!(sandbox.scan(), [""; 0], "{state}");
        for (caller, line, method) in callers {
            let target = format!("Common.SqlHelper.{method}");
            assert_eq!(
                sandbox.refs(&[&target]),
                [format!(
                    "1 Data/U.{caller} CALLS Common.Data/{target} Data/U.cs:{line}"
                )],
                "{state}"
            );
        }
    };
    check("without the library");

    // The same code as a library. Its provider is signed, as the real one is. Only the
    // public key of that is needed here.
    let folder = sandbox.0.join("build/provider");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("key.snk"), PROVIDER_KEY).unwrap();
    let provider = "namespace Microsoft.Data.SqlClient; public abstract class SqlConnection : System.Data.Common.DbConnection { } public class SqlTransaction { }";
    let signed = "<PropertyGroup><SignAssembly>true</SignAssembly><PublicSign>true</PublicSign><AssemblyOriginatorKeyFile>key.snk</AssemblyOriginatorKeyFile><AssemblyVersion>5.0.0.0</AssemblyVersion></PropertyGroup>";
    let output = sandbox.0.join("build/bin");
    build_with(
        &folder,
        "Microsoft.Data.SqlClient",
        provider,
        &output,
        signed,
    );
    let reference = format!(
        "<ItemGroup><Reference Include=\"{}\" /></ItemGroup>",
        output.join("Microsoft.Data.SqlClient.dll").display()
    );
    let old = "public static int Old(string connection, CommandType type) => 0;\n}\n";
    let code = format!("{}{old}", helper.strip_suffix("}\n").unwrap());
    let folder = sandbox.0.join("build/common");
    build_with(&folder, "Common.Data", &code, &output, &reference);
    let libs = sandbox.0.join("Client/libs");
    fs::create_dir_all(&libs).unwrap();
    fs::copy(output.join("Common.Data.dll"), libs.join("Common.Data.dll")).unwrap();
    check("with the library");

    // Only the library has this one.
    let more = "class V { void M() { Common.SqlHelper.Old(\"\", System.Data.CommandType.Text); } }";
    sandbox.write("Client/Data/V.cs", more);
    let old = "Common.SqlHelper.Old(System.String,System.Data.CommandType) in Common.Data";
    assert_eq!(
        sandbox.scan(),
        [format!("local Data/V.cs:1 not_found: {old}")]
    );

    // Without its code nothing tells what a helper runs.
    fs::remove_dir_all(sandbox.0.join("Server/Common")).unwrap();
    let runs = |place: &str, name: &str| {
        format!("local Data/{place} unsupported_database_call: {name} runs SQL in code that is not analyzed")
    };
    assert_eq!(
        sandbox.scan(),
        [
            runs("U.cs:6", "ExecuteNonQuery"),
            runs("U.cs:7", "ExecuteNonQuery"),
            runs("U.cs:8", "Run"),
            runs("U.cs:9", "Create"),
            runs("V.cs:1", "Old"),
        ]
    );
}

#[test]
#[ignore = "needs the .NET workers"]
fn sql_in_code_only_reaches_the_bound_database() {
    let sandbox = shop();
    let code = r#"using System.Data;
using System.Data.SqlClient;
class Orders
{
    SqlConnection c;
    void Text() { new SqlCommand("SELECT * FROM dbo.Orders", c); }
    void Name() { new SqlCommand("SaveOrder", c) { CommandType = CommandType.Text }; }
    void Dynamic(string name) { new SqlCommand(name, c) { CommandType = CommandType.StoredProcedure }; }
    void Missing() { new SqlCommand("dbo.Order", c) { CommandType = CommandType.StoredProcedure }; }
    void Broken()
    {
        new SqlCommand(@"SELECT 'nex_secret'
            FROM FROM", c);
    }
    void Unterminated() { new SqlCommand("SELECT 'nex_secret", c); }
    // new SqlCommand("dbo.SaveOrder", c)
    string text = "new SqlCommand(\"dbo.SaveOrder\", c)";
    void Save(int id) { Save("dbo.SaveOrder"); }
    void Save(string id) { }
}
namespace Other { class SqlCommand { public SqlCommand(string s) { } } class A { void M() { new SqlCommand("dbo.SaveOrder"); } } }
"#;
    sandbox.write("Client/Data/Orders.cs", code);
    sandbox.write("Client/Data/Data.csproj", &client(""));
    sandbox.write(
        "Client/Web/Web.csproj",
        &client("<ProjectReference Include=\"..\\..\\Server\\src\\Server.csproj\" />"),
    );
    let gap = |line: u32, rest: &str| format!("local Data/Orders.cs:{line} {rest}");
    let dynamic = gap(8, "dynamic_sql: the text of SqlCommand is not constant");
    let unterminated = gap(
        15,
        "parse_error: syntax error 46030; this SQL input is not analyzed",
    );
    let broken = gap(
        13,
        "parse_error: syntax error 46010; this part is not analyzed",
    );
    assert_eq!(
        sandbox.scan(),
        [
            gap(6, "ambiguous: dbo.Orders may be db::dbo.orders"),
            gap(7, "ambiguous: SaveOrder may be db::dbo.saveorder"),
            dynamic.clone(),
            gap(9, "not_found: dbo.Order"),
            broken.clone(),
            unterminated.clone(),
        ]
    );
    let found = trace(&sandbox);
    let (possible, confirmed) = found.split_last().unwrap();
    assert_eq!(confirmed, TRACE);
    assert_eq!(
        possible,
        "? Data/Orders.Text POSSIBLE dbo/orders Data/Orders.cs:6"
    );

    sandbox.ok(&["bind", "local", "db"]);
    assert_eq!(
        sandbox.scan(),
        [
            dynamic,
            gap(9, "not_found: dbo.Order"),
            broken,
            unterminated
        ]
    );
    assert_eq!(
        trace(&sandbox),
        [
            "1 Data/Orders.Text READS dbo/orders Data/Orders.cs:6",
            TRACE[0],
            "2 Data/Orders.Name EXECUTES dbo/saveorder Data/Orders.cs:7",
            TRACE[1],
            TRACE[2],
        ]
    );
}

#[test]
#[ignore = "needs the .NET workers"]
fn replacing_a_shared_library_affects_every_project_that_uses_it() {
    let sandbox = shop();
    sandbox.write(
        "Client/Web/Web.csproj",
        &client("<ProjectReference Include=\"..\\..\\Server\\src\\Server.csproj\" />"),
    );
    let libs = sandbox.0.join("Server/libs");
    let code = "namespace Shared; public static class Tool { public static void Run() { } }";
    build(&sandbox.0.join("build"), "Shared", code, &libs);
    fs::create_dir_all(sandbox.0.join("Client/libs")).unwrap();
    fs::copy(
        libs.join("Shared.dll"),
        sandbox.0.join("Client/libs/Shared.dll"),
    )
    .unwrap();

    let reference = |path: &str| {
        format!("<Reference Include=\"Shared\"><HintPath>{path}</HintPath></Reference>")
    };
    let project = |items: &str| {
        format!("<Project Sdk=\"Microsoft.NET.Sdk\">\n  <ItemGroup>\n    {items}\n  </ItemGroup>\n</Project>")
    };
    let mut expected = Vec::new();
    for i in 0..69 {
        let (path, text, evidence) = match i % 6 {
            0 => (
                format!("Server/a/P{i}/P{i}.csproj"),
                project(&reference("..\\..\\libs\\Shared.dll")),
                None,
            ),
            1 => (
                format!("Server/b/c/P{i}/P{i}.csproj"),
                project(&reference("../../../LIBS/shared.DLL")),
                None,
            ),
            2 => (
                format!("Server/P{i}/P{i}.csproj"),
                project("<Reference Include=\"..\\libs\\Shared.dll\" />"),
                None,
            ),
            3 => (
                format!("Server/P{i}/P{i}.csproj"),
                project(&reference("..\\libs\\Shared.dll").replace(
                    "Include",
                    "Condition=\"'$(Configuration)' == 'Debug'\" Include",
                )),
                None,
            ),
            4 => (
                format!("Server/props/P{i}/P{i}.csproj"),
                project(""),
                Some("props/Directory.Build.props:4"),
            ),
            // From another repository.
            _ => (
                format!("Client/x/P{i}/P{i}.csproj"),
                project(&reference("..\\..\\..\\Server\\libs\\Shared.dll")),
                None,
            ),
        };
        sandbox.write(&path, &text);
        let (_, file) = path.split_once('/').unwrap();
        let evidence = evidence.map_or_else(|| format!("{file}:3"), str::to_owned);
        expected.push(format!(
            "1 {file} BUILD_CANDIDATE libs/Shared.dll {evidence}"
        ));
    }
    let props = format!("<Project>\n  <PropertyGroup><Libs>$(MSBuildThisFileDirectory)..\\libs\\</Libs></PropertyGroup>\n  <ItemGroup>\n    {}\n  </ItemGroup>\n</Project>", reference("$(Libs)Shared.dll"));
    sandbox.write("Server/props/Directory.Build.props", &props);
    // Neither uses that file: one has a copy, one a project, and one cannot be evaluated.
    sandbox.write(
        "Client/y/Copy.csproj",
        &project(&reference("..\\libs\\Shared.dll")),
    );
    sandbox.write(
        "Server/user/User.csproj",
        &project("<ProjectReference Include=\"..\\a\\P0\\P0.csproj\" />"),
    );
    sandbox.write(
        "Server/lost/Lost.csproj",
        &project(&reference("$(Lost)\\Shared.dll")),
    );

    let lost = "server lost/Lost.csproj:3 unresolved_property: Shared; its path uses $(Lost)";
    assert_eq!(sandbox.scan(), [lost]);
    expected.sort();
    let mut found = sandbox.refs(&["server::libs/Shared.dll"]);
    found.sort();
    assert_eq!(found.len(), 69);
    assert_eq!(found, expected);
    let through = sandbox.refs(&["server::libs/Shared.dll", "--depth", "2"]);
    assert_eq!(
        through[69..],
        ["2 user/User.csproj BUILD_CANDIDATE a/P0/P0.csproj user/User.csproj:3"]
    );
    assert_eq!(sandbox.refs(&["local::libs/Shared.dll"]).len(), 1);
    // Candidates never mix with what is certain to run.
    assert_eq!(sandbox.refs(&["db::dbo.Orders", "--depth", "99"]), TRACE);
}

/// Enough files that several threads work, with relations between them and gaps.
#[test]
#[ignore = "needs the .NET workers"]
fn number_of_jobs_limits_the_workers_and_never_changes_the_snapshot() {
    let sandbox = Sandbox::new();
    sandbox.ok(&["bind", "server", "db"]);
    sandbox.write(
        "Server/Server.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\"/>",
    );
    for i in 0..30 {
        let next = (i + 1) % 30;
        let table = format!("CREATE TABLE dbo.T{i} (Id int)");
        sandbox.write(&format!("Database/T{i}.sql"), &table);
        let body = format!("UPDATE dbo.T{next} SET Id = 1\nEXEC dbo.Missing{i}");
        let procedure = format!("CREATE PROCEDURE dbo.P{i} AS\n{body}");
        sandbox.write(&format!("Database/P{i}.sql"), &procedure);
        let run = format!("new SqlCommand(\"EXEC dbo.P{i}\", c).ExecuteNonQuery()");
        let class = format!("using System.Data.SqlClient;\nclass A{i} {{ public static void M(SqlConnection c, string s) {{ {run}; A{next}.M(c, s); new SqlCommand(s, c).ExecuteNonQuery(); }} }}");
        sandbox.write(&format!("Server/A{i}.cs"), &class);
    }
    let index = sandbox.0.join("Client/.nex/index.db");
    let mut expected = None;
    for jobs in [1, 2, 4] {
        let out = Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(sandbox.0.join("Client"))
            .args(["scan", "--full", "--json", "--jobs", &jobs.to_string()])
            .env("NEX_TIMING", "1")
            .output()
            .unwrap();
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{error}");
        let lines = error
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        let workers: Vec<Value> = lines
            .filter(|line: &Value| line["cpu_ms"].is_number())
            .collect();
        // Scripts, programs, and then the SQL in these.
        assert_eq!(workers.len(), 3, "{error}");
        for worker in &workers {
            assert_eq!(
                (&worker["jobs"], &worker["threads"]),
                (&jobs.into(), &jobs.into())
            );
        }

        let mut report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["snapshot"] = Value::Null;
        assert_eq!(report["gaps"].as_array().unwrap().len(), 60, "{report}");
        let connection = rusqlite::Connection::open(&index).unwrap();
        let query = "SELECT fingerprint FROM versions ORDER BY snapshot DESC LIMIT 1";
        let get = |row: &rusqlite::Row| row.get::<_, String>(0);
        let fingerprint = connection.query_row(query, [], get).unwrap();
        let refs = sandbox.refs(&["db::dbo.T1", "--depth", "50"]);
        // The writer and all 30 methods, which call each other in a circle.
        assert_eq!(refs.len(), 31, "{refs:?}");
        let found = Some((report, fingerprint, refs));
        assert!(expected.is_none() || found == expected, "{jobs} jobs");
        expected = found;
    }
}

/// The library is not there. Without a declaration nothing would show that it runs SQL.
#[test]
#[ignore = "needs the .NET workers"]
fn declared_helpers_lead_to_their_callers() {
    let sandbox = shop();
    sandbox.write(
        "Client/Data/Orders.cs",
        r#"class Orders
{
    void Load() { DbHelper.LoadTable(@"SELECT Id
        FROM dbo.Orders"); }
    void Save(int id) { DbHelper.RunSql("dbo.SaveOrder", id); }
    void Any(string sql) { DbHelper.RunSql(sql); }
}
"#,
    );
    let library =
        "<Reference Include=\"Helpers\"><HintPath>..\\lib\\Helpers.dll</HintPath></Reference>";
    sandbox.write("Client/Data/Data.csproj", &client(library));
    sandbox.ok(&["bind", "local", "db"]);
    let of_orders = |lines: Vec<String>| -> Vec<String> {
        let mut lines = lines;
        lines.retain(|l| l.contains("Data/Orders.cs") && !l.contains("unresolved_call"));
        lines
    };
    let before = sandbox.scan();
    // Nothing shows that the name of a procedure is SQL.
    let gap = "unsupported_database_call: LoadTable gets SQL, but its code is not analyzed";
    assert_eq!(
        of_orders(before.clone()),
        [format!("local Data/Orders.cs:3 {gap}")]
    );
    let confirmed = sandbox.refs(&["db::dbo.Orders", "--depth", "9"]);

    let config = "Client/.nex/config.toml";
    let usual = fs::read_to_string(sandbox.0.join(config)).unwrap();
    let call = "\n[[sql_calls]]\ntype = \"DbHelper\"\nmethods = [\"LoadTable\", \"RunSql\"]\nsql_argument = 0\n";
    sandbox.write(config, &format!("{usual}{call}"));
    let status = sandbox.ok(&["status"]);
    assert!(status.contains("declared SQL calls"), "{status}");
    assert_eq!(
        of_orders(sandbox.scan()),
        ["local Data/Orders.cs:6 dynamic_sql: the text of RunSql is not constant"]
    );
    let mut found = sandbox.refs(&["db::dbo.Orders", "--depth", "9"]);
    found.retain(|line| !confirmed.contains(line));
    assert_eq!(
        found,
        [
            "1 Data/Orders.Load READS dbo/orders Data/Orders.cs:4",
            "2 Data/Orders.Save(System.Int32) EXECUTES dbo/saveorder Data/Orders.cs:5",
        ]
    );
    sandbox.write(config, &usual);
    assert_eq!(sandbox.scan(), before);
}

/// Only names that are written completely lead somewhere. The rest stays a gap.
#[test]
#[ignore = "needs the .NET workers"]
fn sql_that_is_put_together_leads_to_what_it_names() {
    let sandbox = shop();
    sandbox.write("Client/Data/Data.csproj", &client(""));
    sandbox.write(
        "Client/Data/Orders.cs",
        r#"using System.Data.SqlClient;
class Orders
{
    void Load(bool open)
    {
        var sql = "SELECT Id";
        sql += " FROM dbo.Orders";
        if (open)
            sql += " WHERE Status = 1";
        new SqlCommand(sql);
    }
    void Save(string id) { new SqlCommand("EXEC dbo.SaveOrder '" + id + "'"); }
    void Archive(string year) { new SqlCommand($"DELETE FROM dbo.Orders{year}"); }
}
"#,
    );
    sandbox.ok(&["bind", "local", "db"]);
    let mut gaps = sandbox.scan();
    gaps.retain(|l| l.contains("Data/Orders.cs"));
    let part = "dynamic_sql: only parts of the text of SqlCommand are constant";
    assert_eq!(
        gaps,
        [12, 13].map(|line| format!("local Data/Orders.cs:{line} {part}"))
    );
    let mut found = sandbox.refs(&["db::dbo.Orders", "--depth", "9"]);
    found.retain(|line| line.contains("Data/Orders.cs"));
    assert_eq!(
        found,
        [
            "1 Data/Orders.Load(System.Boolean) READS dbo/orders Data/Orders.cs:7",
            "2 Data/Orders.Save(System.String) EXECUTES dbo/saveorder Data/Orders.cs:12",
        ]
    );
}
