# XScanner 2.0 操作手冊

## 安裝

XScanner 2.0 支援 Windows x64。正式套件為 self-contained，使用者電腦不必另裝 .NET。取得完整 `win-x64` 套件後，以一般使用者執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '套件路徑\install.ps1'
```

如果目前已位於 `win-x64` 套件目錄，可直接執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '.\install.ps1'
```

`-ExecutionPolicy Bypass` 只套用於這一次新開的 PowerShell 程序，不會永久修改目前使用者或電腦的執行原則。若公司政策連 process-level bypass 也禁止，請停止操作並請系統管理員核准或簽署腳本，不要自行降低全機安全設定。

重新開啟 PowerShell，再執行 `xscanner --version`。預設安裝於 `%LOCALAPPDATA%\XScanner\bin`，只更新目前使用者 PATH，不要求系統管理員權限，也不修改全域 .NET。

## 建立專案環境

在要分析的專案根目錄執行：

```powershell
xscanner init
xscanner sql add
```

`init` 會建立 `.xscanner\config.json`；掃描後會建立 `.xscanner\index.db`，SQLite 運作時可能短暫出現 WAL、SHM 或 journal。工具不改寫既有 `.cs`、`.sln` 或 `.csproj`。

`sql add` 會互動詢問連線資料。密碼不寫入專案，而以目前 Windows 使用者的 DPAPI 加密後存於 `%LOCALAPPDATA%\XScanner\credentials`。請勿在命令列或文件中留下密碼。

XScanner 只會在專案根目錄的 `.xscanner` 保存工具設定與索引；不修改既有原始碼。正式資料庫連線只應使用 catalog `SELECT` 與最小權限唯讀帳號。若組織政策禁止在原專案建立工具狀態，請改用核准的工作副本。

## Help

```powershell
xscanner
xscanner help
xscanner help table
xscanner help sp
xscanner help cs
xscanner help deadlock
xscanner help diagnose
```

`xscanner help` 提供簡短入口；`help <command>` 才顯示該指令的範例與選項。每次查詢結果末尾的 `Next` 會依目前結果提示下一個常用查詢。

## 掃描與查詢

```powershell
xscanner scan --full
xscanner scan
xscanner table <table-name>
xscanner sp <stored-procedure-name>
xscanner cs <module-or-file>
xscanner deadlock <stored-procedure-name>
xscanner diagnose
```

名稱不唯一時工具不會猜測，會列出最多 10 個候選與精確查詢。可用 database/schema 限定 SQL 物件；C# 可使用多字詞模組與檔名或 repository-relative path。

`table`、`sp`、`cs`、`deadlock` 只比對並增量更新必要範圍，不會 full scan；成功會顯示索引 current/refreshed。更新失敗但舊索引可用時標為 Partial。`diagnose` 只讀目前索引，完全不掃檔、不連 DB、不修改索引。

### 顯示與 JSON

```powershell
xscanner table <name> --details
xscanner table <name> --details --limit 30
xscanner table <name> --details --all
xscanner deadlock <name> --shared
xscanner table <name> --json
xscanner diagnose --json
```

Human 預設每區最多 10 筆：

- `--details`：顯示下一層關係與證據，不代表無限制 dump。
- `--limit N`：每區顯示 `N` 筆，範圍 1–1000。
- `--all`：Human 顯示全部結果。
- `--limit` 與 `--all` 不可同時使用。
- `--json`：永遠輸出完整資料，不套用 Human 顯示上限。

結果遭截斷時，`Next` 會提示增加 limit 或使用 `--all`。Deadlock 預設顯示真正的反向取得順序；`--shared` 按資源分組列出共用寫入程序，但不將共用寫入稱為 Deadlock 風險；`--details` 才顯示 transaction、path、operation 與來源證據。

Table 計數標示 Read/Write references；SP 呼叫端分 C# projects/files/SP；C# 標題使用 repository-relative path。

JSON 使用 `schemaVersion: "1.0"` 與英文欄位／識別碼。成功、找不到、歧義與錯誤都只在 stdout 輸出一份 JSON。自動化應讀取 `status`、`result.exitCode`、payload、resolution、diagnostics 與 freshness。

## Exit code

| Code | 意義 |
|---:|---|
| 0 | 成功 |
| 1 | 找不到 |
| 2 | 名稱歧義 |
| 3 | 參數錯誤 |
| 4 | 設定錯誤 |
| 5 | 索引錯誤 |
| 6 | DB 無法使用且無可用快照 |
| 7 | Partial／AttentionRequired |
| 8 | 內部錯誤 |

## 使用須知

- SQL scanner 只查 `sys.objects`、`sys.schemas`、`sys.sql_modules`，不執行 SP，不發送 DML/DDL。正式 DB 應使用最小權限唯讀帳號。
- DSI 嚴禁 `EXEC`、CRUD、DDL 或間接變更；只有 `Test_DB` 可進行可回復的變更測試。
- 動態 SQL、加密或無權限定義、外部組件及反射可能造成 Partial/unresolved。
- Deadlock 是靜態反向寫入順序風險，不等於實際 deadlock graph；一般 SELECT 或單純共用寫入不標 HIGH。
- `diagnose` 的 AttentionRequired 固定為 Partial／exit 7，並顯示主要原因數量與比例。
- `.xscanner` 不應提交版本控制。專案狀態與 DPAPI credential 需分開管理。

## 更新 XScanner

1. 取得新的完整 `win-x64` 套件並解壓縮至新的暫存目錄。
2. 關閉正在執行的 XScanner。
3. 在新套件目錄重新執行安裝程式：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '.\install.ps1'
```

安裝程式會驗證 `SHA256SUMS.txt`，並以 staging／backup 方式取代 `%LOCALAPPDATA%\XScanner\bin`。更新不會刪除 `%LOCALAPPDATA%\XScanner\credentials` 或專案內的 `.xscanner`。

重新開啟 PowerShell 後確認：

```powershell
xscanner --version
```

不要把新版檔案直接散落覆蓋到安裝目錄；應使用新套件中的 `install.ps1` 完成更新。

## 提供安裝包給其他夥伴

發佈後請壓縮 **`artifacts\win-x64` 目錄內的全部內容**。建議產生：

```text
XScanner-2.0.0-win-x64.zip
  xscanner.exe
  install.ps1
  uninstall.ps1
  SHA256SUMS.txt
  其餘所有 DLL、runtime 與設定檔
```

請勿只提供 `xscanner.exe`，也不必把整個 `artifacts`、原始碼、`temp`、測試結果或任何 `.xscanner`／credential 打包。解壓縮後，`install.ps1`、`SHA256SUMS.txt` 與 `xscanner.exe` 必須位於同一層。

## 移除

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '套件路徑\uninstall.ps1'
```

移除程式只刪除 `%LOCALAPPDATA%\XScanner\bin` 並移除目前使用者 PATH 項目；保留 credentials 與專案 `.xscanner`，也不會連線或變更任何 DB。
