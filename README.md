# XScanner 2.0

XScanner 是 Windows x64 命令列靜態分析工具，用來整理 C#、SQL Server 預存程序與資料表之間的相依關係。正式 `win-x64` 套件為 self-contained，使用者電腦不需要另外安裝 .NET。

## 安裝

取得完整 `win-x64` 套件後，以一般使用者執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '套件路徑\install.ps1'
```

如果目前就在套件目錄，也可以直接執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '.\install.ps1'
```

安裝程式會：

- 驗證 `SHA256SUMS.txt`
- 安裝到 `%LOCALAPPDATA%\XScanner\bin`
- 更新目前使用者的 PATH
- 不要求系統管理員權限

安裝完成後，請重新開啟 PowerShell，再確認：

```powershell
xscanner --version
```

## 更新

更新時不要直接手動覆蓋安裝目錄。請使用新版套件重新執行安裝程式：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '.\install.ps1'
```

更新流程會先驗證套件，再用 staging / backup 方式取代舊版安裝內容。更新不會刪除：

- `%LOCALAPPDATA%\XScanner\credentials`
- 專案根目錄下的 `.xscanner`

如果更新過程中被中斷，建議重新執行一次安裝。

## 解除安裝

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File '套件路徑\uninstall.ps1'
```

解除安裝只會：

- 移除 `%LOCALAPPDATA%\XScanner\bin`
- 移除目前使用者 PATH 中的 XScanner 項目

它不會刪除：

- `%LOCALAPPDATA%\XScanner\credentials`
- 各專案內的 `.xscanner`

## 基本操作

### 初始化專案

在要分析的專案根目錄執行：

```powershell
xscanner init
xscanner sql add
```

- `init` 會建立 `.xscanner\config.json`
- 第一次掃描後會建立 `.xscanner\index.db`
- `sql add` 會互動設定 SQL Server 連線
- SQL 密碼不寫入專案，而是用目前 Windows 使用者的 DPAPI 加密保存

### 常用指令

```powershell
xscanner help
xscanner help table
xscanner scan --full
xscanner scan
xscanner table <table-name>
xscanner sp <stored-procedure-name>
xscanner cs <module-or-file>
xscanner deadlock <stored-procedure-name>
xscanner diagnose
```

### 常用查詢選項

```powershell
xscanner table <name> --details
xscanner table <name> --details --limit 30
xscanner table <name> --details --all
xscanner table <name> --json
xscanner deadlock <name> --shared
```

- `--details`：顯示下一層關係與證據
- `--limit N`：每區顯示 N 筆，範圍 1–1000
- `--all`：Human 輸出顯示全部
- `--limit` 與 `--all` 不能同時使用
- `--json`：輸出完整 JSON，不套用 Human 顯示上限

## 限制

- `table`、`sp`、`cs`、`deadlock` 只會更新必要範圍，不會自動做 full scan。
- `diagnose` 只讀目前索引，不掃檔、不連 DB、不修改索引。
- SQL scanner 只查詢 SQL Server system catalog，不會執行被分析的預存程序。
- 動態 SQL、加密或無權限讀取的物件定義、外部組件與反射，可能導致 Partial 或 unresolved。
- Deadlock 分析屬於靜態風險推估，不等於實際 deadlock graph。
- 名稱不唯一時工具不會猜測，只會列出候選項目，要求使用者再加 database / schema / path 限定。

## 注意事項

- XScanner 只會在專案根目錄的 `.xscanner` 下保存設定與索引，不會修改既有 `.cs`、`.sln`、`.csproj`。
- `.xscanner` 不建議提交到版本控制。
- 正式資料庫應只使用最小權限唯讀帳號。
- 若公司政策禁止 `ExecutionPolicy Bypass`，請由系統管理員核准或簽署腳本，不要自行降低全機安全設定。
- `scan --full` 期間若直接關閉 PowerShell，索引可能停留在部分重建狀態；建議重新執行一次 `xscanner scan --full`。
- 若查詢結果明顯異常，先懷疑索引過舊或掃描中斷，再重新掃描。

## 補充

- 使用者安裝與解除安裝腳本位於 [scripts](C:\SideProject\XScanner\scripts)。
- 更完整的繁中操作說明可參考 [USER_MANUAL.zh-TW.md](C:\SideProject\XScanner\docs\USER_MANUAL.zh-TW.md)。
