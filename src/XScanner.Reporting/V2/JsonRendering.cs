using System.Text.Json;
using System.Text.Json.Serialization;
using XScanner.Core.V2;

namespace XScanner.Reporting.V2;

public interface IJsonRenderer { string Render(AnalysisResult result); }

/// <summary>Stable schema 1.0 projection; domain records are never serialized directly.</summary>
public sealed class StableJsonRenderer : IJsonRenderer
{
    public const string SchemaVersion = "1.0";
    private static readonly JsonSerializerOptions Options = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        WriteIndented = true
    };

    public string Render(AnalysisResult value) => JsonSerializer.Serialize(new JsonEnvelope(
        SchemaVersion, Status(value.Status), value.Command, value.Query, new JsonResult(
            (int)value.Status.ToExitCode(), value.Status == AnalysisResultStatus.Partial,
            value.Subject is null ? null : Identity(value.Subject),
            value.SummaryFacts.Select(x => new JsonFact(x.Key, x.Value, x.Count)).ToArray(),
            value.Sections.Select(x => new JsonSection(x.Title, x.IsPrimary, x.IsDetail,
                x.Items.Select(i => new JsonItem(i.Label, i.Value, i.Relationship, i.Evidence?.Select(Evidence).ToArray())).ToArray())).ToArray(),
            value.Evidence.Select(Evidence).ToArray(),
            value.NextActions.Select(x => new JsonAction(x.ActionId, x.Command, x.Arguments)).ToArray(),
            Resolution(value.Resolution), value.Diagnostics?.Select(x => new JsonDiagnostic(x.Code, Severity(x.Severity), x.Data)).ToArray(),
            Payload(value.Payload), value.Freshness is null ? null : new JsonFreshness(Freshness(value.Freshness.Status),
                FreshnessScope(value.Freshness.ScopeKind), value.Freshness.Counters.Examined, value.Freshness.Counters.Added,
                value.Freshness.Counters.Modified, value.Freshness.Counters.Deleted, value.Freshness.ScopeValue,
                value.Freshness.IsStale, value.Freshness.ObservedAtUtc))), Options);

    private static object? Payload(IAnalysisPayload? value) => value switch
    {
        DeadlockPayload x => new JsonDeadlockPayload(x.HighRisk.Select(Conflict).ToArray(), x.SharedWrite.Select(Conflict).ToArray()),
        DiagnosePayload x => new JsonDiagnosePayload(x.Health == AnalysisHealth.Healthy ? "healthy" : "attentionRequired",
            x.Categories.Select(c => new JsonDiagnosticCount(DiagnosticCategory(c.Category), c.Count)).ToArray()),
        DeadlockConflict x => Conflict(x),
        _ => null
    };
    private static JsonDeadlockConflict Conflict(DeadlockConflict x) => new(x.OtherProcedureCanonicalId, x.HasReversedAcquisitionOrder,
        x.SharedResourceCanonicalIds, Sequence(x.LeftSequence), Sequence(x.RightSequence),
        x.InvertedPairs.Select(p => new JsonInvertedPair(p.FirstResourceCanonicalId, p.SecondResourceCanonicalId)).ToArray());
    private static JsonAcquisitionSequence Sequence(AcquisitionSequence x) => new(x.ProcedureCanonicalId, x.PathId, x.TransactionScopeId,
        x.Acquisitions.Select(a => new JsonAcquisition(a.ResourceCanonicalId, a.Operation, a.LockHints, Evidence(a.Evidence))).ToArray());
    private static JsonResolution? Resolution(QueryResolution? x) => x is null ? null : new(ResolutionKind(x.Kind),
        x.Identity is null ? null : Identity(x.Identity), x.Candidates.Select(c => new JsonCandidate(Identity(c.Identity), c.Rank,
            MatchReason(c.MatchReason), c.DisplayName, new JsonRefinement(c.Refinement.Terms, c.Refinement.Scope))).ToArray());
    private static JsonIdentity Identity(EntityIdentity x) => new(x.CanonicalId, Entity(x.Type), x.Name, x.QualifiedName, x.Project, x.Path, x.Database, x.Schema);
    private static JsonEvidence Evidence(Evidence x) => new(EvidenceKind(x.Kind), x.Description, x.Source, x.Line, x.Detail);
    private static string Status(AnalysisResultStatus x) => x switch
    {
        AnalysisResultStatus.Success => "success", AnalysisResultStatus.Partial => "partial",
        AnalysisResultStatus.NoMatch => "noMatch", AnalysisResultStatus.Ambiguous => "ambiguous",
        AnalysisResultStatus.InvalidArguments => "invalidArguments", AnalysisResultStatus.ConfigurationError => "configurationError",
        AnalysisResultStatus.ScanIndexError => "scanIndexError", AnalysisResultStatus.DatabaseUnavailable => "databaseUnavailable",
        _ => "internalError"
    };
    private static string Entity(EntityType x) => x switch { EntityType.Table => "table", EntityType.StoredProcedure => "storedProcedure", EntityType.CSharp => "csharp", EntityType.Deadlock => "deadlock", _ => "diagnostic" };
    private static string ResolutionKind(QueryResolutionKind x) => x switch { QueryResolutionKind.Exact => "exact", QueryResolutionKind.Unique => "unique", QueryResolutionKind.Ambiguous => "ambiguous", _ => "notFound" };
    private static string MatchReason(QueryMatchReason x) => x switch { QueryMatchReason.ExactQualified => "exactQualified", QueryMatchReason.ExactPath => "exactPath", QueryMatchReason.ExactName => "exactName", QueryMatchReason.Normalized => "normalized", QueryMatchReason.Suffix => "suffix", _ => "fuzzySuggestion" };
    private static string EvidenceKind(XScanner.Core.V2.EvidenceKind x) => x switch { XScanner.Core.V2.EvidenceKind.SourceLocation => "sourceLocation", XScanner.Core.V2.EvidenceKind.SqlDefinition => "sqlDefinition", XScanner.Core.V2.EvidenceKind.Dependency => "dependency", _ => "diagnostic" };
    private static string Severity(AnalysisDiagnosticSeverity x) => x switch { AnalysisDiagnosticSeverity.Information => "information", AnalysisDiagnosticSeverity.Warning => "warning", _ => "error" };
    private static string Freshness(FreshnessStatus x) => x switch { FreshnessStatus.Current => "current", FreshnessStatus.Refreshed => "refreshed", _ => "failed" };
    private static string FreshnessScope(FreshnessScopeKind x) => x switch { FreshnessScopeKind.CSharpSource => "csharpSource", FreshnessScopeKind.SqlDatabaseObject => "sqlDatabaseObject", FreshnessScopeKind.CSharpDiscovery => "csharpDiscovery", _ => "sqlObjectDiscovery" };
    private static string DiagnosticCategory(XScanner.Core.V2.DiagnosticCategory x) => x switch { XScanner.Core.V2.DiagnosticCategory.DynamicSql => "dynamicSql", XScanner.Core.V2.DiagnosticCategory.UnknownIdentifier => "unknownIdentifier", XScanner.Core.V2.DiagnosticCategory.ExternalDependency => "externalDependency", XScanner.Core.V2.DiagnosticCategory.UnsupportedSyntax => "unsupportedSyntax", XScanner.Core.V2.DiagnosticCategory.MissingDefinition => "missingDefinition", XScanner.Core.V2.DiagnosticCategory.AmbiguousDatabase => "ambiguousDatabase", _ => "other" };
}

public sealed record JsonEnvelope(string SchemaVersion, string Status, string Command, string Query, JsonResult Result);
public sealed record JsonResult(int ExitCode, bool Partial, JsonIdentity? Subject, IReadOnlyList<JsonFact> Facts, IReadOnlyList<JsonSection> Sections,
    IReadOnlyList<JsonEvidence> Evidence, IReadOnlyList<JsonAction> NextActions, JsonResolution? Resolution, IReadOnlyList<JsonDiagnostic>? Diagnostics, object? Payload, JsonFreshness? Freshness);
public sealed record JsonIdentity(string CanonicalId, string EntityType, string Name, string QualifiedName, string? Project, string? Path, string? Database, string? Schema);
public sealed record JsonFact(string Key, string Value, long? Count);
public sealed record JsonSection(string Key, bool Primary, bool Detail, IReadOnlyList<JsonItem> Items);
public sealed record JsonItem(string Key, string? Value, string? Relationship, IReadOnlyList<JsonEvidence>? Evidence);
public sealed record JsonEvidence(string Kind, string Description, string? Source, int? Line, string? Detail);
public sealed record JsonAction(string? ActionId, string Command, IReadOnlyList<string> Arguments);
public sealed record JsonDiagnostic(string Code, string Severity, IReadOnlyDictionary<string, string>? Data);
public sealed record JsonResolution(string Kind, JsonIdentity? Identity, IReadOnlyList<JsonCandidate> Candidates);
public sealed record JsonCandidate(JsonIdentity Identity, int Rank, string MatchReason, string DisplayName, JsonRefinement Refinement);
public sealed record JsonRefinement(IReadOnlyList<string> Terms, string? Scope);
public sealed record JsonDeadlockPayload(IReadOnlyList<JsonDeadlockConflict> HighRisk, IReadOnlyList<JsonDeadlockConflict> SharedWrite);
public sealed record JsonDeadlockConflict(string OtherProcedureCanonicalId, bool HasReversedAcquisitionOrder, IReadOnlyList<string> SharedResourceCanonicalIds,
    JsonAcquisitionSequence LeftSequence, JsonAcquisitionSequence RightSequence, IReadOnlyList<JsonInvertedPair> InvertedPairs);
public sealed record JsonAcquisitionSequence(string ProcedureCanonicalId, int PathId, int? TransactionScopeId, IReadOnlyList<JsonAcquisition> Acquisitions);
public sealed record JsonAcquisition(string ResourceCanonicalId, string Operation, IReadOnlyList<string> LockHints, JsonEvidence Evidence);
public sealed record JsonInvertedPair(string FirstResourceCanonicalId, string SecondResourceCanonicalId);
public sealed record JsonDiagnosePayload(string Health, IReadOnlyList<JsonDiagnosticCount> Categories);
public sealed record JsonDiagnosticCount(string Category, long Count);
public sealed record JsonFreshness(string Status, string ScopeKind, long Examined, long Added, long Modified, long Deleted,
    string? ScopeValue, bool Stale, DateTimeOffset? ObservedAtUtc);
