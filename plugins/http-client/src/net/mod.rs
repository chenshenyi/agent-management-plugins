//! 一次連線：另一條執行緒做，進度放在共用的 [`Session`]，分頁來問時讀。紀錄有上限，沒人看也不會一直長。

mod http;
mod socket;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::prepare::{Ready, Transport};

/// 一般請求最久多久
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// 串流與 socket 最久開多久
const STREAM: Duration = Duration::from_secs(600);
/// 紀錄最多幾則、每則幾個字
const ENTRIES: usize = 100;
const ENTRY_CHARS: usize = 500;
/// 排著還沒送的訊息最多幾則
const WAITING: usize = 20;

/// 停止與期限
#[derive(Debug)]
pub struct Control {
    stop: AtomicBool,
    expired: AtomicBool,
    until: Mutex<Instant>,
}

fn locked<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Control {
    fn new(limit: Duration) -> Self {
        Self {
            stop: AtomicBool::new(false),
            expired: AtomicBool::new(false),
            until: Mutex::new(Instant::now() + limit),
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// 期限改成從現在起 `limit`
    fn allow(&self, limit: Duration) {
        *locked(&self.until) = Instant::now() + limit;
    }

    /// 離期限還多久
    fn left(&self) -> Duration {
        locked(&self.until).saturating_duration_since(Instant::now())
    }

    /// 還能不能繼續
    fn go(&self) -> bool {
        if Instant::now() >= *locked(&self.until) {
            self.expired.store(true, Ordering::Release);
        }
        !self.stopped() && !self.expired.load(Ordering::Acquire)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Connecting,
    /// 串流或 socket 開著
    Open,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Redirect(String),
    Empty,
    Cut,
    /// 名稱、壓縮的大小、解開的大小
    Compressed(String, usize, usize),
    BadEncoding(String),
    /// 內容讀到一半出錯（不是時限到了）
    Broken(String),
    GraphqlErrors(String),
    /// 對方關閉：代碼與原因
    Closed(String),
    Stopped,
    TimeLimit,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// 等了幾秒
    TimedOut(u64),
    Other(String),
}

/// 收送過的訊息
#[derive(Debug, Default, Clone)]
pub struct Log {
    pub entries: VecDeque<String>,
    /// 一共收到幾則（含丟掉的）
    pub received: usize,
    pub dropped: bool,
}

impl Log {
    fn push(&mut self, mut entry: String) {
        if let Some((end, _)) = entry.char_indices().nth(ENTRY_CHARS) {
            entry.truncate(end);
            entry.push('…');
            self.dropped = true;
        }
        self.entries.push_back(entry);
        while self.entries.len() > ENTRIES {
            self.entries.pop_front();
            self.dropped = true;
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Progress {
    pub phase: Phase,
    /// `200 OK`、`Connected`
    pub status: String,
    pub tone: &'static str,
    /// `Content-Type` 與看出的格式
    pub kind: String,
    pub elapsed: Option<Duration>,
    pub body: String,
    pub log: Log,
    pub notes: Vec<Note>,
    pub failure: Option<Failure>,
}

#[derive(Debug)]
pub struct Session {
    pub control: Control,
    progress: Mutex<Progress>,
    outbox: Mutex<VecDeque<String>>,
}

impl Session {
    fn new(limit: Duration) -> Self {
        Self {
            control: Control::new(limit),
            progress: Mutex::default(),
            outbox: Mutex::default(),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Progress)) {
        change(&mut locked(&self.progress));
    }

    pub fn snapshot(&self) -> Progress {
        locked(&self.progress).clone()
    }

    pub fn phase(&self) -> Phase {
        locked(&self.progress).phase
    }

    /// 收到一則
    fn received(&self, text: String) {
        self.update(|one| {
            one.log.received += 1;
            one.log.push(format!("← {text}"));
        });
    }

    fn sent(&self, text: &str) {
        self.update(|one| one.log.push(format!("→ {text}")));
    }

    /// 排一則訊息給開著的 socket；排太多回 `false`
    pub fn queue(&self, message: String) -> bool {
        let mut outbox = locked(&self.outbox);
        if outbox.len() >= WAITING {
            return false;
        }
        outbox.push_back(message);
        true
    }

    fn next_message(&self) -> Option<String> {
        locked(&self.outbox).pop_front()
    }

    /// 連上了：放寬期限
    fn opened(&self, status: String, tone: &'static str, started: Instant) {
        self.control.allow(STREAM);
        self.update(|one| {
            one.phase = Phase::Open;
            one.status = status;
            one.tone = tone;
            one.elapsed = Some(started.elapsed());
        });
    }

    fn finish(&self, outcome: Result<(), Failure>) {
        let stopped = self.control.stopped();
        let expired = self.control.expired.load(Ordering::Acquire);
        self.update(|one| {
            if stopped {
                one.notes.push(Note::Stopped);
            } else if expired && one.status.is_empty() {
                one.failure = Some(Failure::TimedOut(TIMEOUT.as_secs()));
            } else if expired {
                let note = if one.phase == Phase::Open {
                    Note::TimeLimit
                } else {
                    Note::Cut
                };
                // 讀內容的那邊可能已經記過了
                if !one.notes.contains(&note) {
                    one.notes.push(note);
                }
            } else if let Err(failure) = outcome {
                one.failure = Some(failure);
            }
            one.phase = Phase::Done;
        });
    }
}

fn run(session: &Arc<Session>, ready: &Ready) {
    let outcome = match ready.transport {
        Transport::Http => http::run(session, ready),
        Transport::Tcp | Transport::Tls => socket::tcp(session, ready),
        Transport::WebSocket => socket::websocket(session, ready),
    };
    session.finish(outcome);
}

pub fn start(ready: Ready) -> (Arc<Session>, JoinHandle<()>) {
    start_within(ready, TIMEOUT)
}

fn start_within(ready: Ready, limit: Duration) -> (Arc<Session>, JoinHandle<()>) {
    let session = Arc::new(Session::new(limit));
    let theirs = Arc::clone(&session);
    (session, thread::spawn(move || run(&theirs, &ready)))
}

#[cfg(test)]
mod tests;
