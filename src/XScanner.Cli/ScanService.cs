using System.Text;
using XScanner.Core;
using XScanner.CSharp;
using XScanner.Sql;
using XScanner.Storage;
using XScanner.Sql.Metadata;
using Microsoft.Data.SqlClient;
using System.Security.Cryptography;

namespace XScanner.Cli;

public sealed record ScanSummary(int Added, int Modified, int Deleted, int Commands, int Exact, int Partial, int Unresolved, int ParseFailed);

public sealed class ScanService
{
    private readonly CSharpAnalyzer _csharp = new();
    private readonly ScriptDomSqlAnalyzer _sql = new();

    public async Task<ScanSummary> ScanCSharpAsync(string root, bool full, IReadOnlyList<string>? scopes = null)
    {
        var index = new SqliteIndex(Path.Combine(root, ProjectRoot.StateDirectory, "index.db"));
        index.Initialize();
        if (full && scopes is not null) throw new ArgumentException("A scoped scan cannot be a full scan.", nameof(full));
        if (full) index.DeleteSourcesByKind("CSharp");
        var files = EnumerateCSharpFiles(root, scopes).Where(p => !Ignored(root, p)).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
        var allIndexed = index.ReadFingerprints("CSharp");
        var indexed = scopes is not null
            ? allIndexed.Where(pair => InAnyScope(pair.Key, scopes)).ToDictionary(pair => pair.Key, pair => pair.Value, StringComparer.OrdinalIgnoreCase)
            : allIndexed;
        var changes = new SourceChangeDetector().Detect(files, indexed);
        var commands = 0; var exact = 0; var partial = 0; var unresolved = 0; var failed = 0;
        foreach (var change in changes)
        {
            if (change.Kind == SourceChangeKind.Deleted) { index.DeleteSource(change.Indexed!.SourceId); continue; }
            try
            {
                var source = await File.ReadAllTextAsync(change.Path, Encoding.UTF8);
                var cs = _csharp.Analyze(source, change.Path);
                var dependencies = new List<Dependency>(); var operations = new List<SqlOperation>(); var diagnostics = new List<AnalysisDiagnostic>();
                foreach (var candidate in cs.Commands)
                {
                    commands++;
                    if (candidate.Resolution == ResolutionConfidence.Exact) exact++; else if (candidate.Resolution == ResolutionConfidence.Partial) partial++; else unresolved++;
                    if (candidate.CommandText is null)
                    {
                        diagnostics.Add(new("CS_SQL_UNRESOLVED", candidate.Diagnostic ?? "Unresolved SQL command.", AnalysisStatus.Unresolved, candidate.Location));
                        continue;
                    }
                    var parsed = _sql.Analyze(candidate.CommandText, new(change.Path, change.Path, CommandConfidence: candidate.Resolution));
                    dependencies.AddRange(parsed.Dependencies.Select(x => x with { Location = candidate.Location }));
                    operations.AddRange(parsed.Operations.Select(x => x with { Location = candidate.Location }));
                    diagnostics.AddRange(parsed.Diagnostics.Select(x => x with { Location = x.Location is null ? candidate.Location : x.Location }));
                    if (parsed.Status == AnalysisStatus.ParseFailed) failed++;
                }
                diagnostics.AddRange(cs.Diagnostics.Select(x => new AnalysisDiagnostic("CS_SEMANTIC", x, AnalysisStatus.Unresolved)));
                index.ReplaceSourceAnalysis(SourceChangeDetector.Fingerprint(change.Path, "CSharp"), new(dependencies, operations, diagnostics));
            }
            catch (Exception ex)
            {
                index.ReplaceSourceAnalysis(SourceChangeDetector.Fingerprint(change.Path, "CSharp"), new([], [], [new("CS_SCAN", ex.Message, AnalysisStatus.ParseFailed)]));
                failed++;
            }
        }
        return new(changes.Count(x => x.Kind == SourceChangeKind.Added), changes.Count(x => x.Kind == SourceChangeKind.Modified), changes.Count(x => x.Kind == SourceChangeKind.Deleted), commands, exact, partial, unresolved, failed);
    }

    public Task<ScanSummary> DiscoverAndScanCSharpAsync(string root, IReadOnlyList<string> terms)
    {
        var normalized = terms.Where(term => !string.IsNullOrWhiteSpace(term)).Select(NormalizeSearch).ToArray();
        var matches = Directory.EnumerateFiles(root, "*.cs", SearchOption.AllDirectories)
            .Where(path => !Ignored(root, path))
            .Where(path =>
            {
                var relative = NormalizeSearch(Path.GetRelativePath(root, path));
                return normalized.All(relative.Contains);
            }).ToArray();
        return ScanCSharpAsync(root, false, matches);
    }

    public async Task<(int Objects, int Failed)> DiscoverSqlObjectsAsync(string root, IReadOnlyList<string> terms)
    {
        var configuration = ProjectRoot.Load(root);
        var configured = configuration.SqlProfile;
        if (configured is null) throw new InvalidOperationException("SQL profile is not configured.");
        var joined = string.Join(' ', terms).Trim();
        var identityParts = joined.Split('.', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        var objectName = identityParts.LastOrDefault() ?? joined;
        var databaseScope = identityParts.FirstOrDefault(part => configured.Databases.Contains(part, StringComparer.OrdinalIgnoreCase));
        var databases = databaseScope is null ? configured.Databases : configured.Databases.Where(item => item.Equals(databaseScope, StringComparison.OrdinalIgnoreCase)).ToArray();
        var profile = new SqlServerMetadataProfile(configured.Name, configured.Server, databases, objectName);
        var metadata = await new SqlServerMetadataScanner(new ProfileConnectionStrings(configured)).ScanAsync(profile);
        var index = new SqliteIndex(Path.Combine(root, ProjectRoot.StateDirectory, "index.db"));
        index.Initialize();
        index.UpsertDatabaseObjects(metadata.Databases.Where(item => item.Status != AnalysisStatus.NotScanned)
            .SelectMany(item => item.Objects).Select(item => new IndexedDatabaseObject(item.Identity, item.ObjectId, item.ModifyDate)));
        return (metadata.Objects.Count, metadata.Databases.Count(item => item.Status == AnalysisStatus.NotScanned));
    }

    public async Task<(int Objects, int Procedures, int Views, int Failed, IReadOnlyList<string> Diagnostics)> ScanSqlServerAsync(string root, bool full = false, IReadOnlySet<string>? databaseScope = null)
    {
        var configuration = ProjectRoot.Load(root);
        var configured = configuration.SqlProfile;
        if (configured is null) return (0, 0, 0, 0, Array.Empty<string>());
        if (full && databaseScope is { Count: > 0 }) throw new ArgumentException("A scoped SQL scan cannot be a full scan.", nameof(full));
        var databases = databaseScope is { Count: > 0 }
            ? configured.Databases.Where(databaseScope.Contains).ToArray()
            : configured.Databases;
        var profile = new SqlServerMetadataProfile(configured.Name, configured.Server, databases);
        var metadata = await new SqlServerMetadataScanner(new ProfileConnectionStrings(configured)).ScanAsync(profile);
        var index = new SqliteIndex(Path.Combine(root, ProjectRoot.StateDirectory, "index.db")); index.Initialize();
        var databaseFailure = metadata.Databases.Any(x => x.Status == AnalysisStatus.NotScanned);
        if (full && !databaseFailure) index.DeleteSourcesByKind("SqlServer");
        var allOld = index.ReadFingerprints("SqlServer");
        var old = databaseScope is { Count: > 0 }
            ? allOld.Where(pair => databaseScope.Any(database => SourceBelongsToDatabase(pair.Key, database)))
                .ToDictionary(pair => pair.Key, pair => pair.Value, StringComparer.OrdinalIgnoreCase)
            : allOld;
        var current = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var failed = 0;
        foreach (var database in metadata.Databases.Where(item => item.Status != AnalysisStatus.NotScanned))
            index.ReplaceDatabaseObjectCatalog(configured.Server, database.Database,
                database.Objects.Select(item => new IndexedDatabaseObject(item.Identity, item.ObjectId, item.ModifyDate)));
        foreach (var obj in metadata.Objects.Where(x => x.Identity.ObjectType is DatabaseObjectType.StoredProcedure or DatabaseObjectType.View))
        {
            var sourceId = "sql://" + string.Join('/', obj.Identity.Server, obj.Identity.Database, obj.Identity.Schema, obj.Identity.Name);
            current.Add(sourceId);
            if (obj.Definition is null)
            {
                var fp = new SourceFingerprint(0, sourceId, "SqlServer", 0, obj.ModifyDate.ToUniversalTime().Ticks, "");
                index.ReplaceSourceAnalysis(fp, new([], [], [new("SQL_DEFINITION_UNAVAILABLE", $"Definition unavailable: {obj.Identity.QualifiedName}", AnalysisStatus.DefinitionUnavailable)]));
                failed++; continue;
            }
            var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(obj.Definition)));
            if (!full && old.TryGetValue(sourceId, out var previous) && previous.Sha256 == hash) continue;
            var parsed = _sql.Analyze(obj.Definition, new(sourceId, sourceId, obj.Identity.Server, obj.Identity.Database, obj.Identity.Schema ?? "dbo", obj.Identity));
            index.ReplaceSourceAnalysis(new(0, sourceId, "SqlServer", obj.Definition.Length, obj.ModifyDate.ToUniversalTime().Ticks, hash), new(parsed.Dependencies, parsed.Operations, parsed.Diagnostics));
            if (parsed.Status == AnalysisStatus.ParseFailed) failed++;
        }
        if (!databaseFailure) foreach (var removed in old.Values.Where(x => !current.Contains(x.Path))) index.DeleteSource(removed.SourceId);
        return (metadata.Objects.Count, metadata.Objects.Count(x => x.Identity.ObjectType == DatabaseObjectType.StoredProcedure), metadata.Objects.Count(x => x.Identity.ObjectType == DatabaseObjectType.View), failed + metadata.Diagnostics.Count(x => x.Status is AnalysisStatus.NotScanned or AnalysisStatus.ParseFailed), metadata.Diagnostics.Select(x => $"[{x.Status}] {x.Code}: {x.Message}").ToArray());
    }

    private sealed class ProfileConnectionStrings(SqlProfile profile) : ISqlServerConnectionStringProvider
    {
        public string GetConnectionString(SqlServerMetadataProfile _, string database)
        {
            var builder = new SqlConnectionStringBuilder { DataSource = profile.Server, InitialCatalog = database, Encrypt = true, TrustServerCertificate = true };
            if (profile.Authentication.Equals("SQL", StringComparison.OrdinalIgnoreCase)) { builder.UserID = profile.Username; builder.Password = CredentialStore.Read(profile.Name) ?? throw new InvalidOperationException($"Credential unavailable for profile '{profile.Name}'."); }
            else builder.IntegratedSecurity = true;
            return builder.ConnectionString;
        }
    }

    private static bool Ignored(string root, string path)
    {
        var relative = Path.GetRelativePath(root, path).Replace('\\', '/');
        return relative.Split('/').Any(x => x.Equals("bin", StringComparison.OrdinalIgnoreCase) || x.Equals("obj", StringComparison.OrdinalIgnoreCase) || x.Equals("packages", StringComparison.OrdinalIgnoreCase) || x.Equals(".git", StringComparison.OrdinalIgnoreCase) || x.Equals(".vs", StringComparison.OrdinalIgnoreCase) || x.Equals(".xscanner", StringComparison.OrdinalIgnoreCase));
    }

    private static IEnumerable<string> EnumerateCSharpFiles(string root, IReadOnlyList<string>? scopes)
    {
        if (scopes is null) return Directory.EnumerateFiles(root, "*.cs", SearchOption.AllDirectories);
        return scopes.SelectMany(scope =>
        {
            var full = Path.GetFullPath(scope, root);
            if (File.Exists(full)) return new[] { full };
            if (Directory.Exists(full)) return Directory.EnumerateFiles(full, "*.cs", SearchOption.AllDirectories);
            return Array.Empty<string>();
        });
    }

    private static bool InAnyScope(string path, IReadOnlyList<string> scopes) => scopes.Any(scope =>
    {
        var full = Path.GetFullPath(scope);
        return File.Exists(full)
            ? path.Equals(full, StringComparison.OrdinalIgnoreCase)
            : path.Equals(full, StringComparison.OrdinalIgnoreCase) || path.StartsWith(full.TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    });

    private static bool SourceBelongsToDatabase(string sourceId, string database)
    {
        var parts = sourceId.StartsWith("sql://", StringComparison.OrdinalIgnoreCase) ? sourceId[6..].Split('/') : Array.Empty<string>();
        return parts.Length >= 2 && parts[1].Equals(database, StringComparison.OrdinalIgnoreCase);
    }

    private static string NormalizeSearch(string value) => new(value.Where(char.IsLetterOrDigit).Select(char.ToUpperInvariant).ToArray());
}
