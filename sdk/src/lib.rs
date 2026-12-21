//! Agent Management plugin 協定版本 2：stdin 讀一個請求，stdout 印一個回答。

use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct Request {
    pub protocol: u32,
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
}

#[derive(Debug, Deserialize)]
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
    pub chips: Vec<Chip>,
    /// 分頁：輸入框的提示字（空的不顯示）與各列
    pub placeholder: String,
    pub rows: Vec<Row>,
    /// 請主程式在中間欄打開檔案
    pub open: Option<Open>,
    /// 側欄篩選：符合的路徑（`targets` 的子集）
    pub matches: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub struct Row {
    pub id: String,
    pub text: String,
    pub detail: String,
    pub depth: u32,
}

#[derive(Debug, Serialize)]
pub struct Open {
    /// 相對分頁的資料夾
    pub path: String,
    pub line: u32,
}

#[derive(Debug, Serialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    /// 目前選中的那一項
    #[serde(default)]
    pub checked: bool,
}

#[derive(Debug, Serialize)]
pub struct Chip {
    pub path: PathBuf,
    pub text: String,
}

pub fn run(handle: impl FnOnce(Request) -> Response) -> ExitCode {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        return ExitCode::FAILURE;
    }
    let Ok(request) = serde_json::from_str::<Request>(&input) else {
        return ExitCode::FAILURE;
    };
    if request.protocol != 2 {
        return ExitCode::FAILURE;
    }
    let Ok(answer) = serde_json::to_vec(&handle(request)) else {
        return ExitCode::FAILURE;
    };
    if io::stdout().write_all(&answer).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
