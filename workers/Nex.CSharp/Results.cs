using Nex.Worker;

namespace Nex.CSharp;

/// <summary>What was found in one file.</summary>
internal sealed class FileResult(SourceFile file)
{
    /// <summary>The length that nex accepts.</summary>
    private const int MaxDetail = 300;

    private readonly Dictionary<(string Kind, string? Package, string Name), int> _index = [];
    private readonly List<Definition> _definitions = [];
    private readonly HashSet<ReferenceKey> _seen = [];
    private readonly List<Reference> _references = [];
    private readonly HashSet<Finding> _findings = [];
    private readonly List<Fragment> _fragments = [];

    private readonly record struct ReferenceKey(
        int? From, string Kind, string Target, string? Package, string? Source, bool Incoming, string Name, string? File, int Line);

    /// <summary>Hashes of the code of each definition. One can have several parts.</summary>
    private readonly Dictionary<int, List<string>> _contents = [];

    /// <summary>Hashes of the code outside of them, for each project with the file.</summary>
    private readonly List<string> _surroundings = [];

    public SourceFile File { get; } = file;

    public int Define(string kind, string? package, string name, int line)
    {
        // Parts of a method or type have the same name.
        if (_index.TryGetValue((kind, package, name), out var index))
            return index;
        _definitions.Add(new Definition(null, kind, null, null, name, line, false) { Package = package });
        return _index[(kind, package, name)] = _definitions.Count - 1;
    }

    public void Contains(int definition, string hash)
    {
        if (!_contents.TryGetValue(definition, out var all))
            _contents[definition] = all = [];
        all.Add(hash);
    }

    public void Surround(string hash) => _surroundings.Add(hash);

    private static string? Join(List<string>? hashes)
    {
        if (hashes is null or [])
            return null;
        if (hashes.TrueForAll(h => h == hashes[0]))
            return hashes[0];
        using var tokens = new Tokens();
        hashes.ForEach(tokens.Add);
        return tokens.Finish();
    }

    public int? Find(string kind, string? package, string name) =>
        _index.TryGetValue((kind, package, name), out var index) ? index : null;

    public void Refer(Reference r)
    {
        if (_seen.Add(new ReferenceKey(r.From, r.Kind, r.Targets[0], r.Package, r.Source, r.Incoming, r.Name, r.File, r.Line)))
            _references.Add(r);
    }

    public void Report(int? from, string code, string detail, int line) =>
        _findings.Add(new Finding(from, code, detail.Length > MaxDetail ? detail[..MaxDetail] : detail, line));

    public void Embed(int? from, string sql, string? database, string parameters, IReadOnlyList<int> lines) =>
        _fragments.Add(new Fragment(from, sql, database, parameters, lines));

    /// <summary>Forget all but the findings of one kind.</summary>
    public void Keep(string code)
    {
        _index.Clear();
        _definitions.Clear();
        _contents.Clear();
        _surroundings.Clear();
        _seen.Clear();
        _references.Clear();
        _findings.RemoveWhere(f => f.Code != code);
        _fragments.Clear();
    }

    public Result ToResult() => new("result", File.Id, CSharpAnalyzer.Language, "",
        [.. _definitions.Select((d, i) => d with { Content = Join(_contents.GetValueOrDefault(i)) })],
        [.. _references.OrderBy(r => r.Line).ThenBy(r => r.From).ThenBy(r => r.Name, StringComparer.Ordinal)],
        [.. _findings.OrderBy(f => f.Line)],
        _fragments)
    {
        Surroundings = Join(_surroundings),
    };
}

/// <summary>A file needs more time or memory than any real one.</summary>
/// <param name="reason">For people. It quotes nothing.</param>
internal sealed class LimitException(string reason) : Exception(reason);

/// <summary>One result per file, also for files in which nothing was found.</summary>
internal sealed class Results(IReadOnlyList<SourceFile> files)
{
    private readonly Dictionary<SourceFile, FileResult> _all = files.ToDictionary(f => f, f => new FileResult(f));

    public FileResult this[SourceFile file] => _all[file];

    /// <summary>
    /// Do one step for one file. A defect that this file triggers must not hide all others.
    /// </summary>
    public bool Try(SourceFile file, Action step)
    {
        try
        {
            step();
            return true;
        }
        catch (Exception error) when (error is not OutOfMemoryException && !OwnFiles.IsFailure(error))
        {
            // The message of the exception could quote the file.
            if (error is not LimitException)
                Console.Error.WriteLine($"nex-csharp-worker: file {file.Id}: {error.GetType()}\n{error.StackTrace}");
            this[file].Report(null, "analysis_failed",
                (error as LimitException)?.Message ?? "the C# analyzer cannot process this file", 1);
            return false;
        }
    }
}
