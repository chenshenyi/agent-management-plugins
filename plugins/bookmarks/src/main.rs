//! 書籤：每個資料夾存的網頁，裡面的資料夾都看得到。原本是 App 內建的，資料格式沒變。

mod address;
mod hooks;
mod say;
mod store;
mod tab;
#[cfg(test)]
mod tests;

use std::process::ExitCode;

use am_plugin_sdk::{Request, Response, run};

fn answer(request: Request) -> Response {
    let say = say::Say(request.messages.clone());
    match request.method.as_str() {
        "tab" => tab::answer(&request, &say),
        "command" => hooks::command(&request, &say),
        "refer" => hooks::refer(&request, &say),
        "web" => hooks::web(&request, &say),
        _ => Response::default(),
    }
}

fn main() -> ExitCode {
    run(answer)
}
