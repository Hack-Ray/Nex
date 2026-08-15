using XScanner.Application;
using XScanner.Core;
using XScanner.Core.V2;
using XScanner.Storage;

namespace XScanner.Cli;

internal sealed class ProjectIndexSnapshotSource(string root) : IIndexSnapshotSource
{
    private readonly string _indexPath = Path.Combine(root, ProjectRoot.StateDirectory, "index.db");

    public IndexSnapshot? Load() => File.Exists(_indexPath) ? new SqliteIndex(_indexPath).ReadSnapshot() : null;
}

internal sealed class ProjectScopedFreshnessService(string root) : IScopedFreshnessService
{
    public FreshnessResult Refresh(FreshnessRequest request)
    {
        try
        {
            return request.ScopeKind switch
            {
                FreshnessScopeKind.CSharpSource => RefreshCSharp(request.ScopeValue),
                FreshnessScopeKind.SqlDatabaseObject => RefreshSql(request),
                FreshnessScopeKind.CSharpDiscovery => DiscoverCSharp(request.QueryTerms ?? Array.Empty<string>()),
                FreshnessScopeKind.SqlObjectDiscovery => DiscoverSql(request.QueryTerms ?? Array.Empty<string>()),
                _ => new(FreshnessStatus.Failed, new(0, 0, 0, 0), "UNSUPPORTED_FRESHNESS_SCOPE")
            };
        }
        catch
        {
            return new(FreshnessStatus.Failed, new(0, 0, 0, 0), "SCOPED_FRESHNESS_FAILED");
        }
    }

    private FreshnessResult RefreshCSharp(string path)
    {
        var result = new ScanService().ScanCSharpAsync(root, false, new[] { path }).GetAwaiter().GetResult();
        var changed = result.Added + result.Modified + result.Deleted;
        return new(changed == 0 ? FreshnessStatus.Current : FreshnessStatus.Refreshed,
            new(1, result.Added, result.Modified, result.Deleted));
    }

    private FreshnessResult RefreshSql(FreshnessRequest request)
    {
        var database = request.Entity?.Database;
        if (string.IsNullOrWhiteSpace(database))
            return new(FreshnessStatus.Failed, new(0, 0, 0, 0), "SQL_SCOPE_DATABASE_UNKNOWN");

        var sql = new ScanService().ScanSqlServerAsync(root, false,
            new HashSet<string>(StringComparer.OrdinalIgnoreCase) { database }).GetAwaiter().GetResult();
        if (sql.Failed > 0)
            return new(FreshnessStatus.Failed, new(sql.Objects, 0, 0, 0), "SQL_SCOPED_FRESHNESS_FAILED");

        // Table/SP summaries include C# callers. Fingerprint the caller scope and analyze only
        // Added/Modified/Deleted sources; deadlock analysis has no C# dependency.
        ScanSummary? csharp = request.QueryType is EntityType.Table or EntityType.StoredProcedure
            ? new ScanService().ScanCSharpAsync(root, false).GetAwaiter().GetResult()
            : null;
        var changed = csharp is null ? 0 : csharp.Added + csharp.Modified + csharp.Deleted;
        return new(changed == 0 ? FreshnessStatus.Current : FreshnessStatus.Refreshed,
            new(sql.Objects + (csharp is null ? 0 : csharp.Added + csharp.Modified), csharp?.Added ?? 0, csharp?.Modified ?? 0, csharp?.Deleted ?? 0));
    }


    private FreshnessResult DiscoverCSharp(IReadOnlyList<string> terms)
    {
        var result = new ScanService().DiscoverAndScanCSharpAsync(root, terms).GetAwaiter().GetResult();
        var changed = result.Added + result.Modified + result.Deleted;
        return new(changed == 0 ? FreshnessStatus.Current : FreshnessStatus.Refreshed,
            new(result.Added + result.Modified, result.Added, result.Modified, result.Deleted));
    }

    private FreshnessResult DiscoverSql(IReadOnlyList<string> terms)
    {
        var result = new ScanService().DiscoverSqlObjectsAsync(root, terms).GetAwaiter().GetResult();
        return result.Failed > 0
            ? new(FreshnessStatus.Failed, new(result.Objects, 0, 0, 0), "SQL_DISCOVERY_FAILED")
            : new(FreshnessStatus.Refreshed, new(result.Objects, 0, 0, 0));
    }
}
