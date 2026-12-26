using System.Runtime.InteropServices;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;

namespace Nex.CSharp;

/// <summary>Types that are known without restoring any package.</summary>
internal static class Platform
{
    /// <summary>
    /// ADO.NET providers: the namespace, the prefix of the types and the database kind, which
    /// is only certain for SQL Server.
    /// </summary>
    private static readonly (string Namespace, string Prefix, string? Database)[] Providers =
    [
        ("System.Data.SqlClient", "Sql", "sqlserver"),
        ("Microsoft.Data.SqlClient", "Sql", "sqlserver"),
        ("System.Data.OleDb", "OleDb", null),
        ("System.Data.Odbc", "Odbc", null),
        ("System.Data.OracleClient", "Oracle", null),
        ("Oracle.DataAccess.Client", "Oracle", null),
        ("Oracle.ManagedDataAccess.Client", "Oracle", null),
        ("MySql.Data.MySqlClient", "MySql", null),
        ("MySqlConnector", "MySql", null),
        ("Npgsql", "Npgsql", null),
        ("Microsoft.Data.Sqlite", "Sqlite", null),
        ("System.Data.SQLite", "SQLite", null),
    ];

    /// <summary>The .NET that runs this worker. Only its metadata is used.</summary>
    public static readonly IReadOnlyList<MetadataReference> Framework = LoadFramework();

    /// <summary>
    /// Declarations of the providers, enough to recognize their types. A project whose
    /// packages are not restored has no others, and a type of the same name elsewhere
    /// stays a different one.
    /// </summary>
    private static readonly Dictionary<string, CSharpCompilation> Declared =
        Providers.ToDictionary(p => p.Namespace, p => Declare(p.Namespace, p.Prefix));

    /// <param name="isKnown">Whether the sources have an assembly with that name.</param>
    public static IEnumerable<MetadataReference> ProviderReferences(Func<string, bool> isKnown) =>
        Declared.Where(p => !isKnown(p.Key)).Select(p => p.Value.ToMetadataReference());

    private static readonly HashSet<string> FrameworkNames =
        [.. Framework.Select(r => Paths.WithoutExtension(r.Display!)), "System.Data"];

    public static bool IsFramework(string assembly) => FrameworkNames.Contains(assembly);

    /// <summary>Assemblies whose real files are never needed.</summary>
    public static bool Has(string assembly) => IsFramework(assembly) || Declared.ContainsKey(assembly);

    /// <summary>A type that only the declarations below have.</summary>
    private const string Mark = "NexDeclaredProvider";

    public static bool IsProvider(IAssemblySymbol? assembly) =>
        assembly is not null && Declared.ContainsKey(assembly.Name) && assembly.GetTypeByMetadataName(Mark) is not null;

    public static string? Database(IAssemblySymbol? assembly) => IsProvider(assembly)
        ? Providers.First(p => p.Namespace == assembly!.Name).Database
        : null;

    /// <summary>Names of assemblies and namespaces that Microsoft ships with .NET or its SDKs.</summary>
    public static bool IsWellKnown(string name)
    {
        var first = name.Split('.')[0].ToLowerInvariant();
        return first is "system" or "microsoft" or "mscorlib" or "netstandard" or "windows" or "windowsbase"
            or "presentationcore" or "presentationframework" or "reachframework" or "accessibility"
            or "uiautomationclient" or "uiautomationtypes" or "uiautomationprovider" or "windowsformsintegration"
            or "stdole" or "envdte" or "envdte80";
    }

    private static List<MetadataReference> LoadFramework()
    {
        var folder = Paths.Normalize(RuntimeEnvironment.GetRuntimeDirectory());
        // The list has this worker's own libraries too, but no native ones.
        var all = (string?)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") ?? "";
        var found = all.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Where(path => Paths.Parent(Paths.Normalize(path)).Equals(folder, StringComparison.OrdinalIgnoreCase))
            .Order(StringComparer.Ordinal)
            .Select(path => (MetadataReference)MetadataReference.CreateFromFile(path))
            .ToList();
        return found.Count > 0 ? found : throw new InvalidOperationException("the .NET runtime files were not found");
    }

    private static CSharpCompilation Declare(string name, string prefix)
    {
        // The abstract members are not implemented. That is an error in a program, but these
        // declarations are only looked at.
        var code = $$"""
            using System.Data;
            using System.Data.Common;
            class {{Mark}} { }
            namespace {{name}}
            {
                public class PConnection : DbConnection
                {
                    public PConnection() { }
                    public PConnection(string connectionString) { }
                    public new PCommand CreateCommand() => null;
                    public new PTransaction BeginTransaction() => null;
                    public new PTransaction BeginTransaction(IsolationLevel level) => null;
                    public PTransaction BeginTransaction(string name) => null;
                    public static void ClearAllPools() { }
                    public static void ClearPool(PConnection connection) { }
                    public System.Collections.IDictionary RetrieveStatistics() => null;
                    public void ResetStatistics() { }
                }
                public class PCommand : DbCommand
                {
                    public PCommand() { }
                    public PCommand(string cmdText) { }
                    public PCommand(string cmdText, PConnection connection) { }
                    public PCommand(string cmdText, PConnection connection, PTransaction transaction) { }
                    public new PConnection Connection { get; set; }
                    public new PTransaction Transaction { get; set; }
                    public new PParameterCollection Parameters { get; }
                    public new PParameter CreateParameter() => null;
                    public new PDataReader ExecuteReader() => null;
                    public new PDataReader ExecuteReader(CommandBehavior behavior) => null;
                    public new System.Threading.Tasks.Task<PDataReader> ExecuteReaderAsync() => null;
                    public new System.Threading.Tasks.Task<PDataReader> ExecuteReaderAsync(System.Threading.CancellationToken token) => null;
                    public new System.Threading.Tasks.Task<PDataReader> ExecuteReaderAsync(CommandBehavior behavior) => null;
                    public System.Xml.XmlReader ExecuteXmlReader() => null;
                }
                public class PDataReader : DbDataReader { }
                public class PTransaction : DbTransaction { }
                public class PException : DbException { }
                public class PConnectionStringBuilder : DbConnectionStringBuilder
                {
                    public PConnectionStringBuilder() { }
                    public PConnectionStringBuilder(string connectionString) { }
                }
                public class PParameter : DbParameter
                {
                    public PParameter() { }
                    public PParameter(string name, object value) { }
                    public PParameter(string name, SqlDbType type) { }
                    public PParameter(string name, SqlDbType type, int size) { }
                    public SqlDbType PDbType { get; set; }
                    public string TypeName { get; set; }
                }
                public class PParameterCollection : DbParameterCollection
                {
                    public PParameter Add(PParameter value) => null;
                    public PParameter Add(string name, SqlDbType type) => null;
                    public PParameter Add(string name, SqlDbType type, int size) => null;
                    public PParameter AddWithValue(string name, object value) => null;
                    public new PParameter this[int index] { get => null; set { } }
                    public new PParameter this[string name] { get => null; set { } }
                }
                public class PDataAdapter : DbDataAdapter
                {
                    public PDataAdapter() { }
                    public PDataAdapter(PCommand selectCommand) { }
                    public PDataAdapter(string selectCommandText, PConnection connection) { }
                    public PDataAdapter(string selectCommandText, string connectionString) { }
                    public new PCommand SelectCommand { get; set; }
                    public new PCommand InsertCommand { get; set; }
                    public new PCommand UpdateCommand { get; set; }
                    public new PCommand DeleteCommand { get; set; }
                }
                public class PCommandBuilder : DbCommandBuilder
                {
                    public PCommandBuilder(PDataAdapter adapter) { }
                    public static void DeriveParameters(PCommand command) { }
                }
                public class PBulkCopy
                {
                    public PBulkCopy(PConnection connection) { }
                    public PBulkCopy(string connectionString) { }
                    public string DestinationTableName { get; set; }
                }
            }
            """;
        var tree = CSharpSyntaxTree.ParseText(Prefixed().Replace(code, prefix));
        var options = new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary);
        return CSharpCompilation.Create(name, [tree], Framework, options);
    }

    private static System.Text.RegularExpressions.Regex Prefixed() =>
        new(@"\bP(?=(?:Connection|Command|DataReader|Transaction|Exception|Parameter|DataAdapter|BulkCopy|DbType))");
}
