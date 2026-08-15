using XScanner.Application;
using XScanner.Core.V2;
using XScanner.Reporting.V2;
using XScanner.Storage;
using Microsoft.Data.Sqlite;
using System.Text.Json;

namespace XScanner.Cli;

public sealed class V2CommandRunner
{
    public int Run(string root, string command, IReadOnlyList<string> arguments)
    {
        var details = arguments.Any(value => value.Equals("--details", StringComparison.OrdinalIgnoreCase));
        var shared = arguments.Any(value => value.Equals("--shared", StringComparison.OrdinalIgnoreCase));
        var json = arguments.Any(value => value.Equals("--json", StringComparison.OrdinalIgnoreCase));
        var showAll = arguments.Any(value => value.Equals("--all", StringComparison.OrdinalIgnoreCase));
        var terms = new List<string>();
        var unknown = new List<string>();
        var maximumItems = 10;
        var hasLimit = false;
        for (var index = 0; index < arguments.Count; index++)
        {
            var value = arguments[index];
            if (value.Equals("--limit", StringComparison.OrdinalIgnoreCase))
            {
                hasLimit = true;
                if (++index >= arguments.Count || !int.TryParse(arguments[index], out maximumItems) || maximumItems is < 1 or > 1000)
                    unknown.Add("--limit");
                continue;
            }
            if (value is "--details" or "--json" or "--all" || value.Equals("--details", StringComparison.OrdinalIgnoreCase) ||
                value.Equals("--json", StringComparison.OrdinalIgnoreCase) || value.Equals("--all", StringComparison.OrdinalIgnoreCase) ||
                (command == "deadlock" && value.Equals("--shared", StringComparison.OrdinalIgnoreCase))) continue;
            if (value.StartsWith("--", StringComparison.Ordinal)) unknown.Add(value); else terms.Add(value);
        }
        if (showAll) maximumItems = int.MaxValue;
        if (unknown.Count > 0 || (showAll && hasLimit) || (terms.Count == 0 && command != "diagnose"))
            return WriteResult(ErrorResult(AnalysisResultStatus.InvalidArguments, command, string.Join(' ', terms), "INVALID_ARGUMENTS"), json, details, shared, maximumItems);

        var type = command switch
        {
            "table" => EntityType.Table,
            "sp" => EntityType.StoredProcedure,
            "cs" => EntityType.CSharp,
            "deadlock" => EntityType.Deadlock,
            "diagnose" => EntityType.Diagnostic,
            _ => throw new ArgumentOutOfRangeException(nameof(command))
        };

        AnalysisResult result;
        try
        {
            var indexPath = Path.Combine(root, ProjectRoot.StateDirectory, "index.db");
            if (type is EntityType.Table or EntityType.StoredProcedure or EntityType.Deadlock && ProjectRoot.Load(root).SqlProfile is null)
            {
                return WriteResult(ErrorResult(AnalysisResultStatus.ConfigurationError, command, string.Join(' ', terms), "SQL_PROFILE_NOT_CONFIGURED"), json, details, shared, maximumItems);
            }

            var handler = new UnifiedQueryHandler(new IEntityQueryHandler[]
            {
                new TableQueryHandler(), new StoredProcedureQueryHandler(), new CSharpQueryHandler(),
                new DeadlockQueryHandler(), new DiagnoseQueryHandler()
            });
            var coordinator = new QueryExecutionCoordinator(
                new ProjectIndexSnapshotSource(root), new ProjectScopedFreshnessService(root), handler);
            result = coordinator.Execute(new QueryRequest(type, terms, details));
        }
        catch (JsonException ex)
        {
            return WriteResult(ErrorResult(AnalysisResultStatus.ConfigurationError, command, string.Join(' ', terms), "INVALID_CONFIGURATION", ex.Message), json, details, shared, maximumItems);
        }
        catch (SqliteException ex)
        {
            return WriteResult(ErrorResult(AnalysisResultStatus.ScanIndexError, command, string.Join(' ', terms), "INDEX_READ_FAILED", ex.Message), json, details, shared, maximumItems);
        }
        catch (IOException ex)
        {
            return WriteResult(ErrorResult(AnalysisResultStatus.ScanIndexError, command, string.Join(' ', terms), "INDEX_READ_FAILED", ex.Message), json, details, shared, maximumItems);
        }
        catch (Exception)
        {
            return WriteResult(ErrorResult(AnalysisResultStatus.InternalError, command, string.Join(' ', terms), "INTERNAL_ERROR"), json, details, shared, maximumItems);
        }

        if (!json && !showAll && IsTruncated(result, maximumItems)) result = AddExpansionActions(result, details, maximumItems);
        return WriteResult(result, json, details, shared, maximumItems);
    }

    private static int WriteResult(AnalysisResult result, bool json, bool details, bool shared, int maximumItems)
    {
        var level = details ? DisclosureLevel.Details : shared ? DisclosureLevel.Relationships : DisclosureLevel.Summary;
        if (json)
        {
            Console.Out.WriteLine(new StableJsonRenderer().Render(result));
        }
        else
        {
            var diagnostic = result.Diagnostics?.FirstOrDefault()?.Code;
            if (result.Status == AnalysisResultStatus.InvalidArguments) Console.Error.WriteLine($"Invalid arguments for '{result.Command}'.");
            else if (diagnostic == "SQL_PROFILE_NOT_CONFIGURED") Console.Error.WriteLine("SQL profile is not configured. Run 'xscanner sql add'.");
            Console.Out.WriteLine(new HumanTextRenderer().Render(result, new HumanRenderOptions(level, maximumItems)));
        }
        return (int)result.Status.ToExitCode();
    }

    private static bool IsTruncated(AnalysisResult result, int maximum) =>
        result.Sections.Any(section => section.Items.Count > maximum) || result.Evidence.Count > maximum ||
        result.Diagnostics?.Count > maximum || result.Payload is DeadlockPayload deadlock &&
        (deadlock.HighRisk.Count > maximum || deadlock.SharedWrite.Count > maximum);

    private static AnalysisResult AddExpansionActions(AnalysisResult result, bool details, int maximum)
    {
        var prefix = new List<string> { result.Command };
        prefix.AddRange(result.Query.Split(' ', StringSplitOptions.RemoveEmptyEntries));
        if (details) prefix.Add("--details");
        var suggested = Math.Min(1000, Math.Max(maximum + 1, maximum * 3));
        var actions = result.NextActions.Concat(new[]
        {
            new NextAction("xscanner", prefix.Concat(new[] { "--limit", suggested.ToString() }).ToArray(), "showMore"),
            new NextAction("xscanner", prefix.Concat(new[] { "--all" }).ToArray(), "showAll")
        }).ToArray();
        return result with { NextActions = actions };
    }

    private static AnalysisResult ErrorResult(AnalysisResultStatus status, string command, string query, string code, string? detail = null) =>
        new(status, command, query, null, Array.Empty<AnalysisFact>(), Array.Empty<AnalysisSection>(), Array.Empty<Evidence>(), Array.Empty<NextAction>(),
            Diagnostics: new[] { new ResultDiagnostic(code, AnalysisDiagnosticSeverity.Error,
                detail is null ? null : new Dictionary<string, string> { ["detail"] = detail }) });
}
