# Nex

Nex 是從 XScanner 2.0 延伸的本機依賴分析工具。第一個目標是讓開發者改動一張 SQL Server 資料表時，能沿著預存程序、C# 服務一路追到另一個 repository 的呼叫端。

**目前可用的是 Windows x64 的 `xscanner`。** [安裝與操作](#xscanner-20) · [完整使用手冊](docs/USER_MANUAL.zh-TW.md) · [開發進度](https://github.com/Hack-Ray/Nex/issues)

## Nex 開發計畫

以下為預定介面。Rust 版尚未發布，現有使用者請繼續使用 `xscanner` 和 `.xscanner/`。

### 從一張表追到呼叫端

假設 Client、Server 和 DDL 分別放在三個 Git repository。在 Client 執行 `nex init`，工具會先分析本機專案。遇到缺少的引用時，再引導你選擇其他來源。以下示範手動加入來源的等價操作。

```sh
nex init
nex add ../Server --as server
nex add ../Database --as db
nex bind server db
nex refs db::dbo.Orders --depth 3
```

預期反查結果（合成範例）

| 距離 | 依賴者 | 關係 | 證據 |
| --- | --- | --- | --- |
| 1 | db · dbo.SaveOrder | 寫入 dbo.Orders | SaveOrder.sql:5 |
| 2 | server · OrderService.Save | 執行 dbo.SaveOrder | OrderService.cs:14 |
| 3 | client · Checkout.Submit | 呼叫 OrderService.Save | Checkout.cs:9 |

同名資料庫物件會列出候選。動態 SQL 等無法確認的引用會標記為分析缺口。查不到呼叫端時，請先確認來源是否齊全、索引是否過期。

### 日常工作

| 預定指令 | 用途 |
| --- | --- |
| `nex status` / `nex sources` | 查看工作區、各來源版本及索引狀態 |
| `nex doctor` | 補齊缺少的來源或修正綁定 |
| `nex scan --jobs 2` | 限制並行分析數，更新本機索引 |
| `nex deps` / `nex refs` | 查詢指定物件依賴誰、誰引用它 |
| `nex path` / `nex explain` | 追蹤路徑並查看證據 |
| `nex impact` | 比對基準與工作樹，從舊快照追查已刪除物件 |
| `nex mcp --stdio --workspace .` | 讓本機 Agent 唯讀查詢已發布的快照 |

### 安裝與解除安裝

第一個正式版發布後才能使用以下指令。支援 Windows x64 和 Linux x64，不需要系統管理員權限。重跑安裝指令即可更新。

Windows（PowerShell）

```powershell
# 安裝或更新
irm https://github.com/Hack-Ray/Nex/releases/latest/download/install.ps1 | iex
# 解除安裝
irm https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.ps1 | iex
```

Linux

```sh
# 安裝或更新
curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/install.sh | sh
# 解除安裝
curl -fsSL https://github.com/Hack-Ray/Nex/releases/latest/download/uninstall.sh | sh
```

- 安裝位置是 Windows 的 `%LOCALAPPDATA%\Nex\bin`（自動加入使用者 PATH），以及 Linux 的 `~/.local/bin`。
- 安裝前會核對 SHA-256，不符就停止，既有版本不受影響。
- 解除安裝會移除程式與 PATH 設定。各專案的 `.nex/` 和 XScanner 都會保留。
- 指定版本時先設定 `NEX_VERSION`，例如 `v0.1.0`。離線安裝時將 `NEX_DIST` 指向放有壓縮檔與 `SHA256SUMS` 的資料夾，再執行下載好的安裝腳本。

### 發布新版

1. 更新 `crates/nex-cli/Cargo.toml` 的版本並合併到 `master`。
2. 推送同版本的 tag，例如 `v0.1.0`。GitHub Actions 會建置、測試安裝流程，並建立草稿 Release。
3. 在 GitHub 檢查草稿後按下發布，安裝指令才會取得新版。

### 實作方向

- **Rust 核心** 管理 CLI、來源、排程、跨來源解析、圖查詢、SQLite 快照與 MCP。每個工作區使用獨立的 `.nex/`，保留既有 XScanner 資料。
- **分析器** 掃描時才啟動 .NET worker，使用 Roslyn 和 ScriptDom 分批解析 C# 與 T-SQL。第一階段以本機 SQL 腳本為主。
- **效能** 無變更時重用索引。掃描中斷保留上一份完整快照。用相同輸入比對 XScanner 與 Nex 的時間、CPU、峰值記憶體及解析結果。
- **Agent** 查詢固定工作區與快照，回傳相對路徑、行號及缺口。MCP 不執行掃描或任意 SQL。連接外部模型前請確認哪些專案資訊可分享。

---

## XScanner 2.0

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

- 使用者安裝與解除安裝腳本位於 [scripts](scripts)。
- 更完整的繁中操作說明可參考 [USER_MANUAL.zh-TW.md](docs/USER_MANUAL.zh-TW.md)。
