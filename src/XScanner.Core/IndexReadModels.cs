namespace XScanner.Core;

/// <summary>Storage-neutral read models consumed by application query services.</summary>
public sealed record SourceFingerprint(long SourceId, string Path, string Kind, long Length, long LastWriteUtcTicks, string Sha256);

public sealed record IndexedDependency(long SourceId, string SourcePath, string FromKind, string FromIdentity,
    string Relation, string ToKind, string ToIdentity, DatabaseProvider Provider, ResolutionConfidence Confidence, int? Line, int? Column);

public sealed record IndexedOperation(long SourceId, string SourcePath, int Sequence, SqlOperationKind Operation,
    string TargetIdentity, DatabaseProvider Provider, ResolutionConfidence Confidence, int? TransactionScope, int PathId,
    IReadOnlySet<string>? LockHints = null);

public sealed record IndexedDatabaseObject(DatabaseObjectIdentity Identity, int? ObjectId, DateTime? ModifyDate);

public sealed record IndexSnapshot(IReadOnlyList<IndexedDependency> Dependencies, IReadOnlyList<IndexedOperation> Operations,
    IReadOnlyList<AnalysisDiagnostic> Diagnostics, IReadOnlyList<IndexedDatabaseObject>? DatabaseObjects = null,
    IReadOnlyList<SourceFingerprint>? Sources = null);
