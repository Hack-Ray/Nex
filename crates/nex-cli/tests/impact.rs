//! `nex status`, `nex impact` and repeated scans. The tests with the real .NET workers run
//! with `-- --ignored` after building them; see README.md.

use nex_core::{latest_graph, Graph};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{self, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

const WORKERS: [&str; 2] = ["NEX_SQL_WORKER", "NEX_CSHARP_WORKER"];

struct Sandbox {
    folder: PathBuf,
    /// Use the real workers.
    workers: bool,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

const ORDERS: &str = "CREATE TABLE dbo.Orders (Id int, Total money)\n";

const SAVE_ORDER: &str = "CREATE PROCEDURE dbo.SaveOrder @id int AS
UPDATE dbo.Orders SET Total = 0 WHERE Id = @id
";

const CLOSE_ORDER: &str = "CREATE PROCEDURE dbo.CloseOrder @id int AS
DELETE FROM dbo.Orders WHERE Id = @id
";

const SERVER: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework><AssemblyName>Shop.Server</AssemblyName></PropertyGroup>
  <ItemGroup><Reference Include=\"Shared\"><HintPath>libs/Shared.dll</HintPath></Reference></ItemGroup>
</Project>
";

const ORDER_SERVICE: &str = "using System.Data;
using System.Data.SqlClient;
namespace Shop;
public class OrderService
{
    private const string SaveName = \"dbo.SaveOrder\";
    public void Save(int id) => Run(SaveName);
    public void Close(int id)
    {
        using var command = new SqlCommand(\"dbo.CloseOrder\", new SqlConnection(\"\"));
        command.CommandType = CommandType.StoredProcedure;
        command.ExecuteNonQuery();
    }
    private void Run(string name) { }
}
";

const CLIENT: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>
  <ItemGroup><ProjectReference Include=\"../../Server/Server.csproj\" /></ItemGroup>
</Project>
";

const CHECKOUT: &str = "namespace Web;
public class Checkout
{
    public void Submit(int id) => new Shop.OrderService().Save(id);
    public void Cancel(int id) => new Shop.OrderService().Close(id);
}
";

impl Sandbox {
    /// `Client` with the sources `server` and `db`, each in its own repository.
    fn new(workers: bool) -> Self {
        for worker in WORKERS.iter().filter(|_| workers) {
            assert!(
                env::var_os(worker).is_some(),
                "set {worker} to the built worker"
            );
        }
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!("nex-impact-{}-{id}", process::id()));
        let sandbox = Self { folder, workers };
        sandbox.write("Database/tables.sql", ORDERS);
        sandbox.write("Database/procs/SaveOrder.sql", SAVE_ORDER);
        sandbox.write("Database/procs/CloseOrder.sql", CLOSE_ORDER);
        sandbox.write("Server/Server.csproj", SERVER);
        sandbox.write("Server/OrderService.cs", ORDER_SERVICE);
        sandbox.write("Server/libs/Shared.dll", b"no library");
        sandbox.write("Client/Web/Web.csproj", CLIENT);
        sandbox.write("Client/Web/Checkout.cs", CHECKOUT);
        for name in ["Database", "Server", "Client"] {
            sandbox.git(name, &["init", "--quiet"]);
            sandbox.commit(name);
        }
        sandbox.ok(&["init"]);
        for (path, alias) in [("../Server", "server"), ("../Database", "db")] {
            sandbox.ok(&["add", path, "--as", alias, "--allow-external"]);
        }
        sandbox.ok(&["bind", "server", "db"]);
        sandbox
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn edit(&self, path: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.folder.join(path)).unwrap();
        assert!(text.contains(from), "{from} is not in {path}");
        self.write(path, text.replace(from, to));
    }

    fn delete(&self, path: &str) {
        fs::remove_file(self.folder.join(path)).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        fs::rename(self.folder.join(from), self.folder.join(to)).unwrap();
    }

    fn git(&self, name: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=demo",
                "-c",
                "user.email=demo@example.invalid",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.folder.join(name))
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, name: &str) -> String {
        self.git(name, &["add", "--all"]);
        self.git(name, &["commit", "--quiet", "--message", "test"]);
        self.git(name, &["rev-parse", "HEAD"])
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_nex"));
        if !self.workers {
            WORKERS.iter().for_each(|worker| {
                command.env_remove(worker);
            });
        }
        command
            .current_dir(self.folder.join("Client"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {error}");
        assert_eq!(error, "");
        let text = String::from_utf8(out.stdout).unwrap();
        if ["scan", "status", "impact"].contains(&args[0]) {
            let folder = self.folder.file_name().unwrap().to_str().unwrap();
            assert!(!text.contains(folder), "an absolute path is shown: {text}");
        }
        text
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(&[args, &["--json"]].concat())).unwrap()
    }

    fn graph(&self) -> Graph {
        latest_graph(&self.folder.join("Client")).unwrap()
    }

    /// Lines of `nex impact` about objects and what is not confirmed.
    fn impact(&self, args: &[&str]) -> Vec<String> {
        let text = self.ok(&[&["impact"], args].concat());
        let starts = [
            "deleted  ",
            "modified",
            "added  ",
            "unconfirmed",
            "Unconfirmed:",
        ];
        let lines = text.lines();
        let lines = lines.skip_while(|l| !starts.iter().any(|start| l.starts_with(start)));
        lines.map(str::to_owned).collect()
    }
}

#[test]
fn status_shows_commits_uncommitted_files_and_the_state_of_the_index() {
    let sandbox = Sandbox::new(false);
    let commit = sandbox.git("Database", &["rev-parse", "HEAD"]);
    let short = &commit[..12];
    let text = sandbox.ok(&["status"]);
    assert!(
        text.starts_with("Not scanned yet; run `nex scan`\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("db  not scanned  commit {short}\n"))
            || text.ends_with(&format!("db  not scanned  commit {short}\n")),
        "{text}"
    );

    sandbox.ok(&["scan"]);
    let report = sandbox.json(&["status"]);
    assert_eq!(report["index"], "current");
    assert_eq!(report["sources"][2]["scanned"]["commit"], commit);
    assert_eq!(report["sources"][2]["scanned"]["uncommitted"], 0);
    // `.nex` itself is no change of the project.
    assert_eq!(
        report["sources"][0]["now"]["uncommitted"],
        serde_json::json!([])
    );

    sandbox.edit("Database/procs/SaveOrder.sql", "0", "1");
    sandbox.write(
        "Database/procs/New.sql",
        "CREATE PROCEDURE dbo.New AS SELECT 1",
    );
    sandbox.write("Database/notes.txt", "text");
    let report = sandbox.json(&["status"]);
    assert_eq!(report["index"], "outdated");
    let db = &report["sources"][2];
    assert_eq!(db["state"], "outdated");
    assert_eq!(
        db["now"]["uncommitted"],
        serde_json::json!(["notes.txt", "procs/New.sql", "procs/SaveOrder.sql"])
    );
    assert_eq!(
        db["changes"],
        serde_json::json!([
            {"file": "procs/New.sql", "change": "added"},
            {"file": "procs/SaveOrder.sql", "change": "modified"},
        ])
    );
    // A commit does not make the index newer, and a scan of it does not need one.
    let second = sandbox.commit("Database");
    let text = sandbox.ok(&["status"]);
    let line = format!(
        "db  outdated  commit {}  (scanned at commit {short})",
        &second[..12]
    );
    assert!(text.contains(&line), "{text}");
    sandbox.ok(&["scan"]);

    sandbox.rename("Database", "Away");
    let text = sandbox.ok(&["status"]);
    let line = format!(
        "db  offline: the folder cannot be opened  (scanned at commit {})",
        &second[..12]
    );
    assert!(text.contains(&line), "{text}");
    assert!(!sandbox.run(&["scan"]).status.success());
}

#[test]
fn a_source_without_git_works_like_any_other() {
    let sandbox = Sandbox::new(false);
    fs::remove_dir_all(sandbox.folder.join("Database/.git")).unwrap();
    sandbox.ok(&["scan"]);
    let text = sandbox.ok(&["status"]);
    assert!(text.contains("db  current  not in Git"), "{text}");
    sandbox.edit("Database/tables.sql", "money", "int");
    let text = sandbox.ok(&["status"]);
    assert!(
        text.contains("db  outdated  not in Git\n  modified  tables.sql"),
        "{text}"
    );
}

/// The real `git` may be configured not to start anything. This one tells how it is called.
#[cfg(unix)]
#[test]
fn git_is_called_without_programs_and_variables_of_others() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new(false);
    let script = "#!/bin/sh
{ echo \"call $*\"; env | grep ^GIT_; } >>\"$0.log\"
case \"$*\" in
    *--get-regexp*) printf 'filter.evil.clean\\0filter.evil.required\\0' ;;
    *--show-prefix*) echo ;;
    *--porcelain*) printf '# branch.oid 0123456789abcdef\\0' ;;
esac
";
    sandbox.write("bin/git", script);
    let program = sandbox.folder.join("bin/git");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let path = env::var_os("PATH").unwrap_or_default();
    let folders = [sandbox.folder.join("bin")]
        .into_iter()
        .chain(env::split_paths(&path));
    let out = Command::new(env!("CARGO_BIN_EXE_nex"))
        .current_dir(sandbox.folder.join("Client"))
        .arg("status")
        .env("PATH", env::join_paths(folders).unwrap())
        .env("GIT_DIR", "/elsewhere")
        .env("GIT_EXTERNAL_DIFF", "evil")
        .env("GIT_CONFIG_GLOBAL", "/settings/of/the/user")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("commit 0123456789ab"), "{text}");

    let log = fs::read_to_string(sandbox.folder.join("bin/git.log")).unwrap();
    let calls: Vec<_> = log.split("call ").skip(1).collect();
    assert!(!calls.is_empty());
    for call in calls {
        let (args, variables) = call.split_once('\n').unwrap();
        for part in [
            "--no-optional-locks",
            "-c core.fsmonitor= ",
            "-c core.hooksPath=/dev/null",
        ] {
            assert!(args.contains(part), "{part}: {args}");
        }
        // Reading the names of the filters starts none.
        if !args.contains("--get-regexp") {
            let off = "-c filter.evil.clean= -c filter.evil.required=false ";
            assert!(args.contains(off), "{args}");
        }
        assert!(!variables.contains("GIT_DIR=") && !variables.contains("GIT_EXTERNAL_DIFF="));
        for kept in [
            "GIT_CONFIG_GLOBAL=/settings/of/the/user\n",
            "GIT_OPTIONAL_LOCKS=0\n",
            "GIT_ALLOW_PROTOCOL=none\n",
            "GIT_NO_LAZY_FETCH=1\n",
        ] {
            assert!(variables.contains(kept), "{kept}: {variables}");
        }
    }
}

/// Git runs inside of each source, so a relative folder of PATH would lead to its files.
#[cfg(unix)]
#[test]
fn a_source_cannot_supply_git_through_a_relative_path() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new(false);
    for name in ["Client", "Server"] {
        sandbox.write(&format!("{name}/git"), "#!/bin/sh\necho >\"$0.ran\"\n");
        let program = sandbox.folder.join(name).join("git");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let commit = sandbox.commit("Server");
    let path = env::var("PATH").unwrap();
    for start in [".", ""] {
        let out = Command::new(env!("CARGO_BIN_EXE_nex"))
            .current_dir(sandbox.folder.join("Client"))
            .arg("status")
            .env("PATH", format!("{start}:{path}"))
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(&commit[..12]), "{start}: {text}");
        for name in ["Client", "Server"] {
            assert!(!sandbox.folder.join(name).join("git.ran").exists());
        }
    }
}

#[test]
fn wrong_options_and_missing_snapshots_are_errors() {
    let sandbox = Sandbox::new(false);
    let code = |args: &[&str]| {
        let out = sandbox.run(&[args, &["--json"]].concat());
        assert!(!out.status.success(), "{args:?}");
        let error: Value = serde_json::from_slice(&out.stdout).unwrap();
        error["error"].as_str().unwrap().to_owned()
    };
    assert_eq!(code(&["impact"]), "not_scanned");
    sandbox.ok(&["scan"]);
    assert_eq!(code(&["impact", "--base", "9"]), "unknown_snapshot");
    for args in [
        &["impact", "--base"][..],
        &["impact", "--base", "x"],
        &["impact", "--base", "1", "--base", "1"],
        &["impact", "--depth", "-1"],
        &["impact", "--full"],
        &["impact", "extra"],
        &["scan", "--base", "1"],
        &["status", "--full"],
        &["status", "extra"],
    ] {
        assert_eq!(code(args), "usage", "{args:?}");
    }
}

#[test]
#[ignore = "needs the .NET workers"]
fn deleted_new_and_changed_procedures_lead_to_their_callers() {
    let sandbox = Sandbox::new(true);
    let first = sandbox.json(&["scan"]);
    assert_eq!(first["gaps"].as_array().unwrap().len(), 1, "{first}");
    let text = sandbox.ok(&["impact"]);
    assert!(text.ends_with("No object changed\n"), "{text}");

    sandbox.delete("Database/procs/CloseOrder.sql");
    sandbox.edit("Database/tables.sql", "money", "decimal(19, 4)");
    sandbox.write(
        "Database/procs/Archive.sql",
        "CREATE PROCEDURE dbo.Archive AS EXEC dbo.SaveOrder 1",
    );
    // Only the comment is new.
    sandbox.edit(
        "Database/procs/SaveOrder.sql",
        "UPDATE",
        "-- all\r\n  UPDATE",
    );
    let expected = [
        "deleted  db::dbo.closeorder  procs/CloseOrder.sql:1",
        "  1  old  server::Shop.OrderService.Close(System.Int32)  EXECUTES db::dbo.closeorder  OrderService.cs:10",
        "  2  old  local::Web.Checkout.Cancel(System.Int32)  CALLS server::Shop.OrderService.Close(System.Int32)  Web/Checkout.cs:5",
        "modified  db::dbo.orders  tables.sql:1",
        "  1  old  db::dbo.closeorder  WRITES db::dbo.orders  procs/CloseOrder.sql:2",
        "  1  both  db::dbo.saveorder  WRITES db::dbo.orders  procs/SaveOrder.sql:3",
        "  2  new  db::dbo.archive  EXECUTES db::dbo.saveorder  procs/Archive.sql:1",
        "  2  old  server::Shop.OrderService.Close(System.Int32)  EXECUTES db::dbo.closeorder  OrderService.cs:10",
        "  3  old  local::Web.Checkout.Cancel(System.Int32)  CALLS server::Shop.OrderService.Close(System.Int32)  Web/Checkout.cs:5",
        "added  db::dbo.archive  procs/Archive.sql:1",
    ];
    assert_eq!(sandbox.impact(&[]), expected);
    // Comparing does not move the base, and a scan leaves the earlier one.
    assert_eq!(sandbox.impact(&[]), expected);
    sandbox.ok(&["scan"]);
    assert!(sandbox.ok(&["impact"]).contains("nex impact --base 1"));
    assert_eq!(sandbox.impact(&["--base", "1"]), expected);

    // The server is offline: nothing of it is deleted, and its calls stay visible.
    sandbox.rename("Server", "Away");
    let shown = sandbox.impact(&["--base", "1"]);
    let offline = "  server  offline: the folder cannot be opened; its objects are not compared";
    let expected = [&expected[..], &["Unconfirmed:", offline]].concat();
    assert_eq!(shown, expected);
}

#[test]
#[ignore = "needs the .NET workers"]
fn changed_signatures_and_constants_in_code_are_found() {
    let sandbox = Sandbox::new(true);
    sandbox.ok(&["scan"]);
    // Another overload is another method.
    sandbox.edit("Server/OrderService.cs", "Close(int id)", "Close(long id)");
    let method = |parameter: &str| format!("server::Shop.OrderService.Close(System.{parameter})");
    let cancel = "local::Web.Checkout.Cancel(System.Int32)  CALLS";
    assert_eq!(
        sandbox.impact(&[]),
        [
            format!("deleted  {}  OrderService.cs:8", method("Int32")),
            format!("  1  old  {cancel} {}  Web/Checkout.cs:5", method("Int32")),
            format!("added  {}  OrderService.cs:8", method("Int64")),
            format!("  1  new  {cancel} {}  Web/Checkout.cs:5", method("Int64")),
        ]
    );
    sandbox.write("Server/OrderService.cs", ORDER_SERVICE);

    // A constant is no object. Whoever may use it counts as changed.
    sandbox.edit("Server/OrderService.cs", "dbo.SaveOrder", "dbo.Other");
    let report = sandbox.json(&["impact"]);
    let changes = report["changes"].as_array().unwrap();
    let names: Vec<_> = changes
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"server::Shop.OrderService.Save(System.Int32)"),
        "{names:?}"
    );
    assert!(changes
        .iter()
        .all(|c| c["change"] == "modified" && c["reason"] == "surroundings"));
    assert_eq!(report["unconfirmed"][0]["code"], "untraced");
    sandbox.write("Server/OrderService.cs", ORDER_SERVICE);

    // A syntax error hides methods, but does not delete them.
    sandbox.edit(
        "Server/OrderService.cs",
        "public class",
        "public class class",
    );
    let report = sandbox.json(&["impact"]);
    let changes = report["changes"].as_array().unwrap();
    assert!(!changes.is_empty());
    let unsure = |c: &Value| c["change"] == "unconfirmed" && c["reason"] == "parse_error";
    assert!(changes.iter().all(unsure), "{report}");
    sandbox.write("Server/OrderService.cs", ORDER_SERVICE);

    // The library leads to the projects that use it.
    sandbox.write("Server/libs/Shared.dll", b"another one");
    assert_eq!(
        sandbox.impact(&[]),
        [
            "modified  server::libs/Shared.dll  libs/Shared.dll:1",
            "  1  both  server::Server.csproj  BUILD_CANDIDATE server::libs/Shared.dll  Server.csproj:3",
            "  2  both  local::Web/Web.csproj  BUILD_CANDIDATE server::Server.csproj  Web/Web.csproj:3",
        ]
    );
}

#[test]
#[ignore = "needs the .NET workers"]
fn repeated_scans_find_the_same_as_full_scans() {
    let sandbox = Sandbox::new(true);
    let usage = |report: &Value| {
        let analyzers = report["analyzers"].as_array().unwrap();
        let analyzed = |a: &Value| a["analyzed"].as_u64().unwrap();
        [analyzed(&analyzers[0]), analyzed(&analyzers[1])]
    };
    let check = |name: &str| {
        let report = sandbox.json(&["scan"]);
        let quick = sandbox.graph();
        let complete = sandbox.json(&["scan", "--full"]);
        assert!(quick == sandbox.graph(), "{name}");
        for key in ["gaps", "sources", "skipped", "objects", "edges"] {
            assert_eq!(report[key], complete[key], "{name}");
        }
        // The same input and result, down to the hashes.
        let kept = sandbox.json(&["status"])["snapshots"]
            .as_array()
            .unwrap()
            .len();
        (usage(&report), kept)
    };
    assert_eq!(check("first").1, 1);
    // No worker, so no Compilation either.
    assert_eq!(check("nothing"), ([0, 0], 1));

    let library = |name: &str| {
        let worker = PathBuf::from(env::var_os("NEX_CSHARP_WORKER").unwrap());
        fs::read(worker.with_file_name(name)).unwrap()
    };
    /// A name, what to do, and how much is analyzed after it: SQL and C#.
    type Step<'a> = (&'a str, &'a dyn Fn(), [u64; 2]);
    let steps: [Step; 12] = [
        (
            "changed SQL",
            &|| sandbox.edit("Database/procs/SaveOrder.sql", "0", "1"),
            [1, 0],
        ),
        (
            "new SQL",
            &|| sandbox.write("Database/new.sql", "EXEC dbo.SaveOrder 1"),
            [1, 0],
        ),
        (
            "renamed SQL",
            &|| sandbox.rename("Database/new.sql", "Database/other.sql"),
            [1, 0],
        ),
        (
            "deleted SQL",
            &|| sandbox.delete("Database/procs/CloseOrder.sql"),
            [0, 0],
        ),
        (
            "binding",
            &|| drop(sandbox.ok(&["bind", "server", "local"])),
            [0, 0],
        ),
        (
            "binding back",
            &|| drop(sandbox.ok(&["bind", "server", "db"])),
            [0, 0],
        ),
        (
            "changed C#",
            &|| sandbox.edit("Client/Web/Checkout.cs", "Save(id)", "Save(1)"),
            [0, 5],
        ),
        (
            "new C#",
            &|| {
                sandbox.write(
                    "Server/New.cs",
                    "class New { void M() => new Shop.OrderService().Save(1); }",
                )
            },
            [0, 6],
        ),
        (
            "project",
            &|| sandbox.edit("Server/Server.csproj", "Shop.Server", "Shop.Other"),
            [0, 6],
        ),
        (
            "properties",
            &|| {
                sandbox.write("Server/Directory.Build.props", "<Project><PropertyGroup><DefineConstants>X</DefineConstants></PropertyGroup></Project>")
            },
            [0, 7],
        ),
        (
            "library",
            &|| {
                sandbox.write(
                    "Server/libs/Shared.dll",
                    library("System.Collections.Immutable.dll"),
                )
            },
            [0, 7],
        ),
        (
            "another library",
            &|| {
                sandbox.write(
                    "Server/libs/Shared.dll",
                    library("System.Reflection.Metadata.dll"),
                )
            },
            [0, 7],
        ),
    ];
    for (count, (name, change, expected)) in (2..).zip(steps) {
        change();
        assert_eq!(check(name), (expected, count.min(10)), "{name}");
    }
}

/// `#if` leaves some code out, but what is known about the rest is certain.
#[test]
#[ignore = "needs the .NET workers"]
fn code_behind_if_directives_does_not_hide_changes() {
    let sandbox = Sandbox::new(true);
    let debug = "#if DEBUG\n    void Trace() { Save(0); }\n#endif\n";
    let service = |debug: &str| {
        format!(
            "using System.Data;
using System.Data.SqlClient;
namespace Shop;
public class OrderService
{{
{debug}    public void Save(int id)
    {{
        using var command = new SqlCommand(Names.Save, new SqlConnection(\"\"));
        command.CommandType = CommandType.StoredProcedure;
        command.ExecuteNonQuery();
    }}
    public void Close(int id) {{ }}
}}
"
        )
    };
    let names =
        "namespace Shop;\nstatic class Names { public const string Save = \"dbo.SaveOrder\"; }\n";
    let log = |body: &str| {
        format!("namespace Shop;\nclass Log\n{{\n{debug}    void Write() {{ {body} }}\n}}\n")
    };
    sandbox.write("Server/OrderService.cs", service(debug));
    sandbox.write("Server/Names.cs", names);
    sandbox.write("Server/Log.cs", log(""));
    let copy = "CREATE PROCEDURE dbo.SaveOrder AS SELECT 1";
    sandbox.write("Other/save.sql", copy);
    sandbox.ok(&["add", "../Other", "--as", "other", "--allow-external"]);
    sandbox.ok(&["scan"]);
    let save = "server::Shop.OrderService.Save(System.Int32)";
    let modified = format!("modified (relations)  {save}  OrderService.cs:9");
    let submit = format!(
        "  1  both  local::Web.Checkout.Submit(System.Int32)  CALLS {save}  Web/Checkout.cs:4"
    );
    let has = |lines: &[String], expected: &[&str]| {
        for line in expected {
            assert!(lines.iter().any(|l| l == line), "{line}\n{lines:#?}");
        }
    };

    // Another constant, alone and together with a change in a file that has `#if` too.
    sandbox.edit("Server/Names.cs", "SaveOrder", "CloseOrder");
    let untraced = sandbox.impact(&[]);
    assert_eq!(untraced[..2], [modified.clone(), submit.clone()]);
    assert!(untraced[3].starts_with("  server  Names.cs  untraced"));
    assert_eq!(untraced.len(), 4);
    sandbox.write("Server/Log.cs", log("int i = 0;"));
    let shown = sandbox.impact(&[]);
    has(&shown, &[&modified, &submit]);
    assert!(shown.iter().any(|l| l.contains("Log.cs  conditional_code")));

    // Another binding.
    sandbox.write("Server/Names.cs", names);
    sandbox.ok(&["bind", "server", "other"]);
    has(&sandbox.impact(&[]), &[&modified, &submit]);
    sandbox.ok(&["bind", "server", "db"]);

    // Another assembly.
    sandbox.edit("Server/Server.csproj", "Shop.Server", "Shop.Other");
    let report = sandbox.json(&["impact"]);
    let changes = report["changes"].as_array().unwrap();
    let of = |change: &str| {
        let one = |c: &&Value| c["name"] == save && c["change"] == change;
        changes.iter().filter(one).count()
    };
    assert_eq!((of("deleted"), of("added")), (1, 1), "{report}");
    sandbox.write("Server/Server.csproj", SERVER);
    sandbox.write("Server/Log.cs", log(""));
    let report = sandbox.json(&["impact"]);
    assert_eq!(report["changes"], serde_json::json!([]));
    assert_eq!(report["complete"], true);

    // Turned off is not deleted.
    let off = service(debug)
        .replace("    public void Close(int id) { }\n", "")
        .replace("#endif", "    public void Close(int id) { }\n#endif");
    sandbox.write("Server/OrderService.cs", off);
    let shown = sandbox.impact(&[]);
    let close = "unconfirmed (conditional code)  server::Shop.OrderService.Close(System.Int32)";
    assert!(shown.iter().any(|l| l.starts_with(close)), "{shown:#?}");
    assert!(
        !shown.iter().any(|l| l.starts_with("deleted")),
        "{shown:#?}"
    );
}

/// The same for files that no project compiles, and when only the project decides.
#[test]
#[ignore = "needs the .NET workers"]
fn code_that_the_project_leaves_out_does_not_hide_changes() {
    let sandbox = Sandbox::new(true);
    let project = |more: &str| {
        let items = "<ItemGroup><Compile Remove=\"Old.cs\" /></ItemGroup>";
        SERVER.replace("</Project>", &format!("{items}{more}</Project>"))
    };
    let close = "    public void Close(int id) { }\n";
    let service = format!(
        "using System.Data;
using System.Data.SqlClient;
namespace Shop;
public class OrderService
{{
    public void Save(int id)
    {{
        new SqlCommand(Names.Save, new SqlConnection(\"\")) {{ CommandType = CommandType.StoredProcedure }};
    }}
#if !LEAN
{close}#endif
}}
"
    );
    let names =
        "namespace Shop;\nstatic class Names { public const string Save = \"dbo.SaveOrder\"; }\n";
    sandbox.write("Server/Server.csproj", project(""));
    sandbox.write("Server/OrderService.cs", &service);
    sandbox.write("Server/Names.cs", names);
    sandbox.write("Server/Old.cs", "class Old { }\n");
    sandbox.ok(&["scan"]);

    sandbox.edit("Server/Names.cs", "SaveOrder", "CloseOrder");
    sandbox.write("Server/Old.cs", "class Old { void M() { } }\n");
    let shown = sandbox.impact(&[]);
    let save = "modified (relations)  server::Shop.OrderService.Save(System.Int32)";
    assert!(shown[0].starts_with(save), "{shown:#?}");
    assert!(shown.iter().any(|l| l.contains("Old.cs  not_compiled")));
    sandbox.write("Server/Names.cs", names);

    // The method moves to where nobody compiles it, or the project turns it off.
    let gone = |reason: &str| {
        let shown = sandbox.impact(&[]);
        let close = "server::Shop.OrderService.Close(System.Int32)";
        let line = format!("unconfirmed ({reason})  {close}");
        assert!(shown.iter().any(|l| l.starts_with(&line)), "{shown:#?}");
        assert!(
            !shown.iter().any(|l| l.starts_with("deleted")),
            "{shown:#?}"
        );
    };
    sandbox.edit("Server/OrderService.cs", close, "");
    let moved = format!("namespace Shop;\nclass Old\n{{\n{close}}}\n");
    sandbox.write("Server/Old.cs", moved);
    gone("incomplete");
    sandbox.write("Server/OrderService.cs", &service);
    sandbox.write("Server/Old.cs", "class Old { }\n");
    let lean = "<PropertyGroup><DefineConstants>LEAN</DefineConstants></PropertyGroup>";
    sandbox.write("Server/Server.csproj", project(lean));
    gone("conditional code");
}

#[test]
#[ignore = "needs the .NET workers"]
fn scripts_with_errors_never_look_unchanged() {
    let sandbox = Sandbox::new(true);
    let script =
        "CREATE TABLE dbo.Extra (Id int)\nGO\nUSE $(Arch)\nGO\nCREATE TABLE dbo.Lost (Id int)\n";
    for script in [script, "CREATE TABLE dbo.Lost (Id int)\nGO\nSELECT 'open"] {
        sandbox.write("Database/extra.sql", script);
        sandbox.ok(&["scan"]);
        assert_eq!(sandbox.json(&["impact"])["complete"], true);
        sandbox.edit("Database/extra.sql", "Lost (Id int)", "Lost (Id bigint)");
        let text = sandbox.ok(&["impact"]);
        assert!(!text.contains("No object changed"), "{text}");
        assert!(text.contains("db  extra.sql  parse_error"), "{text}");
        assert!(!text.contains("deleted"), "{text}");
        assert_eq!(sandbox.json(&["impact"])["complete"], false);
    }
}

/// Passwords appear in scripts and in the SQL of programs. The index must not copy them.
#[test]
#[ignore = "needs the .NET workers"]
fn the_index_never_has_text_of_the_sources() {
    let sandbox = Sandbox::new(true);
    let secret = "hunter2secret";
    let script = format!(
        "CREATE LOGIN app WITH PASSWORD = '{secret}' -- {secret}
GO
CREATE PROCEDURE dbo.Login @given nvarchar(50) = N'{secret}' AS
  DECLARE @sql nvarchar(max) = N'SELECT ''{secret}'''
  EXEC (@sql); EXEC sp_executesql @sql; EXEC sp_executesql N'SELECT ''{secret}'''
  SELECT * FROM OPENROWSET('SQLNCLI', 'Server=x;Pwd={secret}', 'SELECT ''{secret}''')
  SELECT * FROM OPENDATASOURCE('SQLNCLI', 'Server=x;Pwd={secret}').Shop.dbo.Orders
  EXEC ('SELECT ''{secret}''') AT Remote
  SELECT Id FROM dbo.Orders WHERE Total = '{secret}'
GO
USE $({secret})
GO
CREATE PROCEDURE oops '{secret}' '{secret}'
"
    );
    sandbox.write("Database/login.sql", script);
    sandbox.write(
        "Database/open.sql",
        format!("SELECT 1\nGO\nSELECT '{secret}"),
    );
    let code = format!(
        "using System.Data;
using System.Data.SqlClient;
namespace Shop;
[System.Obsolete(\"{secret}\")]
class Login
{{
    const string Password = \"{secret}\";
#if DEBUG
    void Debug() {{ Run(\"{secret}\"); }}
#endif
    void Run(string text) {{ }}
    void All(string name, SqlConnection c)
    {{
        // {secret}
        new SqlConnection(\"Server=x;Password={secret}\");
        new SqlCommand(\"CREATE LOGIN x WITH PASSWORD='{secret}'\", c);
        new SqlCommand(@\"UPDATE dbo.Orders SET Total = 1
            WHERE Id = '{secret}' AND Total = @total\", c);
        new SqlCommand(\"SELECT '{secret}' FROM FROM\", c);
        new SqlCommand(\"SELECT '{secret}\", c);
        new SqlCommand(\"SELECT '{secret}'\" + name, c);
        new SqlCommand(\"SELECT '\" + Password + \"' FROM dbo.Orders\", c);
        var command = new SqlCommand(\"dbo.CloseOrder '{secret}'\", c);
        command.CommandType = CommandType.StoredProcedure;
        new Unknown.OtherCommand(\"SELECT '{secret}'\", c);
        c.Execute(\"SELECT '{secret}'\");
    }}
}}
"
    );
    sandbox.write("Server/Login.cs", code);
    let project = SERVER.replace(
        "<ItemGroup>",
        &format!("<PropertyGroup><Password>{secret}</Password></PropertyGroup><ItemGroup>"),
    );
    sandbox.write("Server/Server.csproj", project);

    let stored = |text: &str| {
        let index = sandbox.folder.join("Client/.nex/index.db");
        let db = rusqlite::Connection::open(index).unwrap();
        let list = |sql: &str| -> Vec<String> {
            let mut query = db.prepare(sql).unwrap();
            let rows = query.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        let mut found = Vec::new();
        for table in list("SELECT name FROM sqlite_master WHERE type = 'table'") {
            for column in list(&format!("SELECT name FROM pragma_table_info('{table}')")) {
                let cell = format!("CAST({column} AS BLOB)");
                let search = format!("instr({cell}, CAST('{text}' AS BLOB))");
                let sql = format!("SELECT hex({cell}) FROM {table} WHERE {search}");
                found.extend(list(&sql).iter().map(|_| format!("{table}.{column}")));
            }
        }
        found
    };
    let none: [&str; 0] = [];
    let uses = |graph: Graph| {
        let edges = graph.edges.into_iter();
        let edges = edges.filter(|e| e.file == "Login.cs" && e.to.contains("dbo:orders"));
        edges.map(|e| (e.kind, e.line)).collect::<Vec<_>>()
    };
    for full in [&["scan"][..], &["scan"], &["scan", "--full"]] {
        let report = sandbox.json(full);
        assert_eq!(stored(secret), none);
        assert!(!stored("Login.cs").is_empty() && !stored("dynamic_sql").is_empty());
        // The statements were analyzed, and their lines are still known.
        let expected = [("READS".to_owned(), 22), ("WRITES".to_owned(), 17)];
        assert_eq!(uses(sandbox.graph()), expected, "{report}");
    }
    // Nothing starts for the second scan, and a script alone needs no C# worker.
    let analyzed = |report: &Value| {
        let analyzers = report["analyzers"].as_array().unwrap();
        analyzers
            .iter()
            .map(|a| a["analyzed"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(analyzed(&sandbox.json(&["scan"])), [0, 0]);
    sandbox.edit("Database/tables.sql", "dbo.Orders", "dbo.Others");
    assert_eq!(analyzed(&sandbox.json(&["scan"])), [1, 0]);
    assert_eq!(uses(sandbox.graph()), []);
}
