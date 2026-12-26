using System.Collections.Immutable;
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
        var all = (string?)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") ?? "";
        // The list has this worker's own libraries too. With its own copy of .NET they are in
        // the same folder, so only their names tell them apart.
        string[] own = [.. new[] { typeof(Platform), typeof(Compilation), typeof(CSharpCompilation) }
            .Select(type => type.Assembly.GetName().Name!)];
        var found = all.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Where(path => !own.Contains(Paths.WithoutExtension(path)))
            .Order(StringComparer.Ordinal)
            .Select(path => (MetadataReference)MetadataReference.CreateFromFile(path))
            .ToList();
        return found.Count > 0 ? found : throw new InvalidOperationException("the .NET runtime files were not found");
    }

    /// <summary>
    /// The keys that sign the providers. A library names them together with the provider that
    /// it was built with, and would not find a declaration without one.
    /// </summary>
    private static ImmutableArray<byte> PublicKey(string name) => name switch
    {
        "System.Data.SqlClient" => KeyOf(typeof(System.Data.Common.DbConnection)),
        "System.Data.OleDb" or "System.Data.Odbc" => KeyOf(typeof(System.Text.Json.JsonSerializer)),
        "Microsoft.Data.SqlClient" => [.. Convert.FromHexString(
            "0024000004800000940000000602000000240000525341310004000001000100C14C6D7EE398F4910F849A9511EC66BB"
            + "B621E7FFF7E0802860E283AAA4F3B7FAD06A3AFA95628D8907176D3C61E3F4DF845CDD821B3751A9917FC7A5EC2F191C"
            + "887AAF72732B5FD85F6D82DE8461BCBA93ECCE724737D48683A62089597DE4EA24F263FB9A70B04DD3F4B9A003CE883D"
            + "AC51DE59A6DB2BAF429A42BCD72112EE")],
        _ => [],
    };

    private static ImmutableArray<byte> KeyOf(Type type) => [.. type.Assembly.GetName().GetPublicKey() ?? []];

    private static CSharpCompilation Declare(string name, string prefix)
    {
        // The abstract members are not implemented. That is an error in a program, but these
        // declarations are only looked at.
        var code = $$"""
            using System.Data;
            using System.Data.Common;
            [assembly: System.Reflection.AssemblyVersion("99.0.0.0")]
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
        var options = new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, cryptoPublicKey: PublicKey(name));
        return CSharpCompilation.Create(name, [tree], Framework, options);
    }

    private static System.Text.RegularExpressions.Regex Prefixed() =>
        new(@"\bP(?=(?:Connection|Command|DataReader|Transaction|Exception|Parameter|DataAdapter|BulkCopy|DbType))");
}
