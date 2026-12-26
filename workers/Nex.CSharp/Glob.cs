using System.Text;
using System.Text.RegularExpressions;

namespace Nex.CSharp;

/// <summary>A path of a project with `*`, `?` and `**`.</summary>
internal sealed class Glob
{
    private readonly Regex _regex;

    public Glob(string path)
    {
        var pattern = new StringBuilder("^");
        for (var i = 0; i < path.Length; i++)
        {
            if (string.CompareOrdinal(path, i, "**/", 0, 3) == 0)
            {
                pattern.Append("(?:[^/]+/)*");
                i += 2;
            }
            else if (string.CompareOrdinal(path, i, "**", 0, 2) == 0)
            {
                pattern.Append(".*");
                i++;
            }
            else
            {
                pattern.Append(path[i] switch
                {
                    '*' => "[^/]*",
                    '?' => "[^/]",
                    var c => Regex.Escape(c.ToString()),
                });
            }
        }
        // No backtracking: the text of a project decides about the pattern.
        _regex = new Regex(pattern.Append('$').ToString(),
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant | RegexOptions.NonBacktracking);
    }

    public bool IsMatch(SourceFile file) => _regex.IsMatch(file.FullPath);
}
