using XScanner.Storage;
using XScanner.Core;
using XScanner.Reporting;

namespace XScanner.Cli;

public sealed class QueryService
{
    private readonly IndexSnapshot _snapshot;
    public QueryService(string root) => _snapshot = new SqliteIndex(Path.Combine(root, ProjectRoot.StateDirectory, "index.db")).ReadSnapshot();

    public string Table(string name, string scope)
    {
        var hits = _snapshot.Dependencies.Where(x => Matches(x.ToIdentity, name)).ToArray();
        if (hits.Length == 0) return $"{name}{Environment.NewLine}尚未在目前 Scope 發現使用情況";
        var identities = hits.Where(x => x.Provider == DatabaseProvider.SqlServer && x.FromKind != "Source").Select(x => ParseIdentity(x.ToIdentity)).Distinct().ToArray();
        if (identities.Length == 0) identities = hits.Where(x => x.Provider == DatabaseProvider.SqlServer).Select(x => ParseIdentity(x.ToIdentity)).Distinct().ToArray();
        var resolution = new ObjectNameResolver().Resolve(name, identities);
        if (resolution.Status == ObjectResolutionStatus.Ambiguous)
            return string.Join(Environment.NewLine, new[] { "Multiple objects matched:", "" }.Concat(resolution.Matches.Select((x, i) => $"{i + 1}. {x.QualifiedName}")));
        var scoped = hits.Where(x => x.SourcePath.StartsWith("sql://", StringComparison.OrdinalIgnoreCase) || Path.GetFullPath(x.SourcePath).StartsWith(Path.GetFullPath(scope), StringComparison.OrdinalIgnoreCase)).ToArray();
        var directCs = scoped.Where(x => x.FromKind == "Source" && !x.SourcePath.StartsWith("sql://", StringComparison.OrdinalIgnoreCase)).ToArray();
        var directProcedures = scoped.Where(x => x.FromKind == nameof(DatabaseObjectType.StoredProcedure));
        var viewNames = scoped.Where(x => x.FromKind == nameof(DatabaseObjectType.View)).Select(x => Display(x.FromIdentity)).ToArray();
        var viaViews = _snapshot.Dependencies.Where(x => x.FromKind == nameof(DatabaseObjectType.StoredProcedure) && viewNames.Any(v => Matches(x.ToIdentity, v)));
        var procedures = directProcedures.Concat(viaViews).DistinctBy(x => x.FromIdentity, StringComparer.OrdinalIgnoreCase).ToArray();
        var lines = new List<string> { name, "", "C#" };
        lines.AddRange(directCs.Length == 0 ? ["  尚未在目前 Scope 發現該 Table 使用情況"] : directCs.Select(x => $"  - {x.SourcePath}:{x.Line}"));
        lines.Add("SP");
        foreach (var sp in procedures.DistinctBy(x => Display(x.FromIdentity), StringComparer.OrdinalIgnoreCase))
        {
            var spName = Display(sp.FromIdentity);
            lines.Add($"  - {spName}");
            if (viewNames.Any(v => Matches(sp.ToIdentity, v))) lines.Add($"      via View: {Display(sp.ToIdentity)} -> {name}");
            var callers = _snapshot.Dependencies.Where(x => x.FromKind == "Source" && Matches(x.ToIdentity, spName) && Path.GetFullPath(x.SourcePath).StartsWith(Path.GetFullPath(scope), StringComparison.OrdinalIgnoreCase)).ToArray();
            lines.AddRange(callers.Length == 0 ? ["      尚未在目前 Scope 發現使用情況"] : callers.Select(x => $"      C#: {x.SourcePath}:{x.Line}"));
        }
        return string.Join(Environment.NewLine, lines);
    }

    public string Cs(string file)
    {
        var full = Path.GetFullPath(file);
        var hits = _snapshot.Dependencies.Where(x => Path.GetFullPath(x.SourcePath).Equals(full, StringComparison.OrdinalIgnoreCase)).ToArray();
        if (hits.Length == 0) return $"{Path.GetFileName(file)}{Environment.NewLine}尚未在此程式發現 Stored Procedure 使用情況";
        var lines = new List<string> { Path.GetFileName(file), "" };
        foreach (var hit in hits)
        {
            var target = Display(hit.ToIdentity); lines.Add($"- {hit.Relation} -> {target} [{hit.Confidence}]");
            if (hit.ToKind == nameof(DatabaseObjectType.StoredProcedure))
            {
                foreach (var table in _snapshot.Dependencies.Where(x => Matches(x.FromIdentity, target) && x.ToKind is nameof(DatabaseObjectType.PermanentTable) or nameof(DatabaseObjectType.View)))
                {
                    var tableName = Display(table.ToIdentity); lines.Add($"    Table: {tableName}");
                    foreach (var related in _snapshot.Dependencies.Where(x => x.FromKind == nameof(DatabaseObjectType.StoredProcedure) && Matches(x.ToIdentity, tableName)).DistinctBy(x => Display(x.FromIdentity), StringComparer.OrdinalIgnoreCase)) lines.Add($"      SP: {Display(related.FromIdentity)}");
                }
            }
        }
        return string.Join(Environment.NewLine, lines);
    }

    public string Diagnose() => $"Dependencies: {_snapshot.Dependencies.Count}{Environment.NewLine}Operations: {_snapshot.Operations.Count}{Environment.NewLine}Diagnostics: {_snapshot.Diagnostics.Count}{Environment.NewLine}Unresolved: {_snapshot.Diagnostics.Count(x => x.Status == Core.AnalysisStatus.Unresolved)}{Environment.NewLine}ParseFailed: {_snapshot.Diagnostics.Count(x => x.Status == Core.AnalysisStatus.ParseFailed)}";

    public string Deadlock(string procedure)
    {
        var groups = _snapshot.Operations.Where(x => x.SourcePath.StartsWith("sql://", StringComparison.OrdinalIgnoreCase))
            .GroupBy(x => x.SourcePath).ToDictionary(g => ProcedureName(g.Key), g => (IReadOnlyList<SqlOperation>)g.Select(ToOperation).ToArray(), StringComparer.OrdinalIgnoreCase);
        var requested = groups.Keys.FirstOrDefault(x => x.Equals(procedure, StringComparison.OrdinalIgnoreCase) || x.EndsWith('.' + procedure, StringComparison.OrdinalIgnoreCase));
        if (requested is null) return $"Stored procedure not found or has no indexed operations: {procedure}";
        var findings = new PotentialDeadlockAnalyzer().Analyze(groups).Where(x => x.LeftProcedureId == requested || x.RightProcedureId == requested).OrderByDescending(x => x.Risk).ToArray();
        var own = groups[requested].OrderBy(x => x.Sequence).Select(x => $"{x.Sequence}. {x.Kind.ToString().ToUpperInvariant()} {x.Target.QualifiedName}");
        if (findings.Length == 0) return string.Join(Environment.NewLine, new[] { requested, "" }.Concat(own).Concat(["", "Potential Deadlock Risk: NONE"]));
        return string.Join(Environment.NewLine + Environment.NewLine, findings.Select(TextReporter.Deadlock));
    }

    private static string ProcedureName(string sourcePath) { var p = sourcePath[6..].Split('/'); return string.Join('.', p.Skip(1)); }
    private static SqlOperation ToOperation(IndexedOperation x) => new(x.SourcePath, x.Sequence, x.PathId, x.TransactionScope, x.Operation, ParseIdentity(x.TargetIdentity), new HashSet<string>(), x.Confidence);
    private static DatabaseObjectIdentity ParseIdentity(string identity)
    {
        var p = identity.Split('|');
        return new(Enum.Parse<DatabaseProvider>(p[0]), Empty(p[1]), Empty(p[2]), Empty(p[3]), p[4], Enum.Parse<DatabaseObjectType>(p[5]));
    }
    private static string? Empty(string value) => value.Length == 0 ? null : value;
    private static bool Matches(string identity, string name)
    {
        var left = Display(identity); var right = name;
        return left.Equals(right, StringComparison.OrdinalIgnoreCase) || left.EndsWith('.' + right, StringComparison.OrdinalIgnoreCase) || right.EndsWith('.' + left, StringComparison.OrdinalIgnoreCase);
    }
    private static string Display(string identity) { var p = identity.Split('|'); return p.Length >= 5 ? string.Join('.', p.Skip(2).Take(3).Where(x => x.Length > 0)) : identity; }
}
