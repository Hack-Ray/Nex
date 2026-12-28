# Nex

Nex 是從 XScanner 2.0 延伸的本機依賴分析工具。第一個目標是讓開發者改動一張 SQL Server 資料表時，能沿著預存程序、C# 服務一路追到另一個 repository 的呼叫端。

**Rust 版 `nex` 已發布，支援 Windows x64 和 Linux x64。** [安裝 nex](#安裝與解除安裝) · [下載與版本說明](https://github.com/Hack-Ray/Nex/releases/latest)

原有的 Windows x64 `xscanner` 仍可使用。[安裝與操作](#xscanner-20) · [完整使用手冊](docs/USER_MANUAL.zh-TW.md) · [開發進度](https://github.com/Hack-Ray/Nex/issues)

## Nex 開發計畫

現有使用者可以繼續使用 `xscanner` 和 `.xscanner/`。安裝 `nex` 後，目前可以設定來源、掃描 SQL Server 與 PostgreSQL 腳本、C# 專案和 Python 程式中的原生 SQL、查詢依賴，並找出修改會影響的程式。也可透過 MCP 查詢已發布的快照。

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
| `nex database <來源> <種類>` | 指定來源的 `.sql` 是 `sqlserver`（預設）或 `postgresql`。SQL Server 可加 `--database-from-folder`，見[資料夾名稱](#sql-server-腳本) |
| `nex doctor` | 檢查遺失或重複的路徑與損壞的綁定，並提示修正指令。不修改設定，有問題時結束碼不是 0 |

- **外部路徑** 位於工作區以外的資料夾需要核准。在終端機執行會詢問，預設為否。腳本或 `--json` 不會等待輸入，請確認路徑後加上 `--allow-external`。
- **別名** 可使用文字、數字、`-`、`_`、`.`，不分大小寫，不可重複。
- **JSON** 每個指令都支援 `--json`。失敗時輸出含 `error` 代碼的 JSON，結束碼不是 0。
- **設定檔** 內容在 `.nex/config.toml`，手動加入的註解會保留，但附在被移除項目上的註解，以及 `sources = [ … ]` 這類行內清單中的註解會移除。`[[bindings]]` 的兩個欄位要填來源 ID，不能填別名，建議用 `nex bind` 修改。遇到不認識的版本或欄位時會停止，不覆寫檔案。
- **同名物件** 未綁定時一律列為候選，只有一個候選也不自動採用。綁定後只在該資料庫尋找，找不到就回報找不到。`db::dbo.Orders` 可直接指定來源。

### 掃描（已可使用）

`nex scan` 分析所有來源的 SQL Server 腳本、PostgreSQL 腳本、C# 專案與 Python 程式。不連線資料庫，不執行 SQL，也不建置專案或執行其中的程式。PostgreSQL 與 Python 的解析器已包含在 nex 內，SQL Server 與 C# 由兩個 .NET 程式負責。它們和 .NET 執行環境都在[安裝套件](#安裝與解除安裝)中，安裝後不必設定，也不必另裝 .NET。

##### 自行建置分析程式

建置 nex 的分析程式需要 .NET 10 SDK。還原 NuGet 套件時會取得 .NET 8 的參考組件，供 C# 分析使用。安裝套件已內含這些宣告，掃描時不必下載，也不必安裝 .NET 8。原有的 XScanner 仍以 .NET 8 SDK 建置。

```sh
dotnet build workers/Nex.SqlServer --configuration Release --output target/sql-worker
dotnet build workers/Nex.CSharp --configuration Release --output target/csharp-worker
export NEX_SQL_WORKER="$PWD/target/sql-worker/nex-sql-worker"
export NEX_CSHARP_WORKER="$PWD/target/csharp-worker/nex-csharp-worker"
```

Windows（PowerShell）的設定方式：

```powershell
$env:NEX_SQL_WORKER = "$PWD\target\sql-worker\nex-sql-worker.exe"
$env:NEX_CSHARP_WORKER = "$PWD\target\csharp-worker\nex-csharp-worker.exe"
```

沒有設定時，nex 使用安裝套件中的程式，或自己旁邊的同名程式。nex 與這兩個程式的版本都來自根目錄的 `Cargo.toml`，版本不相符時掃描會失敗，不發布快照。修改版本後三者都要重新建置，安裝正式版後請移除這兩個環境變數。

##### 執行掃描

```sh
nex scan
nex refs db::dbo.Orders --depth 3
```

`nex scan` 的輸出（合成範例）

```text
Snapshot 1: 13 objects, 7 relations, 1 gaps
local  3 files analyzed
server  3 files analyzed
db  2 files analyzed
Unconfirmed:
  local  Web/Report.cs:3  dynamic_sql: the text of SqlCommand is not constant
```

`nex refs` 每行依序是距離、依賴者、關係、被依賴者與位置，欄位以 Tab 分隔。物件以完整 ID 顯示，資料庫物件的名稱為小寫。

距離為 `?`、關係為 `POSSIBLE` 的行是可能的使用者：引用列為 `ambiguous`，而這個物件是候選之一。最後多一個欄位，是這個引用已知的候選數，只有一個候選也不代表已確認。這些行只列直接使用查詢對象的引用，不隨 `--depth` 往上追，`nex deps`、`nex path`、`nex explain` 與 `nex impact` 也不計入。只有在合併各檔案的結果時產生的 `ambiguous` 有候選，分析器在單一檔案內回報的沒有，`MAY_CALL` 的介面或基底成員無法確認來源時也沒有，請看 `nex scan` 的缺口。舊版 nex 建立的快照沒有候選資料，重新掃描後才會顯示。

#### SQL Server 腳本

- **涵蓋範圍** 資料表、View、預存程序、函式、觸發程序與同義字，以及它們的讀取、寫入、執行與外部索引鍵。不在這些物件內的陳述式算在檔案上。
- **未涵蓋** 序列（`NEXT VALUE FOR`）、索引（`CREATE INDEX`）、資料表型別、temporal 歷史表、`READTEXT` 與權限（`GRANT`）目前不分析，也不會列為缺口。
- **缺口** 無法確認的依賴不會猜測，會列出代碼、檔案與行號，例如動態 SQL、語法錯誤、連結的伺服器、找不到的物件，以及不只一個可能的名稱。說明不含腳本原文，只有物件或變數名稱。`x.value('(/a)[1]', 'int')` 這類寫法視為 xml 欄位的方法，只有來源中也定義同名函式時才列為缺口。完整清單用 `nex scan --json`。
- **內建程序** `sp_addextendedproperty`、`sp_xml_preparedocument` 等系統程序在來源中找不到時不列為缺口，未帶 schema、`dbo.`、`sys.`、`Demo..`、`Demo.dbo.` 與 `Demo.sys.` 的寫法都適用。判斷依據是 Microsoft 文件中的[名稱清單](crates/nex-analyzers/src/sqlserver/procedures.txt)，不是 `sp_` 開頭，因此找不到的 `dbo.sp_archive_orders` 仍列為 `not_found`。來源中有同名程序時照常建立關係，寫明資料庫卻無法確認是不是它時列為 `cross_database`。寫明 `sys.` 時一律視為系統程序。可以執行傳入的 SQL、命令或腳本的程序仍列為缺口：`sp_executesql` 等列為 `dynamic_sql`，`sp_execute`、`sp_add_jobstep`、`sp_send_dbmail`、`sp_addscriptexec` 與 `xp_cmdshell` 等依一般名稱處理，完整名稱寫在清單開頭。只接收而不執行的文字不分析，也不列為缺口，例如 `sp_rename N'dbo.Orders'` 的物件名稱與 `sp_describe_first_result_set` 的查詢。
- **範圍** 腳本中的名稱只在該來源與它綁定的資料庫中尋找。沒寫 schema 時，預存程序先找自己的 schema 再找 `dbo`，其他地方只接受唯一且位於 `dbo` 的物件。
- **資料庫名稱** `Demo.dbo.Orders` 只對應以 `USE Demo` 或 `CREATE TABLE Demo.dbo.Orders` 等寫法確認建立在 `Demo` 的物件，否則列為缺口。同一來源的物件最好全部都寫同一個 `USE`，或全部不寫，兩者都視為同一個資料庫。寫法混合或有多個資料庫時，同名物件會分開記錄。沒寫資料庫的引用只對應同樣沒寫資料庫的物件，其他資料庫也有同名物件時列為缺口。
- **資料夾名稱** 腳本依 `資料庫/schema/…` 分資料夾而沒有寫 `USE` 時，用 `nex add ../Database --as db --database-from-folder` 加入，已加入的來源用 `nex database db sqlserver --database-from-folder`。來源的第一層資料夾名稱就是其中 `.sql` 檔案的資料庫，腳本中的 `USE` 與完整名稱優先，直接放在來源根目錄的檔案維持原本行為。預設關閉，因為第一層也可能是 `Tables`、`Procs` 之類的分類。再執行一次 `nex database db sqlserver` 但不加選項就會關閉。來源因此有多個資料庫時，程式與根目錄腳本中沒寫資料庫的名稱（例如 `dbo.Orders`）無法確認屬於哪一個，會列為 `ambiguous` 並附上候選，寫成 `Sales.dbo.Orders` 才會建立關係，`nex refs` 會將它們列為可能的使用者。改變後請重新掃描。`nex impact` 與改變前的快照比較時，原本混在一起的同名物件會列為刪除與新增。開啟後 `.nex/config.toml` 會多一個 `database_from_folder` 欄位，不認識它的舊版會停止並回報設定無效。
- **略過** 不讀取 `.git`、`.nex`、`.xscanner`、`bin`、`obj` 與 `node_modules`，也不跟隨連結。各種語言都一樣，因此放在 `bin` 的 Python 檔案也不分析。來源包含另一個來源時，每個檔案只分析一次。
- **檔案** 支援 UTF-8，以及有 BOM 的 UTF-16。其他編碼與超過 32 MiB 的檔案會列為缺口。
- **失敗** 來源遺失、設定損壞、worker 中斷，或 worker 的檔案在掃描中遺失、損壞或被更換時不發布，上一份快照仍可查詢。`.nex/index.db` 損壞時會另建新的索引，舊檔改名為 `index.db.damaged`，原有快照無法再用。無法判斷是否損壞時會停止並提示處理方式。索引被鎖定、磁碟已滿或權限不足不算損壞，排除後再掃描即可。沒有設定也找不到 worker 時仍會發布，該語言的檔案全部列為缺口。`NEX_SQL_WORKER` 或 `NEX_CSHARP_WORKER` 指向不存在的檔案時直接失敗。
- **名稱寫法** 資料庫物件的查詢接受 `Orders`、`dbo.Orders`、`[dbo].[Orders]` 與 `db::dbo.Orders`。名稱含有 `.` 時要加方括號，例如 `dbo.[Order.Lines]`。名稱中的換行等控制字元在終端顯示為 `\n`、`\u{1b}`，JSON 保留原值。

#### PostgreSQL 腳本

`.sql` 預設視為 SQL Server 腳本，nex 不會從內容猜測。PostgreSQL 的來源要在加入時指定，已加入的來源與 `local` 用 `nex database` 修改：

```sh
nex add ../Reporting --as pg --database postgresql --allow-external
nex database local postgresql
```

`nex sources` 與 `nex status` 會在這些來源後面標示 `[postgresql]`。

假設 `functions.sql` 的 `save_order` 寫入 `orders`，`submit_order` 用 `PERFORM` 呼叫它，再用 `EXECUTE` 執行組合出來的文字。`nex scan` 的輸出（合成範例）

```text
Snapshot 1: 6 objects, 4 relations, 1 gaps
local  0 files analyzed
pg  2 files analyzed
Unconfirmed:
  pg  functions.sql:16  dynamic_sql: EXECUTE of a text that is put together at run time
```

`nex refs pg::orders --depth 3` 的結果整理如下（合成範例）

| 距離 | 依賴者 | 關係 | 證據 |
| --- | --- | --- | --- |
| 1 | public.save_order(integer,numeric) | 寫入 public.orders | functions.sql:7 |
| 1 | public.open_orders | 讀取 public.orders | tables.sql:4 |
| 2 | public.submit_order(integer) | 執行 public.save_order(integer,numeric) | functions.sql:15 |

- **涵蓋範圍** 資料表、View、materialized view、函式、程序、彙總函式、觸發程序與規則，以及它們的讀取、寫入、執行、外部索引鍵、繼承與分割表。`LANGUAGE sql` 與 `LANGUAGE plpgsql` 的本體、`BEGIN ATOMIC` 和 `DO` 區塊都會分析，行號是檔案中的行號。語法以 PostgreSQL 18 為準。
- **名稱大小寫** 沒加引號的名稱轉成小寫，加引號的保留原樣，超過 63 bytes 的部分截斷。查詢時也一樣，`Orders` 找的是 `orders`，`nex refs 'pg::public."Orders"'` 找的是另一張表。
- **schema** 沒寫 schema 時，只接受唯一且位於 `public` 的物件，否則列出候選。檔案中的 `SET search_path` 與 `set_config` 會依順序套用到後面的陳述式，函式本體則只看函式自己的 `SET search_path` 子句，因為執行時由呼叫端決定。含有 `"$user"` 的其他設定視為不確定。`SET LOCAL` 與 `set_config(…, true)` 只在交易中有效，檔案沒有寫 `BEGIN` 時無法確認執行時有沒有交易，因此兩種情況都會對應：找到同一個物件時照常建立關係，不同則列為 `ambiguous`。此時建立的物件若屬於不同的 schema，會記錄在 `SET LOCAL` 指定的 schema，並列為 `unknown_schema`。
- **多載** 函式名稱包含參數型別，例如 `save_order(integer,numeric)`，查詢時可以省略。`int4` 與 `integer` 等寫法視為相同型別。呼叫依引數的個數與名稱排除不可能的多載，剩下不只一個時列為 `ambiguous`，不從引數推測型別。
- **內建函式** 不列入。`pg_catalog` 與 `information_schema` 的物件也不列入。來源中有函式與內建函式同名而呼叫沒寫 schema 時，列為 `ambiguous`。不是內建又找不到的函式，例如擴充套件提供的函式，列為 `not_found`。
- **暫存表** 不列入，存在期間同名的資料表會被它遮住，建立它的查詢讀取的則是原本的資料表。`COMMIT`、`ROLLBACK`、savepoint、`ON COMMIT DROP`、`DROP` 與 `DISCARD` 都會計入，函式之間互不影響。只在某個分支或迴圈中建立、建立之前可能已經 `RETURN`、由 `PREPARE` 的陳述式建立，或檔案沒有寫 `BEGIN` 卻有 `ROLLBACK` 或 `ON COMMIT DROP` 時，無法確認它是否還在，存取同名的資料表列為 `ambiguous`。`search_path` 也會隨交易還原。若執行工具已將整份腳本包在交易中，腳本又寫了 `BEGIN … ROLLBACK`，nex 仍會把這個 `BEGIN` 之前建立的暫存表視為存在，因此可能漏掉對同名永久表的存取。
- **缺口** `EXECUTE` 的內容是常數時照常分析，其他列為 `dynamic_sql`。其他語言的本體列為 `external_code`。`ALTER … RENAME`、`SET SCHEMA`，以及用 `ALTER FUNCTION` 修改 `search_path` 列為 `unsupported_statement`，nex 只認得原本的定義。`IMPORT FOREIGN SCHEMA` 也是，因為引入的資料表未知。
- **語法錯誤** 只略過出錯的陳述式並列出行號。引號或註解沒有結尾時，該處以後不分析。巢狀太深的陳述式，或扣除 `VALUES` 中的常數列後仍超過 100 萬個詞彙單元的陳述式，列為 `analysis_failed`。
- **psql 與 pg_dump** 可以直接分析 `pg_dump` 的輸出，`COPY … FROM stdin` 的資料會略過。`\copy` 視為讀寫，`\connect` 之後的物件屬於該資料庫，`\i` 列為 `included_file`，被引入的檔案若在來源內會單獨分析。用 `:name` 變數組成的物件名稱列為 `dynamic_sql`。`\if` 的每個分支都分析。
- **與 SQL Server 並存** 不同種類的物件不會互相對應，即使名稱相同或綁定錯誤。C# 中 Npgsql 執行的 SQL 目前列為 `unknown_database_kind`。Python 的 SQL 見 [Python 程式](#python-程式)。
- **改變種類** 該來源的檔案會重新分析。`nex impact` 列出 `database_kind_changed`，不把原有物件當作刪除。
- **舊版 nex** 指定 `postgresql` 後，`.nex/config.toml` 會多一個 `database_kind` 欄位。不認識它的舊版會停止並回報設定無效，不會改寫檔案。只用 SQL Server 且沒有開啟 `--database-from-folder` 時，檔案內容與以前相同。
- **未涵蓋** 以下目前不分析，也不會列為缺口：序列（`nextval`、`OWNED BY`）、型別與 domain 的使用、`%ROWTYPE`、權限、`COMMENT`、`LOCK`、`ALTER ROLE`、`ALTER DATABASE` 或 `ALTER SYSTEM` 設定的 `search_path`、不加括號的欄位式函式呼叫（`row.func`）、自訂運算子與運算子類別背後的函式、文字中的物件名稱（`'orders'::regclass`、`to_regclass`、`pg_get_serial_sequence`）、PL/pgSQL 的 `INTO` 與 `FETCH` 目標註標中的函式、函式外的 `DROP`、函式內資料表與 View 以外的 `DROP`、publication 的 `FOR ALL TABLES` 與 `TABLES IN SCHEMA`，以及 `search_path` 把 `pg_temp` 放在最後的情形，此時同名的資料表其實優先於暫存表。索引、RLS 與 `CREATE STATISTICS` 的運算式只列出呼叫的函式，並算在檔案上。觸發程序用 `REFERENCING` 命名的資料表只有和函式寫在同一個檔案時才能排除。

#### C# 專案

以 Roslyn 分析 `.cs`、`.csproj`、`Directory.Build.props`、`.targets`、`.projitems`、`.sln`、`.slnx` 與 `.dll`。不還原 NuGet，不執行 MSBuild、analyzer 或 source generator。`.dll` 只讀取中繼資料，不會載入執行。

| 關係 | 意義 |
| --- | --- |
| `CALLS` | 方法、建構子、屬性或運算子的呼叫，對應到確定的多載 |
| `USES` | 把方法當作委派傳遞，或物件包含會執行的欄位初始值 |
| `MAY_CALL` | 介面或虛擬成員可能執行的實作。只列出掃描到的實作 |
| `EXECUTES`、`READS`、`WRITES` | ADO.NET 執行的預存程序，以及 SQL 文字使用的物件 |
| `BUILD_CANDIDATE` | 專案引用另一個專案或 DLL。更換後可能需要重新建置，不代表一定會呼叫 |

- **預存程序** `CommandType.StoredProcedure` 加上常數名稱時建立 `EXECUTES`，常數可來自字面值、`const`、串接、`nameof`、只指派一次的區域變數，以及在宣告處給值的 `readonly` 欄位。`CommandType.Text` 的內容交給 SQL Server 分析器，證據仍指向 `.cs`。程序名稱不固定時列為 `dynamic_sql`。
- **組成的 SQL** 同一個方法內以 `=` 與 `+=` 分段組成的區域變數依執行順序還原，也支援串接、`$""`、`string.Concat`、`string.Format`、`Environment.NewLine` 與 `?:`。在同一個運算式中先指派再讀取的變數（例如 `(s = "…") + s`）視為不固定的內容。行號指向寫出該段文字的那一行。
  - 只有部分固定時，名稱完整寫死的物件照常建立關係，另外列一筆 `dynamic_sql`。名稱本身含有或緊接不固定的部分時不建立關係，例如 `"dbo.Orders_" + year`。不固定的部分可以是值、條件、數字或整個子句，都不符合語法時列為 `parse_error`。
  - 不固定的子句可能為資料表取別名，因此這時沒寫 schema 的 `UPDATE`、`DELETE` 目標不建立關係，來源中有同名物件時列為缺口。寫在值的位置時只當作值，例如 `SET Qty = … WHERE`，不考慮它自己帶入 `FROM`。不固定的部分都在 `WHERE` 之後，或在 C# 中是數值時（含沒有格式的 `ToString()`），不可能帶來 `FROM`，因此照常建立關係，例如 `"DELETE FROM Orders WHERE 1 = 1 " + p`。開頭不固定時，沒寫 schema 的名稱也是，因為它可能是 CTE。
  - 分支與迴圈的每種內容都分析，因此可能包含執行時不會同時出現的組合。每個值最多保留 16 種內容，超過時分析保留的部分，另外列一筆 `dynamic_sql`。
  - `StringBuilder`、`Replace` 等方法的結果、欄位與 property 的組合、以 `ref`、`out` 傳出或在巢狀函式中修改的變數、呼叫端給參數的值，以及 enum 的值，都視為不固定。
- **看不到內容的 SQL 呼叫** 無法確認實際執行內容時，以下呼叫列為 `unsupported_database_call`。能對應到掃描來源的方法仍建立 `CALLS`，不論是否有它的 DLL。
  - 在已辨識的連線上執行 SQL 的擴充方法與 Dapper 的 `CommandDefinition`。有 `using Dapper;` 但未還原提供者時，若連線型別未寫命名空間且以 `Connection` 結尾（例如 `FbConnection`），即使其他類別也定義了 `Execute`，仍會標示這個缺口。寫明命名空間時，除內建提供者外也辨識 `FirebirdSql.Data.FirebirdClient.FbConnection`，其他未知型別不單憑名稱結尾判定。
  - Enterprise Library 的 `GetStoredProcCommand`（含以 `var` 接收命令）、LINQ to SQL 的 `ExecuteCommand` 與 `ExecuteQuery`（含在衍生類別中省略 `this` 的呼叫）、NHibernate 的 `CreateSQLQuery`。未還原套件時，依接收物件的型別（例如 `Database`、`DataContext`、`ISession`）判斷。若型別明確指定其他命名空間（例如 `Other.ISession`），不列為缺口。型別名稱不可得時參考匯入的命名空間與建立物件的工廠，無從辨識時可能漏報。
  - Entity Framework 直接執行 SQL 的方法（`ExecuteSqlRaw`、`ExecuteSqlInterpolated`、`ExecuteSql`、`ExecuteSqlCommand`、`FromSqlRaw`、`FromSqlInterpolated`、`FromSql`、`SqlQuery`、`SqlQueryRaw` 等，含 `Async`）。`FromSql` 與 `SqlQuery` 也是其他套件常用的名稱，因此呼叫對象的型別名稱明顯無關時，只有引數像 SQL 才列出。
  - 名為 `ExecuteNonQuery`、`ExecuteScalar`、`ExecuteDataset` 等並收到文字的 helper。
  - 其他沒有掃描、也沒有宣告的方法，只要有引數可還原成像 SQL 的文字，說明為 `… gets SQL, but its code is not analyzed`。判斷依據是陳述式的開頭與結構，`"Select a file"` 與 `"Update failed"` 不算。直接對文字呼叫 `Replace`、`Trim` 等字串方法時，依原本的文字判斷，先存入變數或再與其他文字串接時則視為不固定。只寫程序名稱的文字、關鍵字本身不固定的文字（例如 `"SELECT " + p`）、省略 `FROM` 又沒有條件的 `DELETE Orders`、少見的開頭（例如 `GRANT`、`BACKUP`）、沒有緊接括號的 `CALL save_order`，以及只有字首大寫而讀起來像句子的 SQL（例如 `"Delete from Orders"`）也不算。反過來，`"select file from list"` 這類與 SQL 結構相同的句子會列入。方法可能只是記錄文字，確定會執行時請用 `[[sql_calls]]` 宣告。.NET 本身的方法、建構子與委派不列入。
- **自訂的 SQL helper** 專案用自己的方法執行 SQL，而方法來自沒有掃描的 DLL，或 nex 看不出參數會被執行時，在 `.nex/config.toml` 宣告：

  ```toml
  [[sql_calls]]
  type = "DbHelper"               # 或完整名稱 "Shop.Data.DbHelper"
  methods = ["LoadTable", "RunSql"]
  sql_argument = 0                # 第幾個參數是 SQL，從 0 起算
  ```

  - 該引數與 `SqlCommand` 的文字以相同方式分析（T-SQL），只有名稱的文字視為執行該程序，內容不固定時列為 `dynamic_sql`。方法在掃描的來源中時，`CALLS` 照常建立。
  - `sql_argument` 依方法宣告的順序計算，擴充方法的 `this` 參數也算一個。具名引數在看得到方法宣告時會對應到正確的參數，看不到時列為 `dynamic_sql`。`params` 只看指定的那一個引數。
  - 能解析型別時以型別比對，繼承或覆寫宣告類別的方法，以及實作所宣告介面的方法也算。缺少 DLL 時以程式寫出的型別名稱比對，`type` 是完整名稱時，寫出該名稱的檔案還要有對應的 `using`、別名或命名空間。欄位、回傳型別或基底類別寫在其他檔案時，看的是那個檔案。型別名稱沒有出現在掃描的來源中時無法比對，例如 `Create()` 在 DLL 中的 `Factory.Create().RunSql(…)`。外層類別也在缺少的 DLL 中時，巢狀類別要以完整名稱呼叫，或另外宣告外層類別。基底類別在缺少的 DLL 中，而衍生類別自己也有同名方法（覆寫除外）時，不推測呼叫的是哪一個：能確定是衍生類別的方法就不套用宣告，否則列為 `unresolved_call`。自己的類別實作缺少的介面時也一樣：以介面型別呼叫（`IDb db`）會套用宣告，以類別型別呼叫（`Repo repo`）則視為 `Repo` 自己的方法，不套用也不列缺口。需要時另外宣告該類別，例如 `type = "Shop.Repo"`。
  - 多載的 SQL 位置不同時，可以為同一個方法寫多筆宣告。每一筆都套用到所有多載，因此其他文字參數落在宣告的位置時也會視為 SQL。看得出是連線、交易等型別的引數會略過，收到命令時以命令的文字為準。有文字但不在宣告的位置時列為 `unsupported_database_call`。
  - 改變宣告後 `nex status` 顯示索引過期，下次掃描重新分析 C#。沒有宣告時，設定檔與結果都和以前相同。不認識這個欄位的舊版 nex 會停止並回報設定無效，不會改寫檔案。
- **資料庫** 支援 `System.Data.SqlClient` 與 `Microsoft.Data.SqlClient`，沒有還原套件也能辨識。其他類別即使叫做 `SqlCommand` 也不算。來源要先用 `nex bind` 綁定資料庫，否則列為候選。
- **方法識別** 組件名稱加上完整簽章，例如 `Shop.Server:Shop.OrderService.Save(Shop.Order)`。同名方法、多載與不同組件的同名型別都會分開。
- **跨來源** 呼叫其他來源的方法時，組件名稱與簽章都要相符。兩個來源建置同名組件時列為 `ambiguous`，來源的簽章與使用中的 DLL 不同時列為 `not_found`，不會猜測。
- **DLL 不在 repository 中** `HintPath` 或套件指向的檔案不存在，但掃描的來源中只有一個專案產生該組件時，會改用那個專案的原始碼。
- **名稱寫法** 查詢接受名稱結尾，例如 `OrderService.Save`、`Shop.OrderService.Save(Shop.Order)`、`Server.csproj` 與 `libs/Shared.dll`。符合多個物件時會列出完整 ID。
- **條件** 以 `Release` 與 `AnyCPU` 求值，多目標專案只分析第一個目標。其他 `#if` 區塊列為 `conditional_code`。引用只要在某個組態成立就會列為建置候選，包含只在該組態定義的變數與 `<Choose>`。組態與平台取自 `Release`、`Debug`、`AnyCPU` 與專案檔中出現的名稱，組合超過 64 種時列為缺口。
- **沒有專案檔的 `.cs`** 同一來源中一起分析。專案存在但沒有編譯的檔案列為 `not_compiled`。
- **語法錯誤** 只略過該檔案，列為 `parse_error`。超過 4 MiB、巢狀超過 100 層或變數展開過大的專案檔列為 `analysis_failed`，不影響其他檔案。
- **未涵蓋** `.razor`、`.cshtml`、`.xaml`、VB、F#、產生的原始碼、反射、相依性注入的設定，以及委派最後呼叫哪個方法。Entity Framework 的 LINQ、model 對應與 migration 執行的 SQL 不分析，也不列缺口。`.vbproj` 與 `.fsproj` 不讀取，它們引用共用 DLL 時不會列為建置候選，也沒有提示，更換 DLL 時請另外確認。
- **.NET 的型別** 所有專案都沿用舊版分析程式的宣告，與執行分析程式的 .NET 版本無關。除了 `System.Collections.Immutable` 與 `System.Reflection.Metadata` 沿用 Roslyn 相依的 9.0.0 版，其餘使用 .NET 8 參考組件。專案自己的方法即使與較新 .NET 的方法同名，仍會列入。
- **外部套件** 除了上述資料庫呼叫，對 .NET 與未掃描套件的呼叫不列入圖，也不算缺口。看不出型別的呼叫只有在掃描的來源中有同名成員時才列為 `unresolved_call`。泛型條件或介面繼承了數個型別，其中有缺少的型別時（例如 `where T : IKnown, IMissing`），同名方法可能在缺少的那一個。因此呼叫也列為 `unresolved_call`，不從引數推測。`IKnown` 自己繼承 `IMissing` 時不受影響。

##### 更換共用 DLL

```sh
nex refs server::libs/Shared.dll --depth 9
```

距離 1 是直接引用該檔案的專案，距離 2 以上是引用那些專案的專案，關係都是 `BUILD_CANDIDATE`。相對路徑、變數、`Directory.Build.props` 與大小寫不同的寫法都會對應到同一個檔案。不同資料夾的同名 DLL 視為不同檔案。DLL 要在來源資料夾內才能查詢，nex 不會讀取來源以外的檔案。

#### Python 程式

分析 `.py` 與 `.pyw` 中以 psycopg 3、psycopg2、asyncpg，或 SQLAlchemy 的 `text()` 執行的原生 SQL，以及函式之間的呼叫。不需要安裝 Python 或任何套件，也不執行專案的程式。

假設 `local` 的 `checkout.py` 使用 `server` 的 `OrderService`，後者用 psycopg 執行 `SELECT save_order(%s, %s)`，另一個方法則用 f-string 組出欄位名稱。

```sh
nex add ../server --as server --allow-external
nex add ../db --as db --database postgresql --allow-external
nex bind server db
nex scan
nex refs db::orders --depth 3
```

`nex scan` 的輸出（合成範例）

```text
Snapshot 1: 6 objects, 4 relations, 1 gaps
local  1 files analyzed
server  3 files analyzed
db  1 files analyzed
Unconfirmed:
  server  src/shop/services/orders.py:16  dynamic_sql: the text of execute is not constant
```

`nex refs db::orders --depth 3` 的結果整理如下（合成範例）

| 距離 | 依賴者 | 關係 | 證據 |
| --- | --- | --- | --- |
| 1 | db · public.save_order(integer,numeric) | 寫入 public.orders | orders.sql:6 |
| 2 | server · src.shop.services.orders.OrderService.save | 執行 public.save_order(integer,numeric) | src/shop/services/orders.py:11 |
| 3 | local · checkout.submit | 呼叫 OrderService.save | checkout.py:5 |

- **執行 SQL 的呼叫** psycopg 的 `execute`、`executemany`、`stream`、`copy`、`copy_expert`、`copy_from`、`copy_to`、`callproc`、`execute_values` 與 `execute_batch`；asyncpg 連線與連線池的 `execute`、`fetch`、`fetchrow`、`fetchval`、`executemany`、`prepare`、`cursor` 與 `copy_…`；SQLAlchemy 的 Engine、Connection、Session 與它們的 async 版本執行的 `text()` 和 `exec_driver_sql`。
- **型別要能確認** 連線、cursor 等物件的型別取自 import、賦值、`with … as`、型別註記、函式回傳、屬性，以及呼叫端傳入的物件。看不出型別但像是執行 SQL 的呼叫列為 `unknown_command`，不會只憑 `execute` 這個名稱認定。從資料庫物件的方法或屬性取得、而 nex 不認得的物件也是這樣處理。自己類別的 `execute` 只算一般呼叫。值來自函式庫物件（例如 `request.app.state.service`）、`None` 或看不出來時，採用變數、參數、屬性或回傳的型別註記，以及 `cast` 與 `isinstance`。
- **部分已知的對象** 同一個值有時看得出型別、有時看不出時，已知的對象列為 `MAY_CALL`，另外保留 `unknown_command` 或 `unresolved_call`。測試檔案中的類別（`test`、`tests` 資料夾、`test_*.py`、`*_test.py`、`tests.py` 與 `conftest.py`）只代表測試傳入的假物件，不能證明其他檔案的型別。`conn or connect()` 這類補上預設值的寫法，以預設值的型別為準。
- **SQL 文字** 可還原常數、三引號、串接、`+=`、`join`、`format`、`%`、f-string、`textwrap.dedent`、其他檔案的常數與 `psycopg.sql`。分支中的每種內容都分析，組合時每種搭配都分析，因此可能包含執行時不會同時出現的搭配。每個值最多保留 16 種內容，超過時分析保留的部分，另外列一筆 `dynamic_sql`。其他列為 `dynamic_sql`，內容由參數傳入的 helper 也是，缺口列在 helper 內。行號是原始檔的行號，文字來自其他檔案時指向執行它的那一行。
- **屬性的值** 類別屬性除了自己的值，也計入衍生類別與 mixin 的值、方法或 property 的覆寫、`setattr`，以及從外部的指定。dataclass 等以建構子設定的欄位、`Protocol` 的屬性，以及名稱不固定的 `setattr` 可能有看不到的值，因此已知的值照常分析，另外列一筆 `dynamic_sql`。沒有人改變的類別常數不會有缺口。
- **參數** `%s`、`%(name)s` 與 `:name` 先換成資料庫接受的寫法再解析。不支援名稱放在參數中的寫法，它們在執行時也不會成功。
- **資料庫種類** psycopg 與 asyncpg 一定是 PostgreSQL。SQLAlchemy 取自 URL 開頭，例如 `postgresql+psycopg://`。URL 來自環境變數等看不出種類時，來源綁定到 PostgreSQL 就視為 PostgreSQL，否則列為 `unknown_database_kind`。SQL Server 是未指定時的預設種類，不能當作證明，因此要在 URL 寫明 `mssql`。來源同樣要先用 `nex bind` 綁定資料庫。
- **名稱** 函式與方法以來源資料夾算起的路徑命名，例如 `src.shop.orders.OrderService.save`，查詢接受名稱結尾。函式中的函式算在最外層的函式上，不在函式內的程式算在檔案上。
- **關係** `CALLS` 是呼叫，也包含建構子、property、裝飾器與 `with` 的方法。`USES` 是把函式當作值傳遞，也包含 FastAPI 的 `Depends` 與 `Security`，寫在預設值、`Annotated` 或它的別名中都可以。`MAY_CALL` 是衍生類別或符合 `Protocol` 的類別可能執行的方法，以及對象不只一種或不完全確定的呼叫。
- **import** 依套件資料夾（`__init__.py`）、檔案所在與外層資料夾、它們的 `src`，再到其他來源尋找。可能是好幾個檔案，或只在不常見的位置找到時列為 `ambiguous`。`sys.path` 的修改不計入。
- **看不出對象的呼叫** 專案中有同名函式時才列為 `unresolved_call`，每個函式一筆，用 `getattr`、`eval` 或 `exec` 執行的呼叫也是。專案定義了 `get` 這類常見名稱時，這種缺口會比較多。從函式庫物件取出的物件（例如 `container.resolve(X).save()`），專案的類別有同名方法時也列入，但名稱與字串、清單、字典等的方法相同時（例如 `get`、`add`、`update`），只列 `request.app.state`、`flask.g` 與 `current_app.extensions` 這類存放專案物件的位置。
- **SQLAlchemy** 從 `__tablename__`、`__table_args__`、`__table__` 與 `Table()` 取得表名。明確指定的 schema 優先，否則沿用宣告式基底或資料表的 `MetaData`。例如 `session.execute(select(Order))` 讀取訂單表，`session.add(Order())` 寫入該表。單獨建立語句不算執行。
- **Django** 依 `Meta.db_table` 或應用程式標籤與模型名稱決定表名。支援常見的 QuerySet 查詢、批次更新與刪除，以及逐筆走訪或索引後的 `save()`、`delete()`。例如 `Order.objects.filter(active=False).delete()` 只記寫入。
- **ORM 限制** 無法確認的模型、schema、關聯載入、複雜條件與多表繼承會保留 `unsupported_database_call`，每個函式合併一筆。已列出的表可能只涵蓋部分依賴。自訂 manager、投影、單純存取關聯屬性（如 `order.items`）、只修改物件再 `commit` 的寫入尚未完整追蹤。查詢存入變數後再寫入可能多列一次讀取。
- **其他資料庫呼叫** 由型別不明的物件執行時（例如 alembic 的 `op.execute(t.update())`）列為 `unknown_command`。這些函式仍可能使用資料表，不能當作沒有依賴。sqlite3、MySQL、pyodbc、pandas 與 Django 連線直接執行的 SQL 也列為 `unsupported_database_call`。`DataFrame.to_sql` 看不出對象的型別，列為 `unknown_command`。
- **虛擬環境** 含有 `pyvenv.cfg` 或 `conda-meta` 的資料夾，以及 `site-packages`、`dist-packages`、`__pypackages__`、`.tox`、`.nox` 與 `.eggs` 中的 Python 檔案不分析，計入 `skipped`。只憑 `venv` 這個名稱不會略過。其中的其他語言照常分析。
- **語法錯誤** 以 Python 3 的語法解析，出錯時略過整個檔案，列為 `parse_error`，Python 2 的檔案也是。巢狀太深的檔案列為 `analysis_failed`。不影響其他檔案。
- **未涵蓋** 以下不分析，也不會列為缺口：`.pyi`、`.ipynb`、樣板與設定檔中的 SQL、猴子補丁、框架依名稱或設定執行的函式、呼叫從參數收到的函式（傳入的地方有 `USES`）、`globals()[名稱]()`、用 `type(名稱, …)` 建立的類別、對型別不明的物件指定的屬性與讀取的 property、函式庫類別自己的方法（例如 `x: lib.Client` 的 `x.save()`）、`unittest.mock` 的物件、psycopg 以 `row_factory` 建立的物件、從 `json`、`os.environ` 等標準函式庫取得的值、運算子與 `len()` 等內建函式背後的特殊方法、在別的函式中加入清單的內容，以及分開執行的陳述式之間的暫存表與 `SET search_path`。

#### 查詢

`nex deps`、`nex refs`、`nex path`、`nex explain` 只讀取最近一次發布的快照。

### 重新掃描與索引狀態（已可使用）

修改檔案後再執行一次 `nex scan`。檔案、設定與分析器都沒有變動時沿用上次的分析，不啟動 worker，也不建立 Compilation。

- **SQL Server 與 PostgreSQL** 只重新分析內容不同的腳本。
- **Python** 檔案會互相影響，任何 Python 檔案變動時，所有來源的 Python 都重新分析。綁定改變時，只有不知道資料庫種類的 SQL 會跟著改變。
- **C#** 檔案會互相影響，因此任何 C# 檔案、專案檔或 DLL 變動時，所有來源的 C# 都重新分析。只改 `.sql` 時不會。
- **關係** 每次都用全部分析結果重新對應，結果與完整掃描相同。
- **判斷方式** 比對檔案內容，不看修改時間。更新到支援新語言的 nex 後，來源中有這種檔案時顯示 `outdated`，但不把那些檔案列為新增。更新 worker 或 .NET 執行環境後會全部重新分析。
- **完整掃描** `nex scan --full` 不使用保存的分析。原本有檔案的來源變成空資料夾時，`nex scan` 會停止，確定要清空才用 `--full`。
- **併發** `nex scan --jobs <n>` 限制同時分析的檔案數，可用 1 到 64，預設 2。數字較大時較快，但使用更多 CPU，結果完全相同。超出範圍或不是數字時不會掃描。`nex impact` 固定使用 2。成本見[量測結果](docs/PERFORMANCE.zh-TW.md)。
- **中斷** 掃描被中斷時不發布，正在執行的 worker 也會停止。
- **保存的內容** `.nex/index.db` 保存物件名稱、關係、相對路徑、行號、缺口說明與內容的雜湊，不保存腳本或程式的原文。C# 與 Python 內的 SQL 也只保存分析結果與雜湊，因此更新 SQL 分析器後會連同它們重新分析一次。雜湊無法還原內容，但拿到索引又知道檔案其他內容的人，可以逐一試出其中的簡短密碼。請像原始碼一樣保管 `.nex`，不要提交或分享。

`nex status` 不分析程式，只比對目前的檔案與最近的快照。輸出（合成範例）

```text
Snapshot 2 (2026-01-05T02:10:16Z): outdated; run `nex scan`
local  current  commit 1a0609ecd149
server  current  commit fe4f7c76c8c8
db  outdated  commit ffff3bd48bc5, 3 uncommitted
  added  procs/ArchiveOrder.sql
  deleted  procs/CloseOrder.sql
  modified  procs/SaveOrder.sql
```

- **狀態** `current` 表示索引與檔案一致，`outdated` 表示需要重新掃描，`offline` 表示資料夾打不開或變成空的，`not scanned` 表示快照中沒有這個來源。
- **未提交** 包含已修改、已刪除與未追蹤的檔案，清單在 `nex status --json`。只有提交而內容相同時，索引仍是 `current`。
- **Git** 不是必要條件。沒有 repository、沒有安裝 Git，Git 因擁有者不同而拒絕讀取，或超過 60 秒沒有回應時，仍以檔案內容判斷。只使用 `PATH` 中絕對路徑的 `git`。nex 不寫入來源的 repository，也不執行其中設定的 hook、filter 或 fsmonitor。使用 Git LFS 等 filter 的檔案可能多列為未提交。

### 修改會影響誰（已可使用）

`nex impact` 比對最近的快照與目前的檔案，包含未提交的修改。它不會發布新的快照，所以可以邊改邊執行。以上面的修改為例（合成範例）

```text
Compared with snapshot 2 (2026-01-05T02:10:16Z)
local  no changed files
server  no changed files
db  3 changed files
  added  procs/ArchiveOrder.sql
  deleted  procs/CloseOrder.sql
  modified  procs/SaveOrder.sql
deleted  db::dbo.closeorder  procs/CloseOrder.sql:1
  1  old  server::Shop.OrderService.Close(System.Int32)  EXECUTES db::dbo.closeorder  OrderService.cs:16
  2  old  local::Web.Checkout.Cancel(System.Int32)  CALLS server::Shop.OrderService.Close(System.Int32)  Web/Checkout.cs:6
modified  db::dbo.saveorder  procs/SaveOrder.sql:1
  1  both  server::Shop.OrderService.Save(System.Int32)  EXECUTES db::dbo.saveorder  OrderService.cs:9
  2  both  local::Web.Checkout.Submit(System.Int32)  CALLS server::Shop.OrderService.Save(System.Int32)  Web/Checkout.cs:5
added  db::dbo.archiveorder  procs/ArchiveOrder.sql:1
```

每個物件下方依序是距離、來自哪一張圖、依賴者、關係、被依賴者與位置。

`--json` 列出全部。`changes` 是變更的物件，`dependents` 是所有變更共用的依賴者，每個關係只列一次，並附上兩張圖各自的距離（到最近的變更）與位置。要找某個變更影響誰，從它的 `object` 開始，找出 `uses` 相同的項目，再用這些項目的 `object` 繼續找。變更的 `old` 有位置時走有 `old` 的項目，`new` 有位置時走有 `new` 的項目。

| 變動 | 呼叫端的來源 |
| --- | --- |
| `deleted` | 快照中的舊圖 |
| `added` | 目前檔案的新圖 |
| `modified` | 兩張圖的聯集，以 `old`、`new`、`both` 標明 |
| `unconfirmed` | 物件所在的圖。無法確認是否已刪除或變動，並附上原因 |

- **修改** 物件的內容不同就算修改，只有註解、空白或位置不同則不算。檔案中不屬於任何物件的內容改變時，例如 `using` 或常數，該檔案的物件都列為可能受影響（`surroundings`）。內容相同但使用的物件不同時也算（`relations`），例如改了綁定。
- **簽章** 方法改名或改參數後是另一個物件，舊的列為 `deleted`，新的列為 `added`。
- **選項** `--base <快照>` 指定較早的快照，`--depth <n>` 限制距離，預設不限。重新掃描後最近的快照已包含修改，要改用 `--base`。可用的編號列在 `nex status`。
- **保留數量** 保留最近 10 份不同的快照。沒有變動的掃描只更新編號，不佔用名額，舊編號仍可用於 `--base`。舊版 nex 建立的快照可以查詢，但不能當作基準，請先重新掃描。
- **不算刪除** 來源離線、從設定移除、檔案無法讀取、語法錯誤或缺少 worker 時，相關物件不會列為 `deleted`，原因列在 `Unconfirmed`。離線來源的呼叫端仍從舊圖列出，標為 `old`。方法移進停用的 `#if` 時也列為 `unconfirmed`，因為 nex 沒有分析那一段。資料夾改成獨立來源而檔案仍在時列為 `moved_source`。
- **無法比對** C# 檔案互相影響。有檔案不能分析，或來源離線、新加入時，使用的物件因此不同的方法列為 `unconfirmed`，不直接算修改。含有停用的 `#if` 或沒有專案編譯的檔案不影響其他內容的比對。只要有無法確認的部分，就不會顯示 `No object changed`，JSON 的 `complete` 為 `false`。
- **查不到的使用者** 常數與型別不是圖中的物件。它們改變時會列為 `untraced`，請另外確認其他檔案是否使用。

### 從一張表追到呼叫端

`nex refs db::dbo.Orders --depth 3` 的結果整理如下（合成範例）

| 距離 | 依賴者 | 關係 | 證據 |
| --- | --- | --- | --- |
| 1 | db · dbo.SaveOrder | 寫入 dbo.Orders | procs/SaveOrder.sql:5 |
| 2 | server · OrderService.Save | 執行 dbo.SaveOrder | src/OrderService.cs:14 |
| 3 | local · Checkout.Submit | 呼叫 OrderService.Save | Web/Checkout.cs:9 |

同名資料庫物件會列出候選。動態 SQL 等無法確認的引用會標記為分析缺口。查不到呼叫端時，請先確認來源是否齊全，並用 `nex status` 確認索引是否過期。

### 日常工作

| 指令 | 用途 |
| --- | --- |
| `nex status` | 查看各來源版本與索引狀態 |
| `nex scan` | 更新索引，只分析有變動的部分 |
| `nex impact` | 查看目前的修改影響誰，包含已刪除的物件 |
| `nex scan --jobs 2` | 限制同時分析的檔案數，預設 2 |
| `nex mcp --stdio --workspace .` | 讓本機 Agent 唯讀查詢已發布的快照 |

### MCP 唯讀查詢

在本機 MCP 用戶端設定程式 `nex`，參數為 `["mcp", "--stdio", "--workspace", "."]`，工作目錄設為已初始化的專案。工作區只在啟動時指定。標準輸入與輸出每行一則 JSON-RPC。完成握手後呼叫工具，例如

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"nex_refs","arguments":{"object":"db::dbo.Orders","depth":3}}}
```

| 工具 | 參數與結果 |
| --- | --- |
| `nex_status` | 無參數。與 `nex status --json` 相同的狀態 |
| `nex_find` | `query` 依 ID 或名稱片段搜尋，忽略大小寫 |
| `nex_deps`、`nex_refs` | `object` 指定物件，可加 `depth`，預設 1。有可能的使用者時，`nex_refs` 在 `data` 之外多回傳 `possible_users`，`candidates` 是已知的候選數 |
| `nex_path`、`nex_explain` | `from` 與 `to` 指定起終點，可加 `depth`，預設不限 |
| `nex_impact` | 可選 `base` 快照編號及 `depth`。比對基準與最近一次發布的快照，預設以前一份為基準，只有一份時與自身比較。要包含未掃描修改請在終端機執行 `nex impact` |
| `nex_gaps` | 列出快照中的分析缺口與位置。可用 `file`（路徑或路徑結尾，可加 `alias::`）、`code`（例如 `dynamic_sql`）與 `object`（引用可能指向的物件）篩選，同時使用時都要符合。快照中沒有這個檔案、代碼或物件時回報錯誤。`object` 只比對候選 ID，沒有候選的缺口不會列出 |

每次查詢都會比對來源檔案雜湊，回傳 `snapshot`、`stale` 與 `data`。只有 `nex_status` 另外查詢 Git，因此較慢。過期、離線或尚未掃描時 `stale` 為 `true`。工具不會啟動分析器、發布快照、接受 SQL 或讀取指定路徑。若 SQLite 回報 `readonly_index`，請工作區管理者允許 SQLite 在 `.nex/` 建立 WAL 和 SHM 輔助檔，或用 SQLite 備份功能提供一致的副本，放在可寫入的 `.nex/`。不可只複製使用中的 `index.db`。

### 安裝與解除安裝

以下指令會安裝最新的正式版。支援 Windows x64 和 Linux x64，不需要系統管理員權限。重跑安裝指令即可更新。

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

- 套件包含 nex、SQL Server 與 C# 的分析程式，以及兩者共用的 .NET 10 執行環境。Linux x64 套件下載約 48 MB，解壓後約 120 MB。大小隨平台和修補版本而異。
- Windows 安裝在 `%LOCALAPPDATA%\Nex`，並將其中的 `bin` 加入使用者 PATH。Linux 安裝在 `~/.local/share/nex`，指令是 `~/.local/bin/nex` 連結。兩處的 `versions` 資料夾由安裝程式管理，更新時會刪除其中的舊版本。`versions` 本身不能是連結。要放到其他磁碟時，請將外層的 `Nex` 或 `nex` 資料夾做成連結。
- 安裝前會核對 SHA-256。下載、解壓縮或替換失敗時，既有版本仍可使用。
- 掃描進行中時，Linux 可以更新，該次掃描會用舊版完成，舊版留到下次安裝再刪除。Windows 會停止更新並提示先關閉 nex。兩者都不會在掃描進行中解除安裝。
- 解除安裝會移除程式、分析程式、執行環境與 PATH 設定。各專案的 `.nex/`、XScanner 和其他檔案都會保留。
- 指定版本時先設定 `NEX_VERSION`，例如 `v0.1.0`。離線安裝時將 `NEX_DIST` 指向放有壓縮檔與 `SHA256SUMS` 的資料夾，再執行下載好的安裝腳本。
- Windows x64 請依 [.NET 10 支援清單](https://github.com/dotnet/core/blob/main/release-notes/10.0/supported-os.md#windows) 選用仍受支援的版本。清單最早列出 Windows 10 1607 企業版與 Windows Server 2012，其中 Server 2012 與 2012 R2 需要延伸安全性更新（ESU）。
- Linux x64 的分析程式需要 [glibc 2.27 以上](https://github.com/dotnet/core/blob/main/release-notes/10.0/supported-os.md#libc)、`libgcc_s.so.1`、`libstdc++.so.6`（.NET 10.0.16 套件使用到 `GLIBCXX_3.4.22`）與 [OpenSSL 1.1.1 以上](https://learn.microsoft.com/zh-tw/dotnet/core/compatibility/cryptography/10.0/openssl-version-requirement)（`libssl`），不需要 ICU。安裝時還需要 `flock`，一般系統已內建於 util-linux。Alpine 等使用 musl 的系統無法掃描，其他指令不受影響。
- 升級分析程式後，既有的快照仍可查詢。第一次 `nex scan` 會重新分析 C# 和 SQL Server 檔案，後續掃描再沿用新的快取。
- .NET 執行環境與參考組件、Roslyn、ScriptDom 和 nex 使用的 Rust 套件的授權聲明在安裝資料夾的 `licenses`。

### 發布新版

1. 更新根目錄 `Cargo.toml` 的版本，執行 `cargo check --workspace` 更新 `Cargo.lock`，兩個檔案一起提交並合併到 `master`。nex 與分析程式都使用這個版本。
2. 推送同版本的 tag，例如 `v0.1.0`。GitHub Actions 會建置、測試安裝流程，並建立草稿 Release。
3. 在 GitHub 檢查草稿後按下發布，安裝指令才會取得新版。

### 實作方向

- **Rust 核心** 管理 CLI、來源、排程、跨來源解析、圖查詢、SQLite 快照與 MCP。每個工作區使用獨立的 `.nex/`，保留既有 XScanner 資料。
- **分析器** 掃描時才啟動 .NET worker，使用 Roslyn 和 ScriptDom 解析 C# 與 T-SQL。PostgreSQL 使用編譯在 nex 內的 PostgreSQL 解析器（`pg_query`），從原始碼建置時需要 C 編譯器與 libclang。`PATH` 中有 `protoc` 時，`pg_query` 會用它重新產生程式，並可能改寫 cargo 下載的原始碼，建置時請避免。T-SQL 分批處理，C# 一次處理所有來源。同一時間只執行一個 worker，`--jobs` 限制它同時分析的檔案數。PostgreSQL 一次只分析一個檔案，Python 使用編譯在 nex 內的 Ruff 解析器（`ruff_python_parser`）並用一個執行緒分析所有來源，兩者都不受 `--jobs` 影響。第一階段以本機 SQL 腳本為主。分析器以註冊方式接入，共用 `crates/nex-core/src/analysis.rs` 的輸出契約與 `contract.rs` 的測試。worker 的協定寫在 `crates/nex-analyzers/src/worker.rs`。
- **效能** 無變更時沿用保存的分析。掃描中斷保留上一份完整快照。XScanner 與 Nex 的時間、CPU、峰值記憶體及解析結果記錄在 [docs/PERFORMANCE.zh-TW.md](docs/PERFORMANCE.zh-TW.md)，用 `scripts/nex/measure.py` 重新量測。MCP 連續查詢的時間用 `scripts/nex/measure_mcp.py` 量測。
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
