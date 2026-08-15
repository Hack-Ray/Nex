# FB_EOS C# DB Invocation Technical Spike

日期：2026-08-15  
來源（唯讀）：`C:\Work\FB_Project\FB_EOS`  
目的：在 XScanner 實作前，確認 C# 將 Stored Procedure 名稱或 SQL Command 送入資料庫的實際方式。

## 1. 結論摘要

FB_EOS 的主要模式不是 `ExecSP("SP_A")`。絕大多數 client code 使用 `CheckOne.ClientLib.UniDBClient`，把完整 T-SQL 放在第一個 argument；Stored Procedure 也通常寫成 `EXEC/EXECUTE proc ...` 後交給同一批 raw-SQL API。

優先規則是：

1. `UniDBClient.GetDataTable(sql, ...)`：RawSql，command 在 arg0。
2. `UniDBClient.ExecuteSQL(sql, ...)`：RawSql，command 在 arg0。
3. `UniDBClient.GetDataSet(sql, ...)`：RawSql，command 在 arg0。
4. 直接 `SqlCommand(commandText, connection)` / `CommandText = ...`：RawSql；只有 `CommandType.StoredProcedure` 時才把 command text 視為純 SP name。本次未找到 `CommandType.StoredProcedure`，實際專案以 `CommandType.Text` 或預設 Text 為主。
5. Server/Job 的自有 wrapper：`SqlTable`、`SqlExec`、`SqlQuery`、`SqlExecute`，command argument 位置依 method signature 而異。

因此 C# Analyzer 應先識別 DB sink，再把已解析的 command string 統一交給 T-SQL Analyzer。不要以 method 名稱中的 `SP` 判斷 Stored Procedure，也不要把 `GetDataTable` 固定分類成 SELECT；它的 arg0 可包含 `EXEC`，甚至任意 T-SQL。

## 2. 掃描範圍與方法

- 掃描 1,231 個 `.cs`、115 個 `.csproj`、25 個 `.sln`。
- 排除 `bin/**`、`obj/**`、`packages/**`、`.git/**`、`.vs/**` 的 source 搜尋；但額外唯讀檢查了專案引用的 `CoClientLib.dll` 路徑。
- 搜尋 `UniDBClient`、ADO.NET types、command properties，以及帶有 Exec/Execute/Query/GetData/SP 的 invocation。
- 對 client、repository、server/service、batch/job、demo/legacy sample 做人工上下文驗證。
- 數量是 lexical occurrence，用於優先級估算；可能包含註解或備份 `.cs`，最終 Analyzer 應由 Roslyn 排除 trivia/disabled code。

候選呼叫統計：

| Method | 出現次數 | 涉及檔案 | 判定 |
|---|---:|---:|---|
| `GetDataTable` | 1,377 | 215 | 主流 SQL sink；arg0 |
| `ExecuteSQL` | 993 | 180 | 主流 SQL sink；arg0 |
| `GetDataSet` | 35 | 17 | SQL sink；arg0 |
| `ExecuteNonQuery` | 65 | 18 | 執行 `DbCommand.CommandText` |
| `ExecuteReader` | 12 | 8 | 執行 `DbCommand.CommandText` |
| `ExecuteScalar` | 9 | 8 | 執行 `DbCommand.CommandText` |
| `SqlQuery` | 9 | 4 | 需依 declaring type / overload 判斷 |
| `SqlExec` | 5 | 1 | `QueryThread` 的 arg1；其他同名 private method 為 arg0 |
| `SqlTable` | 3 | 2 | `QueryThread` 的 arg1；service private method 為 arg0 |
| `SqlExecute` | 1 | 1 | API DTO 或 service wrapper，需依 signature 判斷 |

前三項合計 2,405 次，顯示 `UniDBClient` 是 Phase 1 必做規則。

## 3. 建議 DbInvocationRule

### Rule U1

```text
ContainingType: CheckOne.ClientLib.UniDBClient
Method: GetDataTable
Kind: RawSql
CommandArgumentIndex: 0
Parameters: optional DbParameter[] follows
Confidence: Exact sink; SQL/SP identity depends on string resolution + T-SQL parse
```

### Rule U2

```text
ContainingType: CheckOne.ClientLib.UniDBClient
Method: GetDataSet
Kind: RawSql
CommandArgumentIndex: 0
Parameters: optional DbParameter[] follows
Confidence: Exact sink; SQL/SP identity depends on string resolution + T-SQL parse
```

### Rule U3

```text
ContainingType: CheckOne.ClientLib.UniDBClient
Method: ExecuteSQL
Kind: RawSql
CommandArgumentIndex: 0
Parameters: optional DbParameter[] follows
Confidence: Exact sink; SQL/SP identity depends on string resolution + T-SQL parse
```

### Rule A1

```text
ContainingType: System.Data.SqlClient.SqlCommand (and compatible DbCommand)
Construction: new SqlCommand(commandText, connection)
Kind: RawSql by default
CommandArgumentIndex: 0
Override: if CommandType == StoredProcedure, Kind = StoredProcedure
```

### Rule A2

```text
ContainingType: System.Data.Common.DbCommand / SqlCommand
Property: CommandText
Kind: RawSql by default
CommandLocation: property value
Execution sinks: ExecuteReader / ExecuteNonQuery / ExecuteScalar / SqlDataAdapter command
Override: if CommandType == StoredProcedure, Kind = StoredProcedure
```

### Rule S1

```text
ContainingType: ESB_Service.QueryThread
Methods: GetDataSet / SqlTable / SqlExec
Kind: RawSql
CommandArgumentIndex: 1
ConnectionArgumentIndex: 0
```

### Rule S2

```text
ContainingType: FileTransferService.Service1
Methods: SqlQuery / SqlExecute
Kind: RawSql
CommandArgumentIndex: 1
ConnectionArgumentIndex: 0
```

### Rule S3

```text
ContainingType: SQLClient_Service.MainService (and IBS variant)
Methods: SqlTable / SqlExec
Kind: RawSql
CommandArgumentIndex: 0
ConnectionArgumentIndex: 1
Visibility: private, but still relevant when scanning implementation source
```

### Rule S4

```text
ContainingType: CoMain server client used by CoMainAPIService
Methods: SqlQuery / SqlExecute
Kind: RawSql
Command source: either arg0 DTO property SqlCmd, or direct arg0 string depending on overload
Status: semantic type metadata required; unresolved if DTO origin/property cannot be resolved
```

### Rule L1（分開建模）

```text
ContainingType: System.Data.SQLite.SQLiteCommand (and project clsSQLComm wrappers)
Kind: LocalSqliteSql
Command: constructor arg / CommandText / wrapper arg0
Scope: local SQLite, not configured SQL Server profile
```

SQLite 必須保留 dependency，但不可錯誤 resolve 到 SQL Server 同名 table，也不應直接參與 SQL Server SP/deadlock 分析。

## 4. 代表性 Samples

| # | 模組/類型 | 實際形式 | 分類 | 靜態解析 |
|---:|---|---|---|---|
| 1 | IBS WinForms | `coConns.GetDataTable(SQLString)` | UniDBClient RawSql arg0 | local/field 可追溯時 Exact |
| 2 | IBS WinForms | `coConns.GetDataTable(SQLString, Param.ToArray())` | UniDBClient RawSql arg0 | 同上；arg1 是 parameters |
| 3 | Repository | `_dbClient.GetDataTable(@"SELECT ...")` | Embedded SQL | literal Exact |
| 4 | Repository | `string sqlQuery = @"EXEC uspAllQuery"; _dbClient.GetDataTable(sqlQuery)` | SP encoded in T-SQL | local variable Exact，交 ScriptDom |
| 5 | Client | `dbClient.GetDataSet(Sqlstring, par.ToArray())` | UniDBClient RawSql arg0 | local/field 可追溯時 Exact |
| 6 | Client | `_dbClient.GetDataSet("select ..." + MainItemID + ...)` | dynamic RawSql | table 可部分推論；完整 text Unresolved/Inferred |
| 7 | Client | `coConns1.ExecuteSQL(SQLUpdate, Param.ToArray())` | UniDBClient RawSql arg0 | local/field 可追溯時 Exact |
| 8 | Client | `string SQLHistory = String.Format("exec [SP_...] ..."); ExecuteSQL(SQLHistory, ...)` | SP encoded in T-SQL | format args不影響 SP token時 Inferred/Exact |
| 9 | Server | `new SqlCommand(SqlCmd, conn); cmd.ExecuteReader()` | ADO.NET RawSql | parameter flow required |
| 10 | Server | `new SqlCommand(SqlCmd, connection); ExecuteNonQuery()` | ADO.NET RawSql | parameter flow required |
| 11 | Server | `CommandText = "exec [SP_GetComputerName] @col00", CommandType = Text` | SP encoded in Text | literal Exact via SQL parser |
| 12 | ESB job | `qt.SqlExec(ConnStringSet, SqlCmd, parameters)` | custom wrapper RawSql arg1 | local variable resolution |
| 13 | ESB job | `qt.SqlTable(conn, SqlCmd, parameters)` | custom wrapper RawSql arg1 | local variable resolution |
| 14 | File service | `SqlQuery(ConnStr, Sql + " @Col00", param)` | custom wrapper RawSql arg1 | concatenation may be Exact if operands resolve |
| 15 | API | `cmServer.SqlQuery(info, out ..., out err)` | DTO wrapper | resolve `info.SqlCmd`; otherwise Unresolved |
| 16 | API | `cmServer.SqlQuery(info.SqlCmd, info.ConnectionName, ...)` | wrapper RawSql arg0 | member flow resolution |
| 17 | SQLite helper | `SQLiteCommand { CommandText = SqlCmd, CommandType = Text }` | Local SQLite | separate database dialect/scope |
| 18 | Generated DataSet | `Adapter.InsertCommand.ExecuteNonQuery()` | generated command graph | lower priority / generated-code policy |

具體證據位置（行號以本次掃描版本為準）：

- `IBS_Client_Source\IBSC05021\Repositories\SqlRepository.cs:61,76`
- `EOS_Client_Source\EOSC00032\SqlRespository.cs:32-45`
- `IBS_Client_Source\IBS11020\StartForm.cs:72,142,351`
- `IBS_Client_Source\IBSC01086\Resources\Resources.cs:508,591,686,914`
- `IBS_Client_Source\IBSC01071\frmCaseContentView.cs:674,776,869`
- `Server_Source\SQLClient_Service\SQLClient_Service\SQLClient_Service\MainService.cs:373-381,426-437,468-479`
- `Server_Source\IBSSQLClient_Service\IBSSQLClient_Service\SQLClient_Service\MainService.cs:363-371,416-427`
- `Server_Source\ESB_Service\QueryThread.cs:67,94,143,174,208`
- `Server_Source\ESB_Service\SendESB.cs:192,206,221,234,258`
- `Server_Source\FileUploadService\FileUploadService_x64\FileUploadService\FileTransferService\Service1.cs:671,710,744,916`
- `Server_Source\CoMainAPIService\CoMainServerController.cs:561,610,663,732,797,862`

## 5. StringValueResolver 必要能力

依實際程式，MVP resolver 除原規格內容外，建議按以下順序實作：

1. literal / verbatim literal。
2. `const string`、`static readonly string`（initializer 可解析時）。
3. 同 method 內 simple local assignment / reassignment。
4. 字串 `+`、compile-time interpolation。
5. `string.Format`：format 與所有 arguments 可解析時 Exact；若 SP/table token 固定、只有 parameter value 動態，可輸出 Inferred dependency。
6. object initializer 與 property assignment（`CommandText`, DTO `SqlCmd`）。
7. method parameter 的一層 caller propagation，特別是 project-local wrapper。
8. field/property initializer 與 constructor assignment，常見於 `_GetCaseCmd` 類命名。

以下應明確標示 Unresolved，而非猜測：runtime DTO payload、config/file/network 取得的 SQL、由多分支反覆 append 的 command、動態 table/schema identifier、跨多層 helper 未追到來源。

## 6. Analyzer 設計影響

建議 pipeline：

```text
Invocation/Command object detection
  -> resolve command expression
  -> identify DB provider/scope (SQL Server vs SQLite)
  -> send text to the common SQL analyzer
  -> emit Call/Select/Insert/Update/Delete dependencies
  -> preserve Exact/Inferred/Unresolved and source location
```

重要事項：

- `GetDataTable` 不能被建模成「Table query only」，因為它也執行 `EXEC`。
- `ExecuteSQL` 不能被建模成「write only」，因為分類應由 SQL AST 決定。
- SP 名稱通常位於 arg0 SQL text 內，不是 arg0 本身就是 SP 名稱。
- `CommandType.StoredProcedure` 仍應作為通用規則支援，但在本次 source scan 是 0 次，不是 FB_EOS 主流。
- Method name-only 規則會誤判 `QueryData`、UI `SetQueryList` / `DoStartQuery`、report viewer `QueryData` 等非 sink。必須用 containing type / symbol 判斷。
- 同名 `GetDataTable` 同時存在 UniDBClient、SQL Server repository wrapper、SQLite helper；semantic model 是必要的。
- 應識別 generated `.Designer.cs` 並降低優先級或以獨立 policy 處理。

## 7. 建議實作優先級

P0：U1/U2/U3 + literal/local/field/basic concat resolver + T-SQL `EXEC` parsing。  
P1：ADO.NET command flow（A1/A2）與 project-local server wrappers（S1-S3）。  
P2：CoMain DTO/overload flow、`string.Format` partial resolution、generated DataSet command graph。  
P3：SQLite 獨立 provider index（若 XScanner 範圍要包含本機 DB）。

以 lexical occurrences 估算，P0 可覆蓋絕大多數顯式 DB sink；實際 dependency coverage 仍需在 Roslyn prototype 後用 Unresolved 診斷反推驗證。

## 8. 限制與待確認

- `UniDBClient` 定義位於外部 x86 `CoClientLib.dll`。目前 64-bit PowerShell 無法載入該 assembly 做 reflection；本報告以大量 call sites、csproj reference 與參數使用方式確定規則。正式開發可用 x86 metadata reader 或 `System.Reflection.Metadata` 直接讀 PE metadata 再核對 overload。
- 此次沒有連 DB，也沒有執行 SQL。
- occurrence 統計不是 Roslyn semantic count；備份檔與行尾註解可能被計入。
- 未建立完整 call graph，符合 Technical Spike 範圍。

## 9. Phase 0 驗收判定

已回答「FB_EOS 透過哪些 method/class/wrapper 把 SP name 或 SQL command 送進 DB」，並形成可直接轉為 `DbInvocationRule` 的清單。正式 CSharpAnalyzer 不應從規格範例的 `ExecSP` 起步，而應以 UniDBClient 三大 RawSql sink 為核心。
