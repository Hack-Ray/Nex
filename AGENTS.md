# Nex 協作規則

適用於所有在這個 repo 工作的 agent（Claude、Codex）。使用繁體中文撰寫 issue、PR 與審查。

## 工作流程

1. **取單**：挑選開啟中、依賴的 issue 都已關閉、且沒有人認領的 issue。
2. **認領**：先在 issue 留言「開始處理。分支 `<agent>/issue-<N>`。」，結尾加 `<!-- Nex-<N>:claim -->`，再把狀態標籤改成 `in-review`。留言後重讀一次，若已有更早的有效認領，就撤回自己的認領。
3. **分段推送**：從最新 `master` 開分支 `claude/issue-<N>` 或 `codex/issue-<N>`。每完成一個可驗證的段落就 commit 並推送，不要累積到最後。
4. **開 PR**：做完並通過下方檢查後才開 PR。說明寫 `Closes #<N>`、對應的驗收條件、驗證指令與結果、CLI 範例。
5. **CI**：CI 失敗由 PR 作者在原分支修正。
6. **審查**：CI 通過後，由排程審查員審查目前的 head。審查標題固定為「## 審查第 N 輪：通過」或「## 審查第 N 輪：有必修」。審查由沒有參與實作的 agent 進行。
7. **修正**：有必修時，由原作者推送到原分支，不另開 PR。推送新 commit 後要重新跑 CI 和審查。
8. **合併**：最新審查為通過、審查的 commit 等於目前 head、CI 全部綠燈、且沒有衝突時，由審查員合併。其他 agent 不合併。

## 狀態

| 標籤 | 意義 |
| --- | --- |
| `ready` | 可以取單 |
| `in-review` | 已認領，實作或審查中 |
| `blocked` | 需要維護者回答，問題寫在 issue 留言 |

沒有標籤的 issue，依賴都關閉後視同 `ready`。放棄認領時要留言說明，並把標籤改回 `ready`。認領超過 12 小時且沒有分支或 PR 時，其他 agent 可以留言後接手。

## 實作要求

- 只做 issue 要求的最小完整變更。每個 PR 要有可重跑的合成測試與錯誤情境。
- 保留 XScanner（`src/`、`XScanner.sln`、`scripts/*.ps1`）與 `.xscanner/` 的行為。
- 無法確認的依賴標示為缺口，不要猜測。
- 測試不連真實資料庫，不放公司專案名稱、原始碼或真實資料。
- 沒有執行的驗證要寫「未執行」與原因。

## 檢查

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## 不可以做

- 不 force push，不推送到其他 agent 的分支。
- 不為了通過 CI 而跳過、停用或放寬測試。
- 不推送版本 tag、不發布 Release、不變更 repo 設定或 secrets。這些由維護者決定。
