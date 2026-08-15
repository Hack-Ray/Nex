namespace XScanner.Storage;

using XScanner.Core;

public enum SourceChangeKind { Added, Modified, Deleted }

public sealed record SourceChange(SourceChangeKind Kind, string Path, SourceFingerprint? Indexed = null);

public sealed record AnalysisWrite(
    IReadOnlyList<Dependency> Dependencies,
    IReadOnlyList<SqlOperation> Operations,
    IReadOnlyList<AnalysisDiagnostic> Diagnostics);
