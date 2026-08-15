namespace XScanner.Core;

public enum ObjectResolutionStatus { NotFound, Unique, Ambiguous }
public sealed record ObjectResolution(ObjectResolutionStatus Status, DatabaseObjectIdentity? Object, IReadOnlyList<DatabaseObjectIdentity> Matches);

public sealed class ObjectNameResolver
{
    public ObjectResolution Resolve(string input, IEnumerable<DatabaseObjectIdentity> objects, DatabaseProvider provider = DatabaseProvider.SqlServer)
    {
        var requested = input.Split('.', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        var matches = objects.Where(x => x.Provider == provider && SuffixMatches(x, requested)).Distinct().ToArray();
        return matches.Length switch
        {
            0 => new(ObjectResolutionStatus.NotFound, null, matches),
            1 => new(ObjectResolutionStatus.Unique, matches[0], matches),
            _ => new(ObjectResolutionStatus.Ambiguous, null, matches)
        };
    }

    private static bool SuffixMatches(DatabaseObjectIdentity value, IReadOnlyList<string> requested)
    {
        var parts = new[] { value.Database, value.Schema, value.Name }.Where(x => !string.IsNullOrWhiteSpace(x)).ToArray();
        if (requested.Count > parts.Length) return false;
        for (var i = 1; i <= requested.Count; i++) if (!string.Equals(parts[^i], requested[^i], StringComparison.OrdinalIgnoreCase)) return false;
        return true;
    }
}
