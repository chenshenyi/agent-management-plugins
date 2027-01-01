# agent-management-plugins

[Agent Management](https://github.com/chenshenyi/agent-management) 的 extension 市集。在 App 的「設定 → 核心 extension → 可安裝」安裝；有預建執行檔的直接下載安裝，不需要 Rust；沒有的在 macOS 沙箱裡建置。執行一律在沙箱裡，只有你同意的權限。

| 名稱 | 做什麼 | 權限 |
|---|---|---|
| `awake` | 狀態列：不讓電腦休眠（螢幕保持亮，或螢幕可以關） | 執行 `caffeinate` |
| `bookmarks` | 右側欄分頁：每個資料夾存的網頁；也加上 `agent-management bookmark`、對話引用與網頁工具列的按鈕 | 打開網頁、改剪貼簿（都只在你點擊或下命令時） |
| `system` | 狀態列：CPU、記憶體、磁碟、網路、電池 | 讀磁碟可用空間（不給也能用，只是不算系統可以清掉的部分） |
| `tracking` | 側欄卡片：分支跟上游差幾個 commit | 讀匯入的資料夾、執行 `git` |
| `http-client` | 右側欄分頁：送出 `.http`／`.rest` 檔的請求（HTTP、SSE、WebSocket、TCP、GraphQL），點了才送。用法見 [它的說明](plugins/http-client/README.md) | 讀匯入的資料夾、連網路 |
| `jira` | 右側欄分頁：列出、搜尋 Jira 單，改狀態、指派、留言、改欄位、開新單、記工時、連結。用法見 [它的說明](plugins/jira/README.md) | 連網路、讀匯入的資料夾（看分支名稱裡的單號，不給也能用） |
| `coffee` | 狀態列：讓螢幕亮一小時，不必讓 App 一直開著 | 執行 `caffeinate`、`pgrep`、`kill`，停其他程式 |
| `branch-age` | 側欄卡片：最後一次 commit 多久前 | 讀匯入的資料夾、執行 `git` |

`awake`、`system`、`tracking`、`bookmarks` 原本內建在 App 裡。

## 寫一個

用 Claude Code 開這個 repo，說「幫我做一個…的 extension」，它會照 [`create-extension`](.claude/skills/create-extension/SKILL.md) 這份 skill 做：判斷做不做得到、建檔、測試、在沙箱裡試裝。
自己寫也可以照著那一份。

- `sdk/`：請求與回答的型別，`run`（協定 2、5、6，問一次開一次；5 可以請主程式打開網址與複製，6 可以加命令、引用與網頁按鈕）與 `run_persistent`、`push`（協定 3，一直開著、可以主動推更新）。
- 每個 extension 一個資料夾：`plugin.json`、`Cargo.toml`、`src/`、`locales/<代號>.toml`；加進 `Cargo.toml` 的 `members` 與 `.agent-management/marketplace.json`。
- 預建執行檔：升版推到 `main` 後，[Artifacts workflow](.github/workflows/artifacts.yml) 建兩種架構、發到 Releases，再開 PR 把網址與雜湊寫進 `plugin.json` 的 `artifacts`（不要手改）。
  PR 合併前，新版照舊從原始碼建置。repo 沒允許 Actions 開 PR 時，workflow 只推分支並在執行紀錄印出開 PR 的連結。
- 協定、權限與欄位見 App 的 `docs/extensions.md`。`cargo test` 跑測試。
