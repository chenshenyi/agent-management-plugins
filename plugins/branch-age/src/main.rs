//! 卡片上顯示最後一次 commit 多久前。

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use am_plugin_sdk::{Chip, Request, Response, run};

/// 主程式 10 秒沒回答就放棄；資料夾很多時做到這裡為止
const BUDGET: Duration = Duration::from_secs(7);

fn age(request: &Request, directory: &Path, now: u64) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["--no-optional-locks", "log", "-1", "--format=%ct"])
        .output()
        .ok()?;
    let committed: u64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
    let seconds = now.saturating_sub(committed);
    let (text, count) = match seconds {
        0..3600 => ("{count} min ago", seconds / 60),
        3600..86400 => ("{count} h ago", seconds / 3600),
        _ => ("{count} d ago", seconds / 86400),
    };
    Some(request.tr(text).replace("{count}", &count.to_string()))
}

fn handle(request: Request) -> Response {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |one| one.as_secs());
    let started = Instant::now();
    let chips = request
        .targets
        .iter()
        .take_while(|_| started.elapsed() < BUDGET)
        .filter_map(|target| {
            age(&request, &target.path, now).map(|text| Chip {
                path: target.path.clone(),
                text,
                tone: "muted".to_owned(),
            })
        })
        .collect();
    Response { chips, ..Response::default() }
}

fn main() -> ExitCode {
    run(handle)
}
