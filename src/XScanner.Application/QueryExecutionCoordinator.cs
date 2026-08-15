using XScanner.Core;
using XScanner.Core.V2;

namespace XScanner.Application;

public interface IScopedFreshnessService
{
    FreshnessResult Refresh(FreshnessRequest request);
}

public interface IIndexSnapshotSource
{
    IndexSnapshot? Load();
}

/// <summary>
/// Coordinates resolution and narrowly-scoped freshness. It owns no scanner, database connection,
/// or filesystem implementation and can never request a full refresh.
/// </summary>
public sealed class QueryExecutionCoordinator(
    IIndexSnapshotSource snapshots,
    IScopedFreshnessService freshness,
    UnifiedQueryHandler handlers,
    IndexSnapshotCandidateProvider? candidateProvider = null)
{
    private readonly IndexSnapshotCandidateProvider _candidateProvider = candidateProvider ?? new();

    public AnalysisResult Execute(QueryRequest request)
    {
        ArgumentNullException.ThrowIfNull(request);
        var staleSnapshot = snapshots.Load();

        // Diagnose describes the current index and must never cause analysis work.
        if (request.EntityType == EntityType.Diagnostic)
            return staleSnapshot is null ? MissingSnapshot(request) : handlers.Handle(request, staleSnapshot);

        if (staleSnapshot is null)
            return MissingSnapshot(request);

        var discoveryCompleted = false;
        if (NeedsCSharpCandidateDiscovery(request))
        {
            var discovery = freshness.Refresh(CreateDiscoveryRequest(request));
            if (discovery.Status == FreshnessStatus.Failed)
                return AsPartial(handlers.Handle(request, staleSnapshot), discovery, CreateDiscoveryRequest(request).ScopeKind);
            staleSnapshot = snapshots.Load() ?? staleSnapshot;
            discoveryCompleted = true;
        }

        var preliminary = Resolve(request, staleSnapshot);
        if (preliminary.Kind == QueryResolutionKind.Ambiguous)
        {
            var results = preliminary.Candidates.Select(candidate => freshness.Refresh(CreateFreshnessRequest(candidate.Identity, request.EntityType))).ToArray();
            var final = handlers.Handle(request, snapshots.Load() ?? staleSnapshot);
            var scope = request.EntityType == EntityType.CSharp ? FreshnessScopeKind.CSharpSource : FreshnessScopeKind.SqlDatabaseObject;
            return results.Any(result => result.Status == FreshnessStatus.Failed) ? AsPartial(final, CombineFailures(results), scope) : WithFreshness(final, Combine(results), scope);
        }

        if (preliminary.Kind == QueryResolutionKind.NotFound)
        {
            var discovery = discoveryCompleted
                ? new FreshnessResult(FreshnessStatus.Current, new FreshnessCounters(0, 0, 0, 0))
                : freshness.Refresh(CreateDiscoveryRequest(request));
            if (discovery.Status == FreshnessStatus.Failed) return AsPartial(handlers.Handle(request, staleSnapshot), discovery, CreateDiscoveryRequest(request).ScopeKind);
            var discoveredSnapshot = snapshots.Load() ?? staleSnapshot;
            var discovered = Resolve(request, discoveredSnapshot);
            if (discovered.Kind is QueryResolutionKind.NotFound or QueryResolutionKind.Ambiguous)
                return WithFreshness(handlers.Handle(request, discoveredSnapshot), discovery, discovery.RequestedScope(request));
            var entityRefresh = freshness.Refresh(CreateFreshnessRequest(discovered.Identity!, request.EntityType));
            if (entityRefresh.Status == FreshnessStatus.Failed) return AsPartial(handlers.Handle(request, discoveredSnapshot), entityRefresh, CreateFreshnessRequest(discovered.Identity!, request.EntityType).ScopeKind);
            return WithFreshness(handlers.Handle(request, snapshots.Load() ?? discoveredSnapshot), entityRefresh, CreateFreshnessRequest(discovered.Identity!, request.EntityType).ScopeKind);
        }

        var freshnessRequest = CreateFreshnessRequest(preliminary.Identity!, request.EntityType);
        var freshnessResult = freshness.Refresh(freshnessRequest);
        if (freshnessResult.Status == FreshnessStatus.Failed)
            return AsPartial(handlers.Handle(request, staleSnapshot), freshnessResult, freshnessRequest.ScopeKind);

        var refreshedSnapshot = snapshots.Load() ?? staleSnapshot;
        // The handler performs the required final resolution against the refreshed candidate set.
        return WithFreshness(handlers.Handle(request, refreshedSnapshot), freshnessResult, freshnessRequest.ScopeKind);
    }

    private QueryResolution Resolve(QueryRequest request, IndexSnapshot snapshot)
    {
        var candidateType = request.EntityType == EntityType.Deadlock ? EntityType.StoredProcedure : request.EntityType;
        var resolutionRequest = request with { EntityType = candidateType };
        var candidates = _candidateProvider.GetCandidates(snapshot, candidateType);
        return candidateType switch
        {
            EntityType.Table => new TableResolver().Resolve(resolutionRequest, candidates),
            EntityType.StoredProcedure => new StoredProcedureResolver().Resolve(resolutionRequest, candidates),
            EntityType.CSharp => new CSharpResolver().Resolve(resolutionRequest, candidates),
            _ => QueryResolution.NotFound()
        };
    }

    private static FreshnessRequest CreateFreshnessRequest(EntityIdentity entity, EntityType queryType) => entity.Type switch
    {
        EntityType.CSharp => new(FreshnessScopeKind.CSharpSource, entity.Path ?? entity.CanonicalId, queryType, entity),
        EntityType.Table or EntityType.StoredProcedure => new(FreshnessScopeKind.SqlDatabaseObject, entity.CanonicalId, queryType, entity),
        _ => throw new InvalidOperationException($"No scoped freshness strategy exists for {entity.Type}.")
    };

    private static FreshnessRequest CreateDiscoveryRequest(QueryRequest request) => request.EntityType switch
    {
        EntityType.CSharp => new(FreshnessScopeKind.CSharpDiscovery, request.Query, request.EntityType, QueryTerms: request.Terms),
        EntityType.Table or EntityType.StoredProcedure or EntityType.Deadlock => new(FreshnessScopeKind.SqlObjectDiscovery, request.Query, request.EntityType, QueryTerms: request.Terms),
        _ => throw new InvalidOperationException($"No discovery strategy exists for {request.EntityType}.")
    };

    private static bool NeedsCSharpCandidateDiscovery(QueryRequest request)
    {
        if (request.EntityType != EntityType.CSharp) return false;
        if (request.Terms.Count != 1) return true;
        var value = request.Terms[0];
        return !(Path.IsPathFullyQualified(value) || value.Contains(Path.DirectorySeparatorChar) || value.Contains(Path.AltDirectorySeparatorChar));
    }

    private static FreshnessResult CombineFailures(IEnumerable<FreshnessResult> results)
    {
        var failed = results.Where(result => result.Status == FreshnessStatus.Failed).ToArray();
        return new(FreshnessStatus.Failed,
            new(failed.Sum(item => item.Counters.Examined), failed.Sum(item => item.Counters.Added), failed.Sum(item => item.Counters.Modified), failed.Sum(item => item.Counters.Deleted)),
            "CANDIDATE_SCOPED_FRESHNESS_FAILED");
    }

    private static FreshnessResult Combine(IEnumerable<FreshnessResult> results)
    {
        var items = results.ToArray();
        var status = items.Any(x => x.Status == FreshnessStatus.Refreshed) ? FreshnessStatus.Refreshed : FreshnessStatus.Current;
        return new(status, new FreshnessCounters(items.Sum(x => x.Counters.Examined), items.Sum(x => x.Counters.Added),
            items.Sum(x => x.Counters.Modified), items.Sum(x => x.Counters.Deleted)));
    }

    private static AnalysisResult WithFreshness(AnalysisResult result, FreshnessResult freshness, FreshnessScopeKind scope) =>
        result with { Freshness = new AnalysisFreshness(freshness.Status, scope, freshness.Counters, ObservedAtUtc: DateTimeOffset.UtcNow) };

    private static AnalysisResult MissingSnapshot(QueryRequest request)
    {
        var status = request.EntityType is EntityType.Table or EntityType.StoredProcedure or EntityType.Deadlock
            ? AnalysisResultStatus.DatabaseUnavailable
            : AnalysisResultStatus.ScanIndexError;
        return new AnalysisResult(status, CommandName(request.EntityType), request.Query, null,
            Array.Empty<AnalysisFact>(), Array.Empty<AnalysisSection>(), Array.Empty<Evidence>(), Array.Empty<NextAction>(),
            Diagnostics: new[] { new ResultDiagnostic("INDEX_SNAPSHOT_UNAVAILABLE", AnalysisDiagnosticSeverity.Error) });
    }

    private static AnalysisResult AsPartial(AnalysisResult stale, FreshnessResult result, FreshnessScopeKind scope)
    {
        var diagnostics = (stale.Diagnostics ?? Array.Empty<ResultDiagnostic>()).Concat(new[]
        {
            new ResultDiagnostic(result.DiagnosticCode ?? "SCOPED_FRESHNESS_FAILED", AnalysisDiagnosticSeverity.Warning,
                new Dictionary<string, string>
                {
                    ["examined"] = result.Counters.Examined.ToString(),
                    ["added"] = result.Counters.Added.ToString(),
                    ["modified"] = result.Counters.Modified.ToString(),
                    ["deleted"] = result.Counters.Deleted.ToString()
                })
        }).ToArray();
        return stale with { Status = AnalysisResultStatus.Partial, Diagnostics = diagnostics,
            Freshness = new AnalysisFreshness(FreshnessStatus.Failed, scope, result.Counters, IsStale: true, ObservedAtUtc: DateTimeOffset.UtcNow) };
    }

    private static string CommandName(EntityType type) => type switch
    {
        EntityType.StoredProcedure => "sp",
        EntityType.CSharp => "cs",
        EntityType.Table => "table",
        EntityType.Deadlock => "deadlock",
        EntityType.Diagnostic => "diagnose",
        _ => type.ToString().ToLowerInvariant()
    };
}

internal static class FreshnessResultExtensions
{
    public static FreshnessScopeKind RequestedScope(this FreshnessResult _, QueryRequest request) => request.EntityType == EntityType.CSharp
        ? FreshnessScopeKind.CSharpDiscovery : FreshnessScopeKind.SqlObjectDiscovery;
}
