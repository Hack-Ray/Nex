using XScanner.Core;

namespace XScanner.CSharp;

public sealed record SqlCommandCandidate(
    string Sink,
    string? CommandText,
    ResolutionConfidence Resolution,
    DatabaseProvider Provider,
    SourceLocation Location,
    string? Diagnostic = null);

public sealed record CSharpAnalysisResult(
    IReadOnlyList<SqlCommandCandidate> Commands,
    IReadOnlyList<string> Diagnostics);
