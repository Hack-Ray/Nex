using Nex.Worker;

namespace Nex.CSharp;

/// <summary>A file that nex found in one of the sources.</summary>
internal sealed class SourceFile
{
    private readonly int[] _lines;

    public SourceFile(Request request)
    {
        Id = request.Id!.Value;
        Source = request.Source;
        Name = request.File!;
        Text = request.Text!;
        RealPath = request.Path;
        FullPath = Paths.Normalize(request.Path ?? $"/{request.Source}/{request.File}");
        _lines = Lines(Text);
    }

    public int Id { get; }

    /// <summary>The ID of its source, or null when nex sent none.</summary>
    public string? Source { get; }

    /// <summary>Relative to the source, with `/` separators.</summary>
    public string Name { get; }

    public string Text { get; }

    /// <summary>Where to read a library. It never appears in a result.</summary>
    public string? RealPath { get; }

    /// <summary>With `/` separators, only to compare it with the paths in projects.</summary>
    public string FullPath { get; }

    public string Folder => Paths.Parent(FullPath);

    public bool Is(string extension) => Name.EndsWith(extension, StringComparison.OrdinalIgnoreCase);

    /// <summary>
    /// Counts lines like nex: they end with LF, CRLF or CR. Roslyn knows more line ends, so
    /// its numbers can differ.
    /// </summary>
    public int LineAt(int position)
    {
        var index = Array.BinarySearch(_lines, position);
        return index >= 0 ? index + 1 : ~index;
    }

    public static int CountLines(string text) => Lines(text).Length;

    /// <summary>The positions at which lines start.</summary>
    private static int[] Lines(string text)
    {
        var starts = new List<int> { 0 };
        for (var i = 0; i < text.Length; i++)
        {
            if (text[i] == '\n' || (text[i] == '\r' && (i + 1 == text.Length || text[i + 1] != '\n')))
                starts.Add(i + 1);
        }
        return [.. starts];
    }
}

/// <summary>Projects use Windows paths on every system, so this works on text alone.</summary>
internal static class Paths
{
    /// <summary>Resolve `.` and `..` and use `/`.</summary>
    public static string Normalize(string path)
    {
        path = path.Replace('\\', '/');
        var parts = new List<string>();
        foreach (var part in path.Split('/', StringSplitOptions.RemoveEmptyEntries))
        {
            if (part == ".." && parts.Count > 0)
                parts.RemoveAt(parts.Count - 1);
            else if (part is not ("." or ".."))
                parts.Add(part);
        }
        var joined = string.Join('/', parts);
        return path.StartsWith("//") ? "//" + joined : path.StartsWith('/') ? "/" + joined : joined;
    }

    public static string Join(string folder, string path) =>
        Normalize(IsRooted(path) ? path : $"{folder}/{path}");

    public static string Parent(string path) => path[..Math.Max(path.LastIndexOf('/'), 0)];

    /// <summary>The last part, with either separator.</summary>
    public static string Last(string path) => path[(path.LastIndexOfAny(['/', '\\']) + 1)..];

    public static string WithoutExtension(string path)
    {
        var name = Last(path);
        var dot = name.LastIndexOf('.');
        return dot > 0 ? name[..dot] : name;
    }

    private static bool IsRooted(string path) =>
        path.StartsWith('/') || path.StartsWith('\\') || (path.Length > 1 && path[1] == ':');
}

/// <summary>Finds files by the paths that projects use. Nothing outside of it is ever read.</summary>
internal sealed class FileTable
{
    private readonly Dictionary<string, SourceFile> _exact = [];
    private readonly ILookup<string, SourceFile> _folded;

    public FileTable(IEnumerable<SourceFile> files)
    {
        // The order of the input must not matter.
        All = [.. files.OrderBy(f => f.FullPath, StringComparer.Ordinal).ThenBy(f => f.Id)];
        foreach (var file in All)
            _exact.TryAdd(file.FullPath, file);
        _folded = All.ToLookup(f => f.FullPath, StringComparer.OrdinalIgnoreCase);
        Code = [.. All.Where(f => CSharpAnalyzer.IsCode(f))];
    }

    public IReadOnlyList<SourceFile> All { get; }

    public IReadOnlyList<SourceFile> Code { get; }

    /// <summary>
    /// Projects are written on systems that ignore case. Where a system tells them apart,
    /// several files can match; all of them are returned.
    /// </summary>
    public IReadOnlyList<SourceFile> Find(string path) =>
        _exact.TryGetValue(path, out var file) ? [file] : [.. _folded[path]];

    /// <summary>The nearest file with that name in a folder or the ones around it.</summary>
    public SourceFile? Above(string folder, string name)
    {
        while (true)
        {
            if (Find($"{folder}/{name}") is [var found, ..])
                return found;
            if (folder.Length == 0)
                return null;
            folder = Paths.Parent(folder);
        }
    }

    public IEnumerable<SourceFile> Match(string path) => path.IndexOfAny(['*', '?']) < 0
        ? Find(path)
        : All.Where(new Glob(path).IsMatch);
}
