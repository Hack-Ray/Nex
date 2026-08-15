using XScanner.Core;
using XScanner.Core.V2;

namespace XScanner.Application;

public interface IEntityQueryHandler
{
    EntityType EntityType { get; }
    AnalysisResult Handle(QueryRequest request, IndexSnapshot snapshot);
}

public sealed class UnifiedQueryHandler(IEnumerable<IEntityQueryHandler> handlers)
{
    private readonly IReadOnlyDictionary<EntityType, IEntityQueryHandler> _handlers = handlers.ToDictionary(handler => handler.EntityType);

    public AnalysisResult Handle(QueryRequest request, IndexSnapshot snapshot) =>
        _handlers.TryGetValue(request.EntityType, out var handler)
            ? handler.Handle(request, snapshot)
            : ResultFactory.Invalid(request);
}

public abstract class SnapshotQueryHandler(
    EntityType entityType,
    IEntityResolver resolver,
    IndexSnapshotCandidateProvider? candidates = null) : IEntityQueryHandler
{
    private readonly IndexSnapshotCandidateProvider _candidates = candidates ?? new();
    public EntityType EntityType => entityType;

    public AnalysisResult Handle(QueryRequest request, IndexSnapshot snapshot)
    {
        if (request.EntityType != entityType || request.Terms.Count == 0) return ResultFactory.Invalid(request);
        var resolution = resolver.Resolve(request, _candidates.GetCandidates(snapshot, entityType));
        return resolution.Kind switch
        {
            QueryResolutionKind.Ambiguous => ResultFactory.Ambiguous(request, resolution),
            QueryResolutionKind.NotFound => ResultFactory.NotFound(request, resolution),
            _ => Build(request, snapshot, resolution.Identity!, resolution)
        };
    }

    protected abstract AnalysisResult Build(QueryRequest request, IndexSnapshot snapshot, EntityIdentity subject, QueryResolution resolution);

    protected static Evidence DependencyEvidence(IndexedDependency item) => new(
        EvidenceKind.Dependency, item.Relation, item.SourcePath, item.Line, item.Confidence.ToString());

    protected static AnalysisItem DependencyItem(string label, string? relationship, IndexedDependency item) =>
        new(label, Relationship: relationship, Evidence: new[] { DependencyEvidence(item) });
}

public sealed class TableQueryHandler(IndexSnapshotCandidateProvider? candidates = null)
    : SnapshotQueryHandler(EntityType.Table, new TableResolver(), candidates)
{
    protected override AnalysisResult Build(QueryRequest request, IndexSnapshot snapshot, EntityIdentity subject, QueryResolution resolution)
    {
        var related = snapshot.Dependencies.Where(item => SameTarget(item.ToIdentity, subject)).ToArray();
        var procedures = related.Where(item => item.FromKind == DatabaseObjectType.StoredProcedure.ToString()).ToArray();
        var sources = related.Where(item => item.FromKind == "Source").ToArray();
        var reads = related.Count(item => item.Relation == DependencyKind.Reads.ToString());
        var writes = related.Count(item => item.Relation == DependencyKind.Writes.ToString());

        return ResultFactory.Success(request, subject, resolution,
            new[] { new AnalysisFact("storedProcedureCount", "storedProcedures", procedures.Select(item => item.FromIdentity).Distinct().LongCount()), new AnalysisFact("csharpSourceCount", "csharpSources", sources.Select(item => item.SourcePath).Distinct().LongCount()), new AnalysisFact("readReferenceCount", "readReferences", reads), new AnalysisFact("writeReferenceCount", "writeReferences", writes) },
            new[]
            {
                new AnalysisSection("Primary procedures", procedures.GroupBy(item => item.FromIdentity, StringComparer.OrdinalIgnoreCase)
                    .Select(group => DependencyItem(DisplayIdentity(group.Key), group.Any(item => item.Relation == DependencyKind.Writes.ToString()) ? DependencyKind.Writes.ToString() : DependencyKind.Reads.ToString(), group.First())).ToArray(), IsPrimary: true),
                new AnalysisSection("Direct C# references", sources.Select(item => DependencyItem(item.SourcePath, item.Relation, item)).ToArray(), IsDetail: true)
            },
            related.Select(DependencyEvidence).ToArray(),
            BuildNextActions(subject, procedures));
    }

    private static IReadOnlyList<NextAction> BuildNextActions(EntityIdentity subject, IReadOnlyList<IndexedDependency> procedures)
    {
        var actions = new List<NextAction> { ResultFactory.Action("xscanner", "table", subject.QualifiedName, "--details") };
        var primaryProcedure = procedures.Select(item => DisplayIdentity(item.FromIdentity)).FirstOrDefault();
        if (primaryProcedure is not null) actions.Add(ResultFactory.Action("xscanner", "sp", primaryProcedure));
        return actions;
    }

    private static bool SameTarget(string encoded, EntityIdentity subject)
    {
        var parts = encoded.Split('|');
        if (parts.Length < 6) return false;
        return parts[0].Equals(DatabaseProvider.SqlServer.ToString(), StringComparison.OrdinalIgnoreCase) &&
            parts[4].Equals(subject.Name, StringComparison.OrdinalIgnoreCase) &&
            (string.IsNullOrWhiteSpace(parts[3]) || string.Equals(parts[3], subject.Schema, StringComparison.OrdinalIgnoreCase)) &&
            (string.IsNullOrWhiteSpace(parts[2]) || string.Equals(parts[2], subject.Database, StringComparison.OrdinalIgnoreCase));
    }
    private static string DisplayIdentity(string identity) => identity.Split('|').ElementAtOrDefault(4) ?? identity;
}

public sealed class StoredProcedureQueryHandler(IndexSnapshotCandidateProvider? candidates = null)
    : SnapshotQueryHandler(EntityType.StoredProcedure, new StoredProcedureResolver(), candidates)
{
    protected override AnalysisResult Build(QueryRequest request, IndexSnapshot snapshot, EntityIdentity subject, QueryResolution resolution)
    {
        var outgoing = snapshot.Dependencies.Where(item => Equal(item.FromIdentity, subject.CanonicalId)).ToArray();
        var callers = snapshot.Dependencies.Where(item => item.Relation == DependencyKind.Calls.ToString() && SameStoredProcedure(item.ToIdentity, subject)).ToArray();
        var reads = outgoing.Where(item => item.Relation == DependencyKind.Reads.ToString() && item.ToKind == DatabaseObjectType.PermanentTable.ToString()).ToArray();
        var writes = outgoing.Where(item => item.Relation == DependencyKind.Writes.ToString() && item.ToKind == DatabaseObjectType.PermanentTable.ToString()).ToArray();
        var calls = outgoing.Where(item => item.Relation == DependencyKind.Calls.ToString()).ToArray();
        var csharpCallers = callers.Where(item => item.FromKind == "Source").ToArray();
        var procedureCallers = callers.Where(item => item.FromKind != "Source").ToArray();

        return ResultFactory.Success(request, subject, resolution,
            new[] { Fact("readTableCount", "tables", reads), Fact("writeTableCount", "tables", writes), Fact("callCount", "storedProcedures", calls), new AnalysisFact("callerCount", "csharpProjects", csharpCallers.Select(item => ProjectName(item.SourcePath)).Distinct(StringComparer.OrdinalIgnoreCase).LongCount()) },
            new[]
            {
                Section("Primary writes", writes, true), Section("Reads", reads), Section("Calls", calls),
                new AnalysisSection("Called by C# projects", csharpCallers.GroupBy(item => ProjectName(item.SourcePath)).Select(group => new AnalysisItem(group.Key, group.Count().ToString())).ToArray()),
                new AnalysisSection("Called by C# files", csharpCallers.Select(item => DependencyItem(item.SourcePath, item.Relation, item)).ToArray()),
                new AnalysisSection("Called by stored procedures", procedureCallers.Select(item => DependencyItem(CallerIdentity(item), item.Relation, item)).ToArray()),
                new AnalysisSection("Evidence", Array.Empty<AnalysisItem>(), IsDetail: true)
            },
            outgoing.Concat(callers).Select(DependencyEvidence).ToArray(),
            BuildNextActions(subject, writes));
    }

    private static IReadOnlyList<NextAction> BuildNextActions(EntityIdentity subject, IReadOnlyList<IndexedDependency> writes)
    {
        var actions = new List<NextAction> { ResultFactory.Action("xscanner", "sp", subject.QualifiedName, "--details") };
        var primaryWrite = writes.Select(item => Name(item.ToIdentity)).FirstOrDefault();
        if (primaryWrite is not null) actions.Add(ResultFactory.Action("xscanner", "table", primaryWrite));
        actions.Add(ResultFactory.Action("xscanner", "deadlock", subject.QualifiedName));
        return actions;
    }

    private static AnalysisFact Fact(string key, string value, IEnumerable<IndexedDependency> items) => new(key, value, items.Select(item => item.ToIdentity).Distinct().LongCount());
    private static AnalysisSection Section(string title, IReadOnlyList<IndexedDependency> items, bool primary = false) =>
        new(title, items.DistinctBy(item => item.ToIdentity, StringComparer.OrdinalIgnoreCase).Select(item => DependencyItem(Name(item.ToIdentity), item.Relation, item)).ToArray(), IsPrimary: primary);
    private static string Name(string identity) => identity.Split('|').ElementAtOrDefault(4) ?? identity;
    private static string CallerIdentity(IndexedDependency item) => item.FromKind == "Source" ? item.SourcePath : Name(item.FromIdentity);
    private static string ProjectName(string path) => Path.GetFileName(Path.GetDirectoryName(path)) ?? "(unknown)";
    private static bool Equal(string left, string right) => string.Equals(left, right, StringComparison.OrdinalIgnoreCase);
    private static bool SameStoredProcedure(string encoded, EntityIdentity subject)
    {
        if (Equal(encoded, subject.CanonicalId)) return true;
        var parts = encoded.Split('|');
        if (parts.Length < 6 || !parts[0].Equals(DatabaseProvider.SqlServer.ToString(), StringComparison.OrdinalIgnoreCase) ||
            !parts[5].Equals(DatabaseObjectType.StoredProcedure.ToString(), StringComparison.OrdinalIgnoreCase) ||
            !parts[4].Equals(subject.Name, StringComparison.OrdinalIgnoreCase)) return false;

        // C# calls commonly contain only dbo.SP_Name. A populated qualifier must agree;
        // an omitted server/database remains compatible with the catalog identity selected
        // by the user. Resolution still handles same-name catalog ambiguity before this point.
        return (string.IsNullOrWhiteSpace(parts[2]) || string.Equals(parts[2], subject.Database, StringComparison.OrdinalIgnoreCase)) &&
            (string.IsNullOrWhiteSpace(parts[3]) || string.Equals(parts[3], subject.Schema, StringComparison.OrdinalIgnoreCase));
    }
}

public sealed class CSharpQueryHandler(IndexSnapshotCandidateProvider? candidates = null)
    : SnapshotQueryHandler(EntityType.CSharp, new CSharpResolver(), candidates)
{
    protected override AnalysisResult Build(QueryRequest request, IndexSnapshot snapshot, EntityIdentity subject, QueryResolution resolution)
    {
        var dependencies = snapshot.Dependencies.Where(item => PathEquals(item.SourcePath, subject.Path!)).ToArray();
        var reads = dependencies.Where(item => item.Relation == DependencyKind.Reads.ToString()).ToArray();
        var writes = dependencies.Where(item => item.Relation == DependencyKind.Writes.ToString()).ToArray();
        var calls = dependencies.Where(item => item.Relation == DependencyKind.Calls.ToString()).ToArray();
        return ResultFactory.Success(request, subject, resolution,
            new[] { new AnalysisFact("readCount", "databaseObjects", reads.Select(item => item.ToIdentity).Distinct(StringComparer.OrdinalIgnoreCase).LongCount()), new AnalysisFact("writeCount", "databaseObjects", writes.Select(item => item.ToIdentity).Distinct(StringComparer.OrdinalIgnoreCase).LongCount()), new AnalysisFact("callCount", "storedProcedures", calls.Select(item => item.ToIdentity).Distinct(StringComparer.OrdinalIgnoreCase).LongCount()) },
            new[] { Section("Reads", reads, true), Section("Writes", writes, true), Section("Calls", calls, true) },
            dependencies.Select(DependencyEvidence).ToArray(),
            BuildNextActions(subject, writes, reads, calls));
    }

    private static IReadOnlyList<NextAction> BuildNextActions(EntityIdentity subject, params IReadOnlyList<IndexedDependency>[] groups)
    {
        var actions = new List<NextAction> { ResultFactory.Action("xscanner", "cs", subject.QualifiedName, "--details") };
        foreach (var item in groups.SelectMany(group => group).DistinctBy(item => item.ToIdentity, StringComparer.OrdinalIgnoreCase).Take(2))
        {
            var command = item.Relation == DependencyKind.Calls.ToString() ? "sp" : "table";
            actions.Add(ResultFactory.Action("xscanner", command, item.ToIdentity.Split('|').ElementAtOrDefault(4) ?? item.ToIdentity));
        }
        return actions;
    }

    private static AnalysisSection Section(string title, IReadOnlyList<IndexedDependency> items, bool primary) => new(title,
        items.DistinctBy(item => item.ToIdentity, StringComparer.OrdinalIgnoreCase).Select(item => DependencyItem(item.ToIdentity.Split('|').ElementAtOrDefault(4) ?? item.ToIdentity, item.Relation, item)).ToArray(), IsPrimary: primary);
    private static bool PathEquals(string left, string right) => string.Equals(Path.GetFullPath(left), Path.GetFullPath(right), StringComparison.OrdinalIgnoreCase);
}

internal static class ResultFactory
{
    public static AnalysisResult Success(QueryRequest request, EntityIdentity subject, QueryResolution resolution,
        IReadOnlyList<AnalysisFact> facts, IReadOnlyList<AnalysisSection> sections, IReadOnlyList<Evidence> evidence, IReadOnlyList<NextAction> next) =>
        new(AnalysisResultStatus.Success, CommandName(request), request.Query, subject, facts, sections, evidence, next, resolution);

    public static AnalysisResult NotFound(QueryRequest request, QueryResolution resolution) =>
        Empty(AnalysisResultStatus.NoMatch, request, resolution);

    public static AnalysisResult Ambiguous(QueryRequest request, QueryResolution resolution) =>
        new(AnalysisResultStatus.Ambiguous, CommandName(request), request.Query, null,
            new[] { new AnalysisFact("matchCount", "matches", resolution.Candidates.LongCount()) },
            new[] { new AnalysisSection("Top matches", resolution.Candidates.Select(candidate => new AnalysisItem(candidate.DisplayName, candidate.Identity.QualifiedName)).ToArray(), IsPrimary: true) },
            Array.Empty<Evidence>(),
            resolution.Candidates.Select(candidate => Action("xscanner", new[] { CommandName(request) }.Concat(candidate.Refinement.Terms).ToArray())).ToArray(),
            resolution);

    public static AnalysisResult Invalid(QueryRequest request) => Empty(AnalysisResultStatus.InvalidArguments, request, null);

    public static NextAction Action(string command, params string[] arguments) => new(command, arguments);

    private static AnalysisResult Empty(AnalysisResultStatus status, QueryRequest request, QueryResolution? resolution, IReadOnlyList<AnalysisSection>? sections = null) =>
        new(status, CommandName(request), request.Query, null, Array.Empty<AnalysisFact>(), sections ?? Array.Empty<AnalysisSection>(), Array.Empty<Evidence>(), Array.Empty<NextAction>(), resolution);

    private static string CommandName(QueryRequest request) => request.EntityType switch
    {
        EntityType.StoredProcedure => "sp",
        EntityType.CSharp => "cs",
        EntityType.Table => "table",
        _ => request.EntityType.ToString().ToLowerInvariant()
    };
}
