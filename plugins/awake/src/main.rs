//! 不休眠：開一個 `caffeinate` 跟著這個行程的 PID，這個行程結束（含當掉）時系統自動收掉。不改 `pmset`。
//!
//! 主程式會在授權或匯入的資料夾變了時重開這個行程，所以選的模式記在 plugin 的資料夾，重開後接著做；
//! 換了一個主程式（關掉視窗再開）就不接。

use std::fs;
use std::os::unix::process::parent_id;
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, ExitCode, Stdio};

use am_plugin_sdk::{Action, Request, Response, run_persistent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 螢幕保持亮
    Display,
    /// 螢幕可以關，系統醒著
    System,
}

impl Mode {
    fn id(self) -> &'static str {
        match self {
            Self::Display => "display",
            Self::System => "system",
        }
    }

    fn of(id: &str) -> Option<Self> {
        [Self::Display, Self::System].into_iter().find(|one| one.id() == id)
    }

    /// `-d` 螢幕不休眠（系統也跟著醒著）；`-i` 只擋系統閒置休眠
    fn flag(self) -> &'static str {
        match self {
            Self::Display => "-d",
            Self::System => "-i",
        }
    }
}

/// 記下的模式與選它時的主程式
fn written(mode: Mode, app: u32) -> String {
    format!("{} {app}", mode.id())
}

/// 同一個主程式記下的模式
fn remembered(text: &str, app: u32) -> Option<Mode> {
    let (mode, owner) = text.trim().split_once(' ')?;
    Mode::of(mode).filter(|_| owner.parse() == Ok(app))
}

#[derive(Default)]
struct Awake {
    held: Option<(Mode, Child)>,
    /// 問過第一次了：該接著做的已經接上
    ready: bool,
}

fn file(data: &Path) -> PathBuf {
    data.join("mode")
}

impl Awake {
    /// 還在作用的模式；`caffeinate` 自己結束了就不算
    fn mode(&mut self) -> Option<Mode> {
        if self.held.as_mut().is_some_and(|(_, child)| !matches!(child.try_wait(), Ok(None))) {
            self.held = None;
        }
        self.held.as_ref().map(|(mode, _)| *mode)
    }

    fn release(&mut self) {
        if let Some((_, mut child)) = self.held.take() {
            drop(child.kill());
            drop(child.wait());
        }
    }

    /// 換成指定的模式；`None` 是恢復照系統設定休眠
    fn set(&mut self, mode: Option<Mode>) -> Result<(), String> {
        self.release();
        let Some(mode) = mode else {
            return Ok(());
        };
        let child = Command::new("/usr/bin/caffeinate")
            .args([mode.flag(), "-w", &process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        self.held = Some((mode, child));
        Ok(())
    }

    fn act(&mut self, request: &Request) -> String {
        let wanted = match request.action.as_deref() {
            Some("off") => None,
            Some(id) if Mode::of(id).is_some() => Mode::of(id),
            _ => return request.tr("Unknown action"),
        };
        if let Err(problem) = self.set(wanted) {
            return request.tr("Could not run caffeinate: {error}").replace("{error}", &problem);
        }
        let file = file(&request.data);
        // 記不下來只影響重開之後接不接得上
        drop(match wanted {
            Some(mode) => fs::write(file, written(mode, parent_id())),
            None => fs::remove_file(file),
        });
        String::new()
    }

    fn show(&mut self, request: &Request) -> Response {
        let current = self.mode();
        let choice = |mode: Mode, title: &str| Action {
            // 按選中的那一項是關掉
            id: if current == Some(mode) { "off" } else { mode.id() }.to_owned(),
            title: request.tr(title),
            checked: current == Some(mode),
            ..Action::default()
        };
        let text = match current {
            None => "Keep awake: off",
            Some(Mode::Display) => "Keep awake: display on",
            Some(Mode::System) => "Keep awake: display may sleep",
        };
        let about = "Only works while the window is open. Press the selected one again to follow the system settings.";
        Response {
            text: request.tr(text),
            active: current.is_some(),
            lines: vec![request.tr(about)],
            actions: vec![choice(Mode::Display, "Keep the display on"), choice(Mode::System, "Let the display sleep")],
            ..Response::default()
        }
    }

    fn answer(&mut self, request: &Request) -> Response {
        if !self.ready {
            self.ready = true;
            let before = fs::read_to_string(file(&request.data)).ok();
            if let Some(mode) = before.and_then(|text| remembered(&text, parent_id())) {
                // 接不上時狀態列照實顯示「關」
                drop(self.set(Some(mode)));
            }
        }
        if request.method == "action" {
            return Response { message: self.act(request), ..Response::default() };
        }
        self.show(request)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.release();
    }
}

fn main() -> ExitCode {
    let mut awake = Awake::default();
    run_persistent(move |request| awake.answer(&request))
}

#[cfg(test)]
mod tests {
    use super::{Mode, remembered, written};

    #[test]
    fn a_mode_is_kept_only_for_the_app_it_was_chosen_in() {
        for mode in [Mode::Display, Mode::System] {
            assert_eq!(remembered(&written(mode, 7), 7), Some(mode));
            assert_eq!(remembered(&written(mode, 7), 8), None);
        }
        for broken in ["", "display", "display x", "nonsense 7"] {
            assert_eq!(remembered(broken, 7), None, "{broken}");
        }
    }
}
