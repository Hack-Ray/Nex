using System.Text;

namespace XScanner.Core.V2;

public interface IEntityResolver
{
    QueryResolution Resolve(QueryRequest request, IEnumerable<EntityIdentity> entities);
}

/// <summary>
/// Shared, deterministic resolution pipeline. A lower-priority rule is considered only when the
/// preceding rule has no matches. Fuzzy matching never resolves an entity; it only suggests candidates.
/// </summary>
public sealed class ResolutionEngine
{
    private const int MaximumSuggestions = 10;

    public QueryResolution Resolve(QueryRequest request, IEnumerable<EntityIdentity> entities)
    {
        ArgumentNullException.ThrowIfNull(request);
        ArgumentNullException.ThrowIfNull(entities);

        var terms = request.Terms.Where(term => !string.IsNullOrWhiteSpace(term)).Select(term => term.Trim()).ToArray();
        if (terms.Length == 0) return QueryResolution.NotFound();

        var query = string.Join(' ', terms);
        var pool = entities.Where(entity => entity.Type == request.EntityType).Distinct().ToArray();

        var exactQualified = pool.Where(entity => Equal(entity.QualifiedName, query)).ToArray();
        if (exactQualified.Length > 0) return ExactResult(exactQualified, QueryMatchReason.ExactQualified);

        var exactPath = pool.Where(entity => entity.Path is not null && PathEquals(entity.Path, query)).ToArray();
        if (exactPath.Length > 0) return ExactResult(exactPath, QueryMatchReason.ExactPath);

        var exactName = pool.Where(entity => Equal(entity.Name, query)).ToArray();
        if (exactName.Length > 0) return ExactResult(exactName, QueryMatchReason.ExactName);

        var normalizedQuery = Normalize(query);
        var normalized = pool.Where(entity => NormalizedKeys(entity).Contains(normalizedQuery, StringComparer.Ordinal)).ToArray();
        if (normalized.Length > 0) return UniqueResult(normalized, QueryMatchReason.Normalized);

        var suffix = pool.Where(entity => SuffixMatches(entity, terms)).ToArray();
        if (suffix.Length > 0) return UniqueResult(suffix, QueryMatchReason.Suffix);

        var suggestions = pool
            .Select(entity => new { Entity = entity, Score = FuzzyScore(entity, normalizedQuery) })
            .Where(item => item.Score < int.MaxValue)
            .OrderBy(item => item.Score)
            .ThenBy(item => item.Entity.QualifiedName, StringComparer.OrdinalIgnoreCase)
            .Take(MaximumSuggestions)
            .Select(item => Candidate(item.Entity, 60 + item.Score, QueryMatchReason.FuzzySuggestion))
            .ToArray();

        return new QueryResolution(QueryResolutionKind.NotFound, null, suggestions);
    }

    private static QueryResolution ExactResult(IReadOnlyList<EntityIdentity> matches, QueryMatchReason reason) =>
        matches.Count == 1
            ? QueryResolution.Exact(matches[0])
            : QueryResolution.Ambiguous(matches.Select(entity => Candidate(entity, 10, reason)));

    private static QueryResolution UniqueResult(IReadOnlyList<EntityIdentity> matches, QueryMatchReason reason) =>
        matches.Count == 1
            ? QueryResolution.Unique(matches[0])
            : QueryResolution.Ambiguous(matches.Select(entity => Candidate(entity, 30, reason)));

    private static QueryCandidate Candidate(EntityIdentity entity, int rank, QueryMatchReason reason) =>
        new(entity, rank, reason, entity.Path ?? entity.QualifiedName, CreateRefinement(entity));

    private static QueryRefinement CreateRefinement(EntityIdentity entity) => entity.Type == EntityType.CSharp
        ? new(new[] { entity.Project, Path.GetFileNameWithoutExtension(entity.Path) ?? entity.Name }.Where(value => !string.IsNullOrWhiteSpace(value)).Select(value => value!).ToArray(), entity.Project)
        : new(new[] { entity.QualifiedName });

    private static bool SuffixMatches(EntityIdentity entity, IReadOnlyList<string> terms)
    {
        var normalizedTerms = terms.Select(Normalize).Where(term => term.Length > 0).ToArray();
        if (normalizedTerms.Length == 0) return false;

        if (entity.Type == EntityType.CSharp && normalizedTerms.Length > 1)
        {
            var module = Normalize(entity.Project ?? string.Empty);
            var file = Normalize(Path.GetFileNameWithoutExtension(entity.Path) ?? entity.Name);
            return normalizedTerms[..^1].All(term => module.Contains(term, StringComparison.Ordinal))
                && (file.EndsWith(normalizedTerms[^1], StringComparison.Ordinal)
                    || Normalize(entity.Name).EndsWith(normalizedTerms[^1], StringComparison.Ordinal));
        }

        var query = string.Concat(normalizedTerms);
        return NormalizedKeys(entity).Any(key => key.EndsWith(query, StringComparison.Ordinal));
    }

    private static IEnumerable<string> NormalizedKeys(EntityIdentity entity)
    {
        yield return Normalize(entity.Name);
        yield return Normalize(entity.QualifiedName);
        if (entity.Path is not null) yield return Normalize(entity.Path);
        if (entity.Project is not null) yield return Normalize(entity.Project);
        if (entity.Project is not null && entity.Path is not null)
            yield return Normalize(entity.Project + Path.GetFileNameWithoutExtension(entity.Path));
    }

    private static int FuzzyScore(EntityIdentity entity, string query)
    {
        if (query.Length < 2) return int.MaxValue;
        var keys = NormalizedKeys(entity).Where(key => key.Length > 0).ToArray();
        if (keys.Any(key => key.Contains(query, StringComparison.Ordinal))) return 0;
        if (keys.Any(key => IsSubsequence(query, key))) return 2;

        var distance = keys.Select(key => Levenshtein(query, key.Length > query.Length * 3 ? key[..Math.Min(key.Length, query.Length * 3)] : key)).DefaultIfEmpty(int.MaxValue).Min();
        return distance <= Math.Max(2, query.Length / 3) ? distance + 3 : int.MaxValue;
    }

    private static bool IsSubsequence(string needle, string value)
    {
        var index = 0;
        foreach (var character in value)
            if (index < needle.Length && needle[index] == character) index++;
        return index == needle.Length;
    }

    private static int Levenshtein(string left, string right)
    {
        var previous = Enumerable.Range(0, right.Length + 1).ToArray();
        for (var i = 1; i <= left.Length; i++)
        {
            var current = new int[right.Length + 1];
            current[0] = i;
            for (var j = 1; j <= right.Length; j++)
                current[j] = Math.Min(Math.Min(current[j - 1] + 1, previous[j] + 1), previous[j - 1] + (left[i - 1] == right[j - 1] ? 0 : 1));
            previous = current;
        }
        return previous[^1];
    }

    private static bool PathEquals(string left, string right)
    {
        var normalizedLeft = left.Replace(Path.AltDirectorySeparatorChar, Path.DirectorySeparatorChar).TrimEnd(Path.DirectorySeparatorChar);
        var normalizedRight = right.Replace(Path.AltDirectorySeparatorChar, Path.DirectorySeparatorChar).TrimEnd(Path.DirectorySeparatorChar);
        return Equal(normalizedLeft, normalizedRight);
    }

    private static bool Equal(string left, string right) => string.Equals(left, right, StringComparison.OrdinalIgnoreCase);

    private static string Normalize(string value)
    {
        var output = new StringBuilder(value.Length);
        foreach (var character in value)
            if (char.IsLetterOrDigit(character)) output.Append(char.ToUpperInvariant(character));
        return output.ToString();
    }
}
