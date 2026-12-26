# Nex

Nex 是從 XScanner 2.0 延伸的本機依賴分析工具。第一個目標是讓開發者改動一張 SQL Server 資料表時，能沿著預存程序、C# 服務一路追到另一個 repository 的呼叫端。

**目前可用的是 Windows x64 的 `xscanner`。** [安裝與操作](#xscanner-20) · [完整使用手冊](docs/USER_MANUAL.zh-TW.md) · [開發進度](https://github.com/Hack-Ray/Nex/issues)

## Nex 開發計畫

Rust 版尚未發布，現有使用者請繼續使用 `xscanner` 和 `.xscanner/`。從原始碼建置後，目前可以設定來源、掃描 SQL Server 腳本並查詢依賴。C# 分析、增量更新和 MCP 仍是預定介面。

### 設定來源（已可使用）

假設 Client、Server 和 DDL 分別放在三個 Git repository。在 Client 執行：

```sh
nex init
nex add ../Server --as server --allow-external
nex add ../Database --as db --allow-external
nex bind server db
nex sources
nex doctor
```

`nex sources` 的輸出（合成範例）

```text
local  /work/Client
server  /work/Server  -> db  [external]
db  /work/Database  [external]
```

| 指令 | 用途 |
| --- | --- |
| `nex init` | 建立或沿用工作區。執行的專案本身就是來源，別名固定為 `local` |
| `nex add <路徑> --as <別名>` | 加入來源。同一個資料夾只能加入一次 |
| `nex sources` | 列出來源、實際路徑與綁定 |
| `nex relocate <來源> <新路徑>` | 資料夾搬移後更新路徑，保留 ID 與綁定 |
| `nex remove <來源>` | 移除設定與相關綁定，不刪除來源的檔案 |
| `nex bind <來源> <資料庫來源>` | 指定來源使用的資料庫。每個來源一個，再次執行會改用新的資料庫 |
| `nex doctor` | 檢查遺失或重複的路徑與損壞的綁定，並提示修正指令。不修改設定，有問題時結束碼不是 0 |

- **外部路徑** 位於工作區以外的資料夾需要核准。在終端機執行會詢問，預設為否。腳本或 `--json` 不會等待輸入，請確認路徑後加上 `--allow-external`。
- **別名** 可使用文字、數字、`-`、`_`、`.`，不分大小寫，不可重複。
- **JSON** 每個指令都支援 `--json`。失敗時輸出含 `error` 代碼的 JSON，結束碼不是 0。
- **設定檔** 內容在 `.nex/config.toml`，手動加入的註解會保留，但附在被移除項目上的註解，以及 `sources = [ … ]` 這類行內清單中的註解會移除。`[[bindings]]` 的兩個欄位要填來源 ID，不能填別名，建議用 `nex bind` 修改。遇到不認識的版本或欄位時會停止，不覆寫檔案。
- **同名物件** 未綁定時一律列為候選，只有一個候選也不自動採用。綁定後只在該資料庫尋找，找不到就回報找不到。`db::dbo.Orders` 可直接指定來源。

### 掃描 SQL Server 腳本（已可使用）

`nex scan` 分析所有來源的 `.sql` 檔，不連線資料庫，也不執行 SQL。解析由另一個 .NET 程式負責，需要 .NET 8 SDK 建置，目前還沒有放進安裝套件：

```sh
dotnet build workers/Nex.SqlServer --configuration Release --output target/sql-worker
export NEX_SQL_WORKER="$PWD/target/sql-worker/nex-sql-worker"
```

Windows 請改用 `$env:NEX_SQL_WORKER = "$PWD\target\sql-worker\nex-sql-worker.exe"`。沒有設定時，nex 會找自己旁邊的 `nex-sql-worker`。設定完成後執行：

```sh
nex scan
nex refs db::dbo.Orders --depth 3
```

`nex scan` 的輸出（合成範例）

```text
Snapshot 1: 4 objects, 2 relations, 2 gaps
local  0 files analyzed
server  0 files analyzed
db  2 files analyzed
csharp  1 not analyzed: nex cannot analyze C# yet; calls from this file are unknown
Unconfirmed:
  db  procs/SaveOrder.sql:6  dynamic_sql: EXEC (...)
```

`nex refs` 每行依序是距離、依賴者、關係、被依賴者與位置，欄位以 Tab 分隔。物件以完整 ID 顯示，名稱為小寫。

- **涵蓋範圍** 資料表、View、預存程序、函式、觸發程序與同義字，以及它們的讀取、寫入、執行與外部索引鍵。不在這些物件內的陳述式算在檔案上。
- **未涵蓋** 序列（`NEXT VALUE FOR`）、索引（`CREATE INDEX`）、資料表型別、temporal 歷史表、`READTEXT` 與權限（`GRANT`）目前不分析，也不會列為缺口。
- **缺口** 無法確認的依賴不會猜測，會列出代碼、檔案與行號，例如動態 SQL、語法錯誤、連結的伺服器、找不到的物件，以及不只一個可能的名稱。說明不含腳本原文，只有物件或變數名稱。`x.value('(/a)[1]', 'int')` 這類寫法視為 xml 欄位的方法，只有來源中也定義同名函式時才列為缺口。完整清單用 `nex scan --json`。
- **範圍** 腳本中的名稱只在該來源與它綁定的資料庫中尋找。沒寫 schema 時，預存程序先找自己的 schema 再找 `dbo`，其他地方只接受唯一且位於 `dbo` 的物件。
- **資料庫名稱** `Demo.dbo.Orders` 只對應以 `USE Demo` 或 `CREATE TABLE Demo.dbo.Orders` 等寫法確認建立在 `Demo` 的物件，否則列為缺口。同一來源的物件最好全部都寫同一個 `USE`，或全部不寫，兩者都視為同一個資料庫。寫法混合或有多個資料庫時，同名物件會分開記錄。沒寫資料庫的引用只對應同樣沒寫資料庫的物件，其他資料庫也有同名物件時列為缺口。
- **略過** 不讀取 `.git`、`.nex`、`.xscanner`、`bin`、`obj` 與 `node_modules`，也不跟隨連結。來源包含另一個來源時，每個檔案只分析一次。
- **檔案** 支援 UTF-8，以及有 BOM 的 UTF-16。其他編碼與超過 32 MiB 的檔案會列為缺口。
- **失敗** 來源遺失、設定損壞或 worker 中斷時不發布，上一份快照仍可查詢。沒有設定也找不到 worker 時仍會發布，`.sql` 檔全部列為缺口。`NEX_SQL_WORKER` 指向不存在的檔案時直接失敗。
- **名稱寫法** 查詢接受 `Orders`、`dbo.Orders`、`[dbo].[Orders]` 與 `db::dbo.Orders`。名稱含有 `.` 時要加方括號，例如 `dbo.[Order.Lines]`。名稱中的換行等控制字元在終端顯示為 `\n`、`\u{1b}`，JSON 保留原值。

`nex deps`、`nex refs`、`nex path`、`nex explain` 只讀取最近一次發布的快照。

### 從一張表追到呼叫端

SQL Server 的部分已可使用，C# 的部分仍是預定介面。預期反查結果（合成範例）

| 距離 | 依賴者 | 關係 | 證據 |
| --- | --- | --- | --- |
| 1 | db · dbo.SaveOrder | 寫入 dbo.Orders | SaveOrder.sql:5 |
| 2 | server · OrderService.Save | 執行 dbo.SaveOrder | OrderService.cs:14 |
| 3 | local · Checkout.Submit | 呼叫 OrderService.Save | Checkout.cs:9 |

同名資料庫物件會列出候選。動態 SQL 等無法確認的引用會標記為分析缺口。查不到呼叫端時，請先確認來源是否齊全、索引是否過期。

### 日常工作

| 預定指令 | 用途 |
| --- | --- |
| `nex status` | 查看工作區、各來源版本及索引狀態 |
| `nex scan --jobs 2` | 限制並行分析數，只更新有變動的部分 |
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
- **分析器** 掃描時才啟動 .NET worker，使用 Roslyn 和 ScriptDom 分批解析 C# 與 T-SQL。第一階段以本機 SQL 腳本為主。分析器以註冊方式接入，共用 `crates/nex-core/src/analysis.rs` 的輸出契約與 `contract.rs` 的測試。worker 的協定寫在 `crates/nex-analyzers/src/worker.rs`。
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
