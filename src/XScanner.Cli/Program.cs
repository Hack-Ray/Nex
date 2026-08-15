using XScanner.Cli;
using XScanner.Core.V2;
using XScanner.Reporting.V2;

return await XScannerProgram.RunAsync(args);

public static class XScannerProgram
{
    public static async Task<int> RunAsync(string[] args)
    {
        try
        {
            if (args.Length == 0) return Help();
            if (args[0].Equals("help", StringComparison.OrdinalIgnoreCase))
                return Help(args.Length > 1 ? args[1] : null);
            if (args.Length == 1 && args[0].Equals("--version", StringComparison.OrdinalIgnoreCase))
            {
                var version = typeof(XScannerProgram).Assembly.GetName().Version?.ToString(3) ?? "unknown";
                Console.WriteLine($"XScanner {version}");
                return 0;
            }
            var command = args[0].ToLowerInvariant();
            if (command == "init")
            {
                var selectedRoot = ProjectRoot.SelectInitializationRoot(Environment.CurrentDirectory, Console.In, Console.Out);
                var state = ProjectRoot.Initialize(selectedRoot);
                Console.WriteLine($"Initialized XScanner project: {state}");
                return 0;
            }

            var root = ProjectRoot.Find(Environment.CurrentDirectory);
            if (root is null)
            {
                if (args.Contains("--json", StringComparer.OrdinalIgnoreCase) && command is "table" or "sp" or "cs" or "deadlock" or "diagnose")
                {
                    var result = new AnalysisResult(AnalysisResultStatus.ConfigurationError, command,
                        string.Join(' ', args.Skip(1).Where(x => !x.StartsWith("--", StringComparison.Ordinal))), null,
                        Array.Empty<AnalysisFact>(), Array.Empty<AnalysisSection>(), Array.Empty<Evidence>(), Array.Empty<NextAction>(),
                        Diagnostics: new[] { new ResultDiagnostic("PROJECT_ROOT_NOT_FOUND", AnalysisDiagnosticSeverity.Error) });
                    Console.Out.WriteLine(new StableJsonRenderer().Render(result));
                    return (int)XScannerExitCode.ConfigurationError;
                }
                return Fail("No .xscanner project found. Run 'xscanner init'.", (int)XScannerExitCode.ConfigurationError);
            }

            if (command == "scan")
            {
                var result = await new ScanService().ScanCSharpAsync(root, args.Contains("--full"));
                Console.WriteLine($"C# scan complete. Added: {result.Added}, Modified: {result.Modified}, Deleted: {result.Deleted}");
                Console.WriteLine($"Commands: {result.Commands}, Exact: {result.Exact}, Partial: {result.Partial}, Unresolved: {result.Unresolved}, ParseFailed: {result.ParseFailed}");
                var sql = await new ScanService().ScanSqlServerAsync(root, args.Contains("--full"));
                if (ProjectRoot.Load(root).SqlProfile is not null) Console.WriteLine($"SQL metadata: {sql.Objects} objects, {sql.Procedures} procedures, {sql.Views} views, {sql.Failed} failed/unavailable.");
                foreach (var diagnostic in sql.Diagnostics) Console.WriteLine(diagnostic);
                return 0;
            }
            if (command is "table" or "sp" or "cs" or "deadlock" or "diagnose")
                return new V2CommandRunner().Run(root, command, args.Skip(1).ToArray());

            return command switch
            {
                "sql" when args.Length > 1 && args[1].Equals("add", StringComparison.OrdinalIgnoreCase) => AddProfile(root),
                _ => Help(command)
            };
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine(ex.ToString());
            return 1;
        }
    }

    private static int AddProfile(string root)
    {
        Console.Write("Profile Name: "); var name = Console.ReadLine()?.Trim() ?? "";
        Console.Write("Server: "); var server = Console.ReadLine()?.Trim() ?? "";
        Console.Write("Authentication [Windows/SQL]: "); var auth = Console.ReadLine()?.Trim() ?? "Windows";
        string? username = null;
        if (auth.Equals("SQL", StringComparison.OrdinalIgnoreCase)) { Console.Write("Username: "); username = Console.ReadLine()?.Trim(); }
        Console.Write("Password (not stored in project): "); var password = ReadPassword();
        var databases = new List<string>();
        while (true) { Console.Write("Database (blank to finish): "); var db = Console.ReadLine()?.Trim(); if (string.IsNullOrEmpty(db)) break; databases.Add(db); }
        if (string.IsNullOrWhiteSpace(name) || string.IsNullOrWhiteSpace(server) || databases.Count == 0) return Fail("Profile name, server and at least one database are required.");
        if (!string.IsNullOrEmpty(password)) CredentialStore.Save(name, password);
        ProjectRoot.Save(root, new(new(name, server, auth, username, databases)));
        Console.WriteLine($"Saved profile '{name}' with {databases.Count} database(s). Password is outside the project config.");
        return 0;
    }

    private static string ReadPassword()
    {
        var chars = new List<char>(); ConsoleKeyInfo key;
        while ((key = Console.ReadKey(true)).Key != ConsoleKey.Enter) if (key.Key == ConsoleKey.Backspace) { if (chars.Count > 0) chars.RemoveAt(chars.Count - 1); } else chars.Add(key.KeyChar);
        Console.WriteLine(); return new string(chars.ToArray());
    }

    private static int Help(string? command = null)
    {
        var text = command?.ToLowerInvariant() switch
        {
            "table" => """
用法：xscanner table <名稱> [--details] [--json]

找出使用指定資料表的預存程序與 C# 來源。

範例：
  xscanner table AccActual
  xscanner table DSI_EOSDocPS.dbo.AccActual
  xscanner table AccActual --details
  xscanner table AccActual --json

選項：
  --details      顯示下一層關係與證據
  --limit <N>    Human 每區最多顯示 N 筆（1–1000，預設 10）
  --all          Human 顯示全部結果
  --json         輸出完整 JSON，不套用 Human 顯示上限

名稱不唯一時會列出候選項目，請使用 database.schema.name 精確查詢。
""",
            "sp" => """
用法：xscanner sp <名稱> [--details] [--json]

查看預存程序讀寫的資料表、呼叫關係與 C# 呼叫端。

範例：
  xscanner sp SP_InsertToAccActual
  xscanner sp DSI_EOSDocPS.dbo.SP_InsertToAccActual
  xscanner sp SP_InsertToAccActual --details

選項：--details、--limit <N>、--all、--json（JSON 固定完整輸出）
""",
            "cs" => """
用法：xscanner cs <專案、模組、檔名或路徑> [--details] [--json]

查看 C# 來源直接讀取、寫入或呼叫的資料庫物件。

範例：
  xscanner cs EOSC01120
  xscanner cs AccActualRepository.cs
  xscanner cs EOSC01120 --details

選項：--details、--limit <N>、--all、--json（JSON 固定完整輸出）
""",
            "deadlock" => """
用法：xscanner deadlock <預存程序> [--details] [--shared] [--json]

檢查具有反向資源取得順序的潛在 deadlock；共用寫入不等於高風險。

  --details  顯示衝突順序與來源證據
  --shared   查看共用寫入資源的相關程序
  --limit N  Human 每區最多顯示 N 筆（1–1000）
  --all      Human 顯示全部結果
  --json     輸出完整 JSON
""",
            "diagnose" => """
用法：xscanner diagnose [--details] [--json]

只讀目前索引，顯示 XScanner 的分析健康度與主要未解析原因。

選項：--details、--limit <N>、--all、--json（JSON 固定完整輸出）
""",
            "init" => """
用法：xscanner init

在目前專案建立 .xscanner/config.json。
""",
            "scan" => """
用法：xscanner scan [--full]

增量更新索引；--full 會重新掃描完整範圍。
""",
            "sql" => """
用法：xscanner sql add

互動設定唯讀 SQL Server 連線；密碼存放於專案之外。
""",
            null or "" => """
XScanner

了解 C#、預存程序與資料表之間的相依關係。

你想查看什麼？

  table <名稱>       找出誰使用資料表
  sp <名稱>          查看預存程序
  cs <名稱>          查看 C# 專案或檔案
  deadlock <SP>      檢查潛在 deadlock
  diagnose           查看分析健康度

範例：
  xscanner table AccActual
  xscanner sp SP_InsertToAccActual
  xscanner cs EOSC01120
  xscanner deadlock SP_InsertToAccActual

更多說明：
  xscanner help <command>
""",
            _ => $"未知的指令：{command}\n\n執行 xscanner help 查看可用指令。"
        };
        Console.WriteLine(text);
        return 0;
    }
    private static int Fail(string message, int exitCode = 1) { Console.Error.WriteLine(message); return exitCode; }
}
