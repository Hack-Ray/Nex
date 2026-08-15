using Microsoft.Data.Sqlite;
using XScanner.Core;

namespace XScanner.Storage;

public sealed class SqliteIndex
{
    private readonly string _connectionString;
    public SqliteIndex(string databasePath)
    {
        var directory = Path.GetDirectoryName(Path.GetFullPath(databasePath));
        if (directory is not null) Directory.CreateDirectory(directory);
        _connectionString = new SqliteConnectionStringBuilder { DataSource = databasePath }.ToString();
    }

    public void Initialize()
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = Schema;
        command.ExecuteNonQuery();
    }

    public IReadOnlyDictionary<string, SourceFingerprint> ReadFingerprints(string? kind = null)
    {
        using var connection = Open();
        using var command = connection.CreateCommand();
        command.CommandText = "SELECT Id, Path, Kind, Length, LastWriteUtcTicks, Sha256 FROM Sources" +
                              (kind is null ? "" : " WHERE Kind = $kind");
        if (kind is not null) command.Parameters.AddWithValue("$kind", kind);
        using var reader = command.ExecuteReader();
        var result = new Dictionary<string, SourceFingerprint>(StringComparer.OrdinalIgnoreCase);
        while (reader.Read())
        {
            var item = new SourceFingerprint(reader.GetInt64(0), reader.GetString(1), reader.GetString(2),
                reader.GetInt64(3), reader.GetInt64(4), reader.GetString(5));
            result[item.Path] = item;
        }
        return result;
    }

    public long ReplaceSourceAnalysis(SourceFingerprint fingerprint, AnalysisWrite analysis)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        var sourceId = UpsertSource(connection, transaction, fingerprint);
        DeleteProducts(connection, transaction, sourceId);
        InsertDependencies(connection, transaction, sourceId, analysis.Dependencies);
        InsertOperations(connection, transaction, sourceId, analysis.Operations);
        InsertDiagnostics(connection, transaction, sourceId, analysis.Diagnostics);
        transaction.Commit();
        return sourceId;
    }

    public void DeleteSource(long sourceId)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        DeleteProducts(connection, transaction, sourceId);
        Execute(connection, transaction, "DELETE FROM Sources WHERE Id = $id", ("$id", sourceId));
        transaction.Commit();
    }

    public void Rebuild()
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        foreach (var table in new[] { "Diagnostics", "SqlOperations", "Dependencies", "DatabaseObjects", "Sources" })
            Execute(connection, transaction, $"DELETE FROM {table}");
        transaction.Commit();
    }

    public void DeleteSourcesByKind(string kind)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        using var select = connection.CreateCommand(); select.Transaction = transaction;
        select.CommandText = "SELECT Id FROM Sources WHERE Kind=$kind"; select.Parameters.AddWithValue("$kind", kind);
        var ids = new List<long>(); using (var reader = select.ExecuteReader()) while (reader.Read()) ids.Add(reader.GetInt64(0));
        foreach (var id in ids) { DeleteProducts(connection, transaction, id); Execute(connection, transaction, "DELETE FROM Sources WHERE Id=$id", ("$id", id)); }
        transaction.Commit();
    }

    public IndexSnapshot ReadSnapshot()
    {
        using var connection = Open();
        var dependencies = new List<IndexedDependency>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT d.ProducedBySourceId,s.Path,d.FromKind,d.FromIdentity,d.Relation,d.ToKind,d.ToIdentity,d.Provider,d.Confidence,d.Line,d.Column FROM Dependencies d JOIN Sources s ON s.Id=d.ProducedBySourceId";
            using var reader = command.ExecuteReader();
            while (reader.Read()) dependencies.Add(new(reader.GetInt64(0), reader.GetString(1), reader.GetString(2), reader.GetString(3), reader.GetString(4), reader.GetString(5), reader.GetString(6), Enum.Parse<DatabaseProvider>(reader.GetString(7)), Enum.Parse<ResolutionConfidence>(reader.GetString(8)), reader.IsDBNull(9) ? null : reader.GetInt32(9), reader.IsDBNull(10) ? null : reader.GetInt32(10)));
        }
        var operations = new List<IndexedOperation>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT o.ProducedBySourceId,s.Path,o.Sequence,o.Operation,o.TargetIdentity,o.Provider,o.Confidence,o.TransactionScope,o.BranchPath,o.LockHint FROM SqlOperations o JOIN Sources s ON s.Id=o.ProducedBySourceId ORDER BY o.ProducedBySourceId,o.Sequence";
            using var reader = command.ExecuteReader();
            while (reader.Read()) operations.Add(new(reader.GetInt64(0), reader.GetString(1), reader.GetInt32(2), Enum.Parse<SqlOperationKind>(reader.GetString(3)), reader.GetString(4), Enum.Parse<DatabaseProvider>(reader.GetString(5)), Enum.Parse<ResolutionConfidence>(reader.GetString(6)), reader.IsDBNull(7) || !int.TryParse(reader.GetString(7), out var tx) ? null : tx, int.TryParse(reader.GetString(8), out var path) ? path : 0,
                reader.IsDBNull(9) ? new HashSet<string>(StringComparer.OrdinalIgnoreCase) : reader.GetString(9).Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).ToHashSet(StringComparer.OrdinalIgnoreCase)));
        }
        var diagnostics = new List<AnalysisDiagnostic>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT Code,Message,Severity FROM Diagnostics";
            using var reader = command.ExecuteReader();
            while (reader.Read()) diagnostics.Add(new(reader.GetString(0), reader.GetString(1), Enum.Parse<AnalysisStatus>(reader.GetString(2))));
        }
        var objects = new List<IndexedDatabaseObject>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT Provider,Server,DatabaseName,SchemaName,ObjectName,ObjectType,ObjectId,ModifyDate FROM DatabaseObjects";
            using var reader = command.ExecuteReader();
            while (reader.Read()) objects.Add(new(new(Enum.Parse<DatabaseProvider>(reader.GetString(0)), reader.GetString(1), reader.GetString(2), reader.GetString(3), reader.GetString(4), Enum.Parse<DatabaseObjectType>(reader.GetString(5))),
                reader.IsDBNull(6) ? null : reader.GetInt32(6), reader.IsDBNull(7) || !DateTime.TryParse(reader.GetString(7), out var modified) ? null : modified));
        }
        var sources = ReadFingerprints().Values.ToArray();
        return new(dependencies, operations, diagnostics, objects, sources);
    }

    public void ReplaceDatabaseObjectCatalog(string server, string database, IEnumerable<IndexedDatabaseObject> objects)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        Execute(connection, transaction, "DELETE FROM DatabaseObjects WHERE Provider=$p AND Server=$s AND DatabaseName=$d",
            ("$p", DatabaseProvider.SqlServer.ToString()), ("$s", server), ("$d", database));
        const string sql = "INSERT INTO DatabaseObjects(Provider,Server,DatabaseName,SchemaName,ObjectName,ObjectType,ObjectId,ModifyDate) VALUES($p,$s,$d,$sc,$n,$t,$id,$m)";
        foreach (var item in objects)
            Execute(connection, transaction, sql, ("$p", item.Identity.Provider.ToString()), ("$s", item.Identity.Server ?? ""),
                ("$d", item.Identity.Database ?? ""), ("$sc", item.Identity.Schema ?? ""), ("$n", item.Identity.Name),
                ("$t", item.Identity.ObjectType.ToString()), ("$id", item.ObjectId), ("$m", item.ModifyDate?.ToString("O")));
        transaction.Commit();
    }

    public void UpsertDatabaseObjects(IEnumerable<IndexedDatabaseObject> objects)
    {
        using var connection = Open();
        using var transaction = connection.BeginTransaction();
        const string sql = "INSERT INTO DatabaseObjects(Provider,Server,DatabaseName,SchemaName,ObjectName,ObjectType,ObjectId,ModifyDate) VALUES($p,$s,$d,$sc,$n,$t,$id,$m) ON CONFLICT(Provider,Server,DatabaseName,SchemaName,ObjectName,ObjectType) DO UPDATE SET ObjectId=excluded.ObjectId,ModifyDate=excluded.ModifyDate";
        foreach (var item in objects)
            Execute(connection, transaction, sql, ("$p", item.Identity.Provider.ToString()), ("$s", item.Identity.Server ?? ""),
                ("$d", item.Identity.Database ?? ""), ("$sc", item.Identity.Schema ?? ""), ("$n", item.Identity.Name),
                ("$t", item.Identity.ObjectType.ToString()), ("$id", item.ObjectId), ("$m", item.ModifyDate?.ToString("O")));
        transaction.Commit();
    }

    private SqliteConnection Open() { var c = new SqliteConnection(_connectionString); c.Open(); return c; }

    private static long UpsertSource(SqliteConnection c, SqliteTransaction t, SourceFingerprint f)
    {
        Execute(c, t, """
            INSERT INTO Sources(Path, Kind, Length, LastWriteUtcTicks, Sha256)
            VALUES($path,$kind,$length,$ticks,$hash)
            ON CONFLICT(Path) DO UPDATE SET Kind=excluded.Kind, Length=excluded.Length,
              LastWriteUtcTicks=excluded.LastWriteUtcTicks, Sha256=excluded.Sha256;
            """, ("$path", f.Path), ("$kind", f.Kind), ("$length", f.Length),
            ("$ticks", f.LastWriteUtcTicks), ("$hash", f.Sha256));
        using var command = c.CreateCommand(); command.Transaction = t;
        command.CommandText = "SELECT Id FROM Sources WHERE Path=$path";
        command.Parameters.AddWithValue("$path", f.Path);
        return (long)command.ExecuteScalar()!;
    }

    private static void DeleteProducts(SqliteConnection c, SqliteTransaction t, long id)
    {
        foreach (var table in new[] { "Diagnostics", "SqlOperations", "Dependencies" })
            Execute(c, t, $"DELETE FROM {table} WHERE ProducedBySourceId=$id", ("$id", id));
    }

    private static void InsertDependencies(SqliteConnection c, SqliteTransaction t, long id, IEnumerable<Dependency> items)
    {
        const string sql = "INSERT INTO Dependencies(ProducedBySourceId,FromKind,FromIdentity,Relation,ToKind,ToIdentity,Provider,Confidence,Line,Column) VALUES($id,$fk,$fi,$r,$tk,$ti,$p,$c,$l,$col)";
        foreach (var x in items) Execute(c,t,sql,("$id",id),("$fk",x.From?.ObjectType.ToString() ?? "Source"),("$fi",Identity(x.From)),("$r",x.Kind.ToString()),("$tk",x.To.ObjectType.ToString()),("$ti",Identity(x.To)),("$p",x.To.Provider.ToString()),("$c",x.Confidence.ToString()),("$l",x.Location?.StartLine),("$col",x.Location?.StartColumn));
    }

    private static void InsertOperations(SqliteConnection c, SqliteTransaction t, long id, IEnumerable<SqlOperation> items)
    {
        const string sql = "INSERT INTO SqlOperations(ProducedBySourceId,Sequence,Operation,TargetIdentity,Provider,Confidence,TransactionScope,BranchPath,LockHint,Line,Column) VALUES($id,$s,$o,$ti,$p,$c,$tx,$b,$h,$l,$col)";
        foreach (var x in items) Execute(c,t,sql,("$id",id),("$s",x.Sequence),("$o",x.Kind.ToString()),("$ti",Identity(x.Target)),("$p",x.Target.Provider.ToString()),("$c",x.Confidence.ToString()),("$tx",x.TransactionScopeId),("$b",x.PathId.ToString()),("$h",string.Join(',',x.LockHints)),("$l",x.Location?.StartLine),("$col",x.Location?.StartColumn));
    }

    private static void InsertDiagnostics(SqliteConnection c, SqliteTransaction t, long id, IEnumerable<AnalysisDiagnostic> items)
    { foreach (var x in items) Execute(c,t,"INSERT INTO Diagnostics(ProducedBySourceId,Severity,Code,Message) VALUES($id,$s,$c,$m)",("$id",id),("$s",x.Status.ToString()),("$c",x.Code),("$m",x.Message)); }

    private static string Identity(DatabaseObjectIdentity? identity) => identity is null ? "" :
        string.Join("|", new[] { identity.Provider.ToString(), identity.Server ?? "", identity.Database ?? "", identity.Schema ?? "", identity.Name, identity.ObjectType.ToString() });

    private static void Execute(SqliteConnection c, SqliteTransaction t, string sql, params (string Name, object? Value)[] values)
    { using var command=c.CreateCommand(); command.Transaction=t; command.CommandText=sql; foreach(var v in values) command.Parameters.AddWithValue(v.Name,v.Value??DBNull.Value); command.ExecuteNonQuery(); }

    private const string Schema = @"
      PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS Sources(Id INTEGER PRIMARY KEY,Path TEXT NOT NULL UNIQUE COLLATE NOCASE,Kind TEXT NOT NULL,Length INTEGER NOT NULL,LastWriteUtcTicks INTEGER NOT NULL,Sha256 TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS DatabaseObjects(Id INTEGER PRIMARY KEY,Provider TEXT NOT NULL,Server TEXT NOT NULL,DatabaseName TEXT NOT NULL,SchemaName TEXT NOT NULL,ObjectName TEXT NOT NULL,ObjectType TEXT NOT NULL,ObjectId INTEGER,ModifyDate TEXT,UNIQUE(Provider,Server,DatabaseName,SchemaName,ObjectName,ObjectType));
      CREATE TABLE IF NOT EXISTS Dependencies(Id INTEGER PRIMARY KEY,ProducedBySourceId INTEGER NOT NULL,FromKind TEXT NOT NULL,FromIdentity TEXT NOT NULL,Relation TEXT NOT NULL,ToKind TEXT NOT NULL,ToIdentity TEXT NOT NULL,Provider TEXT NOT NULL,Confidence TEXT NOT NULL,Line INTEGER,Column INTEGER,FOREIGN KEY(ProducedBySourceId) REFERENCES Sources(Id) ON DELETE CASCADE);
      CREATE INDEX IF NOT EXISTS IX_Dependencies_Target ON Dependencies(Provider,ToKind,ToIdentity);
      CREATE INDEX IF NOT EXISTS IX_Dependencies_Source ON Dependencies(ProducedBySourceId);
      CREATE TABLE IF NOT EXISTS SqlOperations(Id INTEGER PRIMARY KEY,ProducedBySourceId INTEGER NOT NULL,Sequence INTEGER NOT NULL,Operation TEXT NOT NULL,TargetIdentity TEXT NOT NULL,Provider TEXT NOT NULL,Confidence TEXT NOT NULL,TransactionScope TEXT,BranchPath TEXT,LockHint TEXT,Line INTEGER,Column INTEGER,FOREIGN KEY(ProducedBySourceId) REFERENCES Sources(Id) ON DELETE CASCADE);
      CREATE TABLE IF NOT EXISTS Diagnostics(Id INTEGER PRIMARY KEY,ProducedBySourceId INTEGER NOT NULL,Severity TEXT NOT NULL,Code TEXT NOT NULL,Message TEXT NOT NULL,FOREIGN KEY(ProducedBySourceId) REFERENCES Sources(Id) ON DELETE CASCADE);
      ";
}
