using System.Text;
using XScanner.Core.V2;

namespace XScanner.Reporting.V2;

public enum DisclosureLevel
{
    Summary = 1,
    Relationships = 2,
    Details = 3
}

public sealed record HumanRenderOptions(
    DisclosureLevel DisclosureLevel = DisclosureLevel.Summary,
    int MaximumItemsPerSection = 10,
    string Culture = "zh-TW");

/// <summary>Boundary between stable analysis results and changeable console wording.</summary>
public interface IHumanRenderer
{
    string Render(AnalysisResult result, HumanRenderOptions? options = null);
}

/// <summary>A conservative text renderer implementing progressive disclosure.</summary>
public sealed class HumanTextRenderer : IHumanRenderer
{
    public string Render(AnalysisResult result, HumanRenderOptions? options = null)
    {
        options ??= new HumanRenderOptions();
        if (options.MaximumItemsPerSection < 1)
            throw new ArgumentOutOfRangeException(nameof(options), "MaximumItemsPerSection must be positive.");

        if (result.Payload is DeadlockPayload deadlock)
            return DeadlockHumanRenderer.Render(result, deadlock, options);

        var output = new StringBuilder();
        AppendHeading(output, result);
        AppendFacts(output, result.SummaryFacts);
        if (result.Freshness is not null)
            AppendFreshness(output, result.Freshness);
        if (result.Payload is DiagnosePayload diagnose && options.DisclosureLevel == DisclosureLevel.Summary)
            AppendDiagnoseTopCauses(output, diagnose, options.MaximumItemsPerSection);
        if (result.Payload is DeadlockPayload summaryDeadlock && options.DisclosureLevel == DisclosureLevel.Summary)
            AppendFirstDeadlockPair(output, summaryDeadlock);

        if (options.DisclosureLevel == DisclosureLevel.Details && result.Diagnostics is { Count: > 0 })
        {
            output.AppendLine().AppendLine("診斷");
            foreach (var diagnostic in result.Diagnostics.Take(options.MaximumItemsPerSection))
                output.Append("  [").Append(SeverityLabel(diagnostic.Severity)).Append("] ").AppendLine(diagnostic.Code);
            if (result.Diagnostics.Count > options.MaximumItemsPerSection)
                output.Append("  ... 尚有 ").Append(result.Diagnostics.Count - options.MaximumItemsPerSection).AppendLine(" 筆");
        }

        var visibleSections = options.DisclosureLevel == DisclosureLevel.Summary
            ? result.Sections.Where(section => section.IsPrimary && (result.Payload is not DiagnosePayload || section.Title != "Diagnostic categories"))
            : result.Sections.AsEnumerable();
        AppendSections(output, visibleSections, options, result.Payload is DeadlockPayload && options.DisclosureLevel == DisclosureLevel.Summary);

        if (options.DisclosureLevel == DisclosureLevel.Details && result.Payload is DeadlockPayload detailsDeadlock)
            AppendDeadlockDetails(output, detailsDeadlock);

        if (options.DisclosureLevel >= DisclosureLevel.Details)
            AppendEvidence(output, result.Evidence, options.MaximumItemsPerSection);

        AppendNextActions(output, result.NextActions);
        return output.ToString().TrimEnd();
    }

    private static void AppendFacts(StringBuilder output, IReadOnlyList<AnalysisFact> facts)
    {
        foreach (var fact in facts)
        {
            output.Append(FactLabel(fact.Key)).Append("  ");
            if (fact.Count is not null)
            {
                output.Append(fact.Count.Value);
                var unit = FactUnit(fact.Key, fact.Value);
                if (!string.IsNullOrWhiteSpace(unit)) output.Append(' ').Append(unit);
            }
            else output.Append(ValueLabel(fact.Value));
            output.AppendLine();
        }
    }

    private static string FactLabel(string key) => key switch
    {
        "storedProcedureCount" => "預存程序",
        "csharpSourceCount" => "C# 來源",
        "readCount" or "readTableCount" => "讀取",
        "writeCount" or "writeTableCount" => "寫入",
        "readReferenceCount" => "讀取參考",
        "writeReferenceCount" => "寫入參考",
        "callCount" => "呼叫",
        "callerCount" => "呼叫端",
        "highRiskConflictCount" => "高風險衝突",
        "sharedWriteProcedureCount" => "共用寫入程序",
        "diagnosticCount" => "診斷",
        "matchCount" => "符合項目",
        "health" => "健康狀態 Health",
        _ => key
    };

    private static string FactUnit(string key, string value) => key switch
    {
        "storedProcedureCount" or "csharpSourceCount" or "readCount" or "writeCount" or
        "highRiskConflictCount" or "sharedWriteProcedureCount" or "diagnosticCount" or "matchCount" => "",
        "readTableCount" or "writeTableCount" => "張資料表",
        "callCount" => "個預存程序",
        "callerCount" when value == "csharpProjects" => "個 C# 專案",
        "callerCount" => "個呼叫端",
        _ => value
    };

    private static void AppendHeading(StringBuilder output, AnalysisResult result)
    {
        if (result.Subject is null)
            return;

        if (result.Subject.Type != EntityType.CSharp) output.AppendLine(result.Subject.Name);
        if (result.Subject.Type == EntityType.CSharp || !string.Equals(result.Subject.Name, result.Subject.QualifiedName, StringComparison.OrdinalIgnoreCase))
            output.AppendLine(result.Subject.QualifiedName);
        output.AppendLine();
    }

    private static void AppendSections(StringBuilder output, IEnumerable<AnalysisSection> sections, HumanRenderOptions options, bool firstDeadlockOnly)
    {
        foreach (var section in sections.Where(section => !section.IsDetail || options.DisclosureLevel == DisclosureLevel.Details))
        {
            output.AppendLine().AppendLine(SectionLabel(section.Title));
            var maximum = firstDeadlockOnly && section.Title == "High-risk conflicts" ? 1 : options.MaximumItemsPerSection;
            foreach (var item in section.Items.Take(maximum))
            {
                output.Append("  ").Append(item.Label);
                if (!string.IsNullOrWhiteSpace(item.Value)) output.Append("  ").Append(item.Value);
                if (!string.IsNullOrWhiteSpace(item.Relationship)) output.Append("  ").Append(RelationshipLabel(item.Relationship));
                output.AppendLine();

                if (options.DisclosureLevel == DisclosureLevel.Details && item.Evidence is { Count: > 0 })
                    foreach (var evidence in item.Evidence)
                        output.Append("    ").AppendLine(FormatEvidence(evidence));
            }

            if (section.Items.Count > maximum)
                output.Append("  ... 尚有 ").Append(section.Items.Count - maximum).AppendLine(" 筆");
        }
    }

    private static void AppendEvidence(StringBuilder output, IReadOnlyList<Evidence> evidence, int maximum)
    {
        if (evidence.Count == 0) return;
        output.AppendLine().AppendLine("證據 Evidence");
        foreach (var item in evidence.Take(maximum))
            output.Append("  ").AppendLine(FormatEvidence(item));
        if (evidence.Count > maximum)
            output.Append("  ... 尚有 ").Append(evidence.Count - maximum).AppendLine(" 筆");
    }

    private static void AppendDeadlockDetails(StringBuilder output, DeadlockPayload payload)
    {
        foreach (var conflict in payload.HighRisk.Take(10))
        {
            AppendSequence(output, "左側取得順序", conflict.LeftSequence);
            AppendSequence(output, "右側取得順序", conflict.RightSequence);
            foreach (var pair in conflict.InvertedPairs.Take(10))
                output.Append("反向資源組合  ").Append(pair.FirstResourceCanonicalId).Append(" → ").AppendLine(pair.SecondResourceCanonicalId);
        }
    }

    private static void AppendFirstDeadlockPair(StringBuilder output, DeadlockPayload payload)
    {
        var pair = payload.HighRisk.FirstOrDefault()?.InvertedPairs.FirstOrDefault();
        if (pair is not null) output.Append("第一組衝突資源  ").Append(pair.FirstResourceCanonicalId).Append(" ↔ ").AppendLine(pair.SecondResourceCanonicalId);
    }

    private static string RelationshipLabel(string value) => value switch
    {
        "Reads" => "讀取", "Writes" => "寫入", "Calls" => "呼叫",
        "reversed-acquisition-order" => "反向取得順序", "shared-write-resource" => "共用寫入資源", _ => value
    };

    private static void AppendSequence(StringBuilder output, string label, AcquisitionSequence sequence)
    {
        output.AppendLine().Append(label).Append("  路徑 ").Append(sequence.PathId).Append("  交易範圍 ")
            .AppendLine(sequence.TransactionScopeId?.ToString() ?? "無");
        foreach (var acquisition in sequence.Acquisitions.Take(10))
        {
            output.Append("  ").Append(acquisition.ResourceCanonicalId).Append("  ").Append(acquisition.Operation);
            if (acquisition.LockHints.Count > 0) output.Append("  ").Append(string.Join(", ", acquisition.LockHints));
            output.AppendLine();
        }
    }

    private static string FormatEvidence(Evidence evidence)
    {
        var location = evidence.Source is null
            ? null
            : evidence.Line is null ? evidence.Source : $"{evidence.Source}:{evidence.Line}";
        return string.Join(" — ", new[] { evidence.Description, location, evidence.Detail }.Where(value => !string.IsNullOrWhiteSpace(value)));
    }

    private static void AppendNextActions(StringBuilder output, IReadOnlyList<NextAction> actions)
    {
        if (actions.Count == 0) return;
        output.AppendLine().AppendLine("下一步 Next:");
        foreach (var action in actions)
            output.Append("  ").Append(action.Command).Append(' ')
                .AppendLine(string.Join(' ', action.Arguments.Select(QuoteArgument)).TrimEnd());
    }

    private static string QuoteArgument(string argument)
    {
        if (argument.Length > 0 && argument.All(character => char.IsLetterOrDigit(character) || character is '-' or '_' or '.' or ':' or '/' or '\\'))
            return argument;
        return '"' + argument.Replace("`", "``", StringComparison.Ordinal).Replace("\"", "`\"", StringComparison.Ordinal) + '"';
    }

    private static string SectionLabel(string value) => value switch
    {
        "High-risk conflicts" => "高風險衝突", "Shared-write procedures" => "共用寫入程序",
        "Primary procedures" => "主要相關預存程序", "Primary writes" => "主要寫入資料表",
        "Direct C# references" => "直接 C# 參照", "Diagnostic categories" => "診斷主要原因",
        "Reads" => "讀取", "Writes" => "寫入", "Calls" => "呼叫", "Called by" => "呼叫端",
        "Called by C# projects" => "呼叫端 C# 專案", "Called by C# files" => "呼叫端 C# 檔案",
        "Called by stored procedures" => "呼叫端預存程序", "Top matches" => "最相符項目",
        _ => value
    };

    private static void AppendDiagnoseTopCauses(StringBuilder output, DiagnosePayload diagnose, int requestedMaximum)
    {
        var total = diagnose.Categories.Sum(item => item.Count);
        if (total == 0) return;
        output.AppendLine().AppendLine("診斷主要原因");
        foreach (var item in diagnose.Categories.OrderByDescending(item => item.Count).Take(requestedMaximum))
            output.Append("  ").Append(DiagnosticCategoryLabel(item.Category)).Append("  ").Append(item.Count).Append("  ")
                .Append(((double)item.Count / total).ToString("P1", System.Globalization.CultureInfo.GetCultureInfo("zh-TW"))).AppendLine();
    }

    private static void AppendFreshness(StringBuilder output, AnalysisFreshness value)
    {
        output.Append("資料新鮮度  ").Append(value.Status switch { FreshnessStatus.Current => "目前", FreshnessStatus.Refreshed => "已更新", _ => "更新失敗" });
        if (value.IsStale) output.Append("（使用既有索引）");
        output.Append("  範圍 ").Append(value.ScopeKind switch { FreshnessScopeKind.CSharpSource => "C# 來源", FreshnessScopeKind.SqlDatabaseObject => "SQL 物件", FreshnessScopeKind.CSharpDiscovery => "C# 探索", _ => "SQL 物件探索" });
        if (!string.IsNullOrWhiteSpace(value.ScopeValue)) output.Append("：").Append(value.ScopeValue);
        if (value.ObservedAtUtc is not null) output.Append("  時間 ").Append(value.ObservedAtUtc.Value.ToLocalTime().ToString("yyyy-MM-dd HH:mm:ss zzz"));
        output.Append("  檢查 ").Append(value.Counters.Examined).AppendLine(" 項");
    }

    private static string SeverityLabel(AnalysisDiagnosticSeverity value) => value switch { AnalysisDiagnosticSeverity.Information => "資訊", AnalysisDiagnosticSeverity.Warning => "警告", _ => "錯誤" };
    private static string ValueLabel(string value) => value switch { "Healthy" => "正常", "AttentionRequired" => "需要注意", "tables" => "資料表", "storedProcedures" => "預存程序", "callers" => "呼叫端", _ => value };
    private static string DiagnosticCategoryLabel(DiagnosticCategory value) => value switch { DiagnosticCategory.DynamicSql => "動態 SQL", DiagnosticCategory.UnknownIdentifier => "未知識別字", DiagnosticCategory.ExternalDependency => "外部相依", DiagnosticCategory.UnsupportedSyntax => "不支援的語法", DiagnosticCategory.MissingDefinition => "缺少定義", DiagnosticCategory.AmbiguousDatabase => "資料庫不明確", _ => "其他" };
}
