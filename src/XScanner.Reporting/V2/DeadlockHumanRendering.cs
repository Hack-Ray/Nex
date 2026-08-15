using System.Text;
using XScanner.Core.V2;

namespace XScanner.Reporting.V2;

/// <summary>Progressive-disclosure human UX dedicated to potential deadlock analysis.</summary>
internal static class DeadlockHumanRenderer
{
    public static string Render(AnalysisResult result, DeadlockPayload payload, HumanRenderOptions options)
    {
        var output = new StringBuilder();
        AppendHeading(output, result);

        if (options.DisclosureLevel == DisclosureLevel.Relationships)
            AppendShared(output, payload, options.MaximumItemsPerSection);
        else if (options.DisclosureLevel == DisclosureLevel.Details)
            AppendDetails(output, result, payload, options.MaximumItemsPerSection);
        else
            AppendSummary(output, result, payload, options.MaximumItemsPerSection);

        if (result.Freshness is not null) AppendFreshness(output, result.Freshness);
        AppendNext(output, result.NextActions);
        return output.ToString().TrimEnd();
    }

    private static void AppendSummary(StringBuilder output, AnalysisResult result, DeadlockPayload payload, int requestedMaximum)
    {
        var maximum = requestedMaximum;
        var own = OwnSequence(result, payload);
        output.Append("潛在 Deadlock 風險  ").AppendLine(payload.HighRisk.Count > 0 ? "高" : "未發現");
        if (own is not null) AppendCompactOrder(output, "寫入取得順序", own, maximum);

        if (payload.HighRisk.Count > 0)
        {
            output.AppendLine().AppendLine("高風險衝突");
            foreach (var conflict in payload.HighRisk.Take(maximum))
            {
                output.Append("  衝突程序  ").AppendLine(Display(conflict.OtherProcedureCanonicalId));
                foreach (var pair in conflict.InvertedPairs.Take(maximum))
                {
                    output.Append("    ").Append(Display(conflict.LeftSequence.ProcedureCanonicalId)).AppendLine();
                    output.Append("      ").Append(Display(pair.FirstResourceCanonicalId)).Append(" → ").AppendLine(Display(pair.SecondResourceCanonicalId));
                    output.Append("    ").Append(Display(conflict.RightSequence.ProcedureCanonicalId)).AppendLine();
                    output.Append("      ").Append(Display(pair.SecondResourceCanonicalId)).Append(" → ").AppendLine(Display(pair.FirstResourceCanonicalId));
                }
            }
            if (payload.HighRisk.Count > maximum) output.Append("  ... 尚有 ").Append(payload.HighRisk.Count - maximum).AppendLine(" 筆");
        }

        output.AppendLine().AppendLine("摘要");
        output.Append("  高風險衝突        ").AppendLine(payload.HighRisk.Count.ToString());
        output.Append("  共用寫入程序      ").AppendLine(payload.SharedWrite.Count.ToString());
    }

    private static void AppendShared(StringBuilder output, DeadlockPayload payload, int requestedMaximum)
    {
        var maximum = requestedMaximum;
        output.AppendLine("共用寫入資源");
        output.AppendLine("  下列程序會寫入相同資源，但目前未發現反向取得順序；這不代表 Deadlock 風險。");

        var groups = payload.SharedWrite
            .SelectMany(conflict => conflict.SharedResourceCanonicalIds.Select(resource => (Resource: resource, Procedure: conflict.OtherProcedureCanonicalId)))
            .GroupBy(item => item.Resource, StringComparer.OrdinalIgnoreCase)
            .OrderBy(group => Display(group.Key), StringComparer.OrdinalIgnoreCase)
            .Take(maximum);
        foreach (var group in groups)
        {
            output.AppendLine().Append("  ").AppendLine(Display(group.Key));
            var procedures = group.Select(item => item.Procedure).Distinct(StringComparer.OrdinalIgnoreCase).Take(maximum).ToArray();
            foreach (var procedure in procedures) output.Append("    ").AppendLine(Display(procedure));
        }
    }

    private static void AppendDetails(StringBuilder output, AnalysisResult result, DeadlockPayload payload, int requestedMaximum)
    {
        var maximum = requestedMaximum;
        if (payload.HighRisk.Count == 0)
        {
            output.AppendLine("未發現反向取得順序，因此沒有高風險衝突證據。");
            return;
        }

        var number = 0;
        foreach (var conflict in payload.HighRisk.Take(maximum))
        {
            output.AppendLine().Append("衝突 #").AppendLine((++number).ToString());
            AppendDetailedSequence(output, conflict.LeftSequence, maximum);
            AppendDetailedSequence(output, conflict.RightSequence, maximum);
            output.AppendLine("  反向取得順序");
            foreach (var pair in conflict.InvertedPairs.Take(maximum))
                output.Append("    ").Append(Display(pair.FirstResourceCanonicalId)).Append(" ↔ ").AppendLine(Display(pair.SecondResourceCanonicalId));
            output.AppendLine("  信心程度  高");
        }
        if (payload.HighRisk.Count > maximum) output.Append("... 尚有 ").Append(payload.HighRisk.Count - maximum).AppendLine(" 筆衝突");
    }

    private static void AppendDetailedSequence(StringBuilder output, AcquisitionSequence sequence, int maximum)
    {
        output.Append("  程序  ").AppendLine(Display(sequence.ProcedureCanonicalId));
        output.Append("  路徑  ").Append(sequence.PathId).Append("  交易範圍  ").AppendLine(sequence.TransactionScopeId?.ToString() ?? "無");
        foreach (var acquisition in sequence.Acquisitions.Take(maximum))
        {
            output.Append("    ").Append(Display(acquisition.ResourceCanonicalId)).Append("  ").Append(acquisition.Operation);
            if (acquisition.LockHints.Count > 0) output.Append("  Lock hints: ").Append(string.Join(", ", acquisition.LockHints));
            output.AppendLine();
            var location = acquisition.Evidence.Source is null ? null : acquisition.Evidence.Line is null
                ? acquisition.Evidence.Source : $"{acquisition.Evidence.Source}:{acquisition.Evidence.Line}";
            if (location is not null) output.Append("      來源  ").AppendLine(location);
            if (!string.IsNullOrWhiteSpace(acquisition.Evidence.Detail)) output.Append("      證據  ").AppendLine(acquisition.Evidence.Detail);
        }
        if (sequence.Acquisitions.Count > maximum) output.Append("    ... 尚有 ").Append(sequence.Acquisitions.Count - maximum).AppendLine(" 筆");
    }

    private static AcquisitionSequence? OwnSequence(AnalysisResult result, DeadlockPayload payload)
    {
        var sequences = payload.HighRisk.Concat(payload.SharedWrite).SelectMany(conflict => new[] { conflict.LeftSequence, conflict.RightSequence });
        return sequences.FirstOrDefault(sequence => Equal(sequence.ProcedureCanonicalId, result.Subject?.CanonicalId))
            ?? sequences.FirstOrDefault(sequence => Equal(Display(sequence.ProcedureCanonicalId), result.Subject?.QualifiedName));
    }

    private static void AppendCompactOrder(StringBuilder output, string label, AcquisitionSequence sequence, int maximum)
    {
        output.AppendLine().AppendLine(label);
        foreach (var acquisition in sequence.Acquisitions.Take(maximum)) output.Append("  ").AppendLine(Display(acquisition.ResourceCanonicalId));
        if (sequence.Acquisitions.Count > maximum) output.Append("  ... 尚有 ").Append(sequence.Acquisitions.Count - maximum).AppendLine(" 筆");
    }

    private static void AppendHeading(StringBuilder output, AnalysisResult result)
    {
        if (result.Subject is null) return;
        output.AppendLine(result.Subject.Name);
        if (!Equal(result.Subject.Name, result.Subject.QualifiedName)) output.AppendLine(result.Subject.QualifiedName);
        output.AppendLine();
    }

    private static void AppendFreshness(StringBuilder output, AnalysisFreshness value)
    {
        output.AppendLine().Append("資料新鮮度  ").Append(value.Status switch { FreshnessStatus.Current => "目前", FreshnessStatus.Refreshed => "已更新", _ => "更新失敗" });
        if (value.IsStale) output.Append("（使用既有索引）");
        if (value.ObservedAtUtc is not null) output.Append("  時間 ").Append(value.ObservedAtUtc.Value.ToLocalTime().ToString("yyyy-MM-dd HH:mm:ss zzz"));
        output.Append("  檢查 ").Append(value.Counters.Examined).AppendLine(" 項");
    }

    private static void AppendNext(StringBuilder output, IReadOnlyList<NextAction> actions)
    {
        if (actions.Count == 0) return;
        output.AppendLine().AppendLine("下一步 Next");
        foreach (var action in actions) output.Append("  ").Append(action.Command).Append(' ').AppendLine(string.Join(' ', action.Arguments));
    }

    private static string Display(string canonical)
    {
        var parts = canonical.Split('|');
        return parts.Length >= 5 ? string.Join('.', parts.Skip(2).Take(3).Where(value => value.Length > 0)) : canonical;
    }

    private static bool Equal(string? left, string? right) => string.Equals(left, right, StringComparison.OrdinalIgnoreCase);
}
