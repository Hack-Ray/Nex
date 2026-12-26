using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Nex.Worker;

namespace Nex.CSharp;

/// <summary>
/// Lists the methods of C# projects, what they call and the SQL they run. It reads files
/// only: it builds nothing and runs neither code, build targets nor analyzers of a project.
/// </summary>
internal static class CSharpAnalyzer
{
    public const string Language = "csharp";

    private static readonly string[] OtherTypes = [".csproj", ".props", ".targets", ".projitems", ".sln", ".slnx", ".dll"];

    public static bool IsCode(SourceFile file) => !Array.Exists(OtherTypes, file.Is);

    /// <summary>Whether nex would have sent the file if it existed.</summary>
    public static bool IsKnownType(string path) => path.EndsWith(".cs", StringComparison.OrdinalIgnoreCase)
        || Array.Exists(OtherTypes, e => path.EndsWith(e, StringComparison.OrdinalIgnoreCase));

    public static IEnumerable<Result> Analyze(IReadOnlyList<Request> requests)
    {
        var files = requests.Select(r => new SourceFile(r)).ToList();
        if (files.Count == 0)
            return [];
        var results = new Results(files);
        var solution = new Solution(new FileTable(files), results);

        // A file can belong to several projects, so one thread handles all of them.
        var code = solution.Units.SelectMany(u => u.Files.Select(f => (File: f, Unit: u)))
            .GroupBy(x => x.File, x => x.Unit).ToList();
        Parallel.Run(code.Count, i => Analyze(solution, code[i].Key, [.. code[i]], results));
        new Dispatch(solution, results).Run();
        return files.Select(f => results[f].ToResult());
    }

    private static void Analyze(Solution solution, SourceFile file, IReadOnlyList<Unit> units, Results results)
    {
        var result = results[file];
        try
        {
            if (SyntaxError(file, units[0].Trees[file]) is { } error)
            {
                // Roslyn continues after an error, but may then put methods into the wrong
                // class. Its messages quote the file, so only the number is kept.
                result.Report(null, "parse_error", $"syntax error {error.Id}; this file is not analyzed", file.LineAt(error.Location.SourceSpan.Start));
                return;
            }
            Conditional(file, units, result);
            foreach (var unit in units)
                new CodeWalker(solution, unit, file, result).Run();
        }
        catch (Exception error) when (error is not OutOfMemoryException)
        {
            // A defect that one file triggers must not hide all others.
            // The message of the exception could quote the file.
            Console.Error.WriteLine($"nex-csharp-worker: file {file.Id}: {error.GetType()}\n{error.StackTrace}");
            result.Clear();
            result.Report(null, "analysis_failed", "the C# analyzer cannot process this file", 1);
        }
    }

    /// <summary>`#error` only says that nex does not know the right symbols.</summary>
    private static Diagnostic? SyntaxError(SourceFile file, SyntaxTree tree) => tree.GetDiagnostics()
        .Where(d => d.Severity == DiagnosticSeverity.Error && d.Id != "CS1029")
        .MinBy(d => d.Location.SourceSpan.Start);

    /// <summary>Code that no project compiles with the symbols that nex uses.</summary>
    private static void Conditional(SourceFile file, IReadOnlyList<Unit> units, FileResult result)
    {
        IEnumerable<int> Disabled(Unit unit)
        {
            var root = unit.Trees[file].GetRoot();
            return !root.ContainsDirectives ? [] : root.DescendantTrivia()
                .Where(t => t.IsKind(SyntaxKind.DisabledTextTrivia) && t.ToString().Contains('('))
                .Select(t => t.SpanStart);
        }
        var starts = units.Select(Disabled).Aggregate((a, b) => a.Intersect(b));
        foreach (var start in starts)
            result.Report(null, "conditional_code", "this code needs other #if symbols; it is not analyzed", file.LineAt(start));
    }
}
