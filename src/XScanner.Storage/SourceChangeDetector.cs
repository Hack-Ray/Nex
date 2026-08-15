using System.Security.Cryptography;
using XScanner.Core;

namespace XScanner.Storage;

public sealed class SourceChangeDetector
{
    public IReadOnlyList<SourceChange> Detect(
        IEnumerable<string> currentPaths,
        IReadOnlyDictionary<string, SourceFingerprint> indexed)
    {
        var current = currentPaths.Select(Path.GetFullPath)
            .ToDictionary(p => p, StringComparer.OrdinalIgnoreCase);
        var changes = new List<SourceChange>();

        foreach (var path in current.Keys)
        {
            if (!indexed.TryGetValue(path, out var old))
            {
                changes.Add(new(SourceChangeKind.Added, path));
                continue;
            }
            var info = new FileInfo(path);
            if (info.Length != old.Length || info.LastWriteTimeUtc.Ticks != old.LastWriteUtcTicks)
            {
                var hash = ComputeHash(path);
                if (!StringComparer.OrdinalIgnoreCase.Equals(hash, old.Sha256))
                    changes.Add(new(SourceChangeKind.Modified, path, old));
            }
        }

        foreach (var old in indexed.Values)
            if (!current.ContainsKey(Path.GetFullPath(old.Path)))
                changes.Add(new(SourceChangeKind.Deleted, old.Path, old));
        return changes;
    }

    public static SourceFingerprint Fingerprint(string path, string kind, long sourceId = 0)
    {
        var fullPath = Path.GetFullPath(path);
        var info = new FileInfo(fullPath);
        return new(sourceId, fullPath, kind, info.Length, info.LastWriteTimeUtc.Ticks, ComputeHash(fullPath));
    }

    private static string ComputeHash(string path)
    {
        using var stream = File.OpenRead(path);
        return Convert.ToHexString(SHA256.HashData(stream));
    }
}
