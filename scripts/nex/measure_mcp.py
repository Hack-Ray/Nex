#!/usr/bin/env python3
"""Measure what consecutive queries cost in one `nex mcp` process.

    python scripts/nex/measure_mcp.py --nex target/release/nex --size 1500

The project is the one of `measure.py`, with a Git repository around it. Give `--nex` several
times to compare builds: each needs the same snapshot format, and their answers must be equal.
The steps come from nex itself with `NEX_TIMING`. A build that does not tell them has none."""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from measure import Project

QUERIES = {
    "nex_refs": {"object": "db::dbo.Table1"},
    "nex_gaps": {},
    "nex_status": {},
}


class Session:
    def __init__(self, program, client, errors):
        self.errors = errors
        self.process = subprocess.Popen(
            [program, "mcp", "--stdio", "--workspace", str(client)], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=errors, env={**os.environ, "NEX_TIMING": "1"})
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "measure", "version": "1"}})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def send(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def ask(self, method, params):
        self.send({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        reply = json.loads(self.process.stdout.readline())
        if "error" in reply or reply["result"].get("isError"):
            sys.exit(f"{method} {params}: {reply}")
        return reply["result"]

    def query(self, name):
        """The answer, the time in ms, and the ms of each step."""
        before = self.errors.tell()
        begin = time.perf_counter()
        answer = self.ask("tools/call", {"name": name, "arguments": QUERIES[name]})["structuredContent"]
        wall = (time.perf_counter() - begin) * 1000
        # nex writes a step before it answers.
        text = Path(self.errors.name).read_bytes()[before:].decode("utf-8", "replace")
        self.errors.seek(0, os.SEEK_END)
        steps = {}
        for line in text.splitlines():
            if line.startswith('{"') and "step" in (one := json.loads(line)):
                steps[one["step"]] = steps.get(one["step"], 0) + one["ms"]
        return answer, wall, steps

    def close(self):
        self.process.stdin.close()
        self.process.wait()


def place(one):
    return one.get("kind", "gap"), one["file"], one["line"]


def answers_of(project):
    """Where the notes in the files of the project say that something is used or not known."""
    notes = project.all_expected()
    return {
        "nex_refs": sorted((kind, file, line) for _, kind, target, file, line in notes if target == "dbo.table1"),
        "nex_gaps": sorted((kind, file, line) for _, kind, _, file, line in notes if kind == "gap"),
    }


def measure(options, folder):
    root = folder / "project"
    expected = answers_of(Project(root, options.size))
    client = root / "Client"
    git = ["git", "-c", "user.name=measure", "-c", "user.email=measure@localhost", "-c", "core.autocrlf=false"]
    for command in ([*git, "init", "-q"], [*git, "add", "."], [*git, "commit", "-qm", "synthetic"]):
        subprocess.run(command, cwd=root, check=True)
    nex = options.nex[0]
    for command in (["init"], ["add", "../Server", "--as", "server", "--allow-external"],
                    ["add", "../Database", "--as", "db", "--allow-external"], ["bind", "server", "db"], ["scan"]):
        subprocess.run([nex, *command], cwd=client, check=True, stdout=subprocess.DEVNULL)
    results, answers = [], {}
    for round_ in range(options.runs):
        # Another one starts each time, so that a slow moment does not always hit the same.
        turn = round_ % len(options.nex)
        for program in options.nex[turn:] + options.nex[:turn]:
            with open(folder / f"errors-{round_}-{options.nex.index(program)}.txt", "w+b") as errors:
                session = Session(program, client, errors)
                for name in QUERIES:
                    for number in range(options.queries):
                        answer, wall, steps = session.query(name)
                        if answers.setdefault(name, answer) != answer:
                            sys.exit(f"{program} answers {name} differently")
                        if name in expected and (found := sorted(place(one) for one in answer["data"])) != expected[name]:
                            sys.exit(f"{program} answers {name} wrongly at {sorted(set(found) ^ set(expected[name]))}")
                        if answer["stale"]:
                            sys.exit(f"{program} calls an unchanged project stale")
                        results.append({"program": program, "query": name, "is_first": number == 0,
                                        "run": round_ + 1, "wall": wall, "steps": steps})
                session.close()
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--nex", required=True, action="append", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--size", type=int, default=300, help="modules, each with 2 .sql and 2 .cs files")
    parser.add_argument("--runs", type=int, default=3, help="processes of each build")
    parser.add_argument("--queries", type=int, default=10, help="consecutive queries of each kind")
    parser.add_argument("--json", type=Path, help="write every single query to this file")
    options = parser.parse_args()
    if options.size < 2 or options.runs < 1 or options.queries < 2:
        parser.error("--size and --queries must be at least 2 and --runs at least 1")
    sys.stdout.reconfigure(encoding="utf-8")
    with tempfile.TemporaryDirectory(prefix="nex-measure-", ignore_cleanup_errors=True) as folder:
        results = measure(options, Path(folder).resolve())
    if options.json:
        options.json.write_text(json.dumps(results, indent=1))
    steps = list(dict.fromkeys(step for r in results for step in r["steps"]))
    if not steps:
        sys.exit("no build tells its steps with NEX_TIMING")
    print("Median of all queries but the first of each kind (lowest–highest), in ms.\n")
    print("| query | program | wall | " + " | ".join(steps) + " |")
    print("| --- | --- | ---: |" + " ---: |" * len(steps))
    for name in QUERIES:
        for number, program in enumerate(options.nex, 1):
            rows = [r for r in results if (r["query"], r["program"]) == (name, program) and not r["is_first"]]
            walls = [r["wall"] for r in rows]
            cells = [f"{statistics.median(walls):.0f} ({min(walls):.0f}–{max(walls):.0f})"]
            for step in steps:
                values = [r["steps"][step] for r in rows if step in r["steps"]]
                cells.append(f"{statistics.median(values):.0f}" if values else "-")
            print(f"| {name} | {number} | " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
