//! 測試用的假伺服器：記下收到的每一個請求，回固定的內容。

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

fn request(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    while let Ok(count) = stream.read(&mut chunk) {
        bytes.extend_from_slice(&chunk[..count]);
        let text = String::from_utf8_lossy(&bytes);
        let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            let length = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|one| one.trim().parse().ok())
            });
            body.len() >= length.unwrap_or(0)
        });
        if count == 0 || complete {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Server {
    fn listen(answer: &str, hold: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (record, answer) = (Arc::clone(&seen), answer.to_owned());
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (record, answer) = (Arc::clone(&record), answer.clone());
                thread::spawn(move || {
                    let text = request(&mut stream);
                    record.lock().unwrap().push(text);
                    drop(stream.write_all(answer.as_bytes()));
                    drop(stream.flush());
                    thread::sleep(hold);
                });
            }
        });
        Self { port, seen }
    }

    pub fn start(answer: &str) -> Self {
        Self::listen(answer, Duration::ZERO)
    }

    /// 回完（或什麼都不回）之後不關連線
    pub fn holding(answer: &str) -> Self {
        Self::listen(answer, Duration::from_secs(5))
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}
