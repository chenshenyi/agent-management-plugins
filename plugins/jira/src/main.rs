//! 右側欄分頁：列出、搜尋 Jira 單，看一張單的每個欄位，改它的狀態。
//! 常駐（協定 3）：連網都在另一條執行緒，還沒回來就回 `pending`，主程式稍後再問。

mod account;
mod api;
mod branch;
mod fields;
mod issue;
#[cfg(test)]
mod server;
mod tab;
mod view;

use std::process::ExitCode;

use am_plugin_sdk::run_persistent;

fn main() -> ExitCode {
    let mut tab = tab::Tab::default();
    run_persistent(move |request| tab.handle(&request))
}
