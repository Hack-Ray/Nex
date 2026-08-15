using XScanner.Core;

namespace XScanner.Sql.Metadata;

public sealed record SqlServerMetadataProfile(string ProfileName, string Server, IReadOnlyList<string> Databases, string? ObjectName = null);

public sealed record SqlServerMetadataObject(
    DatabaseObjectIdentity Identity,
    int ObjectId,
    DateTime ModifyDate,
    string? Definition,
    AnalysisStatus DefinitionStatus);

public sealed record SqlServerDatabaseMetadata(
    string Database,
    IReadOnlyList<SqlServerMetadataObject> Objects,
    AnalysisStatus Status,
    IReadOnlyList<AnalysisDiagnostic> Diagnostics);

public sealed record SqlServerMetadataScanResult(
    SqlServerMetadataProfile Profile,
    IReadOnlyList<SqlServerDatabaseMetadata> Databases,
    IReadOnlyList<AnalysisDiagnostic> Diagnostics)
{
    public IReadOnlyList<SqlServerMetadataObject> Objects => Databases.SelectMany(x => x.Objects).ToArray();
}

public interface ISqlServerConnectionStringProvider
{
    string GetConnectionString(SqlServerMetadataProfile profile, string database);
}
