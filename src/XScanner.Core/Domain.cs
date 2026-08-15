namespace XScanner.Core;

public enum DatabaseProvider { Unknown, SqlServer, SQLite }
public enum DatabaseObjectType { Unknown, PermanentTable, View, TemporaryTable, TableVariable, StoredProcedure, Function, Synonym }
public enum SqlOperationKind { Select, Insert, Update, Delete, Merge, Execute }
public enum DependencyKind { Reads, Writes, Calls }
public enum ResolutionConfidence { Exact, Partial, Unresolved }
public enum AnalysisStatus { Analyzed, NotFound, Unresolved, NotScanned, ParseFailed, DefinitionUnavailable }

public sealed record SourceLocation(string? Path, int StartLine, int StartColumn, int EndLine, int EndColumn);

public sealed record DatabaseObjectIdentity(
    DatabaseProvider Provider,
    string? Server,
    string? Database,
    string? Schema,
    string Name,
    DatabaseObjectType ObjectType)
{
    public string QualifiedName => string.Join('.', new[] { Database, Schema, Name }.Where(x => !string.IsNullOrWhiteSpace(x)));
    public bool IsSharedDeadlockResource => Provider == DatabaseProvider.SqlServer && ObjectType == DatabaseObjectType.PermanentTable;
}

public sealed record AnalysisDiagnostic(string Code, string Message, AnalysisStatus Status, SourceLocation? Location = null);

public sealed record Dependency(
    string ProducedBySourceId,
    DatabaseObjectIdentity? From,
    DatabaseObjectIdentity To,
    DependencyKind Kind,
    ResolutionConfidence Confidence,
    SourceLocation? Location = null);

public sealed record SqlOperation(
    string ProducedBySourceId,
    int Sequence,
    int PathId,
    int? TransactionScopeId,
    SqlOperationKind Kind,
    DatabaseObjectIdentity Target,
    IReadOnlySet<string> LockHints,
    ResolutionConfidence Confidence,
    SourceLocation? Location = null)
{
    public bool IsWrite => Kind is SqlOperationKind.Insert or SqlOperationKind.Update or SqlOperationKind.Delete or SqlOperationKind.Merge;
    public bool AcquiresWriteLikeLock => IsWrite || LockHints.Contains("UPDLOCK") || LockHints.Contains("HOLDLOCK");
}

public sealed record SqlAnalysisResult(
    AnalysisStatus Status,
    IReadOnlyList<SqlOperation> Operations,
    IReadOnlyList<Dependency> Dependencies,
    IReadOnlyList<AnalysisDiagnostic> Diagnostics);
