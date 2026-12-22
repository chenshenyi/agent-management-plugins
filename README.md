# agent-management-plugins

Agent Management（管理 Claude Code session 的 App）的 plugin 市集：
能取代 App 內建功能的 plugin、語系、主題與語法上色。

```sh
agent-management plugin marketplace add <擁有者>/agent-management-plugins
agent-management plugin install theme-midnight@am-plugins          # 先看來源與 commit
agent-management plugin install theme-midnight@am-plugins --yes    # 安裝
```

視窗裡在「設定 → 市集」做同樣的事；主題與語系在「設定 → Plugins」各自的分頁挑。

## 裡面有什麼

| plugin | 種類 | 做什麼 | 取代內建 |
|---|---|---|---|
| `coffee` | 沙箱 | 狀態列：讓螢幕亮一小時（建置要裝好 Rust） | `awake` |
| `branch-age` | 沙箱 | 側欄卡片：最後一次 commit 多久前 | `tracking` |
| `locale-zh-hant` | 資料（語系） | 整個 App 與命令列的繁體中文 | — |
| `locale-zh-hans` | 資料（語系） | 整個 App 與命令列的簡體中文 | — |
| `theme-midnight` | 資料（主題） | 午夜：深藍黑的深色與清爽的淺色 | — |
| `theme-paper` | 資料（主題） | 紙張：暖色的淺色，深色是咖啡色 | — |
| `theme-solarized` | 資料（主題） | Solarized | — |
| `theme-nord` | 資料（主題） | Nord：北極的冷藍灰 | — |
| `theme-dracula` | 資料（主題） | Dracula：深紫灰配霓虹色，淺色是米黃（Alucard） | — |
| `theme-catppuccin` | 資料（主題） | Catppuccin：柔和的粉彩，深色 Mocha、淺色 Latte | — |
| `theme-gruvbox` | 資料（主題） | Gruvbox：復古的暖棕與橘 | — |
| `theme-tokyo-night` | 資料（主題） | Tokyo Night：夜裡的靛藍與霓虹 | — |
| `theme-rose-pine` | 資料（主題） | Rosé Pine：玫瑰、松綠與淡金，淺色 Dawn | — |
| `theme-everforest` | 資料（主題） | Everforest：森林的綠，低對比的暖底色 | — |
| `theme-kanagawa` | 資料（主題） | Kanagawa：神奈川沖浪裏的墨藍與米白 | — |
| `theme-one` | 資料（主題） | One：Atom 的 One Dark 與 One Light | — |
| `theme-sakura` | 資料（主題） | 櫻花：粉紅重點色，深色是梅子色 | — |
| `theme-ocean` | 資料（主題） | 海洋：深海的藍綠，淺色是淺灘的水色 | — |
| `theme-contrast` | 資料（主題） | 高對比：黑底白字與白底黑字，字與框線都特別清楚 | — |
| `lang-*`（59 個） | 資料（語言） | 語法上色，一種語言一個，清單見 `.agent-management/marketplace.json` | —（App 只帶上色引擎，語言從這裡裝） |

部分主題的配色依下列專案調整（補了介面要的底色層次，對比不夠的顏色調過明度）：[Nord](https://github.com/nordtheme/nord)（MIT）、[Dracula](https://github.com/dracula/dracula-theme)（MIT）、[Catppuccin](https://github.com/catppuccin/palette)（MIT）、[Gruvbox](https://github.com/morhetz/gruvbox)（MIT/X11）、[Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme)（MIT）、[Rosé Pine](https://github.com/rose-pine/neovim)（MIT）、[Everforest](https://github.com/sainnhe/everforest)（MIT）、[Kanagawa](https://github.com/rebelot/kanagawa.nvim)（MIT）、[One](https://github.com/atom/atom)（MIT）。

主題與語言是不執行任何東西的資料 plugin，安裝只是複製一個檔案。語言 plugin 依賴 App 內建的 `highlight`（上色引擎）；要全部裝起來，在這個 repo 裡跑：

```sh
for name in plugins/lang-*; do
  agent-management plugin install "$(basename "$name")@am-plugins" --yes
done
```

不放在這裡的：MR、系統效能、右側欄的分頁、用量等。它們要讀 `gh` 的登入資料、系統底層的資訊，或需要畫面元件
（勾選、拖曳），沙箱與目前的協定做不到，所以留在 App 裡。

## 寫一個 plugin

1. `plugins/<名稱>/`：資料型只要 `plugin.json` 加一個檔；會執行的是一個 cargo 套件（套件名、執行檔名、資料夾名相同）。
2. 在 `.agent-management/marketplace.json` 列出來（`category`：`theme`、`language`、`locale` 各有自己的分頁）；`locales` 是說明的翻譯（語系代號 → 文字）。
3. 會執行的：`cargo build` 更新 `Cargo.lock` 並一起 commit（安裝時用 `--locked`）。

`plugin.json`：

| 鍵 | 內容 |
|---|---|
| `protocol` | 2（一次請求開一個行程）或 3（常駐，一行一個請求） |
| `name`、`bin` | 小寫英數字與 `-`；資料型沒有 `bin` |
| `title`、`description`、`version`、`tags` | 顯示用 |
| `level` | `data`（只有檔案，不建置不執行）、`sandbox`（預設）、`full`（不受沙箱限制，安裝時要另外信任） |
| `permissions` | `read:workspace`、`write:workspace`、`network`、`signal`、`exec:git｜date｜caffeinate｜pgrep｜kill` |
| `contributes` | `statusbar`、`card`、`tab`、`filter`；資料型是 `language`、`theme` 或 `locale` |
| `language`、`theme`、`locale` | 資料型：定義檔的路徑 |
| `locales` | 這個 plugin 自己的翻譯：`{ "zh-Hant": "locales/zh-Hant.toml" }`；安裝時只複製使用者要的 |
| `restart` | `true`：安裝、更新、停用或解除安裝之後，要重新啟動 App 才生效 |
| `interval` | 幾秒查一次（最少 5，預設 30） |
| `replaces` | 取代哪個內建 plugin（選填） |
| `requires` | `[{ "name": "highlight", "version": "^1" }]`：依賴內建 plugin 或同市集的 plugin，資料型的會一起裝 |

主題檔：`name`、`[dark]`、`[light]`，只寫想換的顏色名稱（全部名稱用 `agent-management theme show` 看），沒寫的先從相近的名稱推（例如 `button` 用 `control`），再沒有才用預設的。

## 翻譯

`plugin.json`、程式與 `marketplace.json` 裡的字都寫英文。翻譯放 `locales/<代號>.toml`，每一項都可以不寫：
`title`、`description`、`tags`，與 `[messages]`（英文原文 = 翻譯）。會執行的 plugin 從請求拿到使用者選的語言與
`messages`，用 SDK 的 `request.tr("Stop")` 換；帶資料的句子寫 `{count}` 之類的佔位，翻完再換掉。

`locale-*` 是整個 App 的語系：`messages.toml` 有 `code`、`name` 與 `[messages]`。App 新增句子時照
App 的 `docs/development.md` 檢查有沒有漏翻。

## 通訊協定

SDK 在 `sdk/`（`am-plugin-sdk`）。協定 2：stdin 一個請求 JSON、stdout 一個回答 JSON。協定 3（`run_persistent`）：
一行一個請求（多一個 `id`）、一行一個回答（帶同一個 `id`），也可以隨時用 `push` 主動推一行
`{"update": "statusbar｜card｜tab｜filter", …}`。完整說明見 App 的 `docs/plugins.md`。

每個請求都有 `locale`（語言代號，`en` 是原文），有翻譯時還有 `messages`。

| `method` | 請求多帶 | 回答 |
|---|---|---|
| `statusbar` | — | `text`、`active`、`lines`、`actions: [{id, title, checked}]` |
| `card` | `targets: [{path, branch}]` | `chips: [{path, text, tone}]` |
| `filter` | `targets: [{path, branch}]`（側欄全部的 repo 與 worktree） | `matches: [路徑]` |
| `tab` | `directory`、`input`、`item` | `placeholder`、`rows: [{id, text, detail, depth}]`、`open: {path, line}`、`message` |
| `action` | `action`（按了哪個動作） | `message`，之後狀態列重問 |
