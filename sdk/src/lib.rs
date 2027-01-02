//! Agent Management plugin 協定：版本 2 是 stdin 讀一個請求、stdout 印一個回答（`run`）；
//! 版本 3 是常駐，一行一個請求、一行一個回答，也能主動推更新（`run_persistent`、`push`）。

use std::collections::BTreeMap;
use std::io::{self, BufRead as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct Request {
    pub protocol: u32,
    /// 常駐連線才有：回答要帶同一個編號（`run_persistent` 幫你帶）
    #[serde(default)]
    pub id: Option<u64>,
    pub method: String,
    /// 可以寫東西的資料夾
    pub data: PathBuf,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub targets: Vec<Target>,
    /// 分頁：目前看的資料夾、輸入框的字、點的那一列
    #[serde(default)]
    pub directory: Option<PathBuf>,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub item: Option<String>,
    /// 協定 5 起：要看哪些資料夾，由外到內，最後一個是 `directory`
    #[serde(default)]
    pub levels: Vec<PathBuf>,
    /// 協定 5 起：有沒有內建的網頁可以打開網址
    #[serde(default)]
    pub webview: bool,
    /// 協定 6 的子命令：命令名稱與後面的參數
    #[serde(default)]
    pub args: Vec<String>,
    /// 用哪個語言回答；`en` 是原文。舊版的 App 不給，當成原文
    #[serde(default)]
    pub locale: String,
    /// 那個語言的翻譯（`locales/<代號>.toml` 的 `[messages]`）
    #[serde(default)]
    pub messages: BTreeMap<String, String>,
}

impl Request {
    /// 英文原文換成使用者選的語言；沒有翻譯就是原文。帶資料的句子寫 `{count}` 之類的佔位，翻完再 `replace`
    pub fn tr(&self, source: &str) -> String {
        self.messages.get(source).map_or(source, String::as_str).to_owned()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Target {
    pub path: PathBuf,
    pub branch: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Response {
    pub text: String,
    /// 狀態列那一格標成作用中
    pub active: bool,
    pub lines: Vec<String>,
    pub actions: Vec<Action>,
    pub message: String,
    /// 分頁：寫在標題右邊的一句話，收合也看得到
    pub summary: String,
    pub chips: Vec<Chip>,
    /// 分頁：輸入框的提示字（空的不顯示）與各列
    pub placeholder: String,
    pub rows: Vec<Row>,
    /// 請主程式在中間欄打開檔案
    pub open: Option<Open>,
    /// 側欄篩選：符合的路徑（`targets` 的子集）
    pub matches: Vec<PathBuf>,
    /// 分頁：輸入框下面的篩選標籤（`section` 相同的一行，`checked` 是開著的）
    pub filters: Vec<Action>,
    /// 分頁：`lines` 那一行右邊的圖示按鈕
    pub corner: Vec<Action>,
    /// 分頁：還沒做完，主程式稍後再問一次
    pub pending: bool,
    /// 分頁：主輸入框之外的欄位；打字送 `set:<id>`＋`input`，Enter 送 `submit:<id>`＋`input`
    pub fields: Vec<Field>,
    /// 分頁：欄位下面並排的按鈕，第一個是主要的
    pub commands: Vec<Action>,
    /// 分頁：不常用的動作，收在一顆「⋯」裡
    pub more: Vec<Action>,
    /// 分頁：請使用者從清單挑一個；挑了送 `action`＋`item`＋`input`（挑的 `id`）
    pub choose: Option<Choose>,
    /// 列表最下面的按鈕
    pub footer: Vec<Action>,
    /// 列表空白處的右鍵選單
    pub menu: Vec<Action>,
    /// 請主程式問使用者要不要做；同意就送 `action`（帶 `item`）
    pub confirm: Option<Confirm>,
    /// 請主程式問使用者一段字；填好送 `action`＋`item`＋`input`（不能送空的）
    pub prompt: Option<Prompt>,
    /// 協定 5 起：打開網址（權限 `open:url`）與放到剪貼簿（`clipboard`）
    pub browse: Option<Browse>,
    pub copy: Option<String>,
    /// 協定 6：子命令與網頁按鈕做不到的原因、`--json` 要印的東西、引用的內容
    pub error: String,
    pub output: Option<serde_json::Value>,
    pub referenced: Option<Referenced>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Confirm {
    pub title: String,
    pub text: String,
    /// 紅字警告，空的不顯示
    pub warning: String,
    pub label: String,
    pub action: String,
    pub item: String,
    /// 按下去不會拿掉或蓋掉東西：按鈕用主要的顏色，不用紅的
    pub safe: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Prompt {
    pub title: String,
    /// 一開始填的字
    pub value: String,
    pub action: String,
    pub item: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Browse {
    pub address: String,
    /// 用預設的瀏覽器
    pub external: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Referenced {
    pub label: String,
    pub icon: String,
    pub facts: Vec<(String, String)>,
    /// 第一個字要是自己宣告的子命令
    pub commands: Vec<Vec<String>>,
}

/// 欄位要填哪一種內容，畫法由主程式決定。值一律是字串；舊版的 App 不認得，一律畫成文字框
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    #[default]
    Text,
    /// 有字時多一顆清除
    Search,
    /// 整數，範圍是 `min`、`max`
    Number,
    /// `YYYY-MM-DD`，可以從月曆挑；空的是沒有
    Date,
    /// `options` 裡的一個，值是它的 `id`；沒有選項時是文字框
    Choice,
    /// `options` 裡的好幾個，值是用逗號隔開的 `id`；沒有選項時是文字框
    Choices,
}

#[derive(Debug, Default, Serialize)]
pub struct Field {
    pub id: String,
    pub kind: FieldKind,
    /// 欄位上面的標題；`optional` 在旁邊寫「選填」
    pub label: String,
    pub optional: bool,
    pub options: Vec<Choice>,
    pub min: Option<i32>,
    pub max: Option<i32>,
    /// 框裡的淡色字：有標題時拿來舉例
    pub placeholder: String,
    /// 第一次打開分頁時放進輸入框的字
    pub value: String,
    /// 不是輸入框，只是一段說明（`placeholder`）
    pub note: bool,
    /// 多行的輸入框；`tall` 高一點
    pub multiline: bool,
    pub tall: bool,
    /// 後面的文字按鈕，按了送 `<id>`
    pub buttons: Vec<Action>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Choose {
    pub title: String,
    pub options: Vec<Choice>,
    /// 協定 5 起：選項由主程式填成側欄的資料夾，扣掉值寫的那一個
    pub folders: Option<String>,
    pub action: String,
    pub item: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    pub text: String,
    /// 下面的小字
    pub detail: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Row {
    pub id: String,
    pub text: String,
    pub detail: String,
    /// `detail` 的語意色（同 `tone`）
    pub detail_tone: String,
    pub depth: u32,
    /// 最前面的小圖示（`spinner`、`file`…）；`spin` 時轉圈
    pub icon: String,
    pub spin: bool,
    /// 語意色：`success`、`accent`、`danger`、`warning`、`muted`
    pub tone: String,
    pub strong: bool,
    /// 列尾的小圖示按鈕；卡片上是文字按鈕
    pub buttons: Vec<Action>,
    /// 右鍵選單
    pub menu: Vec<Action>,
    /// 畫成卡片：`label` 左上角、`detail` 右上角、`text` 標題、`meta` 細節、`body` 內容、`status` 最下面一行
    pub card: bool,
    pub label: String,
    pub meta: String,
    pub body: String,
    pub status: String,
    /// `<種類>:<代號>`：可以加到對話
    pub refer: String,
}

#[derive(Debug, Serialize)]
pub struct Open {
    /// 相對分頁的資料夾
    pub path: String,
    pub line: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    /// 目前選中的那一項
    pub checked: bool,
    /// 篩選標籤的分組
    pub section: String,
    /// 圖示按鈕的圖示名稱（`file`、`refresh`…）
    pub icon: String,
}

#[derive(Debug, Serialize)]
pub struct Chip {
    pub path: PathBuf,
    pub text: String,
    /// 語意色：`success`、`accent`、`danger`、`warning`、`muted`；空的是一般的小字
    pub tone: String,
}

pub fn run(handle: impl FnOnce(Request) -> Response) -> ExitCode {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        return ExitCode::FAILURE;
    }
    let Ok(request) = serde_json::from_str::<Request>(&input) else {
        return ExitCode::FAILURE;
    };
    // 2 與之後的 5、6 都是一個請求一個行程
    if ![2, 5, 6].contains(&request.protocol) {
        return ExitCode::FAILURE;
    }
    let Ok(answer) = serde_json::to_vec(&handle(request)) else {
        return ExitCode::FAILURE;
    };
    if io::stdout().write_all(&answer).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// 協定 3（常駐）：一直讀 stdin，一行一個請求，回答一行（自動帶同一個 `id`）；stdin 關了就結束
pub fn run_persistent(mut handle: impl FnMut(Request) -> Response) -> ExitCode {
    let stdin = io::stdin();
    let mut out = io::stdout();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            return ExitCode::FAILURE;
        };
        let id = request.id;
        let Ok(mut answer) = serde_json::to_value(handle(request)) else {
            return ExitCode::FAILURE;
        };
        if let (Some(object), Some(id)) = (answer.as_object_mut(), id) {
            object.insert("id".to_owned(), id.into());
        }
        // `writeln!` 寫完整行才放掉 stdout 的鎖
        if writeln!(out, "{answer}").and_then(|()| out.flush()).is_err() {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// 主動推一個更新給畫面：`method` 是 `statusbar`、`card`、`tab` 或 `filter`。哪一條執行緒都能呼叫：
/// 寫整行時鎖著 stdout，不會跟回答的那一行擠在一起
pub fn push(method: &str, response: &Response) -> io::Result<()> {
    let Ok(mut value) = serde_json::to_value(response) else {
        return Err(io::Error::other("the answer cannot be turned into JSON"));
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("update".to_owned(), method.into());
    }
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}
