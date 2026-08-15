# XScanner MVP UX / Productization v2 — Project Status

更新日期：2026-08-15  
角色：PM（規格追蹤、Gate 與驗收證據控管）  
凍結規格：`XScanner MVP — Formal Specification / MVP UX Freeze v1.0`  
產品位置：`C:\SideProject\XScanner`  
測試與結果位置：`C:\SideProject\XScannerTests`

## 1. 不可跨越的安全邊界

- `C:\Work\FB_Project\FB_EOS`：只讀。不得由任何 agent 新增、修改或刪除檔案；不得在其中 build、產生測試 fixture 或工具檔案。
- `DSI_EOSDocPS`、`DSI_EOSUserManage`、`DSI_IBS_ImgPS`：可實際連線執行 scoped、唯讀 catalog `SELECT` 驗證；不得執行 SP、DML、DDL 或任何會改變 DB state 的命令。
- `Test_DB`：唯一可經使用者既有授權進行完整 CRUD／ALTER／DROP integration test 的資料庫；測試物件須使用明確 XScanner 前綴並可還原。
- v2 是 UX / Productization，不重寫已驗證的核心分析器。Correctness 優先；不可替使用者猜測 ambiguous entity。
- Phase 1–5 完成後先停 Gate，使用既有 FB_EOS 唯讀索引做 UX review；未經 review 不直接宣告 Phase 6–7 完成。
- 所有 query 必須先判斷自身所需 scope 是否最新，但不得因此執行 full scan：`cs` 只增量同步 C# query scope；`table`／`sp`／`deadlock` 只更新相關 SQL metadata／changed definitions；`diagnose` 只讀既有 index。
- **Frozen decision — diagnose**：`diagnose` 只讀目前 index；完全不得 scan、不得連 DB、不得修改 index。即使發現 stale/missing scope，也只能在結果中報告，不得自行 refresh。此裁決優先於任何先前的 diagnose incremental 設計。

## 2. 狀態定義

| 狀態 | 定義 |
|---|---|
| NOT STARTED | v2 尚無對應實作 |
| PARTIAL | 有可重用基線或部分行為，但未滿足凍結 AC |
| IMPLEMENTED / UNVERIFIED | 程式存在，尚無對應 v2 acceptance evidence |
| VERIFIED | 有當前版本、可重現測試證據 |
| BLOCKED | 缺必要授權、環境或決策，無法安全前進 |

任何 AC 只有在 `XScannerTests` 保存命令、fixture、expected、actual、環境與 timestamp 後，才能標為 VERIFIED。

## 3. AC-01～AC-40 Traceability Matrix

### 3.1 Phase 1–5 最新權威證據

| Evidence | 判定 | 結果 |
|---|---|---|
| Fresh Release build | PASS | 0 errors |
| Combined acceptance suite | PASS | 111 passed / 0 failed |
| Phase 6 JSON / Agent contract | PASS | schema 1.0 golden cases、machine-only JSON、exit mapping、`README_FOR_AGENT.md` present |
| Phase 7 distribution | PASS | fresh self-contained publish/checksum + 隔離 no-dotnet new-shell install/reinstall/init/uninstall smoke 全過 |
| FB_EOS Phase 1–5 UX review | PASS / UX FROZEN | 使用 FB_EOS index copy，offline、無 scan、無 DB connection；8 項 UX 決策已由使用者確認並完成 |
| DSI scoped read-only integration | PASS（三 DB） | `DSI_EOSDocPS`、`DSI_EOSUserManage`、`DSI_IBS_ImgPS` 全部 Analyzed；合計 1,384 objects、851 procedures、121 views、0 diagnostics |
| FB_EOS index immutability | PASS | validation 前後 SHA-256 均為 `19E0CDDA966ADB969ADF5399A562FC9353406F30FEA13C92FC950EE0A94CE573` |

Evidence：`C:\SideProject\XScannerTests\acceptance-results\V2_PHASE1_5_FB_EOS_UX_REVIEW.md`、`C:\SideProject\XScannerTests\acceptance-results\V2_DSI_SCOPED_READONLY_VALIDATION.md`、`C:\SideProject\XScannerTests\acceptance-results\v2-self-contained`。111/111 與 Release build 0 errors 為本輪整合權威結果；最終 clean validation 仍須保存獨立 fresh log。

| ID | 驗收摘要 | 基線狀態 | Phase | 目前證據／缺口 |
|---|---|---:|---:|---|
| AC-01 | 無 .NET 8 仍能執行 | VERIFIED | 7 | 隔離 shell `DOTNET=False`；corehost trace 使用 package-local hostfxr/coreclr |
| AC-02 | 新 shell 可直接 `xscanner --version` | VERIFIED | 7 | 隔離新 PowerShell 經安裝 PATH 直接輸出 XScanner 2.0.0 / exit 0 |
| AC-03 | 不需 `$dotnet/$xscanner/&` | VERIFIED | 7 | fresh apphost實跑只使用 `xscanner`；README/manual皆為 v2 direct command |
| AC-04 | 不影響既有 .NET | VERIFIED | 7 | user-level隔離 install/uninstall；無 system dotnet reference，project state preserved |
| AC-05 | child init 發現 probable parent | VERIFIED | 1/Root | v2 root tests included in 93/93 |
| AC-06 | ambiguous root 可選 parent/current | VERIFIED | Root | parent/current/default-parent tests included in 93/93 |
| AC-07 | parent config 存在不建 nested state | VERIFIED | Root | existing-root/nested-state tests included in 93/93 |
| AC-08 | table smart resolve | VERIFIED | 2 | common resolver tests + FB_EOS AccActual output |
| AC-09 | fully-qualified table deterministic | VERIFIED | 2 | fully-qualified priority test included in 93/93 |
| AC-10 | ambiguous entity 不猜測 | VERIFIED | 2 | real CLI discovery test：新增第二個同名 C# 後，不 full scan，re-resolve Ambiguous/exit 2 |
| AC-11 | ambiguity 提供可執行 refine | VERIFIED | 2/3 | structured candidate/refinement renderer tests included in 100/100 |
| AC-12 | `cs EOSC01120` 定位 module | VERIFIED | 2 | C# module resolver acceptance included in 93/93 |
| AC-13 | `cs EOSC01120 StartForm` 定位 file | VERIFIED | 2 | FB_EOS offline review resolved exact StartForm path |
| AC-14 | 完整 C# path 可用 | VERIFIED | 2 | full-path resolver test included in 93/93 |
| AC-15 | 正式 `sp <name>` | VERIFIED | 2/3 | command exists；FB_EOS SP summary produced |
| AC-16 | SP summary reads/writes/callers | VERIFIED | 3 | FB_EOS review: 14 reads、4 writes、caller summary |
| AC-17 | table default 不 dump complete graph | VERIFIED | 3 | FB_EOS output bounded to summary + primary procedures + Next |
| AC-18 | cs default 不展開 SP downstream | VERIFIED | 3 | FB_EOS output bounded to direct reads/writes/calls |
| AC-19 | `--details` 下一層 evidence | VERIFIED | 3/4 | deadlock details 已補 acquisition sequence、inverted pair、path/hints/evidence tests |
| AC-20 | Human output 有 Next actions | VERIFIED | 3 | all five FB_EOS review outputs contain Next |
| AC-21 | reversed acquisition 才 HIGH | VERIFIED | 4 | core + v2 deadlock tests; FB_EOS found one reversed-order HIGH |
| AC-22 | shared write 不標 HIGH | VERIFIED | 4 | shared-only negative tests included in 93/93 |
| AC-23 | pairwise inversion | VERIFIED | 4 | 三資源 pairwise inversion explicit acceptance 已補 |
| AC-24 | IF/ELSE 不 flatten | VERIFIED | 4 | path semantics tests included in 93/93 |
| AC-25 | TRY/CATCH 不串正常單一路徑 | VERIFIED | 4 | explicit TRY/CATCH path acceptance 已補 |
| AC-26 | temp object 不跨 SP | VERIFIED | 4 | temp isolation tests included in 93/93 |
| AC-27 | UPDLOCK/HOLDLOCK 保留 evidence | VERIFIED | 4 | storage round-trip/lock evidence tests included in 93/93 |
| AC-28 | 普通 SELECT 不直接 HIGH | VERIFIED | 4 | select negative test included in 93/93 |
| AC-29 | diagnose 分類 unresolved | VERIFIED | 5 | FB_EOS categories produced；Frozen read-only/no-refresh tests included in 93/93 |
| AC-30 | JSON 無 human decoration | VERIFIED | 6 | stable renderer golden asserts exact JSON document/no human decoration |
| AC-31 | JSON stable envelope | VERIFIED | 6 | schemaVersion/status/command/query/result exact envelope tests |
| AC-32 | frozen exit codes | VERIFIED | 6 | common typed mapper與 0–8 golden/CLI tests included in 111/111 |
| AC-33 | ambiguous JSON + exit 2 | VERIFIED | 6 | ambiguous golden payload + exit 2 verified |
| AC-34 | partial analysis 可辨識 | VERIFIED | 5/6 | Partial/7 is first-class in human/JSON and freshness tests |
| AC-35 | README_FOR_AGENT 完整 | VERIFIED | 6 | `README_FOR_AGENT.md` records grammar/search/schema/exits/partial/deadlock/security/root/examples |
| AC-36 | metadata scanner catalog SELECT only | VERIFIED | Security | DSI 三 DB 可作 real scoped catalog-read integration；不得有 EXEC/DML/DDL；v2 不得退化 |
| AC-37 | security audit 無 DB write/execute path | VERIFIED | Security | DSI real audit 必須零 DB mutation；CRUD/ALTER/DROP integration 僅 Test_DB |
| AC-38 | 現有 46 tests 不 regression | VERIFIED | All | combined suite 111/111，包含既有 baseline tests |
| AC-39 | 新 UX tests 全過 | VERIFIED | 1–7 | combined v2 suite 111/111，包含 JSON與distribution contract tests |
| AC-40 | self-contained clean-machine smoke | VERIFIED | 7 | fresh current-source package完成隔離 no-dotnet install/new-shell/version/init/reinstall/uninstall smoke |

最新統計：`VERIFIED = 40`、`PARTIAL = 0`、`NOT STARTED = 0`。AC Release Gate 40/40 PASS。

### 3.2 SA Gate Review — 權威判定

**Phase 1–5 Gate：VERIFIED PASS（SA third gate）。** Release build 0 errors、100/100、三 DSI 唯讀驗證、FB_EOS hash unchanged、diagnose 零副作用、real CLI C# discovery/out-of-scope unchanged 與 deadlock details human golden 均已閉環。

1. stale Ambiguous/NotFound freshness 與 refresh 後 re-resolve：已補。
2. missing-index/status exception routing 4/5/6/8：已補。
3. deadlock details sequences/pair/path/hints/evidence：已補。
4. AC-23 三資源與 AC-25 TRY/CATCH explicit tests：已補。
5. 三個 DSI DB scoped catalog-only validation：已補，合計 1,384/851/121/0。

最終 Release Gate：`PASS`。AC-01～AC-40 與 Phase 1～7 均為 VERIFIED，建議狀態為 `MVP UX / Productization Complete`。

已解除 blocker：C# unique/ambiguous name query 現已用 real CLI scoped discovery integration 證明可發現新增同名檔，refresh 後 re-resolve 為 Ambiguous/exit 2，且不執行 full scan。

已通過的 real discovery acceptance：

1. 初始 scope 僅 `ProjectA/StartForm.cs`，先建立 index。
2. 不執行 full scan，新增 `ProjectB/StartForm.cs`。
3. 執行真實 CLI `xscanner cs StartForm`。
4. scoped discovery 必須納入新檔，refresh 後 re-resolve 為 Ambiguous，process exit code = 2，並提供兩個 refine candidates。
5. instrumentation 證明沒有 full scan，且 scope 外不相關 source products 未被重建。

deadlock `--details` human golden 亦已通過，固定 sequence/pair/path/hints/evidence 的可讀格式。

PM 狀態：凍結 UX、Phase 6 schema/agent contract 與 Phase 7 distribution 均已完成。

## 4. Phase 1～7 控管

### Phase 1 — Query Model / Output Model（VERIFIED）

目標：建立 `EntityIdentity`、`EntityType`、`QueryRequest`、`QueryResolution`、`QueryCandidate`、`AnalysisResult`、`Evidence`、`NextAction`，並切開 analysis/rendering。

- [x] 凍結 immutable/public contracts 與 status vocabulary。
- [x] 明確 human level：Summary / Relationships / Evidence。
- [x] `HumanRenderer`、未來 `JsonRenderer` 只消費 result model，不直接查 index。
- [x] Query/renderer 不觸發 analyzer business logic。
- [x] contract unit tests 與 renderer boundary tests。

Gate P1：四種 resolution 狀態與 result sections 有 deterministic tests；CLI domain service 不回傳拼接後字串作唯一介面。

### Phase 2 — Smart Resolver（VERIFIED）

- [x] 單一 `ResolutionEngine` 實作 frozen priority 1–6。
- [x] Table/SP/C# adapters，不複製比對規則。
- [x] Exact fully-qualified、relative path、entity name、normalized、suffix、fuzzy suggestion。
- [x] ambiguous 只列 top candidates，不執行昂貴 graph analysis。
- [x] 支援 `cs <module>`、`cs <module> <file>`、完整 path。
- [x] 同名 table/SP、StartForm/Entry 大量 ambiguity fixtures。
- [x] resolution 與 freshness orchestration 分離；ambiguous/not-found 不得先做昂貴同步。
- [x] scoped refresh 完成後必須 re-resolve，禁止沿用 refresh 前的 candidate/identity 判定。

Gate P2：AC-08～15 對應 tests 全過；ambiguous/no match 有明確 result status，不猜第一筆。

### Phase 3 — Human UX（VERIFIED）

- [x] table/SP/CS summary 完全依凍結 layout semantics。
- [x] default 僅 Level 1；`--details` 才顯示 evidence/indirect relationships。
- [x] sections 有穩定 grouping/order，避免 unordered graph dump。
- [x] 每個成功/ambiguous/not-found 輸出提供適當 Next/Refine actions。
- [x] snapshot/golden human tests。

Gate P3：AC-16～20 全過；FB_EOS 既有索引的 default output 保持短而可操作。

### Query Scope Freshness Slice（REQUIRED；橫跨 Phase 2–5）

此 slice 是使用者新增的明確規格，不是 full scan 的別名。

- [x] `cs <query>`：先 resolve 唯一 module/file，再以 fingerprint 增量檢查該 C# scope；只處理 Added/Modified/Deleted，不掃描 scope 外的 C#。
- [x] `table <query>`：resolve 所需 identity 後，只檢查該 table 相關 database catalog metadata 與引用 definitions 的 freshness；不得掃描全部 C# 或所有 SQL definitions。
- [x] `sp <query>`：只檢查該 SP identity、definition modify state，以及產生 summary 所需的直接 related SQL definitions；不得 full metadata rebuild。
- [x] `deadlock <query>`：只檢查 query SP 與候選 shared-resource procedures 的 relevant operation definitions；不得藉 query 觸發全庫完整 scan。
- [x] `diagnose`：只讀當下 index snapshot；不得同步任何 scope、連線 SQL Server或改寫 index；stale/missing 只形成 health/diagnostic output。
- [x] DSI 三 DB 的 freshness SQL 仍只能是固定、parameterized catalog `SELECT`；不得執行 object definition、SP、DML、DDL。
- [x] DSI 可用於 real scoped freshness/catalog integration，但測試 fixture 不得在 DSI 建立；任何需要 CREATE/ALTER/DROP 或 data CRUD 的案例必須路由至 Test_DB。
- [x] freshness failure 必須回傳可辨識 Partial/Database unavailable/Scan-index error，並保留既有可用 index，不清空舊資料。
- [x] `scan --full` 保持使用者明確命令；任何 query path 不得間接呼叫 full scan。
- [x] refresh 後必須 re-resolve；stale snapshot 對外形成 Partial（exit 7），不可包裝成 current success。
- [x] NoMatch 只有在 query 所需的全部 scopes 都是 Current 時成立；否則應為 Partial/Unavailable，不得誤報不存在。
- [x] DB 無任何可用 snapshot 時回 Database unavailable（exit 6）；已有舊 snapshot 但 refresh 失敗時保留資料並回 Partial（exit 7）。
- [x] `table`／`sp` 的 C# freshness 只分析 Added/Modified caller scope；`deadlock` 不掃描 C#。

可驗收條件：

1. 在 scope 外修改 C# fixture 後執行 `cs <scope>`，scope 外 fingerprint/index 不變；scope 內 Added/Modified/Deleted 正確更新。
2. table/SP/deadlock query 的 SQL command audit 只出現相關 database/object 的 catalog `SELECT`，且沒有 DML、DDL、EXECUTE。
3. SQL definition 未變時 query 不重建其 dependencies/operations；ALTER 相關 Test_DB fixture 後只替換 changed source products。
4. ambiguous/not-found query 不啟動 full scan；只允許完成 deterministic resolution 所需的輕量 index read。
5. `diagnose` 前後 index 檔案內容 hash／mtime 不變，無 filesystem source enumeration、scan invocation 或 SQL connection event；stale/missing scope 只出現在輸出。
6. 模擬 credential/database unavailable 時，query 回 frozen 狀態／exit code，舊 index 保留並可標示資料 freshness/partial。
7. instrumentation acceptance 明確斷言 query orchestration 未呼叫 `scan --full` 或全庫 enumeration path。
8. refresh 改變 candidate set 後，最終結果來自 re-resolve；測試不得觀察到 stale identity 被查詢。
9. snapshot state matrix 通過：all required Current + none found = NoMatch/1；stale available = Partial/7；DB no snapshot = DatabaseUnavailable/6。
10. environment-routing audit 通過：DSI execution log 只有 scoped catalog `SELECT`；所有 CREATE/ALTER/DROP/INSERT/UPDATE/DELETE/MERGE fixture command 只指向 Test_DB。

Gate Freshness：以上 1–10 全過，且既有 incremental/stale-cleanup/security tests 無 regression。

### Root Detection Slice（VERIFIED）

- [x] probable signals：`.git`、`.sln`、`Directory.Build.*`、既有 `.xscanner`。
- [x] child init ambiguous parent/current prompt，Enter default parent。
- [x] existing nearest valid XScanner root 優先；不得偷偷建立 nested state。

Gate Root：AC-05～07 全過；所有 fixtures 位於 XScannerTests/temp，不在 FB_EOS 建立檔案。

### Phase 4 — Deadlock Analyzer v1（VERIFIED）

- [x] 正式 result model：scope/path/operation/acquisition pair/inversion/candidate/evidence。
- [x] only reversed order = HIGH；shared write 是獨立資訊。
- [x] IF/ELSE、TRY/CATCH、transaction path semantics。
- [x] temp/table variable exclusion；UPDLOCK/HOLDLOCK evidence；普通 SELECT negative。
- [x] `--shared`、`--details`；JSON 延至 Phase 6 renderer。

Gate P4：AC-21～28 全過；HIGH fixture 必須列出雙方相反 resource pair 與 evidence。

### Phase 5 — Diagnose / Quality Model（VERIFIED）

- [x] DiagnosticCategory/Severity/Source/Reason/Evidence。
- [x] 至少分類 Dynamic SQL、Unknown identifier、External dependency、Unsupported syntax、Missing definition、Ambiguous database。
- [x] Partial analysis 成為 result/status，不是 console 附註。
- [x] summary 與 details 可核對總數和分類總和。
- [x] diagnose renderer/service 僅消費 read-only index snapshot，不注入或呼叫 scan/metadata synchronizer/DB connector；這是 frozen dependency boundary。

Gate P5：AC-29、AC-34 對應 tests 全過；Phase 1–5 UX review 完成後才進入 JSON freeze。

### Phase 6 — JSON + Agent Contract（VERIFIED）

- [x] schemaVersion `1.0` envelope；human wording 與 JSON DTO 分離。
- [x] golden cases：table/sp/cs/deadlock/diagnose success、ambiguous、partial、none。
- [x] frozen exit codes 0–8，human/JSON 共用 mapper。
- [x] `README_FOR_AGENT.md`。

Gate P6：AC-30～35 全過，schema 兼容性 golden tests 全綠。

### 使用者 UX Frozen Decisions（2026-08-15）

以下已由使用者裁決，不再是選項：

1. **Default primary list cap = 10**；超過時顯示剩餘筆數。
2. **Table count labels = `Read references` / `Write references`**；不得以未註明的 Reads/Writes 讓使用者誤認為 unique entity count。
3. **SP callers 分組**：C# projects、C# files、SP callers 各自統計／呈現。
4. **C# heading path = repository-relative**；details/evidence 才可提供 absolute source location。
5. **Deadlock default**：顯示第一組 conflicting resource pair；`--details` 顯示完整 acquisition sequence、pair、path、lock hints、evidence。
6. **Diagnose**：`AttentionRequired` 對應 Partial / exit 7；default 顯示 top causes 與比例。Frozen read-only/no scan/no DB/no index write 維持不變。
7. **Freshness**：成功輸出必須顯示 `Index current` 或 `Index refreshed`；Partial 必須顯示 stale warning。
8. **語言**：human output 使用繁中；commands、JSON property/enum/status IDs 保持 English。

這八項必須各有 human snapshot/golden acceptance；Phase 6 JSON 不得翻譯 machine IDs，也不得把 human wording混入 JSON payload。

### Phase 7 — Distribution（VERIFIED）

- [x] win-x64 self-contained Release publish artifact。
- [x] user-level install/uninstall/PATH scripts與 static contract tests。
- [x] 隔離 new shell `xscanner --version`、install/reinstall/uninstall evidence。
- [x] package-local runtime trace、無 system dotnet reference、user-level boundary evidence。
- [x] 隔離 clean-machine 等價 no-dotnet smoke、checksum、project state preservation evidence。

Gate P7：AC-01～04、AC-40 全過。

### 最終 PM Release Gate（2026-08-15）

**PM 判定：PASS — AC-01～AC-40 全部 VERIFIED。** Phase 1～7 皆有當前版本 evidence，PM 建議標記 `MVP UX / Productization Complete`。

最終 evidence：

1. Fresh Release build：0 errors；acceptance 111 passed / 0 failed / 0 skipped。
2. `XScanner.Application -> XScanner.Storage` reference 已移除；read models移至 Core，compile-time dependency direction已閉環。
3. Fresh win-x64 self-contained publish：281 files，`xscanner.exe` 151,552 bytes，checksum validation 0 failures。
4. 隔離新 shell：`DOTNET=False`、`XScanner 2.0.0`、version exit 0；corehost trace只使用 package-local runtime，未引用 system dotnet。
5. install/reinstall/init/uninstall 全 PASS；無 staging/backup leftovers，project state preserved。
6. README 與繁中操作手冊已更新 v2 direct-command、自包含安裝、scoped freshness、diagnose零副作用、JSON與安全邊界。
7. 三 DSI DB catalog-only evidence、FB_EOS index hash unchanged 與 Test_DB-only mutation boundary維持有效。

Evidence root：`C:\SideProject\XScannerTests\acceptance-results\V2_FINAL_CLEAN_PUBLISH_20260815T132304Z`。先前 `V2_FINAL_CLEAN_VALIDATION.md` 的功能判定已是 AC 40/40；其兩項 governance blocker（Application→Storage、PM stale status）現已解除。本文件更新完成後，建議由乾淨驗收 agent確認最新狀態並留下 PASS addendum/final report。

已知非阻斷 warning：build/restore 可能出現 `NU1900`，原因為隔離／受限網路無法讀取 NuGet vulnerability feed；既有 package restore、compile 與 tests 均成功，0 errors。正式 release pipeline 在可連網環境仍應重新執行 vulnerability audit。

## 5. Phase 1–5 整合 Gate

進行 FB_EOS UX review 前必須全部成立：

- [x] Phase 1 contract tests 全綠。
- [x] AC-05～29（排除屬於後續 JSON/Distribution 者）皆有 fresh evidence。
- [x] Query Scope Freshness Slice 的 10 項可驗收條件全部通過；query path 沒有 full scan。
- [x] 完整 111 tests fresh Release 0 regression。
- [x] 對 FB_EOS 只讀索引執行 table/SP/CS/deadlock/diagnose 查詢；未 scan、init 或寫回 FB_EOS。
- [x] DSI 三 DB 不發生 catalog SELECT 之外的連線命令。
- [x] UX review 與 8 項使用者決策已確認，schema 1.0 已凍結。

## 6. 目前最高風險

| 風險 | 等級 | 控制 |
|---|---:|---|
| 多 agent 同時改 QueryService/Program/Core contract | Critical | SA 先凍結 contracts；單一整合 owner 修改共享入口，其他 agent 避免同檔 |
| 直接在既有字串輸出上加 JSON | High | 先完成 result model/renderer boundary；JSON 延至 Phase 6 |
| Smart resolver 猜測同名 entity | Critical | Ambiguous 為 first-class result；解析前不得選第一筆或進行 graph analysis |
| query freshness 退化成 implicit full scan | Critical | 每個 command 使用 scoped synchronizer；instrumentation test 禁止 query 呼叫 full scan／全庫 enumeration |
| diagnose 改寫 index、scan 或意外連 DB | Critical | Frozen：diagnose 僅注入 read-only snapshot；以 hash/mtime、source-enumeration spy、scan spy 與 connection spy 驗收 |
| C# module/file grammar 與 PowerShell quoting | Medium | parser 接受多 token query；完整 path與空白路徑 fixtures |
| default output 延續 downstream graph dump | High | snapshot tests 限定 sections；details 才能展開 evidence |
| Deadlock 把 shared write 誤標 HIGH | Critical | HIGH 只由 pairwise reversed order 建立；negative tests 作 release gate |
| TRY/CATCH/path model 不足 | High | 不猜測；無可靠 path 時降級 Partial，不得產生 HIGH |
| FB_EOS/DSI 被寫入 | Critical | 所有 dev/test 工作只在 SideProject；FB_EOS UX review 僅讀既有 index；DSI 僅 catalog SELECT |
| integration test 連錯 DB | Critical | 以 allowlist routing：mutating fixture 僅 `Test_DB`；DSI connection wrapper 拒絕非 SELECT/catalog command，並保存 command audit |
| 安裝更改全域 PATH/.NET | High | user-level PATH；測試於隔離環境，記錄 install/uninstall delta |
| 舊 46/46 被誤當 v2 通過 | High | 標為 baseline regression only；AC-39/40 必須另有 fresh evidence |

## 7. 錯誤計數與升級

規則：同一 root cause 第 1、2 次保存命令、輸出、假設與修正；第 3 次立即停止該路線，由 root agent 通知使用者並詢問。改寫命令不會重置計數。

| Root cause | 次數 | 狀態 | 備註 |
|---|---:|---|---|
| v2 開發新增錯誤 | 0 | OPEN | 尚未收到 Phase 1–5 實作錯誤回報 |
| 既有正式 DB 掃描特殊 SQL AST null | 3+（歷史） | RESOLVED / APPROVED | 使用者先前已核准修正；不得當成本輪新計數 |
| 既有 C# 循環解析 stack overflow | 1（歷史） | RESOLVED | 已有回歸測試 |

每位 agent 發現錯誤後須回報：phase、AC、命令、error signature、是否同 root cause、attempt number、是否污染 index/DB/filesystem。

## 8. PM 決策與待確認事項

目前沒有需要阻擋 Phase 1 的規格歧義。以下採凍結文件的保守解讀：

1. `cs EOSC01120 StartForm` 視為合法多 token grammar；也可接受等價明確選項，但不得移除該用法。
2. fuzzy 只提供 suggestion，不自動 resolve，除非前五階段已得到唯一 deterministic match。
3. query command 的自動 incremental scan 若會寫 FB_EOS `.xscanner`，在 UX review 禁止使用；應對既有唯讀 index copy 執行，或由 root 先取得使用者對工具產生物的明確許可。
4. `--explain` 是 Candidate，不列 AC，不可延誤 MVP Productization。
5. 「scope 是否最新」是 query correctness requirement；不代表使用者授權 full scan。DSI freshness 僅限 catalog `SELECT`，Test_DB 才能用 ALTER/DROP fixture 驗證 changed definition lifecycle。
6. `diagnose` 是唯一不執行 query-time freshness 的主要查詢命令；它只報告 index 所呈現的 freshness/health。任何 SA 或開發設計若要求 diagnose refresh，皆被本 frozen decision 取代。
7. DSI 三 DB 是 real read-only integration target；Test_DB 是唯一 mutating integration target。FB_EOS 專案本身在兩類驗證中都必須維持零檔案修改。

若 SA/開發認為上述任何一點需改變 frozen behavior，必須先由 root 詢問使用者，不得自行擴張。

## 9. Release Gate

`AC-01～AC-40` 任一未 VERIFIED，狀態只能是「MVP UX / Productization in progress」，不得標記 Productization Complete。最終驗收必須由全新、無上下文 agent 讀凍結規格、fresh build/test/publish evidence 後獨立判定。
