---
name: create-extension
description: 製作、修改或除錯 Agent Management 的 extension（狀態列、側欄卡片、右側欄分頁、側欄篩選、主題、語法上色、語系）。使用者想替 Agent Management 加功能、寫一個 extension 或 plugin、開自己的市集，或 extension 裝不起來、沒有顯示時使用。跟 Claude Code 自己的 plugin 無關。
---

# 製作 Agent Management 的 extension

extension 是獨立的小程式：App 用 stdin 給一個 JSON 請求，它用 stdout 回一個 JSON，**畫面由 App 畫**。
不必改 App、不必編譯 App，壞了也只影響自己。畫面上叫 extension，程式與設定檔裡叫 plugin，是同一個東西。

## 1. 先確認做得到

| 想做的 | `contributes` | 參考 |
|---|---|---|
| 狀態列一格，點開有說明與動作 | `statusbar` | `plugins/coffee`（最小）、`plugins/awake`（常駐） |
| repo、worktree 卡片上一段小字 | `card` | `plugins/branch-age`（最小）、`plugins/tracking`（常駐） |
| 右側欄一個分頁：輸入框、清單、按鈕 | `tab` | `plugins/http-client` |
| 側欄篩選的一個選項 | `filter` | 沒有範例，見 App 的 `docs/extensions.md` |
| 主題、語言上色、App 的翻譯 | `theme`、`language`、`locale` | 只有資料檔，不寫程式，見第 6 節 |

**做不到的**，先告訴使用者，不要硬做：

- 自己畫畫面、中間區的頁面、對話頁上的功能、設定頁的欄位、快捷鍵。
- 開網址或別的 App、寫剪貼簿、執行權限表以外的程式（`gh`、`node`、`docker`…都不行）。
- 讀 `~/.claude`、`~/.ssh`、`.config/gh` 與鑰匙圈，給了權限也看不到。

這些要改 App 本身（`agent-management` repo）。`level: "full"` 可以不進沙箱，但使用者要另外信任，只在沒有別的辦法、而且使用者同意時用。

## 2. 建立檔案

放在這個 repo 的 `plugins/<名稱>/`（自己的市集見第 7 節）。名稱只用小寫英數字與 `-`、最多 40 字，不能跟內建的 extension 同名。

`plugin.json`：

```json
{
  "protocol": 2,
  "name": "my-extension",
  "bin": "my-extension",
  "title": "My extension",
  "description": "One sentence on what it does",
  "version": "0.1.0",
  "tags": ["Status bar"],
  "locales": { "zh-Hant": "locales/zh-Hant.toml" },
  "permissions": [],
  "contributes": ["statusbar"],
  "interval": 30
}
```

`Cargo.toml`（套件名稱要跟 `bin` 一樣）：

```toml
[package]
name = "my-extension"
version = "0.1.0"
edition = "2024"
publish = false

[dependencies]
am-plugin-sdk = { path = "../../sdk" }
```

`src/main.rs`：

```rust
//! 一句話說它做什麼。

use std::process::ExitCode;

use am_plugin_sdk::{Action, Request, Response, run};

fn handle(request: Request) -> Response {
    if request.method == "action" {
        let message = match request.action.as_deref() {
            Some("hello") => request.tr("Hello"),
            _ => request.tr("Unknown action"),
        };
        return Response { message, ..Response::default() };
    }
    Response {
        text: request.tr("Ready"),
        lines: vec![request.tr("Shown when you click it")],
        actions: vec![Action { id: "hello".to_owned(), title: request.tr("Say hello"), ..Action::default() }],
        ..Response::default()
    }
}

fn main() -> ExitCode {
    run(handle)
}
```

`locales/zh-Hant.toml`（鍵是英文原文，一字不差；`tags` 的順序照 `plugin.json`）：

```toml
title = "我的 extension"
description = "一句話說它做什麼"
tags = ["狀態列"]

[messages]
"Ready" = "準備好了"
```

再登記兩個地方，漏了就裝不到：

1. 根目錄 `Cargo.toml` 的 `members`。
2. `.agent-management/marketplace.json` 的 `plugins`：`{"name", "source": "./plugins/<名稱>", "description", "locales": {"zh-Hant": "…"}}`。

跑一次 `cargo build -p <名稱>`，`Cargo.lock` 才會有它。最後把它加進 `README.md` 的表格（做什麼、要哪些權限）。

## 3. 請求與回答

型別在 `sdk/src/lib.rs`，先讀它。請求的 `method`：

| `method` | 會給 | 要回 |
|---|---|---|
| `statusbar` | | `text`、`lines`、`actions`、`active` |
| `card` | `targets`（`path`、`branch`） | `chips`：每個 `path` 一段字與 `tone` |
| `filter` | `targets` | `matches`：符合的路徑 |
| `tab` | `directory`，視情況 `input`、`item` | `placeholder`、`lines`、`rows`、`filters`、`open`… |
| `action` | `action` | `message`（空的代表沒有話要說） |

- 分頁上的操作也是 `tab`，看 `action` 與 `item`：點一列只有 `item`；列上的按鈕是按鈕的 `id` 加 `item`；輸入框按 Enter 是 `submit` 加 `input`。
- `tone` 只用語意色：`success`、`accent`、`danger`、`warning`、`muted`。不能指定色碼。
- 圖示只有 App 認得的：`replace`、`list`、`tree`、`play`、`plus`、`minus`、`refresh`、`close`、`search`、`sparkles`、`eye`、`external`、`folder`、`file`、`filter`、`copy`、`stop`、`undo`、`case`、`regex`；不認得的畫成「⋯」。
- SDK 只有常用的欄位。App 還支援勾選框、右鍵選單、多行欄位、確認對話框等（App 的 `docs/extensions.md`「分頁的列與動作」）；要用時把欄位加進 `sdk/src/lib.rs`，名稱照 App 的 `crates/plugin-api`。

- 要使用者填東西時用 `fields`，`kind` 說要填的是哪一種內容，畫法由 App 決定。日期、選項不要做成「自己打」的文字框：

  | `FieldKind` | 用在 | 值 |
  |---|---|---|
  | `Text`（`multiline`、`tall`） | 名稱、說明 | 打的字 |
  | `Search` | 篩選 | 打的字 |
  | `Number`（`min`、`max`） | 整數；有小數的用 `Text` | 整數 |
  | `Date` | 日期 | `YYYY-MM-DD`，空的是沒有 |
  | `Choice`、`Choices`（`options`） | 固定的選項，選一個或好幾個 | `id`；好幾個用逗號隔開，所以 `id` 不能有逗號 |

  標題寫 `label`，可以不填的加 `optional`，`placeholder` 只拿來舉例。只能選一個又可以不填時，自己放一個 `id` 是空的選項。
  改了送 `set:<id>` 加 `input`。舊版的 App 一律畫成文字框，所以收到選項以外的字要說出來，不要當成沒填。範例：`plugins/jira/src/view.rs` 的表單。

**協定選哪個**：預設用 2（`run`，問一次開一次行程，狀態寫進 `request.data` 資料夾）。
要記在記憶體、要自己推更新或要一直佔著資源時才用 3（`"protocol": 3`、`run_persistent`、`push`）；stdin 關了要在 300 ms 內結束。

## 4. 限制

- 10 秒沒回答就被停掉。資料夾很多時自己設時間上限（見 `branch-age` 的 `BUDGET`），慢的工作用協定 3 放背景。
- 協定 2 的回答最多 64 KiB，協定 3 一行最多 8 MiB。stdout 只能有回答，除錯訊息寫 stderr。
- `interval` 最少 5 秒。每次都會跑，不要在裡面做重的事。
- 只能寫 `request.data`；環境變數與工作目錄都不能依賴。
- git 一律加 `--no-optional-locks`，才不會跟 agent 搶鎖。

權限只列真的用到的，使用者安裝時逐項勾選，**沒勾也不能壞掉**，要顯示缺了什麼：

| 權限 | 能做什麼 |
|---|---|
| `read:workspace`、`write:workspace` | 讀、寫使用者匯入的資料夾 |
| `network` | 連網（能讀到的都送得出去，要說明用途） |
| `exec:git`、`exec:date`、`exec:caffeinate`、`exec:pgrep`、`exec:kill` | 執行那一個程式 |
| `signal` | 看到並停掉使用者的其他程式 |
| `read:storage` | 問磁碟可用空間 |

顯示的字一律先寫英文、經 `request.tr("…")`；帶資料的寫 `{count}` 佔位，翻完再 `replace`。

## 5. 測試

先不裝進 App，直接餵請求：

```sh
mkdir -p /tmp/my-extension
echo '{"protocol":2,"method":"statusbar","data":"/tmp/my-extension"}' | cargo run -q -p my-extension
echo '{"protocol":2,"method":"action","action":"hello","data":"/tmp/my-extension"}' | cargo run -q -p my-extension
```

卡片加 `"targets":[{"path":"<一個 repo>","branch":"main"}]`，分頁加 `"directory":"<資料夾>"`。協定 3 的請求多一個 `"id":1`，一行一個。

解析與計算拆成純函式寫單元測試，然後：

```sh
cargo test -p my-extension
cargo clippy -p my-extension --all-targets -- -D warnings
```

不要對整個 repo 跑 `cargo fmt`，會改到別人的檔案。

再試裝一次，確認 `plugin.json` 合格、在沙箱裡建得起來。安裝讀的是 **commit 過的內容**，`Cargo.lock` 也要一起 commit。
設定與資料全指到暫存資料夾，才不會動到使用者的：

```sh
APP="$HOME/Applications/Agent Management.app/Contents/MacOS/agent-management"
T=$(mktemp -d)
am() { env XDG_DATA_HOME="$T/data" XDG_CONFIG_HOME="$T/config" XDG_STATE_HOME="$T/state" XDG_CACHE_HOME="$T/cache" "$APP" "$@"; }
am extension marketplace add "$PWD"
am extension install my-extension@am-plugins --yes
am extension status my-extension      # 狀態列；分頁用 tab、卡片用 card
```

加入市集時說旁邊的 themes、locales、syntax repo 抓不到，不影響試裝。用 `App` 的執行檔，不要用 `~/.local/share/agent-management/bin/` 那支：它會把位置改回真實的。
這樣試裝沒有給權限，剛好確認缺權限時的樣子。**權限只有使用者能給**：在 Claude Code 裡帶 `--grant` 或 `--trust` 會被拒絕，不要想辦法繞過。

## 6. 只有資料的 extension

`level` 寫 `"data"`，沒有 `bin`、`permissions`、`src/`，`contributes` 只能有一個，同名欄位指到定義檔：

| 種類 | 放在哪個 repo | 照著改 |
|---|---|---|
| 主題（`theme`） | `agent-management-themes` | 任一個現有主題；只寫想換的顏色 |
| 語言上色（`language`） | `agent-management-syntax` | 任一個 `lang-*`，另外要 `requires` 內建的 `highlight` |
| App 的語言（`locale`） | `agent-management-locales` | 任一個 `locale-*` |

## 7. 自己的市集

不想放進這個 repo 時，任何 git repo 都可以是市集：要有 `.agent-management/marketplace.json`（`{"name", "plugins": […]}`）、`Cargo.toml`、commit 過的 `Cargo.lock`，
市集名稱不能是 `am-plugins`。SDK 複製 `sdk/` 過去，或改成 git 依賴：

```toml
am-plugin-sdk = { git = "https://github.com/chenshenyi/agent-management-plugins" }
```

別人用 `extension marketplace add <擁有者>/<repo>` 或「設定 → 市集」加入。

## 8. 交給使用者

做完告訴使用者：在 App 的「設定 → 核心 extension → 可安裝」按重新整理、安裝、勾哪些權限、為什麼需要，以及你試過什麼、哪些沒試（例如畫面）。
改了內容要升 `plugin.json` 與 `Cargo.toml` 的 `version`；使用者在它的頁面「⋯ → 重新安裝」才會換成新版。
`plugin.json` 的 `artifacts`（預建執行檔的網址與雜湊）由 CI 寫入，不要手寫；它的版本跟 `version` 不同時，安裝會改從原始碼建置。
推送前先問使用者，除非使用者已經說好。

## 裝不起來、沒有顯示

| 現象 | 先看 |
|---|---|
| 市集清單沒有它 | 沒 commit、沒登記在 `marketplace.json`，或名稱不合規定 |
| `cargo fetch` 失敗 | `Cargo.lock` 沒更新或沒 commit |
| 建置失敗 | 建置在沙箱裡離線進行：`build.rs` 不能連網，也不能寫 `OUT_DIR` 以外的地方 |
| 裝了沒顯示 | 權限沒勾、`contributes` 沒寫那個位置、`card` 的 `path` 跟請求給的不一樣 |
| 一直沒回答 | 超過 10 秒、stdout 混了別的字，或 `protocol` 跟 `run`／`run_persistent` 對不上 |
