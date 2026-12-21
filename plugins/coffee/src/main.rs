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

fn start(data: &Path) -> String {
    if running(data).is_some() {
        return "已經開著".to_owned();
    }
    let child = Command::new("/usr/bin/caffeinate")
        .args(["-d", "-t", SECONDS])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(child) => match fs::write(data.join("pid"), child.id().to_string()) {
            Ok(()) => "螢幕保持亮一小時".to_owned(),
            Err(error) => format!("記不下行程編號：{error}"),
        },
        Err(error) => format!("開不了 caffeinate：{error}"),
    }
}

fn stop(data: &Path) -> String {
    let Some(pid) = running(data) else {
        return "本來就沒開".to_owned();
    };
    let done = Command::new("/bin/kill").arg(pid.to_string()).status().is_ok_and(|status| status.success());
    if done { "已恢復照系統設定".to_owned() } else { "停不掉".to_owned() }
}

fn handle(request: Request) -> Response {
    let data = request.data.as_path();
    if request.method == "action" {
        let message = match request.action.as_deref() {
            Some("on") => start(data),
            Some("off") => stop(data),
            _ => "不認得的動作".to_owned(),
        };
        return Response { message, ..Response::default() };
    }
    let on = running(data).is_some();
    let (text, id, title) = if on { ("咖啡：開", "off", "停止") } else { ("咖啡：關", "on", "亮一小時") };
    Response {
        text: text.to_owned(),
        lines: vec!["用 caffeinate 讓螢幕保持亮".to_owned()],
        actions: vec![Action { id: id.to_owned(), title: title.to_owned(), checked: false }],
        ..Response::default()
    }
}

fn main() -> ExitCode {
    run(handle)
}
