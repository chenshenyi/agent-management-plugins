//! 分頁的狀態與動作。要問網站的都丟到另一條執行緒，做完放回來；期間回 `pending`，主程式稍後再問。

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use am_plugin_sdk::{Request, Response};

use crate::account::{Account, clean};
use crate::api::{Client, Found, Problem};
use crate::branch;
use crate::issue::{Detail, Move};
use crate::view;

/// 清單的幾種現成條件：代號、名稱、JQL
pub const PRESETS: [(&str, &str, &str); 4] = [
    ("mine", "Assigned to me", "assignee = currentUser() AND resolution = Unresolved ORDER BY updated DESC"),
    ("reported", "Reported by me", "reporter = currentUser() AND resolution = Unresolved ORDER BY updated DESC"),
    ("watched", "Watching", "watcher = currentUser() AND resolution = Unresolved ORDER BY updated DESC"),
    ("recent", "Recently viewed", "issuekey in issueHistory() ORDER BY lastViewed DESC"),
];

/// 問網站的一件事：結果，與是不是還在問。`turn` 不同的是後來又問了別的，舊的答案不要
pub struct Slot<T> {
    turn: u64,
    pub busy: bool,
    pub found: Option<Result<T, Problem>>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { turn: 0, busy: false, found: None }
    }
}

impl<T> Slot<T> {
    fn begin(&mut self) -> u64 {
        self.turn += 1;
        self.busy = true;
        self.turn
    }

    fn end(&mut self, turn: u64, found: Result<T, Problem>) {
        if self.turn == turn {
            (self.busy, self.found) = (false, Some(found));
        }
    }

    fn clear(&mut self) {
        (self.turn, self.busy, self.found) = (self.turn + 1, false, None);
    }
}

/// 做完要說的一句
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    Failed(Problem),
    /// 哪張單現在是什麼狀態
    Moved(String, String),
    /// 送出之後斷線：不知道改了沒有
    Unsure(String),
    /// 這個狀態要一起填欄位
    Needs(Vec<String>),
    /// 沒有可以換的狀態，或已經不能這樣換了
    NoMove,
    Unwritten(String),
}

#[derive(Default)]
pub struct State {
    pub account: Option<Account>,
    /// 連線表單填到一半的
    pub draft: Account,
    /// 現成條件的代號；搜尋時是空的
    pub preset: String,
    pub jql: String,
    pub list: Slot<Found>,
    /// 正在看哪一張單
    pub key: Option<String>,
    pub detail: Slot<Detail>,
    /// 正在連線、查能換的狀態或換狀態
    pub acting: bool,
    pub told: Option<Told>,
    /// 等使用者挑狀態的單
    pub choosing: Option<(String, Vec<Move>)>,
}

impl State {
    pub const fn busy(&self) -> bool {
        self.acting || self.list.busy || self.detail.busy
    }
}

type Shared = Arc<Mutex<State>>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub struct Tab {
    state: Shared,
    client: Option<Client>,
}

/// 搜尋框的字：像 JQL 就照原樣，其他的找文字
fn query(text: &str) -> String {
    let lower = text.to_lowercase();
    let written = text.contains(['=', '~', '<', '>'])
        || [" in (", " is ", " was ", "order by "].iter().any(|one| lower.contains(one));
    if written {
        return text.to_owned();
    }
    // 引號、括號這些對 Jira 的搜尋有特別的意思
    let plain: String =
        text.chars().map(|one| if one.is_alphanumeric() || "-_.".contains(one) { one } else { ' ' }).collect();
    format!("text ~ \"{}\" ORDER BY updated DESC", plain.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// 換狀態，再查一次現在是什麼狀態：網站沒報錯也不代表真的換了
fn change(client: &Client, key: &str, id: &str) -> (Told, Option<Result<Detail, Problem>>) {
    let found = match client.moves(key) {
        Ok(all) => all.into_iter().find(|one| one.id == id),
        Err(problem) => return (Told::Failed(problem), None),
    };
    let Some(wanted) = found else {
        return (Told::NoMove, None);
    };
    if !wanted.needs.is_empty() {
        return (Told::Needs(wanted.needs), None);
    }
    let sent = client.change(key, id);
    let now = client.issue(key);
    let told = match (sent, &now) {
        (Ok(()), Ok(detail)) => Told::Moved(key.to_owned(), detail.summary.status.clone()),
        (Ok(()), Err(_)) => Told::Moved(key.to_owned(), wanted.to),
        (Err(Problem::Network(_)), Ok(detail)) if detail.summary.status == wanted.to => {
            Told::Moved(key.to_owned(), wanted.to)
        }
        (Err(Problem::Network(_)), _) => Told::Unsure(key.to_owned()),
        (Err(problem), _) => Told::Failed(problem),
    };
    (told, Some(now))
}

impl Tab {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// 在背景問網站，問到的交給 `put`
    fn ask<T>(
        &self,
        work: impl FnOnce(&Client) -> T + Send + 'static,
        put: impl FnOnce(&mut State, T) + Send + 'static,
    ) {
        let (Some(client), shared) = (self.client.clone(), Arc::clone(&self.state)) else {
            return;
        };
        thread::spawn(move || {
            let found = work(&client);
            put(&mut lock(&shared), found);
        });
    }

    fn search(&self) {
        let mut state = self.state();
        let (turn, jql) = (state.list.begin(), state.jql.clone());
        drop(state);
        self.ask(move |client| client.search(&jql), move |state, found| state.list.end(turn, found));
    }

    fn preset(&self, id: &str) {
        let Some((id, _, jql)) = PRESETS.iter().find(|one| one.0 == id) else {
            return;
        };
        let mut state = self.state();
        (state.preset, state.jql, state.key) = ((*id).to_owned(), (*jql).to_owned(), None);
        state.list.clear();
        drop(state);
        self.search();
    }

    fn open(&self, key: &str) {
        let mut state = self.state();
        if state.key.as_deref() != Some(key) {
            state.detail.clear();
        }
        state.key = Some(key.to_owned());
        let turn = state.detail.begin();
        drop(state);
        let key = key.to_owned();
        self.ask(move |client| client.issue(&key), move |state, found| state.detail.end(turn, found));
    }

    fn choose(&self, key: &str) {
        self.state().acting = true;
        let key = key.to_owned();
        let asked = key.clone();
        self.ask(
            move |client| client.moves(&asked),
            move |state, found| {
                state.acting = false;
                match found {
                    Ok(all) if all.is_empty() => state.told = Some(Told::NoMove),
                    Ok(all) => state.choosing = Some((key, all)),
                    Err(problem) => state.told = Some(Told::Failed(problem)),
                }
            },
        );
    }

    fn change(&self, key: &str, id: &str) {
        self.state().acting = true;
        let (key, id) = (key.to_owned(), id.to_owned());
        let asked = key.clone();
        self.ask(
            move |client| change(client, &asked, &id),
            move |state, (told, now)| {
                (state.acting, state.told) = (false, Some(told));
                let Some(Ok(detail)) = now else {
                    return;
                };
                if let Some(Ok(list)) = &mut state.list.found {
                    list.issues.iter_mut().filter(|one| one.key == key).for_each(|one| *one = detail.summary.clone());
                }
                if state.key.as_ref() == Some(&key) {
                    state.detail.clear();
                    state.detail.found = Some(Ok(detail));
                }
            },
        );
    }

    /// 確認登得進去才存
    fn connect(&mut self, data: &Path) {
        let mut state = self.state();
        let draft = Account {
            site: clean(&state.draft.site),
            email: state.draft.email.trim().to_owned(),
            token: state.draft.token.trim().to_owned(),
        };
        if draft.site.is_empty() || draft.token.is_empty() || state.acting {
            return;
        }
        state.acting = true;
        drop(state);
        self.client = Some(Client::new(draft.clone()));
        let data = data.to_path_buf();
        self.ask(Client::me, move |state, found| {
            state.acting = false;
            match found.map(|_| draft.save(&data)) {
                Ok(Ok(())) => (state.account, state.draft) = (Some(draft), Account::default()),
                Ok(Err(error)) => state.told = Some(Told::Unwritten(error.to_string())),
                Err(problem) => state.told = Some(Told::Failed(problem)),
            }
        });
    }

    fn disconnect(&mut self, data: &Path) {
        let mut state = self.state();
        if let Err(error) = Account::forget(data) {
            state.told = Some(Told::Unwritten(error.to_string()));
            return;
        }
        // 換一份新的狀態：還在路上的答案寫到舊的那一份，不會跑出來
        let old = state.account.take().unwrap_or_default();
        drop(state);
        let draft = Account { token: String::new(), ..old };
        self.state = Arc::new(Mutex::new(State { draft, ..State::default() }));
        self.client = None;
    }

    /// 清單、單子或動作；`None` 是認得，`Some` 是要說的話
    fn act(&mut self, request: &Request) -> Option<String> {
        let (item, input) = (request.item.as_deref(), request.input.as_deref().unwrap_or_default().trim());
        match (request.action.as_deref(), item) {
            (None, None) => {}
            (None | Some("open"), Some(key)) => {
                if let Some(key) = branch::exact(key) {
                    self.open(&key);
                }
            }
            (Some("submit"), _) if input.is_empty() => {}
            (Some("submit"), _) => {
                if let Some(key) = branch::exact(input) {
                    self.open(&key);
                } else {
                    let mut state = self.state();
                    (state.preset, state.jql, state.key) = (String::new(), query(input), None);
                    state.list.clear();
                    drop(state);
                    self.search();
                }
            }
            (Some("back"), _) => self.state().key = None,
            (Some("refresh"), _) => {
                let key = self.state().key.clone();
                key.map_or_else(|| self.search(), |key| self.open(&key));
            }
            (Some("status"), key) => {
                let shown = self.state().key.clone();
                if let Some(key) = key.map(str::to_owned).or(shown) {
                    self.choose(&key);
                }
            }
            (Some("move"), Some(key)) => self.change(key, input),
            (Some("disconnect"), _) => self.disconnect(&request.data),
            (Some(preset), _) if PRESETS.iter().any(|one| one.0 == preset) => self.preset(preset),
            _ => return Some(request.tr("Unknown action")),
        }
        None
    }

    fn fill(&mut self, request: &Request) {
        let typed = request.input.clone().unwrap_or_default();
        let action = request.action.as_deref().unwrap_or_default();
        let mut state = self.state();
        match action.split_once(':').map(|(_, field)| field) {
            Some("site") => state.draft.site = typed,
            Some("email") => state.draft.email = typed,
            Some("token") => state.draft.token = typed,
            _ => {}
        }
        drop(state);
        if action == "connect" || action.starts_with("submit:") {
            self.connect(&request.data);
        }
    }

    pub fn handle(&mut self, request: &Request) -> Response {
        if self.client.is_none()
            && let Some(account) = Account::load(&request.data)
        {
            self.client = Some(Client::new(account.clone()));
            self.state().account = Some(account);
        }
        let connected = self.state().account.is_some();
        let message = if connected {
            let message = self.act(request);
            // 第一次打開：列出交給自己的
            let state = self.state();
            let first = state.account.is_some() && state.jql.is_empty() && state.key.is_none();
            drop(state);
            if first {
                self.preset("mine");
            }
            message
        } else {
            self.fill(request);
            None
        };
        let here = request.directory.as_deref().and_then(branch::key);
        let mut response = view::draw(request, &mut self.state(), here.as_deref());
        if let Some(message) = message {
            response.message = message;
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::thread::sleep;
    use std::time::Duration;

    use am_plugin_sdk::{Request, Response};
    use serde_json::{Value, json};

    use super::{Tab, query};
    use crate::server::{Scratch, Server};

    struct Stage {
        data: Scratch,
        jira: Server,
        tab: Tab,
    }

    fn issue(key: &str, status: &str) -> Value {
        json!({ "key": key, "names": { "customfield_1": "Story Points" }, "fields": {
            "summary": "Login fails", "description": "x".repeat(60), "customfield_1": 3.0,
            "status": { "name": status, "statusCategory": { "key": "new" } } } })
    }

    fn ask(data: &Path, action: Option<&str>, item: Option<&str>, input: Option<&str>) -> Request {
        let value =
            json!({ "protocol": 3, "method": "tab", "data": data, "action": action, "item": item, "input": input });
        serde_json::from_value(value).unwrap()
    }

    impl Stage {
        fn new() -> Self {
            let made = Self { data: Scratch::new(), jira: Server::start(), tab: Tab::default() };
            made.jira.answer("GET myself", 200, &json!({ "displayName": "Mei" }));
            made.jira.answer("GET search", 200, &json!({ "total": 60, "issues": [issue("ABC-1", "To Do")] }));
            made.jira.answer("GET issue/ABC-1", 200, &issue("ABC-1", "To Do"));
            made
        }

        /// 送一個動作，等到背景都做完
        fn send(&mut self, action: Option<&str>, item: Option<&str>, input: Option<&str>) -> Response {
            let mut answer = self.tab.handle(&ask(self.data.path(), action, item, input));
            for _ in 0..200 {
                if !answer.pending {
                    return answer;
                }
                sleep(Duration::from_millis(20));
                answer = self.tab.handle(&ask(self.data.path(), None, None, None));
            }
            panic!("still busy");
        }

        fn connect(&mut self, email: &str) -> Response {
            let site = self.jira.site.clone();
            for (field, value) in [("set:site", site.as_str()), ("set:email", email), ("set:token", " secret ")] {
                self.send(Some(field), None, Some(value));
            }
            self.send(Some("connect"), None, None)
        }
    }

    fn texts(response: &Response) -> Vec<&str> {
        response.rows.iter().map(|row| row.text.as_str()).collect()
    }

    #[test]
    fn connects_and_lists_what_is_assigned_to_me() {
        let mut stage = Stage::new();
        assert!(stage.send(None, None, None).fields.len() > 2, "asks where Jira is");
        stage.jira.answer("GET myself", 401, &Value::Null);
        let refused = stage.connect("");
        assert!(refused.message.contains("sign-in") && !stage.data.path().join("account.json").exists());
        stage.jira.answer("GET myself", 200, &json!({ "displayName": "Mei" }));
        let shown = stage.connect("");
        assert_eq!(texts(&shown), ["ABC-1  Login fails"]);
        assert!(shown.lines.iter().any(|line| line.contains("first 1")), "{:?}", shown.lines);
        assert!(!serde_json::to_string(&shown).unwrap().contains("secret"));
        let seen = stage.jira.seen().join("\n").to_lowercase();
        assert!(seen.contains("authorization: bearer secret") && seen.contains("assignee%20%3d"), "{seen}");
        // 重新開啟時還連著；中斷之後 token 不在了
        stage.tab = Tab::default();
        assert_eq!(texts(&stage.send(None, None, None)), ["ABC-1  Login fails"]);
        assert!(!stage.send(Some("disconnect"), None, None).fields.is_empty());
        assert!(!stage.data.path().join("account.json").exists());
    }

    #[test]
    fn cloud_uses_the_new_search_and_older_servers_still_work() {
        let mut stage = Stage::new();
        // 有使用者名稱但沒有新的搜尋：自架的
        assert_eq!(texts(&stage.connect("mei")), ["ABC-1  Login fails"]);
        stage.jira.answer("GET search/jql", 200, &json!({ "issues": [issue("NEW-1", "To Do")], "nextPageToken": "x" }));
        assert_eq!(texts(&stage.send(Some("submit"), None, Some("login page"))), ["NEW-1  Login fails"]);
    }

    #[test]
    fn a_status_changes_through_the_workflow_of_that_issue() {
        let mut stage = Stage::new();
        stage.connect("");
        stage.jira.answer(
            "GET issue/ABC-1/transitions",
            200,
            &json!({ "transitions": [
            { "id": "11", "name": "Start", "to": { "name": "In Progress" } },
            { "id": "31", "name": "Close", "to": { "name": "Done" },
              "fields": { "resolution": { "required": true, "name": "Resolution" } } },
        ] }),
        );
        let shown = stage.send(None, Some("ABC-1"), None);
        assert!(shown.rows.iter().any(|row| row.text == "Story Points" && row.detail == "3"));
        let choose = stage.send(Some("status"), None, None).choose.unwrap();
        assert_eq!((choose.item.as_str(), choose.action.as_str(), choose.options.len()), ("ABC-1", "move", 2));
        assert!(choose.options[1].detail.contains("Resolution"));
        assert!(stage.send(None, None, None).choose.is_none(), "asked only once");

        stage.jira.seen();
        assert!(stage.send(Some("move"), Some("ABC-1"), Some("31")).message.contains("Resolution"));
        assert!(stage.send(Some("move"), Some("ABC-1"), Some("99")).message.contains("cannot"));
        assert!(!stage.jira.seen().iter().any(|one| one.starts_with("POST")));

        stage.jira.answer("POST issue/ABC-1/transitions", 204, &Value::Null);
        stage.jira.answer("GET issue/ABC-1", 200, &issue("ABC-1", "In Progress"));
        let moved = stage.send(Some("move"), Some("ABC-1"), Some("11"));
        assert!(moved.lines.iter().any(|line| line.contains("In Progress")), "{:?}", moved.lines);
        assert!(stage.jira.seen().iter().any(|one| one.ends_with(r#"{"transition":{"id":"11"}}"#)));
        // 清單也跟著換，不必重查
        assert_eq!(stage.send(Some("back"), None, None).rows[0].detail, "In Progress");
    }

    #[test]
    fn what_the_site_says_is_shown_and_odd_keys_are_not_sent() {
        let mut stage = Stage::new();
        stage.connect("");
        stage.jira.answer("GET search", 400, &json!({ "errorMessages": ["Field 'x' does not exist"] }));
        let refused = stage.send(Some("submit"), None, Some("x = 1"));
        assert!(refused.lines.iter().any(|line| line.contains("does not exist")), "{:?}", refused.lines);
        stage.jira.seen();
        stage.send(Some("move"), Some("../myself"), Some("1"));
        assert_eq!(stage.jira.seen(), Vec::<String>::new());
    }

    #[test]
    fn text_is_searched_and_jql_is_kept() {
        assert_eq!(query("login (page)"), "text ~ \"login page\" ORDER BY updated DESC");
        assert_eq!(query("status is not empty"), "status is not empty");
        assert_eq!(query("project = ABC"), "project = ABC");
    }
}
