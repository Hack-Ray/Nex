#!/usr/bin/env python3
"""Measures `nex scan` with 1, 2 and 4 jobs, and XScanner, on a synthetic project.

Usage: measure.py --nex <program> [--xscanner <program or .dll>] [--size 300] [--runs 5]
                  [--jobs 1,2,4] [--json <file>]

Set NEX_SQL_WORKER and NEX_CSHARP_WORKER as for `nex scan`. Needs only Python 3.10 and runs on
Linux and Windows. Nothing else should run on the machine meanwhile. It fails when a scan
misses, invents or misplaces a relation or gap that is written next to the code below.

What the numbers are is explained in docs/PERFORMANCE.zh-TW.md.
"""
import argparse
import contextlib
import json
import os
import re
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

# ---- The project ---------------------------------------------------------------------------
#
# `#i#` is the number of a module and `#p#` that of the one before it. What follows `==>` is
# the expected result for that line, noted by hand and removed from the file:
# `<from> <kind> <to>`, or `<from> gap <code>`. Methods start with their assembly. SQL in a
# program belongs to the line of its text. A line can have several results.

TABLE = """\
CREATE TABLE dbo.Table#i# (Id int NOT NULL PRIMARY KEY, Parent int NULL, Total money, Name nvarchar(50))
GO
CREATE VIEW dbo.View#i# AS
SELECT t.Id, t.Total
FROM dbo.Table#i# t ==> dbo.view#i# READS dbo.table#i#
WHERE t.Total > 0
"""

PROCEDURE = """\
CREATE PROCEDURE dbo.Save#i# @id int, @total money AS
BEGIN
  SET NOCOUNT ON
  DECLARE @old money
  SELECT @old = v.Total
  FROM dbo.View#i# v ==> dbo.save#i# READS dbo.view#i#
  WHERE v.Id = @id
  IF @old IS NULL
  BEGIN
    INSERT INTO dbo.Table#i# (Id, Total, Name) ==> dbo.save#i# WRITES dbo.table#i#
    SELECT @id, @total, p.Name + N' ' + CONVERT(nvarchar(10), GETDATE(), 120)
    FROM dbo.Table#p# p ==> dbo.save#i# READS dbo.table#p#
    WHERE p.Id = @id AND (p.Total BETWEEN 0 AND 100 OR p.Name LIKE N'a%')
  END
  ELSE
    UPDATE dbo.Table#i# ==> dbo.save#i# WRITES dbo.table#i#
    SET Total = CASE WHEN @total > @old THEN @total ELSE @old END
    WHERE Id = @id
  EXEC dbo.WriteLog @id ==> dbo.save#i# EXECUTES dbo.writelog
END
"""

LOG = """\
CREATE TABLE dbo.Log (Id int)
GO
CREATE PROCEDURE dbo.WriteLog @id int AS
INSERT INTO dbo.Log (Id) VALUES (@id) ==> dbo.writelog WRITES dbo.log
"""

SERVICE = """\
using System.Data;
using System.Data.SqlClient;
namespace Shop
{
    public class Service#i#
    {
        public static int Save(SqlConnection connection, int id)
        {
            var command = new SqlCommand("dbo.Save#i#", connection); ==> SERVICE.Save(CONNECTION,System.Int32) EXECUTES dbo.save#i#
            command.CommandType = CommandType.StoredProcedure;
            command.Parameters.AddWithValue("@id", id);
            command.Parameters.AddWithValue("@total", Price(id, 3)); ==> SERVICE.Save(CONNECTION,System.Int32) CALLS SERVICE.Price(System.Int32,System.Int32)
            return command.ExecuteNonQuery();
        }

        public static object Load(SqlConnection connection, int id)
        {
            var command = new SqlCommand("SELECT Total FROM dbo.View#i# WHERE Id = @id", connection); ==> SERVICE.Load(CONNECTION,System.Int32) READS dbo.view#i#
            command.Parameters.AddWithValue("@id", id);
            return command.ExecuteScalar();
        }

        public static object Search(SqlConnection connection, string filter)
        {
            var command = new SqlCommand("SELECT Id FROM dbo.Table#i# WHERE " + filter, connection); ==> SERVICE.Search(CONNECTION,System.String) gap dynamic_sql ==> SERVICE.Search(CONNECTION,System.String) READS dbo.table#i#
            return command.ExecuteScalar();
        }

        private static int Price(int id, int count)
        {
            var total = 0;
            for (var i = 0; i < count; i++)
            {
                var step = (id + i) % 7;
                total += step > 3 ? step * 2 : step;
                if (total > 1000)
                    total -= 10 * step;
            }
            return total;
        }
    }
}
"""

PAGE = """\
using System.Data.SqlClient;
using Shop;
namespace Web
{
    public class Page#i#
    {
        public int Submit(SqlConnection connection, int id)
        {
            var old = Service#p#.Load(connection, id); ==> PAGE.Submit(CONNECTION,System.Int32) CALLS BEFORE.Load(CONNECTION,System.Int32)
            return old == null ? Service#i#.Save(connection, id) : 0; ==> PAGE.Submit(CONNECTION,System.Int32) CALLS SERVICE.Save(CONNECTION,System.Int32)
        }
    }
}
"""

SERVER_PROJECT = """<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>
"""
CLIENT_PROJECT = """\
<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup>
<ItemGroup><ProjectReference Include="../Server/Server.csproj" /></ItemGroup></Project> ==> Client.csproj BUILD_CANDIDATE Server.csproj
"""

SHORT = {
    "CONNECTION": "System.Data.SqlClient.SqlConnection",
    "SERVICE": "Server:Shop.Service#i#",
    "BEFORE": "Server:Shop.Service#p#",
    "PAGE": "Client:Web.Page#i#",
}


class Project:
    """The files on disk, and what a complete scan of them finds."""

    def __init__(self, root, size):
        self.root, self.size = root, size
        self.expected = {}
        self.write("Database/log.sql", LOG)
        self.write("Server/Server.csproj", SERVER_PROJECT)
        self.write("Client/Client.csproj", CLIENT_PROJECT)
        for i in range(size):
            self.write(f"Database/tables/Table{i}.sql", TABLE, i)
            self.write(f"Database/procs/Save{i}.sql", PROCEDURE, i)
            self.write(f"Server/Service{i}.cs", SERVICE, i)
            self.write(f"Client/Page{i}.cs", PAGE, i)

    def write(self, path, text, i=0):
        previous = (i - 1) % self.size
        def number(part):
            for name, meaning in SHORT.items():
                part = part.replace(name, meaning)
            return part.replace("#i#", str(i)).replace("#p#", str(previous))
        lines, found = [], set()
        for line, content in enumerate(text.splitlines(), 1):
            code, *notes = content.split(" ==> ")
            lines.append(code.replace("#i#", str(i)).replace("#p#", str(previous)))
            for note in notes:
                owner, kind, target = number(note).split(" ")
                found.add((owner, kind, target, path.partition("/")[2], line))
        self.expected[path] = found
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")

    def restore(self):
        self.write("Server/Service0.cs", SERVICE, 0)
        self.write("Client/Page0.cs", PAGE, 0)

    def change_method(self):
        """The body of one method changes, and with it what the method uses."""
        self.service = replace(SERVICE,
            "SELECT Total FROM dbo.View#i# WHERE Id = @id", "SELECT Total FROM dbo.Table#i# WHERE Id = @id")
        self.service = replace(self.service,
            "Load(CONNECTION,System.Int32) READS dbo.view#i#", "Load(CONNECTION,System.Int32) READS dbo.table#i#")
        self.write("Server/Service0.cs", self.service, 0)

    def change_signature(self):
        """A public method gets another parameter. One caller was forgotten."""
        text = replace(self.service, "Save(SqlConnection connection, int id)",
                       "Save(SqlConnection connection, int id, string user)")
        text = text.replace("SERVICE.Save(CONNECTION,System.Int32)", "SERVICE.Save(CONNECTION,System.Int32,System.String)")
        self.write("Server/Service0.cs", text, 0)
        self.write("Client/Page0.cs", replace(PAGE,
            "CALLS SERVICE.Save(CONNECTION,System.Int32)", "gap unresolved_call"), 0)

    def all_expected(self):
        return set().union(*self.expected.values())


def replace(text, old, new):
    assert text.count(old) == 1, old
    return text.replace(old, new)


SCENARIOS = {
    "cold": lambda project: None,
    "unchanged": lambda project: None,
    "method": Project.change_method,
    "signature": Project.change_signature,
}

# ---- The programs --------------------------------------------------------------------------


def nex_result(client):
    """Relations and gaps of the last snapshot, without the random IDs of the sources."""
    with contextlib.closing(sqlite3.connect(client / ".nex/index.db")) as index:
        last = index.execute("SELECT max(id) FROM snapshots").fetchone()
        names = {}
        rows = index.execute("SELECT id, language, schema_name, name FROM objects WHERE snapshot = ?", last)
        for key, language, schema, name in rows:
            names[key] = f"{schema}{':' if language == 'csharp' else '.'}{name}" if schema else name
        edges = index.execute("SELECT src, kind, dst, file, line FROM edges WHERE snapshot = ?", last)
        found = {(names[a], kind, names[b], file, line) for a, kind, b, file, line in edges}
        gaps = index.execute("SELECT src, reference, file, line FROM gaps WHERE snapshot = ?", last)
        gaps = [(names[a], "gap", text.partition(":")[0], file, line) for a, text, file, line in gaps]
        return found | set(gaps), len(gaps)


class Nex:
    def __init__(self, program, root, jobs):
        self.name, self.jobs, self.client = f"nex --jobs {jobs}", jobs, root / "Client"
        self.command = [program, "scan", "--json", "--jobs", str(jobs)]
        self.index = self.client / ".nex/index.db"

    def scan(self, project, scenario):
        cost = run(self.command, self.client)
        found, gaps = nex_result(self.client)
        expected = project.all_expected()
        if found != expected:
            show = lambda wrong: "\n".join(["", *map(str, sorted(wrong)[:20])])
            sys.exit(f"{self.name}, {scenario}\nmissed:{show(expected - found)}\nnot expected:{show(found - expected)}")
        return {**cost, "relations": len(found) - gaps, "missed": len(expected - found), "gaps": gaps}


class XScanner:
    """It has no option for parallel work. It reads no .sql files, only a live SQL Server,
    so this is the C# part of its scan."""

    def __init__(self, program, root):
        self.name, self.root = "XScanner", root
        self.command = ["dotnet", program] if program.endswith(".dll") else [program]
        self.index = root / ".xscanner/index.db"
        (root / ".xscanner").mkdir()
        (root / ".xscanner/config.json").write_text("{}")

    def scan(self, project, scenario):
        full = ["--full"] if scenario == "cold" else []
        cost = run([*self.command, "scan", *full], self.root)
        with contextlib.closing(sqlite3.connect(self.index)) as index:
            relations = index.execute("SELECT count(*) FROM Dependencies").fetchone()[0]
            gaps = index.execute("SELECT count(*) FROM Diagnostics").fetchone()[0]
        return {**cost, "relations": relations, "gaps": gaps}


def run(command, folder):
    """Runs a program. All times are in ms and sizes in MB."""
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        begin = time.perf_counter()
        process = subprocess.Popen(command, cwd=folder, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                   env={**os.environ, "NEX_TIMING": "1"})
        code, cpu, all_cpu, peak = windows_cost(process) if os.name == "nt" else linux_cost(process)
        wall = (time.perf_counter() - begin) * 1000
        err.seek(0)
        text = err.read().decode("utf-8", "replace")
    if code != 0:
        sys.exit(f"{command} failed with {code}:\n{text}")
    lines = [json.loads(line) for line in text.splitlines() if line.startswith("{")]
    calls = [line for line in lines if "total_ms" in line]
    workers = [line for line in lines if "cpu_ms" in line]
    total = lambda of, key: sum(line[key] for line in of)
    # Windows does not add up the CPU of the workers. What they tell lacks their last moments.
    worker_cpu = total(workers, "cpu_ms") if all_cpu is None else all_cpu - cpu
    ipc_nex = total(calls, "encode_ms") + total(calls, "decode_ms")
    worker_peak = max((line["peak_bytes"] for line in workers), default=0) / 1e6
    return {
        "wall": wall, "cpu": cpu + worker_cpu,
        "rust_wall": wall - total(calls, "total_ms"), "worker_wall": total(calls, "total_ms") - ipc_nex,
        "worker_start": total(calls, "start_ms"),
        "ipc_nex": ipc_nex, "ipc_worker": total(workers, "receive_ms") + total(workers, "send_ms"),
        "rust_cpu": cpu, "worker_cpu": worker_cpu,
        "peak_main": peak, "peak_worker": worker_peak, "workers": len(workers),
    }


def linux_cost(process):
    """Exit code, CPU without and with that of the workers, and the peak."""
    cpu = peak = 0
    folder = Path(f"/proc/{process.pid}")
    while True:
        # Neither ever shrinks. The CPU stays readable after the end, so it is complete, but
        # the peak lacks what grows in the last moments.
        match = re.search(r"VmHWM:\s+(\d+)", (folder / "status").read_text())
        peak = int(match[1]) * 1024 / 1e6 if match else peak
        user, system = (folder / "stat").read_text().rpartition(")")[2].split()[11:13]
        cpu = (int(user) + int(system)) * 1000 / os.sysconf("SC_CLK_TCK")
        done, status, usage = os.wait4(process.pid, os.WNOHANG)
        if done:
            process.returncode = os.waitstatus_to_exitcode(status)
            return process.returncode, cpu, (usage.ru_utime + usage.ru_stime) * 1000, peak
        time.sleep(0.002)


def windows_cost(process):
    import ctypes
    from ctypes import wintypes

    class Memory(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD),
                    *[(name, ctypes.c_size_t) for name in ("peak", "now", "a", "b", "c", "d", "e", "f")]]

    code = process.wait()
    handle = wintypes.HANDLE(int(process._handle))
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    times = [wintypes.FILETIME() for _ in range(4)]
    memory = Memory(cb=ctypes.sizeof(Memory))
    if not kernel.GetProcessTimes(handle, *map(ctypes.byref, times)) \
            or not kernel.K32GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.cb):
        raise ctypes.WinError(ctypes.get_last_error())
    cpu = sum((t.dwHighDateTime << 32 | t.dwLowDateTime) / 1e4 for t in times[2:])
    return code, cpu, None, memory.peak / 1e6


# ---- The measurement -----------------------------------------------------------------------


def measure(options, root):
    project = Project(root, options.size)
    client = root / "Client"
    for command in (["init"], ["add", "../Server", "--as", "server", "--allow-external"],
                    ["add", "../Database", "--as", "db", "--allow-external"], ["bind", "server", "db"]):
        subprocess.run([options.nex, *command], cwd=client, check=True, stdout=subprocess.DEVNULL)
    programs = [Nex(options.nex, root, jobs) for jobs in options.jobs]
    if options.xscanner:
        programs.insert(0, XScanner(options.xscanner, root))
    results = []
    for round_ in range(options.runs):
        # Another one starts each time, so that a slow moment does not always hit the same.
        turn = round_ % len(programs)
        for program in programs[turn:] + programs[:turn]:
            project.restore()
            for file in program.index.parent.glob("index.db*"):
                file.unlink()
            for scenario, change in SCENARIOS.items():
                change(project)
                cost = program.scan(project, scenario)
                results.append({"program": program.name, "scenario": scenario, "run": round_ + 1, **cost})
                print(f"{round_ + 1}/{options.runs} {program.name} {scenario} {cost['wall']:.0f} ms", file=sys.stderr)
    return results


def table(results, columns):
    names = [name for name, _, _ in columns]
    print("| " + " | ".join(["scenario", "program", *names]) + " |")
    print("| --- | --- |" + " ---: |" * len(columns))
    for scenario in SCENARIOS:
        for program in dict.fromkeys(r["program"] for r in results):
            rows = [r for r in results if (r["scenario"], r["program"]) == (scenario, program)]
            cells = []
            for _, key, spread in columns:
                values = [r[key] for r in rows if key in r]
                cell = f"{statistics.median(values):.0f}" if values else "-"
                if spread and values:
                    cell += f" ({min(values):.0f}–{max(values):.0f})"
                cells.append(cell)
            print(f"| {scenario} | {program} | " + " | ".join(cells) + " |")
    print()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--nex", required=True, type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--xscanner", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--size", type=int, default=300, help="modules, each with 2 .sql and 2 .cs files")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--jobs", type=lambda text: [int(n) for n in text.split(",")], default=[1, 2, 4])
    parser.add_argument("--json", type=Path, help="write every single run to this file")
    options = parser.parse_args()
    if options.size < 2 or options.runs < 1:
        parser.error("--size must be at least 2 and --runs at least 1")
    sys.stdout.reconfigure(encoding="utf-8")
    with tempfile.TemporaryDirectory(prefix="nex-measure-") as folder:
        results = measure(options, Path(folder).resolve())
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    print("Median of all runs (lowest–highest). Times in ms, memory in MB.\n")
    table(results, [("wall", "wall", True), ("CPU", "cpu", True), ("peak nex/XScanner", "peak_main", False),
                    ("peak worker", "peak_worker", False), ("relations", "relations", False),
                    ("missed", "missed", False), ("gaps", "gaps", False)])
    only_nex = [r for r in results if r["program"] != "XScanner"]
    table(only_nex, [("Rust wall", "rust_wall", False), ("worker wall", "worker_wall", False),
                     ("of it start", "worker_start", False), ("IPC in nex", "ipc_nex", False),
                     ("IPC in worker", "ipc_worker", False), ("Rust CPU", "rust_cpu", False),
                     ("worker CPU", "worker_cpu", False), ("workers", "workers", False)])


if __name__ == "__main__":
    main()
