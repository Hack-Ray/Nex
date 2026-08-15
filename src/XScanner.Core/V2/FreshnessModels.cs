namespace XScanner.Core.V2;

public enum FreshnessScopeKind
{
    CSharpSource,
    SqlDatabaseObject,
    CSharpDiscovery,
    SqlObjectDiscovery
}

/// <summary>A deliberately scoped refresh request. There is no Full/Repository scope.</summary>
public sealed record FreshnessRequest(
    FreshnessScopeKind ScopeKind,
    string ScopeValue,
    EntityType QueryType,
    EntityIdentity? Entity = null,
    IReadOnlyList<string>? QueryTerms = null);

public enum FreshnessStatus
{
    Current,
    Refreshed,
    Failed
}

public sealed record FreshnessCounters(
    long Examined,
    long Added,
    long Modified,
    long Deleted);

public sealed record FreshnessResult(
    FreshnessStatus Status,
    FreshnessCounters Counters,
    string? DiagnosticCode = null);
