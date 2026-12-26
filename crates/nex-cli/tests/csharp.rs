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
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("Code.cs"), code).unwrap();
    let project = folder.join(format!("{name}.csproj"));
    let text = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>";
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
        ]
    );
    assert_eq!(trace(&sandbox), TRACE);

    sandbox.ok(&["bind", "local", "db"]);
    assert_eq!(
        sandbox.scan(),
        [dynamic, gap(9, "not_found: dbo.Order"), broken]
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
