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
        report["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(gap)
            .collect()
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

const SAVE_ORDER: &str = "CREATE PROCEDURE dbo.SaveOrder @id int, @total money AS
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
        .args(["build", "--nologo", "--output"])
        .arg(output)
        .arg(&project)
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{log}");
}

#[test]
#[ignore = "needs the .NET workers"]
fn explore() {
    let sandbox = shop();
    let reference = "<ProjectReference Include=\"..\\..\\Server\\src\\Server.csproj\" />";
    sandbox.write("Client/Web/Web.csproj", &client(reference));
    println!("{:#?}", sandbox.scan());
    println!("{}", sandbox.ok(&["scan"]));
    println!("{}", sandbox.ok(&["refs", "db::dbo.Orders", "--depth", "3"]));
    println!("{:#?}", sandbox.refs(&["Server.csproj", "--depth", "3"]));
    let reference = "<Reference Include=\"Shop.Server\"><HintPath>..\\libs\\Shop.Server.dll</HintPath></Reference>";
    sandbox.write("Client/Web/Web.csproj", &client(reference));
    println!("{:#?}", sandbox.scan());
    println!("{:#?}", sandbox.refs(&["db::dbo.Orders", "--depth", "3"]));
    let code = "namespace Shop; public record Order(int Id, decimal Total); public class OrderService { public void Save(Order order) { } public void Save(int id) { } }";
    build(&sandbox.0.join("build"), "Shop.Server", code, &sandbox.0.join("Client/libs"));
    println!("{:#?}", sandbox.scan());
    println!("{:#?}", sandbox.refs(&["db::dbo.Orders", "--depth", "3"]));
    println!("{:#?}", sandbox.refs(&["Server.csproj", "--depth", "3"]));
}
