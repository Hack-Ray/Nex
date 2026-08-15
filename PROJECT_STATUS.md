# XScanner MVP Project Status

更新日期：2026-08-15  
角色：PM / scope 與驗收控管  
規格基準：`XScanner MVP 系統設計規格書與驗證／驗收計畫 v1.0`  
唯讀參考：`C:\Work\FB_Project\FB_EOS`（所有讀取須明確使用 UTF-8；禁止修改）

## 1. 專案邊界與交付位置

- 產品程式：`C:\SideProject\XScanner`
- 驗收測試程式與結果：`C:\SideProject\XScannerTests`
- 暫時工具／中間檔：`C:\SideProject\temp\<功能分類>`
- FB_EOS 僅可唯讀參考，不得產生 `.xscanner`、build output、測試檔或任何修改。
- MVP 僅做 static analysis；不執行被分析程式的 business logic 或 stored procedure。
- 產品原則：Correctness > Coverage；無可靠證據時輸出 Partial / Unresolved，不猜測 dependency。

## 2. 當前基線（2026-08-15 重新盤點）

| 項目 | 狀態 | 證據／缺口 |
|---|---|---|
| Phase 0 FB_EOS DB invocation spike | DONE | `technical-spike/FB_EOS_DB_Invocation_Technical_Spike.md`；1,231 `.cs`、115 `.csproj`、25 `.sln` |
| Product solution / build | VERIFIED | 六個 project 的 fresh Release build 已通過，0 errors；須在最終 runner 鎖定 Release product binaries |
| P1 skeleton / init / profile | PARTIAL | `init`、向上 root discovery、單 profile 多 DB config、Windows DPAPI credential 已實作；query scope、ignore/generated policy 與自動化安全測試未完成 |
| P2 domain / SQL analyzer | SUBSTANTIALLY IMPLEMENTED | object identity、provider/type/status/confidence、Dependency/Operation、ScriptDom D1-D5、transaction/branch/dynamic diagnostic 已存在；D6 view expansion、可解析 dynamic SQL、完整 lock/metadata 邊界尚缺 |
| P3 Roslyn vertical slice | PARTIAL / HIGH VALUE | SemanticModel + UniDBClient 三 sink + 保守 legacy fallback + literal/local/reassign/concat/interpolation 已存在；UTF-8 唯讀抽樣 5 個 FB_EOS 模組辨識 86 commands，但尚缺人工 expected-vs-actual 與 legacy project/x86 fallback 證據 |
| P4 SQL Server metadata scanner | VERIFIED ON Test_DB | 已實測 9 objects / 6 SP / 1 view；跨 database ambiguity、provider isolation 與 credential failure preservation acceptance 已通過 |
| P5 persistent index | VERIFIED | scan/query 與 source replace/delete 已接線；Test_DB SP ALTER/DROP 與 C# F1–F3 已通過 |
| P6 table/cs query + reporting | VERIFIED ON Test_DB | Feature 1/2、view transitive 與 ambiguity negative coverage 已通過；仍需補完整 scope/status semantics |
| P7 coverage / diagnose | NOT IMPLEMENTED | ADO.NET、server wrappers、one-level propagation、diagnostic aggregation 與 real-project coverage 尚缺 |
| P8 deadlock | VERIFIED ON Test_DB | CLI/index reversed-order flow已通過；negative/branch/provider core tests存在，仍補 missing-SP exit/status semantics |
| Acceptance harness | VERIFIED GREEN | clean agent fresh run `20260815T073800Z`：41 passed / 0 failed / 0 skipped；Release build 0 errors |
| SQL Server integration environment | AVAILABLE | Test_DB 已用於真實 metadata、Feature 1/2/view/deadlock、SP ALTER/DROP驗收 |
| Clean-context final validation | FAIL ON SPEC COMPLETENESS | `FINAL_CLEAN_VALIDATION_3.md`：build 0 errors、41/41 tests；仍缺 FB_EOS 5 tables / 5–10 SP 人工 ground truth及 legacy `.sln/.csproj` / x86 fallback 證據 |

狀態定義：`NOT STARTED`、`PARTIAL`、`IMPLEMENTED/UNVERIFIED`、`VERIFIED`、`BLOCKED`、`DONE`。只有存在當前版本、可重現證據才可標記 `VERIFIED/DONE`。

### 2.1 最高優先整合項

1. **建立 scan orchestration vertical slice**：enumerate C# → fingerprint/change detection → CSharpAnalyzer → ScriptDomSqlAnalyzer → source-scoped SQLite replace/delete。這是目前已有模組成為產品的最短路徑。
2. **建立 index read/query API 與 `QueryEngine`**：完成 Table → C#/SP、C# → SP → Table → SP；接上 `table` / `cs` CLI 與 scope filtering。這是完整 MVP 最大功能缺口，也是現有 contract test 的明確失敗點。
3. **跑 fresh Release build + acceptance**：方案 1 已解除環境阻礙，先修到現有 deterministic tests 全綠並保存新結果；同步更新測試 README/EXPECTED_PRODUCT_API，不能沿用「SDK 未安裝」描述。
4. **SQL metadata scanner**：取得 table/view/SP definition 與 identity/modify_date，提供 SP operation、view expansion、ALTER/DROP incremental 的真實來源。
5. **CLI deadlock 接線與 real-project gate**：從 index 讀 operations 執行 core analyzer；之後以 UTF-8 唯讀方式在 FB_EOS 選 ground truth 驗證三 sink與 coverage。

### 2.2 相對完整 MVP 的關鍵缺口

- `scan`、`scan --full` 尚未實作；目前 CLI 明確回傳「not yet configured」。
- `table`、`cs`、`deadlock`、`diagnose` 尚未連到任何 index/query service。
- 缺 `QueryEngine` 與 SQLite read model，Feature 1 / 2 尚無產品行為。
- 缺 SQL Server metadata scanner、object name ambiguity、view dependency、SP definition lifecycle。
- incremental 元件存在但沒有 end-to-end Added/Modified/Deleted/ALTER/DROP workflow。
- Roslyn 尚未做 project/solution loader 與 FB_EOS representative semantic validation；現有 analyzer主要是單檔 compilation。
- ADO.NET、FB_EOS server wrappers、DTO/CommandText flow、caller depth 1 與完整 diagnostics coverage 未實作。
- 現有 acceptance results 都是方案 1 前的環境失敗，尚無當前版本 pass/fail 基線。
- 尚無 SQL metadata integration environment 與最後 clean-context validation。

### 2.3 最新驗收狀態（權威狀態；取代 2.1/2.2 的舊缺口描述）

前次 clean-context 報告的 `FAIL/BLOCKED` 判定已被後續開發與 Test_DB 實測部分解除。以下為目前應採用的 PM 基線：

| 能力 | 最新判定 | 證據／限制 |
|---|---|---|
| Product Release build | PASS | clean validation 已以 .NET SDK 8.0.424 完成 Release build，0 errors；NU1900 僅為離線 vulnerability metadata warning |
| Component acceptance | PASS | clean validation 曾達 29/29；後續增加 Feature、incremental、view/metadata regression tests |
| SQL Server metadata | PASS (Test_DB) | 真實 `Test_DB` 已掃描 9 objects：6 stored procedures、1 view（其餘為 tables），證明 catalog/definition scanner 可連線與建索引 |
| Feature 1 `table` | PASS (Test_DB) | 已驗證 Table → direct C# / SP / calling C# 關係輸出 |
| Feature 2 `cs` | PASS (Test_DB) | 已驗證 C# → SP → Table → related SP 展開 |
| View transitive | PASS (Test_DB + regression) | 已驗證 SP → View → Table transitive；`Create_view_AST_produces_View_to_Table_dependency` regression 已加入 |
| Feature 3 deadlock | PASS (Test_DB) | 已驗證 indexed SP reversed write-order potential deadlock 流程；core negative/branch/provider tests 亦存在 |
| SQL incremental F4/F5 | PASS (Test_DB) | 已驗證 stored procedure ALTER 更新與 DROP 移除，不殘留舊 dependency |
| C# incremental F1–F3 | VERIFIED | `CliIncrementalAcceptanceTests` 已存在；最新 `20260815T073021Z` 為 37 pass / 0 fail，包含 Modified/Added/Deleted end-to-end |
| Object identity / ambiguity | IMPLEMENTED；coverage gap | `ObjectNameResolver` 與 CLI ambiguity output 已存在；仍建議增加兩 database 同名 object 的 Test_DB acceptance |
| FB_EOS legacy/ground truth | NOT ACCEPTED | 尚缺 legacy `.sln/.csproj` / x86 reference 的代表性 semantic proof，以及規格要求 5 tables、5 C# modules、5–10 SP 人工 ground truth 比對 |
| Final clean validation | MUST RE-RUN | 既有 `FINAL_CLEAN_VALIDATION.md` 是修正前 FAIL 報告；完成 FB_EOS evidence 與最新 suite 全綠後，須由全新無上下文 agent 再驗一次 |

### 2.4 現在仍缺的工作

可在不增加產品 scope 下收斂：

1. 已完成：F1–F3 assertion 收斂並取得 `20260815T073021Z` 全套 0 failed evidence。
2. 增加或保存 Feature 1/2、view transitive、deadlock、SP ALTER/DROP 的 Test_DB 命令、輸入、預期、實際與 timestamp；目前 PM 得知已通過，但最終交付必須有可重現報告。
3. 補 Test_DB 跨 database 同名 object ambiguity、SQLite/SQL Server query isolation、credential plaintext negative、scope wording/exit-code tests。
4. 以 UTF-8 唯讀掃描 FB_EOS，完成至少 5 tables、5 C# modules、5–10 SP 的人工 ground truth 對照與 sink coverage 統計。
5. 驗證 legacy solution/project loading、missing/x86 `CoClientLib.dll` 時 partial semantic + diagnostic，不得只依 synthetic single-file tests。
6. 更新 `XScannerTests/README.md`、`EXPECTED_PRODUCT_API.md` 與 clean-validation 報告中已過時的「SDK/API/SQL Server 缺失」描述。

可能仍缺的測試覆蓋（不能由現有 PASS 自動推定）：

- `init` 重複執行、向上 root discovery、single profile/multi-database interactive config。
- credential 不進 config/log，DPAPI read/write negative/security case。
- `scan --full` recovery、C# Added/Modified/Deleted 的真正 end-to-end stale cleanup。
- 跨 database/schema ambiguity choice list及 qualified-name resolution。
- `NotFound/NotScanned/DefinitionUnavailable` CLI status 與非零 exit-code contract。
- ADO.NET CommandText/CommandType、FB_EOS server wrappers S1–S4、一層 caller propagation。
- `UPDLOCK/HOLDLOCK`、deadlock no-operation/missing SP error semantics。
- generated source/ignore policy與 current-directory C# scope不影響 SQL scope。

### 2.5 最終交付門檻

只有以下全部成立，PM 才可建議宣告 MVP accepted：

- [ ] Product fresh Release build 0 errors，且 acceptance runner 明確使用同一批 Release product binaries。
- [ ] 最新全套 deterministic / CLI tests 0 failed、0 unexpected skipped，結果保存於 `XScannerTests/acceptance-results`。
- [x] Test_DB metadata 已驗證 9 objects / 6 SP / 1 view。
- [x] Test_DB Feature 1、Feature 2、view transitive、deadlock、SP ALTER/DROP 已通過。
- [ ] Test_DB ambiguity / identity 與必要 error/status negative cases有 evidence。
- [ ] C# F1–F3 最新 acceptance 全綠，沒有 stale dependency。
- [ ] FB_EOS 5 tables、5 C# modules、5–10 SP ground truth 比對完成並記錄 Exact/Partial/Unresolved/ParseFailed/DefinitionUnavailable。
- [ ] FB_EOS legacy loading / x86 missing-reference fallback 有代表性 semantic evidence，且 FB_EOS 仍無任何修改或 `.xscanner`。
- [ ] README、限制、credential、安全、CLI/status semantics 與測試 evidence一致，無舊版矛盾敘述。
- [ ] 全新、無上下文 clean agent 依凍結規格重跑並判定 PASS；舊 `FINAL_CLEAN_VALIDATION.md` 不可直接當最終通過證明。

## 3. Phase / Backlog

### P1 — Project skeleton 與安全設定（PARTIAL）

- [x] 建立 `XScanner.sln` 與 `XScanner.Cli/Core/CSharp/Sql/Storage/Reporting`。
- [x] `xscanner init` 建立 `.xscanner/config.json` 與 project-root discovery。
- [ ] current working directory 決定 C# query scope；SQL scope 仍由 profile databases 決定。
- [ ] SQL profile 已支援單一 server、多 database；ambiguous identity 尚缺。
- [x] credential 使用 Windows DPAPI，config 不保存 password。
- [ ] ignore `bin/obj/packages/.git/.vs`；generated source 有獨立 policy。
- [ ] 測試：init、root discovery、multi-database config、credential leakage negative case。

Gate：config schema、安全測試及 root/scope 測試全部通過。

### P2 — Domain model 與 T-SQL analyzer（SUBSTANTIALLY IMPLEMENTED）

- [x] 建立含 Provider/Server/Database/Schema/ObjectName 的 object identity。
- [x] 區分 PermanentTable/View/TemporaryTable/TableVariable/SP/Function/Synonym/Unknown 的 domain model。
- [x] Dependency 與 ordered SqlOperation 分離，保存 source location、transaction/path、lock hint、confidence、ProducedBySourceId。
- [x] 以 ScriptDom 分析 SELECT/INSERT/UPDATE/DELETE/MERGE/EXECUTE 基本案例。
- [ ] dynamic SQL 可解則遞迴分析；不可解則 DynamicSql + Unresolved。
- [ ] View → Table transitive expansion；SP → SP → Table 預設不視為直接 table dependency。
- [x] parser failure 回傳 diagnostic/result，不直接 throw 中止。
- [ ] 測試 D1–D6、dynamic SQL、parse failure。

Gate：所有明確 SQL fixtures 100% 正確，temp/table variable 不得誤連 permanent object。

### P3 — Roslyn vertical slice（PARTIAL）

- [x] Roslyn SyntaxTree + SemanticModel；主要路徑不是 method-name-only。
- [x] 識別 `CheckOne.ClientLib.UniDBClient.GetDataTable/GetDataSet/ExecuteSQL` arg0 RawSql，並有受限 legacy fallback。
- [ ] StringValueResolver：literal、verbatim、const、static readonly initializer、local assignment/reassignment、concat、simple interpolation。
- [ ] Exact/Partial/Unresolved command confidence 與 dependency confidence 分離。
- [x] 同名非 DB method negative fixture 已建立；須以 fresh acceptance 證明通過。
- [ ] legacy `.sln/.csproj` 可部分載入；missing/x86 DLL 時產 diagnostic 而不 crash。
- [ ] 第一條完整鏈：C# → sink → command → SQL AST → SP/Table。

Gate：B、C1–C6 全過，並在代表性 FB_EOS source 取得 invocation/type/symbol/args/location；若 symbol 不完整，fallback 必須保守且有 diagnostic。

### P4 — SQL Server scanner

- [ ] profile connection 與多 database enumeration。
- [ ] 擷取 table/view/SP definition、schema、database、object id、modify_date。
- [ ] 同名 object resolution：唯一自動 resolve，多筆回報 Ambiguous。
- [ ] Provider 隔離；SQLite 不得連到 SQL Server 同名 table，也不參與 SQL Server SP/deadlock。
- [ ] Database metadata 驗證 E。

Gate：可在隔離測試 DB 重現跨 database identity 與 ambiguity；credential 無落盤。

### P5 — Persistent index 與 incremental synchronization（PARTIAL）

- [x] SQLite `.xscanner/index.db` 基礎 storage 與獨立 project。
- [ ] Sources/Fingerprints/Dependencies/Operations/Diagnostics 已有；DatabaseObjects/SP/Views lifecycle API 尚缺。
- [ ] full scan 與 `scan --full` recovery。
- [ ] query 前自動偵測 Added/Modified/Deleted。
- [x] source-scoped replace transaction：刪除舊產物 → 寫入新結果 → commit。
- [ ] SQL CREATE/ALTER/DROP 同步。
- [ ] 測試 F1–F5，確認沒有 stale dependency。

Gate：F1–F5 全過，故障回滾不破壞既有 index。

### P6 — Query feature 1 / 2 與 reporting

- [ ] `xscanner table <TableName>`：Table → direct C#、direct SP、SP calling C#。
- [ ] `xscanner cs <CsFile>`：C# → SP → Table → all direct SP；另含 C# direct RawSql table。
- [ ] query scope 與「尚未在目前 Scope 發現」措辭正確。
- [ ] `Analyzed/NotFound/Unresolved/NotScanned/ParseFailed/DefinitionUnavailable` 可區分。
- [ ] console tree 與 source location 穩定、可 snapshot 驗證。
- [ ] Feature 1、Feature 2 acceptance fixtures 全過。

Gate：規格第 52、53 節輸出關係完整，無跨 scope / provider 錯連。

### P7 — Analyzer coverage expansion

- [ ] ADO.NET SqlCommand/DbCommand、CommandText、ExecuteReader/NonQuery/Scalar、SqlDataAdapter。
- [ ] CommandType.Text 預設；只有 StoredProcedure 才把 CommandText 當純 SP name。
- [ ] FB_EOS wrappers S1–S4 依 containing type + overload + argument index 判定。
- [ ] `string.Format`、object/field/property/constructor assignment、一層 caller propagation（MaxCallerDepth=1）。
- [ ] `diagnose` / `diagnose sinks` 統計 matched/exact/partial/unresolved/parse failed/definition unavailable。
- [ ] Real-project ground truth：至少 5 tables、5 C# modules、5–10 SP。

Gate：主要 UniDBClient patterns 可實際分析；coverage 缺口皆形成 diagnostics，而非猜測。

### P8 — Potential deadlock analysis（CORE IMPLEMENTED / CLI GAP）

- [ ] core/reporter 使用 Potential Deadlock 名稱；CLI command 尚未接線。
- [x] core 只以 SQL Server permanent shared resources 比較 write-like acquisition order。
- [x] ScriptDom/core 依 explicit transaction scope 建立 sequence；須 fresh tests 驗證。
- [x] IF/ELSE 保存 path id，不直接 flatten；須 fresh tests 驗證。
- [x] reversed order = HIGH；相同順序僅 SharedResources；須 fresh tests 驗證。
- [ ] 支援明確 UPDLOCK/HOLDLOCK metadata。
- [ ] Feature 3 high/negative/branch cases 全過。

Gate：規格第 54–56 節通過，輸出包含 shared resources、sequence 與 reason。

### P9 — 收斂、真實專案驗證與交付

- [ ] 產品測試全過且保存 log/result 至 `XScannerTests`。
- [ ] Full scan / incremental / error isolation / CLI acceptance 可重現。
- [ ] FB_EOS 只讀 ground truth 比對完成；記錄 exact/partial/unresolved coverage。
- [ ] README：安裝、命令、credential、安全、限制、status semantics。
- [ ] 已知限制與 V2 backlog 明確，不擴張 MVP。
- [ ] 無上下文 clean agent 依規格與 fresh checkout/artifacts 執行最終驗收。

Gate：第 63 節 DoD 全部有證據；clean agent 無重大缺口。

## 4. MVP Definition of Done 追蹤

- [ ] 初始化 XScanner Project。
- [ ] 建立 SQL Profile；單 profile 多 database。
- [ ] credential 不明文保存。
- [ ] Full scan C# 與 SQL Server metadata。
- [ ] Roslyn SemanticModel 精確識別 UniDBClient 三大 sink。
- [ ] 解析 literal/local/concat 等主要 command pattern。
- [ ] Raw SQL 統一交由 ScriptDom。
- [ ] 建立 SP/Table、SP/SP、C#/SP、C#/Table dependency。
- [ ] 區分 SQL Server / SQLite provider。
- [ ] 保存 Exact / Partial / Unresolved 與完整 analysis status。
- [ ] Persistent SQLite index。
- [ ] Added / Modified / Deleted 與 SP Alter / Drop 正確。
- [ ] `xscanner table` acceptance 通過。
- [ ] `xscanner cs` acceptance 通過。
- [ ] `xscanner deadlock` reversed write-order 通過。
- [ ] 相同順序不誤判 HIGH；branch 不 flatten。
- [ ] Dynamic SQL unresolved 正確。
- [ ] 單一 parse failure 不拖垮 scan。
- [ ] FB_EOS ground truth 比對成功。
- [ ] 所有測試結果可從 `XScannerTests` 重現。
- [ ] clean-context final validation 通過。

## 5. 風險與控制

| 風險 | 等級 | 控制／決策 |
|---|---|---|
| .NET SDK / restore reproducibility | Low | 方案 1 與 SDK 8.0.424 已可 build/test；保留 process-scoped DOTNET/NuGet paths，並確保 acceptance 不混用 Debug product binaries |
| NuGet restore 可能受網路限制 | High | 鎖定 package/version，保留 restore log；需要外網時由主 agent取得使用者授權 |
| Legacy project / x86 CoClientLib semantic resolution | High | 使用 Roslyn partial compilation + diagnostic；不可退化為無限制 method-name match |
| Test_DB 與 production-like coverage 差距 | Medium | Test_DB 已完成 metadata/Feature/ALTER/DROP 實測；仍補跨 DB ambiguity、negative cases與可重現 evidence，不把單一 DB pass 外推成所有環境通過 |
| 多 agent 同時修改同檔衝突 | High | 依 project/namespace 分 owner；共用 contracts 先凍結，由整合 owner 單點修改 |
| FB_EOS 意外污染 | Critical | 所有命令指定輸出於 SideProject；不得在 FB_EOS 執行 init/build/test；讀檔指定 UTF-8；最終以 git/status 或檔案監測核對 |
| False positive 破壞 correctness | Critical | symbol/type + provider + identity 三重約束；不確定即 Unresolved；negative fixtures 必做 |
| Deadlock scope 膨脹 | Medium | 僅 potential reversed write order + explicit transaction/path；runtime/index/key/page/C# transaction 留 V2 |
| 無上下文驗證太早啟動 | Medium | 必須待一般測試與文件收斂後才啟動，且不得繼承開發對話 |

## 6. 建議分工與整合順序

當前實際併發槽位若為 4（含主 agent），建議保持 1 PM + 3 delivery lane：

1. PM：規格 traceability、介面凍結、狀態與 acceptance evidence，不跨 lane 大量寫碼。
2. Product foundation owner：Core + CLI + config/profile/root/scope，先凍結 domain contracts。
3. Analyzer owner：Sql/ScriptDom，再接 CSharp/Roslyn vertical slice；優先打通 P2→P3 Gate。
4. Test/verification owner：`XScannerTests` fixtures、acceptance runner、expected output、環境偵測與結果格式。

整合次序：Domain contracts → SQL analyzer → C# vertical slice → index → query → incremental → coverage → deadlock。P1/P2/P3 的測試可並行；不得在核心 metadata 尚未穩定前分散做 deadlock UI。

若後續可用更多槽位，可再拆為：CLI/config、Core domain、SQL AST、Roslyn/sinks、String resolver、metadata scanner、storage/incremental、query/reporting、deadlock、test fixtures、FB_EOS ground truth、docs/release；每 lane 必須有互斥檔案 ownership。

## 7. 錯誤升級規則

- 同一阻礙／錯誤的第一次與第二次：保存命令、輸出、假設與修正嘗試。
- 第三次發生（即「超過 2 次」）：停止重複嘗試，由主 agent通知使用者並詢問處理方式。
- 不得用更換命令文字來重置同一 root cause 的計數。
- SDK 缺失目前視為已知單一環境阻礙；未實際重試前不累計成三次。

## 8. Evidence 規則

每個 Gate 至少保存：測試名稱、輸入 fixture、預期、實際、命令、環境、timestamp、pass/fail。測試結果放在 `C:\SideProject\XScannerTests`，且必須能區分：

- 靜態 review 通過
- compile 通過
- unit/integration/acceptance 通過
- 因 SDK / SQL Server / credential 缺失而未執行

不得將「檔案存在」、「程式碼看似完整」或「agent 宣稱完成」當作驗收通過。

## 9. 明確 V2 / Non-goals

完整 interprocedural data flow/CFG、任意深度 propagation、reflection、runtime-generated SQL/SP、linked server、多 server profile、完整 SQLite dependency query、C# 跨 SP transaction、execution plan/index/key/page lock、runtime deadlock detection、完整 lock simulator、AI agent analysis，全部記錄為 Unsupported/Unresolved，不納入 MVP。
