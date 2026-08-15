using XScanner.Core;
using XScanner.Core.V2;

namespace XScanner.Application;

public sealed class DeadlockQueryHandler(IndexSnapshotCandidateProvider? candidates = null) : IEntityQueryHandler
{
    private readonly IndexSnapshotCandidateProvider _candidates = candidates ?? new();
    public EntityType EntityType => EntityType.Deadlock;

    public AnalysisResult Handle(QueryRequest request, IndexSnapshot snapshot)
    {
        if (request.EntityType != EntityType.Deadlock || request.Terms.Count == 0) return ResultFactory.Invalid(request);
        var spRequest = request with { EntityType = EntityType.StoredProcedure };
        var resolution = new StoredProcedureResolver().Resolve(spRequest, _candidates.GetCandidates(snapshot, EntityType.StoredProcedure));
        if (resolution.Kind == QueryResolutionKind.NotFound) return ResultFactory.NotFound(request, resolution);
        if (resolution.Kind == QueryResolutionKind.Ambiguous) return ResultFactory.Ambiguous(request, resolution);

        var subject = resolution.Identity!;
        var proceduresBySource = snapshot.Dependencies
            .Where(item => item.FromKind == DatabaseObjectType.StoredProcedure.ToString() && !string.IsNullOrWhiteSpace(item.FromIdentity))
            .GroupBy(item => item.SourceId)
            .ToDictionary(group => group.Key, group => group.First().FromIdentity);

        var procedures = snapshot.Operations
            .Where(operation => proceduresBySource.ContainsKey(operation.SourceId))
            .Select(operation => ConvertOperation(operation, proceduresBySource[operation.SourceId]))
            .Where(item => item.Operation is not null)
            .GroupBy(item => item.Procedure, StringComparer.OrdinalIgnoreCase)
            .ToDictionary(group => group.Key, group => (IReadOnlyList<SqlOperation>)group.Select(item => item.Operation!).ToArray(), StringComparer.OrdinalIgnoreCase);

        var findings = new PotentialDeadlockAnalyzer().Analyze(procedures)
            .Where(finding => Equal(finding.LeftProcedureId, subject.CanonicalId) || Equal(finding.RightProcedureId, subject.CanonicalId))
            .ToArray();
        var high = findings.Where(finding => finding.Risk == PotentialDeadlockRisk.High).Select(finding => Conflict(finding, subject, procedures)).ToArray();
        var shared = findings.Where(finding => finding.Risk == PotentialDeadlockRisk.SharedResources).Select(finding => Conflict(finding, subject, procedures)).ToArray();
        var payload = new DeadlockPayload(high, shared);
        var evidence = high.Concat(shared).SelectMany(conflict => conflict.LeftSequence.Acquisitions.Concat(conflict.RightSequence.Acquisitions)).Select(item => item.Evidence).ToArray();

        var detailSections = high.Select(conflict => new AnalysisSection($"Conflict details: {DisplayCanonical(conflict.OtherProcedureCanonicalId)}",
            new[]
            {
                SequenceItem("Left sequence", conflict.LeftSequence),
                SequenceItem("Right sequence", conflict.RightSequence),
                new AnalysisItem("Inverted pair", string.Join(", ", conflict.InvertedPairs.Select(pair => $"{DisplayCanonical(pair.FirstResourceCanonicalId)} ↔ {DisplayCanonical(pair.SecondResourceCanonicalId)}")))
            }, IsDetail: true)).ToArray();

        return new AnalysisResult(AnalysisResultStatus.Success, "deadlock", request.Query, subject,
            new[] { new AnalysisFact("highRiskConflictCount", "conflicts", high.LongLength), new AnalysisFact("sharedWriteProcedureCount", "procedures", shared.LongLength) },
            new[]
            {
                new AnalysisSection("High-risk conflicts", high.Select(ToItem).ToArray(), IsPrimary: true),
                new AnalysisSection("Shared-write procedures", shared.Select(ToItem).ToArray())
            }.Concat(detailSections).ToArray(), evidence,
            new[] { ResultFactory.Action("xscanner", "deadlock", subject.QualifiedName, "--details"), ResultFactory.Action("xscanner", "deadlock", subject.QualifiedName, "--shared") },
            resolution, Payload: payload);
    }

    private static (string Procedure, SqlOperation? Operation) ConvertOperation(IndexedOperation item, string procedure)
    {
        var target = ParseIdentity(item.TargetIdentity);
        if (target is null) return (procedure, null);
        return (procedure, new SqlOperation(item.SourcePath, item.Sequence, item.PathId, item.TransactionScope, item.Operation,
            target, item.LockHints ?? new HashSet<string>(StringComparer.OrdinalIgnoreCase), item.Confidence));
    }

    private static DatabaseObjectIdentity? ParseIdentity(string encoded)
    {
        var parts = encoded.Split('|');
        if (parts.Length < 6 || !Enum.TryParse(parts[0], out DatabaseProvider provider) || !Enum.TryParse(parts[5], out DatabaseObjectType type)) return null;
        return new(provider, Empty(parts[1]), Empty(parts[2]), Empty(parts[3]), parts[4], type);
    }

    private static DeadlockConflict Conflict(PotentialDeadlockFinding finding, EntityIdentity subject, IReadOnlyDictionary<string, IReadOnlyList<SqlOperation>> procedures)
    {
        var other = Equal(finding.LeftProcedureId, subject.CanonicalId) ? finding.RightProcedureId : finding.LeftProcedureId;
        var left = Sequence(finding.LeftPath, procedures[finding.LeftProcedureId]);
        var right = Sequence(finding.RightPath, procedures[finding.RightProcedureId]);
        return new(other, finding.Risk == PotentialDeadlockRisk.High, finding.SharedResources.Select(ResourceId).ToArray(), left, right,
            InvertedPairs(left, right, finding.SharedResources.Select(ResourceId).ToArray()));
    }

    private static AcquisitionSequence Sequence(LockAcquisitionPath path, IReadOnlyList<SqlOperation> operations)
    {
        var acquisitions = operations
            .Where(item => item.PathId == path.PathId && item.TransactionScopeId == path.TransactionScopeId && item.AcquiresWriteLikeLock && item.Target.IsSharedDeadlockResource)
            .OrderBy(item => item.Sequence)
            .GroupBy(item => ResourceId(item.Target), StringComparer.OrdinalIgnoreCase)
            .Select(group => group.First())
            .Select(item => new ResourceAcquisition(ResourceId(item.Target), item.Kind.ToString(), item.LockHints.OrderBy(value => value).ToArray(),
                new Evidence(EvidenceKind.Dependency, "lock-acquisition", item.ProducedBySourceId, item.Location?.StartLine,
                    $"sequence={item.Sequence};path={item.PathId};transaction={item.TransactionScopeId};operation={item.Kind}")))
            .ToArray();
        return new(path.ProcedureId, path.PathId, path.TransactionScopeId, acquisitions);
    }

    private static IReadOnlyList<InvertedResourcePair> InvertedPairs(AcquisitionSequence left, AcquisitionSequence right, IReadOnlyList<string> shared)
    {
        var pairs = new List<InvertedResourcePair>();
        for (var i = 0; i < shared.Count; i++)
        for (var j = i + 1; j < shared.Count; j++)
        {
            var a = shared[i]; var b = shared[j];
            var leftOrder = Index(left, a) - Index(left, b);
            var rightOrder = Index(right, a) - Index(right, b);
            if (leftOrder * rightOrder < 0) pairs.Add(new(a, b));
        }
        return pairs;
    }

    private static int Index(AcquisitionSequence sequence, string resource)
    {
        for (var i = 0; i < sequence.Acquisitions.Count; i++)
            if (Equal(sequence.Acquisitions[i].ResourceCanonicalId, resource)) return i;
        return -1;
    }

    private static AnalysisItem ToItem(DeadlockConflict conflict) => new(DisplayCanonical(conflict.OtherProcedureCanonicalId),
        Relationship: conflict.HasReversedAcquisitionOrder ? "reversed-acquisition-order" : "shared-write-resource");
    private static AnalysisItem SequenceItem(string label, AcquisitionSequence sequence) => new(label,
        string.Join(" → ", sequence.Acquisitions.Select(item => DisplayCanonical(item.ResourceCanonicalId))),
        $"Path {sequence.PathId}; Transaction {sequence.TransactionScopeId?.ToString() ?? "none"}",
        sequence.Acquisitions.Select(item => item.Evidence with
        {
            Detail = string.Join(";", new[] { item.Evidence.Detail, $"lockHints={string.Join(',', item.LockHints)}" }.Where(value => !string.IsNullOrWhiteSpace(value)))
        }).ToArray());
    private static string DisplayCanonical(string canonical)
    {
        var parts = canonical.Split('|');
        return parts.Length >= 5 ? string.Join('.', parts.Skip(2).Take(3).Where(value => value.Length > 0)) : canonical;
    }
    private static string ResourceId(DatabaseObjectIdentity item) => string.Join("|", new[]
        { item.Provider.ToString(), item.Server ?? "", item.Database ?? "", item.Schema ?? "", item.Name, item.ObjectType.ToString() });
    private static string? Empty(string value) => string.IsNullOrWhiteSpace(value) ? null : value;
    private static bool Equal(string left, string right) => string.Equals(left, right, StringComparison.OrdinalIgnoreCase);
}

public sealed class DiagnoseQueryHandler : IEntityQueryHandler
{
    public EntityType EntityType => EntityType.Diagnostic;

    public AnalysisResult Handle(QueryRequest request, IndexSnapshot snapshot)
    {
        if (request.EntityType != EntityType.Diagnostic) return ResultFactory.Invalid(request);
        var categories = snapshot.Diagnostics.GroupBy(Classify)
            .Select(group => new DiagnosticCategoryCount(group.Key, group.LongCount()))
            .OrderByDescending(item => item.Count).ThenBy(item => item.Category).ToArray();
        var requiresAttention = snapshot.Diagnostics.Any(item => item.Status is AnalysisStatus.ParseFailed or AnalysisStatus.Unresolved or AnalysisStatus.NotScanned or AnalysisStatus.DefinitionUnavailable);
        var health = requiresAttention ? AnalysisHealth.AttentionRequired : AnalysisHealth.Healthy;
        var status = requiresAttention ? AnalysisResultStatus.Partial : AnalysisResultStatus.Success;
        var payload = new DiagnosePayload(health, categories);

        return new AnalysisResult(status, "diagnose", request.Query, null,
            new[] { new AnalysisFact("health", health.ToString()), new AnalysisFact("diagnosticCount", "diagnostics", snapshot.Diagnostics.LongCount()) },
            new[] { new AnalysisSection("Diagnostic categories", categories.Select(item => new AnalysisItem(item.Category.ToString(), item.Count.ToString())).ToArray(), IsPrimary: true) },
            snapshot.Diagnostics.Where(item => item.Location is not null).Select(item => new Evidence(EvidenceKind.Diagnostic, item.Code, item.Location!.Path, item.Location.StartLine)).ToArray(),
            new[] { ResultFactory.Action("xscanner", "diagnose", "--details") },
            Diagnostics: snapshot.Diagnostics.Select(item => new ResultDiagnostic(item.Code, Severity(item.Status), new Dictionary<string, string> { ["category"] = Classify(item).ToString(), ["status"] = item.Status.ToString() })).ToArray(),
            Payload: payload);
    }

    internal static DiagnosticCategory Classify(AnalysisDiagnostic diagnostic)
    {
        var value = (diagnostic.Code + " " + diagnostic.Message).ToUpperInvariant();
        if (Contains(value, "DYNAMIC", "DYNAMIC SQL")) return DiagnosticCategory.DynamicSql;
        if (Contains(value, "AMBIGUOUS DATABASE", "AMBIGUOUS_DATABASE", "DATABASE AMBIGU")) return DiagnosticCategory.AmbiguousDatabase;
        if (Contains(value, "UNSUPPORTED", "SYNTAX", "SQL_PARSE")) return DiagnosticCategory.UnsupportedSyntax;
        if (Contains(value, "DEFINITION_UNAVAILABLE", "MISSING DEFINITION", "DEFINITION UNAVAILABLE")) return DiagnosticCategory.MissingDefinition;
        if (Contains(value, "EXTERNAL", "NOT SCANNED", "DATABASE_FAILED", "CS_SEMANTIC")) return DiagnosticCategory.ExternalDependency;
        if (Contains(value, "UNKNOWN", "UNRESOLVED", "IDENTIFIER")) return DiagnosticCategory.UnknownIdentifier;
        return DiagnosticCategory.Other;
    }

    private static bool Contains(string value, params string[] terms) => terms.Any(term => value.Contains(term, StringComparison.Ordinal));
    private static AnalysisDiagnosticSeverity Severity(AnalysisStatus status) => status is AnalysisStatus.ParseFailed or AnalysisStatus.NotScanned
        ? AnalysisDiagnosticSeverity.Error
        : status is AnalysisStatus.Unresolved or AnalysisStatus.DefinitionUnavailable ? AnalysisDiagnosticSeverity.Warning : AnalysisDiagnosticSeverity.Information;
}
