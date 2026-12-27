"""Compare two worker builds using one CLI and one on-disk snapshot.

Build the old workers from bb1bd9a with SDK 8 and the new ones with SDK 10.
Each output directory must contain sql-worker/ and csharp-worker/ as in README.
Run: python3 scripts/nex/test-worker-upgrade.py target/debug/nex OLD_OUTPUT target
"""
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile


def check(nex, old, new, root):
    env = os.environ.copy()

    def workers(directory, tfm):
        for language in ["sql", "csharp"]:
            path = directory / f"{language}-worker" / f"nex-{language}-worker"
            config = json.loads(path.with_suffix(".runtimeconfig.json").read_text("utf-8-sig"))
            assert config["runtimeOptions"]["tfm"] == tfm, path
            env[f"NEX_{language.upper()}_WORKER"] = str(path.with_suffix(".exe") if os.name == "nt" else path)

    def run(*args):
        return subprocess.check_output([nex, *args], cwd=root, env=env)

    def refs():
        return run("refs", "dbo.Orders", "--depth", "3")

    def scan(*args, cached=False):
        report = json.loads(run("scan", "--json", *args))
        used = {a["language"]: (a["analyzed"], a["reused"]) for a in report["analyzers"]}
        for language in ["tsql", "csharp"]:
            analyzed, reused = used[language]
            assert analyzed + reused > 0 and (analyzed if cached else reused) == 0, used
        assert report["gaps"] and report["edges"] and report["objects"], report
        # Compare actual rows in insertion order. Counts alone can hide different relations.
        with closing(sqlite3.connect(root / ".nex/index.db")) as db:
            graph = {}
            for table in ["objects", "lookup_rules", "edges", "gaps"]:
                rows = db.execute(f"SELECT * FROM {table} WHERE snapshot = ? ORDER BY rowid",
                                  (report["snapshot"],))
                graph[table] = [row[1:] for row in rows]
        return graph, report["gaps"], refs()

    (root / ".git").mkdir()
    (root / "Tables.sql").write_text("CREATE TABLE dbo.Orders (Id int)")
    (root / "View.sql").write_text("CREATE VIEW dbo.V AS SELECT Id FROM dbo.ORDERS")
    (root / "Proc.sql").write_text("CREATE PROC dbo.P AS SELECT * FROM dbo.Missing")
    (root / "Api.cs").write_text(
        "class Api { public void Save() {} public void 儲存() => Save(); }", encoding="utf-8")
    (root / "Use.cs").write_text(
        "class Use { void Go(Api a) { a.Save(); a.儲存(); } }", encoding="utf-8")
    # Roslyn supplied these two assemblies to the old worker, overriding the
    # net8.0 framework copies. Losing either turns an exact call into a gap.
    (root / "Sample.csproj").write_text("""<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>
  <ItemGroup>
    <PackageReference Include="System.Reflection.Metadata" Version="9.0.0" />
    <PackageReference Include="System.Collections.Immutable" Version="9.0.0" />
  </ItemGroup>
</Project>""")
    (root / "Overloads.cs").write_text("""using System.Reflection.Metadata;
using System.Collections.Frozen;
class Example {
    void Rank(TypeName name) => Save(name.GetArrayRank());
    void Set() => Save(FrozenSet.Create<int>(new int[] {1, 2}));
    void Save(int rank) {}
    void Save(FrozenSet<int> values) {}
    void Save(string name) {}
}""")
    workers(old, "net8.0")
    run("init")
    expected = scan("--jobs", "1")
    assert b"READS" in expected[2]
    saves = [dst for _, dst, kind, _, _ in expected[0]["edges"]
             if kind == "CALLS" and "Example.Save(" in dst]
    assert len(saves) == 2 and any("FrozenSet" in dst for dst in saves), saves
    assert any(dst.endswith("Example.Save(System.Int32)") for dst in saves), saves
    assert scan(cached=True) == expected

    workers(new, "net10.0")
    assert refs() == expected[2]  # The old snapshot is usable before the next scan.
    assert scan("--jobs", "3") == expected  # New worker identities invalidate the old cache.
    assert scan(cached=True) == expected
    assert scan("--full", "--jobs", "1") == expected
    print("Identical ordered graph, gaps and references. Both worker caches refreshed and reused.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(*(Path(arg).resolve() for arg in sys.argv[1:]), Path(folder))
