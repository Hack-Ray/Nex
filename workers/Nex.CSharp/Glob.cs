namespace Nex.CSharp;

/// <summary>
/// A path of a project with `*`, `?` and `**`. It is compared part by part, so neither a long
/// path nor many wildcards make it slow or impossible.
/// </summary>
internal sealed class Glob
{
    /// <summary>Any number of folders.</summary>
    private const string Folders = "**";

    private readonly string _prefix;
    private readonly List<string> _parts = [];

    public static bool IsPattern(string path) => path.IndexOfAny(['*', '?']) >= 0;

    public Glob(string path)
    {
        _prefix = path[..(path.LastIndexOf('/', path.IndexOfAny(['*', '?'])) + 1)];
        foreach (var part in path[_prefix.Length..].Split('/'))
        {
            if (part != Folders || _parts is not [.., Folders])
                // Like in MSBuild, `*.*` does not ask for a dot.
                _parts.Add(part == "*.*" ? "*" : part);
        }
        // The last part names files.
        if (_parts[^1] == Folders)
            _parts.Add("*");
    }

    public bool IsMatch(SourceFile file) => file.FullPath.StartsWith(_prefix, StringComparison.OrdinalIgnoreCase)
        && IsMatch(_parts, file.FullPath[_prefix.Length..].Split('/'), p => p == Folders, IsPartMatch);

    private static bool IsPartMatch(string pattern, string text) =>
        IsMatch(pattern.ToCharArray(), text.ToCharArray(), c => c == '*',
            (p, c) => p == '?' || p == c || char.ToUpperInvariant(p) == char.ToUpperInvariant(c));

    /// <summary>
    /// Only the last `many` ever needs another try: the ones before it already took as little
    /// as possible. So the time never explodes.
    /// </summary>
    private static bool IsMatch<T>(IReadOnlyList<T> pattern, IReadOnlyList<T> text, Func<T, bool> isMany, Func<T, T, bool> fits)
    {
        var (next, position) = (0, 0);
        var (many, taken) = (-1, 0);
        while (position < text.Count)
        {
            if (next < pattern.Count && isMany(pattern[next]))
            {
                (many, taken) = (next++, position);
            }
            else if (next < pattern.Count && fits(pattern[next], text[position]))
            {
                next++;
                position++;
            }
            else if (many >= 0)
            {
                next = many + 1;
                position = ++taken;
            }
            else
            {
                return false;
            }
        }
        while (next < pattern.Count && isMany(pattern[next]))
            next++;
        return next == pattern.Count;
    }
}
