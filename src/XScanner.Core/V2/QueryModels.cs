namespace XScanner.Core.V2;

/// <summary>The entity families supported by the unified query contract.</summary>
public enum EntityType
{
    Table,
    StoredProcedure,
    CSharp,
    Deadlock,
    Diagnostic
}

/// <summary>A stable identity for an entity, independent of its human presentation.</summary>
public sealed record EntityIdentity(
    EntityType Type,
    string CanonicalId,
    string Name,
    string QualifiedName,
    string? Project = null,
    string? Path = null,
    string? Database = null,
    string? Schema = null);

public sealed record QueryRequest(
    EntityType EntityType,
    IReadOnlyList<string> Terms,
    bool IncludeDetails = false)
{
    public string Query => string.Join(' ', Terms.Where(term => !string.IsNullOrWhiteSpace(term)));
}

public enum QueryResolutionKind
{
    Exact,
    Unique,
    Ambiguous,
    NotFound
}

/// <summary>A possible resolution. Rank is lower-is-better; MatchReason is machine-readable.</summary>
public enum QueryMatchReason
{
    ExactQualified,
    ExactPath,
    ExactName,
    Normalized,
    Suffix,
    FuzzySuggestion
}

public sealed record QueryRefinement(
    IReadOnlyList<string> Terms,
    string? Scope = null);

public sealed record QueryCandidate(
    EntityIdentity Identity,
    int Rank,
    QueryMatchReason MatchReason,
    string DisplayName,
    QueryRefinement Refinement);

public sealed record QueryResolution(
    QueryResolutionKind Kind,
    EntityIdentity? Identity,
    IReadOnlyList<QueryCandidate> Candidates)
{
    public static QueryResolution Exact(EntityIdentity identity) =>
        new(QueryResolutionKind.Exact, identity, Array.Empty<QueryCandidate>());

    public static QueryResolution Unique(EntityIdentity identity) =>
        new(QueryResolutionKind.Unique, identity, Array.Empty<QueryCandidate>());

    public static QueryResolution Ambiguous(IEnumerable<QueryCandidate> candidates) =>
        new(QueryResolutionKind.Ambiguous, null, candidates
            .OrderBy(candidate => candidate.Rank)
            .ThenBy(candidate => candidate.Identity.CanonicalId, StringComparer.Ordinal)
            .ToArray());

    public static QueryResolution NotFound() =>
        new(QueryResolutionKind.NotFound, null, Array.Empty<QueryCandidate>());
}
