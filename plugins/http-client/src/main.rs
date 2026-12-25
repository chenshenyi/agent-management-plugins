//! 右側欄分頁：列出資料夾裡 `.http` 檔的請求，使用者點了哪一個才送哪一個。
//! 常駐（協定 3）：請求在另一條執行緒送，還沒回來就回 `pending`，主程式稍後再問。

mod environment;
mod parse;
mod scan;
mod send;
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
