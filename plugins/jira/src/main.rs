//! 右側欄分頁：列出、搜尋 Jira 單，看與改一張單的欄位、狀態、留言，開新的單。
//! 常駐（協定 3）：連網都在另一條執行緒，還沒回來就回 `pending`，主程式稍後再問。

mod account;
mod adf;
mod api;
mod branch;
mod fields;
mod flow;
mod issue;
mod listing;
mod meta;
#[cfg(test)]
mod server;
mod state;
mod store;
mod tab;
#[cfg(test)]
mod tests;
mod view;
mod write;

use std::process::ExitCode;

use am_plugin_sdk::run_persistent;

fn main() -> ExitCode {
    let mut tab = tab::Tab::default();
    run_persistent(move |request| tab.handle(&request))
}
