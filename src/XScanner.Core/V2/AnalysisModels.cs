namespace XScanner.Core.V2;

public enum AnalysisResultStatus
{
    Success,
    Partial,
    NoMatch,
    Ambiguous,
    InvalidArguments,
    ConfigurationError,
    ScanIndexError,
    DatabaseUnavailable,
    InternalError
}

public enum XScannerExitCode
{
    Success = 0,
    NoMatch = 1,
    Ambiguous = 2,
    InvalidArguments = 3,
    ConfigurationError = 4,
    ScanIndexError = 5,
    DatabaseUnavailable = 6,
    PartialAnalysis = 7,
    InternalError = 8
}

public static class AnalysisResultStatusExtensions
{
    public static XScannerExitCode ToExitCode(this AnalysisResultStatus status) => status switch
    {
        AnalysisResultStatus.Success => XScannerExitCode.Success,
        AnalysisResultStatus.NoMatch => XScannerExitCode.NoMatch,
        AnalysisResultStatus.Ambiguous => XScannerExitCode.Ambiguous,
        AnalysisResultStatus.InvalidArguments => XScannerExitCode.InvalidArguments,
        AnalysisResultStatus.ConfigurationError => XScannerExitCode.ConfigurationError,
        AnalysisResultStatus.ScanIndexError => XScannerExitCode.ScanIndexError,
        AnalysisResultStatus.DatabaseUnavailable => XScannerExitCode.DatabaseUnavailable,
        AnalysisResultStatus.Partial => XScannerExitCode.PartialAnalysis,
        _ => XScannerExitCode.InternalError
    };
}

public enum EvidenceKind
{
    SourceLocation,
    SqlDefinition,
    Dependency,
    Diagnostic
}

/// <summary>Supporting evidence is deliberately separate from summary relationships.</summary>
public sealed record Evidence(
    EvidenceKind Kind,
    string Description,
    string? Source = null,
    int? Line = null,
    string? Detail = null);

public sealed record NextAction(
    string Command,
    IReadOnlyList<string> Arguments,
    string? ActionId = null);

public sealed record AnalysisFact(string Key, string Value, long? Count = null);

public enum AnalysisDiagnosticSeverity { Information, Warning, Error }

public sealed record ResultDiagnostic(
    string Code,
    AnalysisDiagnosticSeverity Severity,
    IReadOnlyDictionary<string, string>? Data = null);

public interface IAnalysisPayload;

public enum DiagnosticCategory
{
    DynamicSql,
    UnknownIdentifier,
    ExternalDependency,
    UnsupportedSyntax,
    MissingDefinition,
    AmbiguousDatabase,
    Other
}

public enum AnalysisHealth { Healthy, AttentionRequired }

public sealed record DiagnosticCategoryCount(DiagnosticCategory Category, long Count);

public sealed record DiagnosePayload(
    AnalysisHealth Health,
    IReadOnlyList<DiagnosticCategoryCount> Categories) : IAnalysisPayload;

public sealed record ResourceAcquisition(string ResourceCanonicalId, string Operation, IReadOnlyList<string> LockHints, Evidence Evidence);
public sealed record AcquisitionSequence(string ProcedureCanonicalId, int PathId, int? TransactionScopeId, IReadOnlyList<ResourceAcquisition> Acquisitions);
public sealed record InvertedResourcePair(string FirstResourceCanonicalId, string SecondResourceCanonicalId);

public sealed record DeadlockConflict(
    string OtherProcedureCanonicalId,
    bool HasReversedAcquisitionOrder,
    IReadOnlyList<string> SharedResourceCanonicalIds,
    AcquisitionSequence LeftSequence,
    AcquisitionSequence RightSequence,
    IReadOnlyList<InvertedResourcePair> InvertedPairs) : IAnalysisPayload;

public sealed record DeadlockPayload(
    IReadOnlyList<DeadlockConflict> HighRisk,
    IReadOnlyList<DeadlockConflict> SharedWrite) : IAnalysisPayload;

public sealed record AnalysisFreshness(
    FreshnessStatus Status,
    FreshnessScopeKind ScopeKind,
    FreshnessCounters Counters,
    string? ScopeValue = null,
    bool IsStale = false,
    DateTimeOffset? ObservedAtUtc = null);

/// <summary>A named group of related facts. Evidence is disclosed only at detail level.</summary>
public sealed record AnalysisSection(
    string Title,
    IReadOnlyList<AnalysisItem> Items,
    bool IsDetail = false,
    bool IsPrimary = false);

public sealed record AnalysisItem(
    string Label,
    string? Value = null,
    string? Relationship = null,
    IReadOnlyList<Evidence>? Evidence = null);

/// <summary>
/// Unified analyzer output. Renderers consume this model and must not query storage or re-run analysis.
/// </summary>
public sealed record AnalysisResult(
    AnalysisResultStatus Status,
    string Command,
    string Query,
    EntityIdentity? Subject,
    IReadOnlyList<AnalysisFact> SummaryFacts,
    IReadOnlyList<AnalysisSection> Sections,
    IReadOnlyList<Evidence> Evidence,
    IReadOnlyList<NextAction> NextActions,
    QueryResolution? Resolution = null,
    IReadOnlyList<ResultDiagnostic>? Diagnostics = null,
    IAnalysisPayload? Payload = null,
    AnalysisFreshness? Freshness = null)
{
    public bool IsPartial => Status == AnalysisResultStatus.Partial;
}
