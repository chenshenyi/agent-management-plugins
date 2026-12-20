//! 狀態列的時鐘。

use std::process::{Command, ExitCode};

use am_plugin_sdk::{Response, run};

fn date(format: &str) -> String {
    let output = Command::new("/bin/date").arg(format).output();
    output.map(|one| String::from_utf8_lossy(&one.stdout).trim().to_owned()).unwrap_or_default()
}

fn main() -> ExitCode {
    run(|_| Response { text: date("+%H:%M"), lines: vec![date("+%Y-%m-%d %A")], ..Response::default() })
}
