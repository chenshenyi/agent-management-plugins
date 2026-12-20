//! Agent Management plugin 協定版本 1：stdin 讀一個請求，stdout 印一個回答。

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
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub path: PathBuf,
    pub branch: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Response {
    pub text: String,
    pub lines: Vec<String>,
    pub actions: Vec<Action>,
    pub message: String,
    pub chips: Vec<Chip>,
}

#[derive(Debug, Serialize)]
pub struct Action {
    pub id: String,
    pub title: String,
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
    if request.protocol != 1 {
        return ExitCode::FAILURE;
    }
    let Ok(answer) = serde_json::to_vec(&handle(request)) else {
        return ExitCode::FAILURE;
    };
    if io::stdout().write_all(&answer).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
