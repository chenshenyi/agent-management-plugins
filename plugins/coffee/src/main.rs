//! 用 `caffeinate` 讓螢幕亮一小時。行程編號記在 plugin 的資料夾，只停自己開的 `caffeinate`。

use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use am_plugin_sdk::{Action, Request, Response, run};

const SECONDS: &str = "3600";

/// 記下的行程還在、而且真的是 caffeinate。沙箱裡不能跑 `ps`（setuid），用 `pgrep`
fn running(data: &Path) -> Option<u32> {
    let file = data.join("pid");
    let pid: u32 = fs::read_to_string(&file).ok()?.trim().parse().ok()?;
    let found = Command::new("/usr/bin/pgrep").arg("-F").arg(&file).args(["-x", "caffeinate"]).output().ok()?;
    found.status.success().then_some(pid)
}

fn start(request: &Request) -> String {
    let data = request.data.as_path();
    if running(data).is_some() {
        return request.tr("Already on");
    }
    let child = Command::new("/usr/bin/caffeinate")
        .args(["-d", "-t", SECONDS])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(child) => match fs::write(data.join("pid"), child.id().to_string()) {
            Ok(()) => request.tr("The screen stays on for an hour"),
            Err(error) => request.tr("Could not note the process id: {error}").replace("{error}", &error.to_string()),
        },
        Err(error) => request.tr("Could not start caffeinate: {error}").replace("{error}", &error.to_string()),
    }
}

fn stop(request: &Request) -> String {
    let data = request.data.as_path();
    let Some(pid) = running(data) else {
        return request.tr("It was not on");
    };
    let done = Command::new("/bin/kill").arg(pid.to_string()).status().is_ok_and(|status| status.success());
    request.tr(if done { "Back to the system settings" } else { "Could not stop it" })
}

fn handle(request: Request) -> Response {
    let data = request.data.as_path();
    if request.method == "action" {
        let message = match request.action.as_deref() {
            Some("on") => start(&request),
            Some("off") => stop(&request),
            _ => request.tr("Unknown action"),
        };
        return Response { message, ..Response::default() };
    }
    let on = running(data).is_some();
    let (text, id, title) =
        if on { ("Coffee: on", "off", "Stop") } else { ("Coffee: off", "on", "Keep on for an hour") };
    Response {
        text: request.tr(text),
        lines: vec![request.tr("Keeps the screen on with caffeinate")],
        actions: vec![Action { id: id.to_owned(), title: request.tr(title), ..Action::default() }],
        ..Response::default()
    }
}

fn main() -> ExitCode {
    run(handle)
}
