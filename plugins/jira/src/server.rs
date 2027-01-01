//! 測試用的暫存資料夾與假 Jira：照「方法 路徑」回答，記下收到的請求；沒有準備的回 404。

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::{env, fs, path::Path, path::PathBuf, process};

use serde_json::Value;

/// 用完就刪的資料夾
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("am-jira-{}-{}", process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

type Answers = Arc<Mutex<BTreeMap<String, (u16, String)>>>;

pub struct Server {
    pub site: String,
    answers: Answers,
    seen: Arc<Mutex<Vec<String>>>,
}

fn request(stream: &mut TcpStream) -> String {
    let (mut bytes, mut chunk) = (Vec::new(), [0; 4096]);
    while let Ok(count) = stream.read(&mut chunk) {
        bytes.extend_from_slice(&chunk[..count]);
        let text = String::from_utf8_lossy(&bytes);
        let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
            let head = head.to_ascii_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok());
            body.len() >= length.unwrap_or(0)
        });
        if count == 0 || complete {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let made = Self { site, answers: Answers::default(), seen: Arc::default() };
        let (answers, seen) = (Arc::clone(&made.answers), Arc::clone(&made.seen));
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let text = request(&mut stream);
                let first = text.lines().next().unwrap_or_default();
                let name = first.split(['?']).next().unwrap_or_default().trim_end_matches(" HTTP/1.1").to_owned();
                let missing = || (404, String::new());
                let (status, body) = answers.lock().unwrap().get(&name).cloned().unwrap_or_else(missing);
                seen.lock().unwrap().push(text);
                // 0：收到了但不回答就斷線
                if status == 0 {
                    continue;
                }
                let length = body.len();
                let answer =
                    format!("HTTP/1.1 {status} x\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}");
                drop(stream.write_all(answer.as_bytes()));
            }
        });
        made
    }

    /// `at` 是 `GET search`：前面的 `/rest/api/2/` 由這裡補；`/` 開頭的照原樣。`status` 是 0 時收到後直接斷線
    pub fn answer(&self, at: &str, status: u16, body: &Value) {
        let (method, path) = at.split_once(' ').unwrap();
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let path = if path.starts_with('/') { path.to_owned() } else { format!("/rest/api/2/{path}") };
        self.answers.lock().unwrap().insert(format!("{method} {path}"), (status, body));
    }

    /// 收到的請求，看過就清掉
    pub fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }
}
