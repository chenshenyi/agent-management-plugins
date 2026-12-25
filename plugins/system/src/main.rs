//! 狀態列的系統效能。讀值與換算在這裡，畫面由主程式畫；每兩秒主動推一次。

mod metrics;
mod performance;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use am_plugin_sdk::{Request, Response, push, run_persistent};

use performance::{Sampler, lines, percent};

/// 隔多久更新一次
const EVERY: Duration = Duration::from_secs(2);
/// 速率要兩次讀值；第一次被問時中間隔多久
const GAP: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Meter {
    sampler: Sampler,
    /// 上一次問的請求：推更新時用同一個語言。沒被問過就不推
    asked: Option<Request>,
}

impl Meter {
    fn show(&mut self, request: &Request) -> Response {
        let snapshot = self.sampler.record(metrics::read(), Instant::now());
        Response {
            text: format!("CPU {}", percent(snapshot.cpu_usage)),
            lines: lines(request, &snapshot),
            ..Response::default()
        }
    }

    fn answer(&mut self, request: Request) -> Response {
        if request.method != "statusbar" {
            return Response { message: request.tr("Unknown action"), ..Response::default() };
        }
        if self.asked.is_none() {
            self.sampler.record(metrics::read(), Instant::now());
            thread::sleep(GAP);
        }
        let shown = self.show(&request);
        self.asked = Some(request);
        shown
    }

    /// 還沒被問過是 `None`
    fn update(&mut self) -> Option<Response> {
        let request = self.asked.clone()?;
        Some(self.show(&request))
    }
}

fn main() -> ExitCode {
    let meter = Arc::new(Mutex::new(Meter::default()));
    let pushing = Arc::clone(&meter);
    thread::spawn(move || {
        loop {
            thread::sleep(EVERY);
            let Ok(update) = pushing.lock().map(|mut one| one.update()) else {
                return;
            };
            // 寫不出去是主程式不在了
            if update.is_some_and(|shown| push("statusbar", &shown).is_err()) {
                return;
            }
        }
    });
    run_persistent(move |request| meter.lock().map_or_else(|_| Response::default(), |mut one| one.answer(request)))
}
