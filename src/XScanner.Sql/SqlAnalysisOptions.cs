using XScanner.Core;

namespace XScanner.Sql;

public sealed record SqlAnalysisOptions(
    string ProducedBySourceId,
    string? SourcePath = null,
    string? Server = null,
    string? Database = null,
    string DefaultSchema = "dbo",
    DatabaseObjectIdentity? SourceObject = null,
    ResolutionConfidence CommandConfidence = ResolutionConfidence.Exact);
