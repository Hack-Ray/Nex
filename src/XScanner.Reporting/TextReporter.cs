using XScanner.Core;

namespace XScanner.Reporting;

public static class TextReporter
{
    public static string Diagnostics(IEnumerable<AnalysisDiagnostic> diagnostics) =>
        string.Join(Environment.NewLine, diagnostics.Select(x => $"[{x.Status}] {x.Code}: {x.Message}"));

    public static string Deadlock(PotentialDeadlockFinding result)
    {
        var lines = new List<string> { $"Potential Deadlock Risk: {result.Risk.ToString().ToUpperInvariant()}", "" };
        foreach (var sequence in new[] { result.LeftPath, result.RightPath })
        {
            lines.Add(sequence.ProcedureId);
            lines.Add(string.Join(" -> ", sequence.Resources.Select(x => x.QualifiedName)));
            lines.Add("");
        }
        if (result.SharedResources.Count > 0)
        {
            lines.Add("Shared Resources:");
            lines.AddRange(result.SharedResources.Select(x => x.QualifiedName));
        }
        if (!string.IsNullOrWhiteSpace(result.Reason)) lines.Add($"Reason: {result.Reason}");
        return string.Join(Environment.NewLine, lines);
    }
}
