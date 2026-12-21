//! 卡片上顯示最後一次 commit 多久前。

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use am_plugin_sdk::{Chip, Request, Response, run};

/// 主程式 10 秒沒回答就放棄；資料夾很多時做到這裡為止
const BUDGET: Duration = Duration::from_secs(7);

fn age(directory: &Path, now: u64) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["--no-optional-locks", "log", "-1", "--format=%ct"])
        .output()
        .ok()?;
    let committed: u64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
    let seconds = now.saturating_sub(committed);
    Some(match seconds {
        0..3600 => format!("{} 分鐘前", seconds / 60),
        3600..86400 => format!("{} 小時前", seconds / 3600),
        _ => format!("{} 天前", seconds / 86400),
    })
}

fn handle(request: Request) -> Response {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |one| one.as_secs());
    let started = Instant::now();
    let chips = request
        .targets
        .into_iter()
        .take_while(|_| started.elapsed() < BUDGET)
        .filter_map(|target| age(&target.path, now).map(|text| Chip { path: target.path, text, tone: "muted".to_owned() }))
        .collect();
    Response { chips, ..Response::default() }
}

fn main() -> ExitCode {
    run(handle)
}
