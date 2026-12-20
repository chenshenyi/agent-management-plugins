# agent-management-plugins

Agent Management（管理 Claude Code session 的 App）的 plugin 市集，用來測試「從 git repo 安裝 plugin」。

```sh
agent-management plugin marketplace add <擁有者>/agent-management-plugins
agent-management plugin install clock@am-samples          # 先看來源與 commit
agent-management plugin install clock@am-samples --yes    # 建置並安裝（要裝好 Rust）
```

視窗裡在「設定 → Plugins → 市集」做同樣的事。

| plugin | 放在哪 | 取代 |
|---|---|---|
| `clock` | 狀態列：現在時間 | — |
| `coffee` | 狀態列：讓螢幕亮一小時 | 內建 `awake` |
| `branch-age` | 側欄卡片：最後一次 commit 多久前 | 內建 `tracking` |
| `mini-files` | 右側欄分頁：檔案樹 | 內建 `files` |
| `mini-search` | 右側欄分頁：搜尋 | 內建 `search` |

## 寫一個 plugin

1. `plugins/<名稱>/`：一個 cargo 套件（套件名、執行檔名、資料夾名相同），加 `plugin.json`。
2. 在 `.agent-management/marketplace.json` 列出來。
3. `cargo build` 更新 `Cargo.lock` 並一起 commit（安裝時用 `--locked`）。

`plugin.json`：

| 鍵 | 內容 |
|---|---|
| `protocol` | 目前是 2 |
| `name`、`bin` | 小寫英數字與 `-` |
| `title`、`description`、`version`、`tags` | 顯示用 |
| `permissions` | `read:workspace`、`write:workspace`、`network`、`signal`、`exec:git｜date｜caffeinate｜pgrep｜kill` |
| `contributes` | `statusbar`、`card`、`tab` |
| `interval` | 幾秒查一次（最少 5，預設 30） |
| `replaces` | 取代哪個內建 plugin（選填） |

## 通訊協定（版本 2）

每次請求開一次行程：stdin 一個 JSON，stdout 一個 JSON，10 秒內結束。

| `method` | 請求多帶 | 回答 |
|---|---|---|
| `statusbar` | — | `text`、`lines`、`actions: [{id, title}]` |
| `action` | `action` | `message` |
| `card` | `targets: [{path, branch}]` | `chips: [{path, text}]` |
| `tab` | `directory`、`input`、`item`（點了哪一列） | `placeholder`、`rows: [{id, text, detail, depth}]`、`open: {path, line}`、`message` |

每個請求都有 `protocol` 與 `data`（plugin 可以寫東西的資料夾）。`sdk/` 把讀寫包好了。

plugin 跑在沙箱裡：預設只能讀寫自己的資料夾，其他要在 `permissions` 宣告、使用者同意。
