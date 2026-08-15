namespace XScanner.Core;

public enum PotentialDeadlockRisk { None, SharedResources, High }

public sealed record LockAcquisitionPath(string ProcedureId, int PathId, int? TransactionScopeId, IReadOnlyList<DatabaseObjectIdentity> Resources);

public sealed record PotentialDeadlockFinding(
    PotentialDeadlockRisk Risk,
    string LeftProcedureId,
    string RightProcedureId,
    LockAcquisitionPath LeftPath,
    LockAcquisitionPath RightPath,
    IReadOnlyList<DatabaseObjectIdentity> SharedResources,
    string Reason);

public sealed class PotentialDeadlockAnalyzer
{
    public IReadOnlyList<PotentialDeadlockFinding> Analyze(IReadOnlyDictionary<string, IReadOnlyList<SqlOperation>> procedures)
    {
        var paths = procedures.SelectMany(x => BuildPaths(x.Key, x.Value)).ToArray();
        var findings = new List<PotentialDeadlockFinding>();

        for (var i = 0; i < paths.Length; i++)
        for (var j = i + 1; j < paths.Length; j++)
        {
            var left = paths[i];
            var right = paths[j];
            if (left.ProcedureId == right.ProcedureId) continue;

            var shared = left.Resources.Intersect(right.Resources, DatabaseObjectComparer.Instance).ToArray();
            if (shared.Length == 0) continue;

            var reversed = HasReversedPair(left.Resources, right.Resources, shared);
            findings.Add(new PotentialDeadlockFinding(
                reversed ? PotentialDeadlockRisk.High : PotentialDeadlockRisk.SharedResources,
                left.ProcedureId, right.ProcedureId, left, right, shared,
                reversed ? "Conflicting write acquisition order" : "Shared write resources without a reversed acquisition order"));
        }

        return findings;
    }

    public IReadOnlyList<LockAcquisitionPath> BuildPaths(string procedureId, IEnumerable<SqlOperation> operations) =>
        operations.Where(x => x.TransactionScopeId is not null && x.AcquiresWriteLikeLock && x.Target.IsSharedDeadlockResource)
            .GroupBy(x => (x.PathId, x.TransactionScopeId))
            .Select(g => new LockAcquisitionPath(procedureId, g.Key.PathId, g.Key.TransactionScopeId,
                g.OrderBy(x => x.Sequence).Select(x => x.Target).Distinct(DatabaseObjectComparer.Instance).ToArray()))
            .Where(x => x.Resources.Count > 0).ToArray();

    private static bool HasReversedPair(IReadOnlyList<DatabaseObjectIdentity> left, IReadOnlyList<DatabaseObjectIdentity> right, IReadOnlyList<DatabaseObjectIdentity> shared)
    {
        for (var i = 0; i < shared.Count; i++)
        for (var j = i + 1; j < shared.Count; j++)
        {
            var a = shared[i]; var b = shared[j];
            var l = IndexOf(left, a) - IndexOf(left, b);
            var r = IndexOf(right, a) - IndexOf(right, b);
            if (l * r < 0) return true;
        }
        return false;
    }

    private static int IndexOf(IReadOnlyList<DatabaseObjectIdentity> values, DatabaseObjectIdentity value)
    {
        for (var i = 0; i < values.Count; i++) if (DatabaseObjectComparer.Instance.Equals(values[i], value)) return i;
        return -1;
    }

    private sealed class DatabaseObjectComparer : IEqualityComparer<DatabaseObjectIdentity>
    {
        public static readonly DatabaseObjectComparer Instance = new();
        public bool Equals(DatabaseObjectIdentity? x, DatabaseObjectIdentity? y) => x is not null && y is not null &&
            x.Provider == y.Provider && Eq(x.Server, y.Server) && Eq(x.Database, y.Database) && Eq(x.Schema, y.Schema) && Eq(x.Name, y.Name) && x.ObjectType == y.ObjectType;
        public int GetHashCode(DatabaseObjectIdentity obj) => HashCode.Combine(obj.Provider, Norm(obj.Server), Norm(obj.Database), Norm(obj.Schema), Norm(obj.Name), obj.ObjectType);
        private static bool Eq(string? a, string? b) => StringComparer.OrdinalIgnoreCase.Equals(a ?? "", b ?? "");
        private static string Norm(string? value) => (value ?? "").ToUpperInvariant();
    }
}
