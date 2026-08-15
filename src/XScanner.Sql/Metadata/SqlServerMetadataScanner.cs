using Microsoft.Data.SqlClient;
using XScanner.Core;

namespace XScanner.Sql.Metadata;

public sealed class SqlServerMetadataScanner
{
    private const string CatalogQuery = """
        SELECT
            o.[object_id],
            s.[name] AS [schema_name],
            o.[name] AS [object_name],
            o.[type],
            o.[modify_date],
            m.[definition]
        FROM sys.objects AS o
        INNER JOIN sys.schemas AS s ON s.[schema_id] = o.[schema_id]
        LEFT JOIN sys.sql_modules AS m ON m.[object_id] = o.[object_id]
        WHERE o.[is_ms_shipped] = 0
          AND o.[type] IN ('U', 'V', 'P')
          AND (@object_name IS NULL OR o.[name] = @object_name)
        ORDER BY s.[name], o.[name];
        """;

    private readonly ISqlServerConnectionStringProvider _connectionStrings;

    public SqlServerMetadataScanner(ISqlServerConnectionStringProvider connectionStrings) =>
        _connectionStrings = connectionStrings ?? throw new ArgumentNullException(nameof(connectionStrings));

    public async Task<SqlServerMetadataScanResult> ScanAsync(SqlServerMetadataProfile profile, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(profile);
        var databases = new List<SqlServerDatabaseMetadata>();
        var diagnostics = new List<AnalysisDiagnostic>();

        foreach (var database in profile.Databases.Distinct(StringComparer.OrdinalIgnoreCase))
        {
            cancellationToken.ThrowIfCancellationRequested();
            var result = await ScanDatabaseAsync(profile, database, cancellationToken).ConfigureAwait(false);
            databases.Add(result);
            diagnostics.AddRange(result.Diagnostics);
        }

        return new SqlServerMetadataScanResult(profile, databases, diagnostics);
    }

    private async Task<SqlServerDatabaseMetadata> ScanDatabaseAsync(SqlServerMetadataProfile profile, string database, CancellationToken cancellationToken)
    {
        var objects = new List<SqlServerMetadataObject>();
        var diagnostics = new List<AnalysisDiagnostic>();

        if (string.IsNullOrWhiteSpace(database))
        {
            diagnostics.Add(new AnalysisDiagnostic("SQL_METADATA_DATABASE_EMPTY", "A configured database name is empty.", AnalysisStatus.NotScanned));
            return new SqlServerDatabaseMetadata(database, objects, AnalysisStatus.NotScanned, diagnostics);
        }

        try
        {
            var supplied = _connectionStrings.GetConnectionString(profile, database);
            var builder = new SqlConnectionStringBuilder(supplied)
            {
                DataSource = profile.Server,
                InitialCatalog = database,
                ApplicationName = "XScanner Metadata Scanner"
            };

            await using var connection = new SqlConnection(builder.ConnectionString);
            await connection.OpenAsync(cancellationToken).ConfigureAwait(false);
            await using var command = new SqlCommand(CatalogQuery, connection)
            {
                CommandType = System.Data.CommandType.Text
            };
            command.Parameters.AddWithValue("@object_name", (object?)profile.ObjectName ?? DBNull.Value);

            await using var reader = await command.ExecuteReaderAsync(System.Data.CommandBehavior.SequentialAccess, cancellationToken).ConfigureAwait(false);
            while (await reader.ReadAsync(cancellationToken).ConfigureAwait(false))
            {
                try
                {
                    // SequentialAccess requires strictly increasing column ordinals.
                    var objectId = reader.GetInt32(0);
                    var schemaName = reader.GetString(1);
                    var objectName = reader.GetString(2);
                    var type = MapType(reader.GetString(3));
                    var modifyDate = reader.GetDateTime(4);
                    var definition = reader.IsDBNull(5) ? null : reader.GetString(5);
                    var identity = new DatabaseObjectIdentity(DatabaseProvider.SqlServer, profile.Server, database,
                        schemaName, objectName, type);
                    var definitionStatus = NeedsDefinition(type) && string.IsNullOrWhiteSpace(definition)
                        ? AnalysisStatus.DefinitionUnavailable
                        : AnalysisStatus.Analyzed;

                    objects.Add(new SqlServerMetadataObject(identity, objectId,
                        modifyDate, definition, definitionStatus));

                    if (definitionStatus == AnalysisStatus.DefinitionUnavailable)
                        diagnostics.Add(new AnalysisDiagnostic("SQL_DEFINITION_UNAVAILABLE",
                            $"Definition unavailable for {identity.QualifiedName}; it may be encrypted or inaccessible.", definitionStatus));
                }
                catch (Exception ex) when (ex is not OperationCanceledException)
                {
                    diagnostics.Add(new AnalysisDiagnostic("SQL_METADATA_ROW_FAILED", ex.Message, AnalysisStatus.ParseFailed));
                }
            }

            return new SqlServerDatabaseMetadata(database, objects, AnalysisStatus.Analyzed, diagnostics);
        }
        catch (OperationCanceledException) { throw; }
        catch (Exception ex)
        {
            diagnostics.Add(new AnalysisDiagnostic("SQL_METADATA_DATABASE_FAILED", $"Unable to scan database '{database}': {ex.Message}", AnalysisStatus.NotScanned));
            return new SqlServerDatabaseMetadata(database, objects, AnalysisStatus.NotScanned, diagnostics);
        }
    }

    private static DatabaseObjectType MapType(string sqlType) => sqlType.Trim() switch
    {
        "U" => DatabaseObjectType.PermanentTable,
        "V" => DatabaseObjectType.View,
        "P" => DatabaseObjectType.StoredProcedure,
        _ => DatabaseObjectType.Unknown
    };

    private static bool NeedsDefinition(DatabaseObjectType type) =>
        type is DatabaseObjectType.View or DatabaseObjectType.StoredProcedure;
}
