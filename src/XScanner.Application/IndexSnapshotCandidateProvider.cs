using XScanner.Core;
using XScanner.Core.V2;

namespace XScanner.Application;

/// <summary>Projects an already-loaded index snapshot into query candidates. It performs no I/O.</summary>
public sealed class IndexSnapshotCandidateProvider
{
    public IReadOnlyList<EntityIdentity> GetCandidates(IndexSnapshot snapshot, EntityType type)
    {
        ArgumentNullException.ThrowIfNull(snapshot);
        return type switch
        {
            EntityType.CSharp => CSharpCandidates(snapshot),
            EntityType.StoredProcedure => DatabaseCandidates(snapshot, DatabaseObjectType.StoredProcedure, EntityType.StoredProcedure),
            EntityType.Table => DatabaseCandidates(snapshot, DatabaseObjectType.PermanentTable, EntityType.Table),
            _ => Array.Empty<EntityIdentity>()
        };
    }

    private static IReadOnlyList<EntityIdentity> CSharpCandidates(IndexSnapshot snapshot)
    {
        var paths = (snapshot.Sources ?? Array.Empty<SourceFingerprint>())
        .Where(item => item.Kind == "CSharp" && item.Path.EndsWith(".cs", StringComparison.OrdinalIgnoreCase))
        .Select(item => Path.GetFullPath(item.Path))
        .Concat(snapshot.Dependencies.Where(item => item.FromKind == "Source" && item.SourcePath.EndsWith(".cs", StringComparison.OrdinalIgnoreCase)).Select(item => Path.GetFullPath(item.SourcePath)))
        .Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
        var root = CommonDirectory(paths);
        return paths.Select(path => new EntityIdentity(EntityType.CSharp, "cs|" + path.ToUpperInvariant(), Path.GetFileName(path), root is null ? path : Path.GetRelativePath(root, path),
            Project: new DirectoryInfo(Path.GetDirectoryName(path)!).Name, Path: path))
        .ToArray();
    }

    private static string? CommonDirectory(IReadOnlyList<string> paths)
    {
        if (paths.Count == 0) return null;
        var parts = Path.GetDirectoryName(paths[0])!.Split(Path.DirectorySeparatorChar);
        foreach (var path in paths.Skip(1))
        {
            var other = Path.GetDirectoryName(path)!.Split(Path.DirectorySeparatorChar);
            var common = 0;
            while (common < Math.Min(parts.Length, other.Length) && string.Equals(parts[common], other[common], StringComparison.OrdinalIgnoreCase)) common++;
            parts = parts[..common];
        }
        return parts.Length == 0 ? null : string.Join(Path.DirectorySeparatorChar, parts);
    }

    private static IReadOnlyList<EntityIdentity> DatabaseCandidates(IndexSnapshot snapshot, DatabaseObjectType objectType, EntityType type)
    {
        var databaseObjects = snapshot.DatabaseObjects ?? Array.Empty<IndexedDatabaseObject>();
        var catalog = databaseObjects
            .Where(item => item.Identity.ObjectType == objectType)
            .Select(item => ToEntity(item.Identity, type))
            .DistinctBy(item => item.CanonicalId, StringComparer.OrdinalIgnoreCase)
            .ToArray();

        // Once SQL Server catalog metadata is available it is authoritative for resolvable
        // object existence and type. Dependency targets may be unresolved references, views
        // parsed as tables, or legacy identities without a server and must not become duplicate
        // query candidates. Dependency identities remain a fallback for legacy indexes only.
        if (databaseObjects.Count > 0)
            return catalog;

        var identities = snapshot.Dependencies
            .SelectMany(item => new[]
            {
                item.FromKind == objectType.ToString() ? item.FromIdentity : null,
                item.ToKind == objectType.ToString() ? item.ToIdentity : null
            })
            .Where(value => !string.IsNullOrWhiteSpace(value))
            .Cast<string>()
            .Distinct(StringComparer.OrdinalIgnoreCase);

        var parsed = identities.Select(identity => ParseDatabaseIdentity(identity, type)).Where(value => value is not null).Cast<EntityIdentity>()
            .DistinctBy(item => item.CanonicalId, StringComparer.OrdinalIgnoreCase).ToArray();
        return parsed.Where(item => !string.IsNullOrWhiteSpace(item.Database) ||
            !parsed.Any(complete => !string.IsNullOrWhiteSpace(complete.Database) &&
                complete.Name.Equals(item.Name, StringComparison.OrdinalIgnoreCase) &&
                string.Equals(complete.Schema ?? "", item.Schema ?? "", StringComparison.OrdinalIgnoreCase))).ToArray();
    }

    private static EntityIdentity ToEntity(DatabaseObjectIdentity identity, EntityType type)
    {
        var canonical = string.Join('|', new[] { identity.Provider.ToString(), identity.Server ?? "", identity.Database ?? "", identity.Schema ?? "", identity.Name, identity.ObjectType.ToString() });
        return new(type, canonical, identity.Name, identity.QualifiedName, Database: identity.Database, Schema: identity.Schema);
    }

    internal static EntityIdentity? ParseDatabaseIdentity(string encoded, EntityType type)
    {
        var parts = encoded.Split('|');
        if (parts.Length < 6 || !Enum.TryParse<DatabaseObjectType>(parts[5], out _)) return null;
        var qualifiedName = string.Join('.', new[] { parts[2], parts[3], parts[4] }.Where(value => !string.IsNullOrWhiteSpace(value)));
        return new(type, encoded, parts[4], qualifiedName, Database: EmptyToNull(parts[2]), Schema: EmptyToNull(parts[3]));
    }

    private static string? EmptyToNull(string value) => string.IsNullOrWhiteSpace(value) ? null : value;
}
