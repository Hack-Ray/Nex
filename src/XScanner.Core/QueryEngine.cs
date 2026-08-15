namespace XScanner.Core;

public sealed record TableImpactResult(DatabaseObjectIdentity Table, IReadOnlyList<Dependency> DirectCSharp, IReadOnlyList<Dependency> DirectProcedures);
public sealed record CSharpDependencyResult(string SourcePath, IReadOnlyList<Dependency> StoredProcedures, IReadOnlyList<Dependency> DirectTables);

/// <summary>Pure query layer over normalized dependencies. It never reparses source.</summary>
public sealed class QueryEngine
{
    public TableImpactResult QueryTable(DatabaseObjectIdentity table, IEnumerable<Dependency> dependencies, string? sourceScope = null)
    {
        var matching = dependencies.Where(x => Same(x.To, table)).ToArray();
        var csharp = matching.Where(x => x.From is null && InScope(x.Location?.Path, sourceScope)).ToArray();
        var procedures = matching.Where(x => x.From?.ObjectType == DatabaseObjectType.StoredProcedure).ToArray();
        return new(table, csharp, procedures);
    }

    public CSharpDependencyResult QueryCSharp(string sourcePath, IEnumerable<Dependency> dependencies)
    {
        var matching = dependencies.Where(x => string.Equals(Path.GetFullPath(x.Location?.Path ?? ""), Path.GetFullPath(sourcePath), StringComparison.OrdinalIgnoreCase)).ToArray();
        return new(sourcePath, matching.Where(x => x.To.ObjectType == DatabaseObjectType.StoredProcedure).ToArray(), matching.Where(x => x.To.ObjectType is DatabaseObjectType.PermanentTable or DatabaseObjectType.View).ToArray());
    }

    private static bool InScope(string? path, string? scope) => scope is null || (path is not null && Path.GetFullPath(path).StartsWith(Path.GetFullPath(scope), StringComparison.OrdinalIgnoreCase));
    private static bool Same(DatabaseObjectIdentity x, DatabaseObjectIdentity y) => x.Provider == y.Provider && Eq(x.Server, y.Server) && Eq(x.Database, y.Database) && Eq(x.Schema, y.Schema) && Eq(x.Name, y.Name);
    private static bool Eq(string? x, string? y) => string.Equals(x ?? "", y ?? "", StringComparison.OrdinalIgnoreCase);
}
