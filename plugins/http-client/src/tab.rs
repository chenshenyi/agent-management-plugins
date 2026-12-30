//! 分頁的內容與點擊。會送請求的只有一條路：`item` 是請求列、而且沒有 `action`（使用者點了那一列）。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use am_plugin_sdk::{Open, Request, Response};

use crate::environment::Sources;
use crate::net::{self, Phase, Progress, Session};
use crate::parse;
use crate::prepare::{self, Ready, Refusal, Transport};
use crate::scan::{self, Found};
use crate::view::{self, place, refusal};

/// 點了之後先等一下：回得快的直接顯示，不必閃一次「送出中」
const FIRST_WAIT: Duration = Duration::from_millis(500);
/// 同時開著的連線最多幾條
const RUNNING: usize = 8;
/// 等回應時清單多久重掃一次
const STALE: Duration = Duration::from_secs(2);
/// 選的環境記在哪（`data` 底下）：資料夾 → 名稱
const CHOSEN: &str = "environments.json";
/// 整份清單代換好的請求最多占多少：每個請求各自有上限，加起來沒有
const EXPANDED: usize = 8 * 1024 * 1024;

/// 清單上的一個請求
pub struct Entry {
    pub id: String,
    pub file: usize,
    pub request: parse::Request,
    ready: Result<Ready, Refusal>,
}

#[derive(Default)]
pub struct Listing {
    pub files: Vec<Found>,
    pub entries: Vec<Entry>,
    pub environments: BTreeSet<String>,
    pub chosen: String,
    pub partial: bool,
    read: Option<Instant>,
}

/// 送出去的一個請求
pub struct Job {
    session: Arc<Session>,
    thread: JoinHandle<()>,
    pub transport: Transport,
    pub method: String,
    /// 結果上顯示的位置（不含查詢字串與帳密）
    pub place: String,
    /// 送出時選的環境
    pub environment: String,
}

impl Job {
    pub fn progress(&self) -> Progress {
        self.session.snapshot()
    }

    pub fn running(&self) -> bool {
        // 那條執行緒掛了的話不能一直停在送出中
        self.session.phase() != Phase::Done && !self.thread.is_finished()
    }

    /// 開著、可以打字送訊息的 socket
    pub fn accepts_messages(&self) -> bool {
        self.transport != Transport::Http && self.running() && self.session.phase() == Phase::Open
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.session.control.stop();
    }
}

/// （資料夾, 請求列的編號）→ 送出的結果
pub type Jobs = BTreeMap<(PathBuf, String), Job>;

#[derive(Default)]
pub struct Tab {
    listings: BTreeMap<PathBuf, Listing>,
    jobs: Jobs,
    /// 使用者上一個動作的回話與它的資料夾：還在等回應時主程式只暫時顯示，每次重問都要再帶上
    said: Option<(PathBuf, String)>,
}

fn chosen(data: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(data.join(CHOSEN))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn load(data: &Path, directory: &Path) -> Listing {
    let (files, partial) = scan::scan(directory);
    let folders: Vec<PathBuf> = files
        .iter()
        .map(|found| {
            found
                .path
                .parent()
                .map_or_else(|| directory.to_path_buf(), |one| directory.join(one))
        })
        .collect();
    // 同一個資料夾的設定只讀一次
    let mut sources: BTreeMap<&Path, Sources> = BTreeMap::new();
    for folder in &folders {
        sources
            .entry(folder)
            .or_insert_with(|| Sources::read(directory, folder));
    }
    let environments: BTreeSet<String> =
        sources.values().flat_map(Sources::names).cloned().collect();
    let chosen = chosen(data)
        .remove(&directory.display().to_string())
        .filter(|one| environments.contains(one))
        .unwrap_or_default();
    let mut entries = Vec::new();
    let mut same: BTreeMap<String, u32> = BTreeMap::new();
    let mut expanded = 0;
    for (index, (found, folder)) in files.iter().zip(&folders).enumerate() {
        let source = sources.get(folder.as_path());
        let variables = source.map(|one| one.variables(&chosen)).unwrap_or_default();
        let broken = source.and_then(|one| one.broken.as_ref());
        for request in &found.file.requests {
            let ready = match broken {
                Some(file) if request.templated() => {
                    let file = file.strip_prefix(directory).unwrap_or(file);
                    Err(Refusal::BrokenEnvironment(file.display().to_string()))
                }
                _ if expanded > EXPANDED => Err(Refusal::TooLarge),
                _ => prepare::resolve(request, &found.file.variables, &variables),
            };
            if let Ok(one) = &ready {
                expanded += one.size();
            }
            // 編號裡有要送的內容：檔案或環境變了，舊的那一列就對不上，不會送成別的
            let mut hasher = DefaultHasher::new();
            found.path.hash(&mut hasher);
            match &ready {
                Ok(one) => one.hash(&mut hasher),
                Err(_) => (
                    &request.method,
                    &request.url,
                    &request.headers,
                    &request.body,
                )
                    .hash(&mut hasher),
            }
            let key = format!("{:016x}", hasher.finish());
            let count = same.entry(key.clone()).or_default();
            *count += 1;
            let id = format!("send|{key}|{count}");
            entries.push(Entry {
                id,
                file: index,
                request: request.clone(),
                ready,
            });
        }
    }
    Listing {
        files,
        entries,
        environments,
        chosen,
        partial,
        read: Some(Instant::now()),
    }
}

impl Tab {
    /// 使用者點了一個請求列；回給使用者看的一句話（送出了就是空的）
    fn click(
        &mut self,
        request: &Request,
        directory: &Path,
        listing: &Listing,
        id: &str,
    ) -> String {
        let Some(entry) = listing.entries.iter().find(|one| one.id == id) else {
            return request
                .tr("The file changed, so nothing was sent. Check the request and click it again");
        };
        let ready = match &entry.ready {
            Ok(ready) => ready.clone(),
            Err(why) => return refusal(request, why),
        };
        let key = (directory.to_path_buf(), entry.id.clone());
        // 上一次還沒回來：不重複送
        if self.jobs.get(&key).is_some_and(Job::running) {
            return String::new();
        }
        if self.jobs.values().filter(|one| one.running()).count() >= RUNNING {
            return request.tr("Too many requests are still running. Stop one first");
        }
        let socket = |transport| transport != Transport::Http;
        // 打字送的訊息只有一個去處
        if socket(ready.transport)
            && self
                .jobs
                .iter()
                .any(|((at, _), one)| at == directory && socket(one.transport) && one.running())
        {
            return request.tr("Stop the open connection first");
        }
        let (transport, method, place) = (ready.transport, ready.method.clone(), place(&ready.url));
        let (session, thread) = net::start(ready);
        let job = Job {
            session,
            thread,
            transport,
            method,
            place,
            environment: listing.chosen.clone(),
        };
        let began = Instant::now();
        while job.session.phase() == Phase::Connecting
            && !job.thread.is_finished()
            && began.elapsed() < FIRST_WAIT
        {
            thread::sleep(Duration::from_millis(5));
        }
        self.jobs.insert(key, job);
        String::new()
    }

    /// 在輸入框按 Enter：只送到已經開著的 socket，絕不順便連線
    fn submit(&self, request: &Request, directory: &Path) -> String {
        let Some(text) = request.input.as_deref().filter(|one| !one.is_empty()) else {
            return String::new();
        };
        let open = self
            .jobs
            .iter()
            .find(|((at, _), one)| at == directory && one.accepts_messages());
        match open {
            Some((_, job)) if job.session.queue(text.to_owned()) => String::new(),
            Some(_) => request.tr("The message was not sent: too many are waiting"),
            None => request.tr("The message was not sent: no connection is open"),
        }
    }

    pub fn handle(&mut self, request: &Request) -> Response {
        if request.method != "tab" {
            return Response::default();
        }
        let Some(directory) = request.directory.as_deref() else {
            return Response::default();
        };
        let action = request.action.as_deref();
        let item = request.item.as_deref();
        if let Some(name) = action.and_then(|one| one.strip_prefix("env:")) {
            let mut all = chosen(&request.data);
            all.insert(directory.display().to_string(), name.to_owned());
            if let Ok(text) = serde_json::to_string(&all) {
                // 記不下來只是下次要重選
                drop(fs::write(request.data.join(CHOSEN), text));
            }
        }
        if let Some(id) = item.and_then(|one| one.strip_prefix("result|")) {
            let key = (directory.to_path_buf(), id.to_owned());
            match action {
                // 停止留著紀錄，關閉整個拿掉
                Some("stop") => {
                    if let Some(job) = self.jobs.get(&key) {
                        job.session.control.stop();
                        let began = Instant::now();
                        while job.running() && began.elapsed() < FIRST_WAIT {
                            thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
                Some("close") => drop(self.jobs.remove(&key)),
                _ => {}
            }
        }
        // 主程式等結果時每 150 ms 問一次：那時不重掃
        let waiting = self
            .jobs
            .iter()
            .any(|((at, _), job)| at == directory && job.running());
        let cached = self.listings.remove(directory);
        let listing = match cached {
            Some(listing)
                if waiting
                    && action.is_none()
                    && item.is_none()
                    && listing.read.is_some_and(|at| at.elapsed() < STALE) =>
            {
                listing
            }
            _ => load(&request.data, directory),
        };
        let mut message = String::new();
        let mut open = None;
        match (action, item) {
            (None, Some(id)) if id.starts_with("send|") => {
                message = self.click(request, directory, &listing, id)
            }
            (None, Some(id)) => {
                open = id.strip_prefix("file|").map(|path| Open {
                    path: path.to_owned(),
                    line: 1,
                });
            }
            (Some("open"), Some(id)) => {
                open = listing
                    .entries
                    .iter()
                    .find(|one| one.id == id)
                    .and_then(|entry| {
                        let found = listing.files.get(entry.file)?;
                        Some(Open {
                            path: found.path.display().to_string(),
                            line: entry.request.line,
                        })
                    });
            }
            (Some("submit"), _) => message = self.submit(request, directory),
            _ => {}
        }
        if action.is_some() || item.is_some() {
            self.said = (!message.is_empty()).then(|| (directory.to_path_buf(), message));
        }
        let drawn = view::draw(request, directory, &listing, &self.jobs);
        // 等回應時每次都帶上；不必再等的那一次帶完就丟（主程式會留著）。別的資料夾的不帶
        let message = self
            .said
            .as_ref()
            .filter(|(at, _)| at == directory)
            .map(|(_, said)| said.clone());
        if !drawn.pending {
            self.said = None;
        }
        let message = message.unwrap_or_default();
        let response = Response {
            message,
            open,
            ..drawn
        };
        self.listings.insert(directory.to_path_buf(), listing);
        response
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use am_plugin_sdk::{Request, Response, Row};

    use super::Tab;
    use crate::server::Server;

    fn ask(tab: &mut Tab, root: &Path, action: Option<&str>, item: Option<&str>) -> Response {
        tab.handle(&Request {
            protocol: 3,
            id: Some(1),
            method: "tab".to_owned(),
            data: root.join("data"),
            action: action.map(str::to_owned),
            targets: Vec::new(),
            directory: Some(root.join("repo")),
            input: Some(String::new()),
            item: item.map(str::to_owned),
            locale: "en".to_owned(),
            messages: BTreeMap::new(),
            ..Request::default()
        })
    }

    fn folder(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("am-http-{}-{name}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(root.join("data")).unwrap();
        for (path, text) in files {
            let path = root.join("repo").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    fn requests(response: &Response) -> Vec<&Row> {
        response
            .rows
            .iter()
            .filter(|row| row.id.starts_with("send|"))
            .collect()
    }

    fn cards(response: &Response) -> Vec<&Row> {
        response.rows.iter().filter(|row| row.card).collect()
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi";

    #[test]
    fn only_a_click_on_a_request_sends_it() {
        let (dev, prod) = (Server::start(OK), Server::start(OK));
        let settings = format!(
            "{{ // environments\n\"rest-client.environmentVariables\": {{\"dev\": {{\"host\": \"{}\"}}, \"prod\": {{\"host\": \"{}\"}},}},\n}}",
            dev.url(""),
            prod.url(""),
        );
        let root = folder(
            "click",
            &[
                ("api/a.http", "### one\nGET {{host}}/one?token=secret\n"),
                (".vscode/settings.json", &settings),
                ("node_modules/skip.http", "GET http://x"),
            ],
        );
        let mut tab = Tab::default();
        let first = ask(&mut tab, &root, None, None);
        assert_eq!(requests(&first).len(), 1);
        assert_eq!(first.filters.len(), 3);
        let id = requests(&first)[0].id.clone();
        // 沒選環境：變數沒有值，不送
        assert!(
            ask(&mut tab, &root, None, Some(&id))
                .message
                .contains("host")
        );
        let chosen = ask(&mut tab, &root, Some("env:dev"), None);
        let id = requests(&chosen)[0].id.clone();
        for action in [None, Some("reload"), Some("env:dev"), Some("submit")] {
            ask(&mut tab, &root, action, None);
        }
        for action in ["open", "close", "toggle", "move", "unknown"] {
            ask(&mut tab, &root, Some(action), Some(&id));
        }
        let header = ask(&mut tab, &root, None, Some("file|api/a.http"));
        assert_eq!(header.open.unwrap().path, "api/a.http");
        assert_eq!(dev.seen().len() + prod.seen().len(), 0, "只有點請求列才送");

        let sent = ask(&mut tab, &root, None, Some(&id));
        assert_eq!((dev.seen().len(), prod.seen().len()), (1, 0));
        let card = cards(&sent)[0];
        assert_eq!(
            (card.text.as_str(), card.body.as_str(), card.tone.as_str()),
            ("200 OK", "hi", "success")
        );
        assert!(
            !sent.pending && !card.meta.contains("secret"),
            "結果上不顯示查詢字串：{}",
            card.meta
        );
        // 點結果卡片、重讀都不會再送
        ask(&mut tab, &root, None, Some(&card.id));
        ask(&mut tab, &root, None, None);
        assert_eq!(dev.seen().len(), 1);
        assert!(cards(&ask(&mut tab, &root, Some("close"), Some(&card.id))).is_empty());

        // 換了環境：畫面上的舊列不能送到另一個地方
        ask(&mut tab, &root, Some("env:prod"), None);
        assert!(!ask(&mut tab, &root, None, Some(&id)).message.is_empty());
        assert_eq!(prod.seen().len(), 0);
        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn a_changed_file_is_not_sent_as_something_else() {
        let server = Server::start(OK);
        let text = format!("GET {}\n", server.url("/users"));
        let root = folder("changed", &[("a.http", &text)]);
        let mut tab = Tab::default();
        let id = requests(&ask(&mut tab, &root, None, None))[0].id.clone();
        fs::write(
            root.join("repo/a.http"),
            format!("DELETE {}\n", server.url("/users")),
        )
        .unwrap();
        let answer = ask(&mut tab, &root, None, Some(&id));
        assert!(answer.message.contains("changed"), "{}", answer.message);
        assert!(server.seen().is_empty());
        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn a_slow_request_is_pending_and_sent_once() {
        let server = Server::holding("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nlate");
        let root = folder("slow", &[("a.rest", &format!("GET {}\n", server.url("/")))]);
        let mut tab = Tab::default();
        let id = requests(&ask(&mut tab, &root, None, None))[0].id.clone();
        let began = Instant::now();
        let sent = ask(&mut tab, &root, None, Some(&id));
        assert!(began.elapsed() < Duration::from_secs(3), "不能卡住主程式");
        assert!(sent.pending && cards(&sent)[0].spin);
        ask(&mut tab, &root, None, Some(&id));
        ask(&mut tab, &root, None, None);
        assert_eq!(server.seen().len(), 1);
        let done = loop {
            let found = ask(&mut tab, &root, None, None);
            if !found.pending {
                break found;
            }
            assert!(began.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(cards(&done)[0].body, "late");
        assert_eq!(server.seen().len(), 1);
        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn a_result_outlives_its_row_and_a_refusal_stays_while_waiting() {
        let server = Server::holding("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nlate");
        let text = format!("GET {}\n###\nGET {{{{nothing}}}}\n", server.url("/"));
        let root = folder("orphan", &[("a.http", &text)]);
        let mut tab = Tab::default();
        let first = ask(&mut tab, &root, None, None);
        let [slow, broken] = [0, 1].map(|at| requests(&first)[at].id.clone());
        ask(&mut tab, &root, None, Some(&slow));
        let refused = ask(&mut tab, &root, None, Some(&broken));
        assert!(refused.pending && refused.message.contains("nothing"));
        assert_eq!(ask(&mut tab, &root, None, None).message, refused.message);
        fs::write(root.join("repo/a.http"), "GET http://changed.invalid\n").unwrap();
        let changed = ask(&mut tab, &root, Some("reload"), None);
        assert!(
            changed.pending && cards(&changed).len() == 1,
            "{:?}",
            changed.rows
        );
        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn a_refusal_is_said_once_and_only_for_its_folder() {
        let server = Server::holding("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nlate");
        let text = format!("GET {}\n###\nGET {{{{nothing}}}}\n", server.url("/"));
        let root = folder("said", &[("a.http", &text)]);
        let other = folder("said-other", &[("b.http", "GET http://x\n")]);
        let mut tab = Tab::default();
        let first = ask(&mut tab, &root, None, None);
        let [slow, broken] = [0, 1].map(|at| requests(&first)[at].id.clone());
        assert!(!ask(&mut tab, &root, None, Some(&broken)).message.is_empty());
        assert!(ask(&mut tab, &root, None, None).message.is_empty());
        ask(&mut tab, &root, None, Some(&slow));
        ask(&mut tab, &root, None, Some(&broken));
        assert!(ask(&mut tab, &other, None, None).message.is_empty());
        drop(fs::remove_dir_all(&root));
        drop(fs::remove_dir_all(&other));
    }

    #[test]
    fn typed_text_only_goes_to_an_open_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, lines) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                use std::io::BufRead as _;
                for line in std::io::BufReader::new(stream)
                    .lines()
                    .map_while(Result::ok)
                {
                    let _ = seen.send(line);
                }
                let _ = seen.send("(closed)".to_owned());
            }
        });
        let root = folder("socket", &[("a.http", &format!("TCP 127.0.0.1:{port}\n"))]);
        let mut tab = Tab::default();
        let type_in = |tab: &mut Tab, text: &str| {
            tab.handle(&Request {
                protocol: 3,
                id: Some(1),
                method: "tab".to_owned(),
                data: root.join("data"),
                action: Some("submit".to_owned()),
                targets: Vec::new(),
                directory: Some(root.join("repo")),
                input: Some(text.to_owned()),
                item: None,
                locale: "en".to_owned(),
                messages: BTreeMap::new(),
                ..Request::default()
            })
        };
        // 還沒點：打字不會順便連線
        let early = type_in(&mut tab, "early");
        assert!(early.placeholder.is_empty() && !early.message.is_empty());
        let id = requests(&early)[0].id.clone();
        let open = ask(&mut tab, &root, None, Some(&id));
        assert!(open.pending && !open.placeholder.is_empty(), "{open:?}");
        type_in(&mut tab, "PING");
        let wait = Duration::from_secs(5);
        assert_eq!(lines.recv_timeout(wait).unwrap(), "PING");
        let card = cards(&open)[0].id.clone();
        let stopped = ask(&mut tab, &root, Some("stop"), Some(&card));
        assert!(!stopped.pending && stopped.placeholder.is_empty());
        assert_eq!(lines.recv_timeout(wait).unwrap(), "(closed)");
        drop(fs::remove_dir_all(&root));
    }
}
