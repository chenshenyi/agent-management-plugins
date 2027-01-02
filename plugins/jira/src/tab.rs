//! 分頁的動作。要問網站的都丟到另一條執行緒，做完放回來；期間回 `pending`，主程式稍後再問。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use am_plugin_sdk::{Request, Response};

use crate::account::{Account, clean};
use crate::api::{Client, Problem};
use crate::branch;
use crate::listing;
use crate::state::{Asking, Note, PRESETS, Saved, State};
use crate::store::{self, SAVED};
use crate::view;
use crate::write::{Told, Write};

type Shared = Arc<Mutex<State>>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub struct Tab {
    state: Shared,
    client: Option<Client>,
    /// 自己的資料夾
    data: PathBuf,
}

/// 搜尋框的字：像 JQL 就照原樣，其他的找文字
pub fn query(text: &str) -> String {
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

impl Tab {
    pub fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// 在背景問網站，問到的交給 `put`
    pub fn ask<T>(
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

    /// 一次只做一件：上一件還沒做完就請使用者等一下
    pub fn act_once<T>(
        &self,
        work: impl FnOnce(&Client) -> T + Send + 'static,
        put: impl FnOnce(&mut State, T) + Send + 'static,
    ) {
        let mut state = self.state();
        if state.acting {
            state.told.push(Note::Say("Still working on the previous one"));
            return;
        }
        state.acting = true;
        drop(state);
        self.ask(work, move |state, found| {
            state.acting = false;
            put(state, found);
        });
    }

    pub fn search(&self) {
        let mut state = self.state();
        let (turn, jql, at) = (state.list.begin(), state.jql.clone(), listing::now());
        drop(state);
        let data = self.data.clone();
        self.ask(
            move |client| client.search(&jql),
            move |state, found| {
                // 中斷連線之後才回來的沒有帳號，不會把刪掉的清單又寫回去
                if let (Some(found), Some(account)) = (state.list.end(turn, at, found), &state.account) {
                    listing::keep(&data, account, &state.jql, at, found);
                }
            },
        );
    }

    /// 看清單：先給存著的，沒有或太舊才問網站
    fn look(&self) {
        let mut state = self.state();
        if state.key.is_some() || state.jql.is_empty() || state.list.busy() {
            return;
        }
        if state.list.found().is_none()
            && let Some(kept) = state.account.as_ref().and_then(|one| listing::recall(&self.data, one, &state.jql))
        {
            state.list.restore(kept);
        }
        let due = state.list.due(listing::now());
        drop(state);
        if due {
            self.search();
        }
    }

    /// 換條件；這一輪最後會去拿清單
    pub fn show(&self, preset: &str, jql: String) {
        let mut state = self.state();
        (state.preset, state.jql, state.key) = (preset.to_owned(), jql, None);
        state.leave();
        state.list.clear();
    }

    fn preset(&self, id: &str) {
        if let Some((id, _, jql)) = PRESETS.iter().find(|one| one.0 == id) {
            self.show(id, (*jql).to_owned());
        }
    }

    /// 打開一張單：讀它，同時問它能改哪些欄位
    pub fn open(&self, key: &str) {
        let mut state = self.state();
        if state.key.as_deref() != Some(key) {
            state.detail.clear();
            state.leave();
        }
        state.key = Some(key.to_owned());
        let turn = state.detail.begin();
        let known = state.me.clone();
        drop(state);
        let key = key.to_owned();
        self.ask(
            move |client| {
                let found = crate::flow::opened(client, &key);
                (found, client.cloud(), known.or_else(|| client.me().ok()))
            },
            move |state, (found, cloud, me)| {
                (state.cloud, state.me) = (cloud, me);
                state.detail.end(turn, found);
            },
        );
    }

    pub fn write(&self, write: Write) {
        let data = self.data.clone();
        self.act_once(
            move |client| {
                let ran = write.run(client);
                let again = match (&write, &ran.detail) {
                    (Write::Create { .. }, _) | (_, None) => None,
                    _ => Some(crate::flow::opened(client, write.key())),
                };
                (write, ran, again)
            },
            move |state, (write, ran, again)| {
                if ran.done {
                    let number = state.next();
                    match &write {
                        Write::Comment { key, edit: None, .. } => {
                            state.drafts.insert(key.clone(), (number, String::new()));
                        }
                        // 新的單該列在哪幾份，只有網站知道
                        Write::Create { .. } => {
                            state.list.clear();
                            drop(listing::forget(&data));
                        }
                        _ => {}
                    }
                    if state.form.as_ref().is_some_and(|form| crate::flow::wrote(&form.kind, &write)) {
                        state.form = None;
                    }
                }
                // 沒成功的沒有動到什麼；斷線、重讀不到的可能已經改了
                let untouched = matches!(ran.told, Told::Failed(_) | Told::NoMove | Told::Created(_));
                if !untouched && state.account.is_some() {
                    let new = ran.detail.as_ref().and_then(|one| one.as_ref().ok()).map(|one| &one.summary);
                    state.list.wrote(new);
                    listing::wrote(&data, &state.jql, new);
                }
                if let Some(Ok(opened)) = again
                    && state.key.as_deref() == Some(write.key())
                {
                    state.detail.clear();
                    state.detail.found = Some(Ok(opened));
                }
                if let Told::Created(key) = &ran.told {
                    state.told.push(Note::Wrote(ran.told.clone()));
                    // 下一輪請求打開它
                    state.key = Some(key.clone());
                    state.detail.clear();
                } else {
                    state.told.push(Note::Wrote(ran.told));
                }
            },
        );
    }

    /// 確認登得進去才存
    fn connect(&mut self, data: &Path) {
        let state = self.state();
        let draft = Account {
            site: clean(&state.draft.site),
            email: state.draft.email.trim().to_owned(),
            token: state.draft.token.trim().to_owned(),
        };
        if draft.site.is_empty() || draft.token.is_empty() || state.acting {
            return;
        }
        drop(state);
        self.client = Some(Client::new(draft.clone()));
        let data = data.to_path_buf();
        self.act_once(Client::me, move |state, found| match found.map(|me| (draft.save(&data), me)) {
            Ok((Ok(()), me)) => {
                (state.account, state.draft, state.me) = (Some(draft), Account::default(), Some(me));
            }
            Ok((Err(error), _)) => state.told.push(Note::Unwritten(error.to_string())),
            Err(problem) => state.told.push(Note::Failed(problem)),
        });
    }

    fn disconnect(&mut self, data: &Path) {
        let mut state = self.state();
        if let Err(error) = Account::forget(data).and_then(|()| listing::forget(data)) {
            state.told.push(Note::Unwritten(error.to_string()));
            return;
        }
        store::forget(data);
        // 換一份新的狀態：還在路上的答案寫到舊的那一份，不會跑出來
        let old = state.account.take().unwrap_or_default();
        drop(state);
        // 信箱與 token 不留著
        let draft = Account { site: old.site, ..Account::default() };
        self.state = Arc::new(Mutex::new(State { draft, ..State::default() }));
        self.client = None;
    }

    fn submit(&self, input: &str) {
        if let Some(key) = branch::exact(input) {
            self.open(&key);
        } else {
            self.show("", query(input));
        }
    }

    pub fn save_search(&self, data: &Path, name: &str) {
        let mut all: Vec<Saved> = store::load(data, SAVED);
        let jql = self.state().jql.clone();
        if jql.is_empty() {
            return;
        }
        all.retain(|one| one.name != name);
        all.push(Saved { name: name.to_owned(), jql });
        if let Err(error) = store::save(data, SAVED, &all) {
            self.state().told.push(Note::Unwritten(error.to_string()));
        }
    }

    /// 清單、單子或動作；`Some` 是要說的話
    fn act(&mut self, request: &Request) -> Option<String> {
        let (item, input) = (request.item.as_deref(), request.input.as_deref().unwrap_or_default().trim());
        let raw = request.input.as_deref().unwrap_or_default();
        let shown = self.state().key.clone();
        // 列上與右鍵選單帶著那一張單；上面的按鈕是打開的這一張
        let target = item.map(str::to_owned).or_else(|| shown.clone()).and_then(|one| branch::exact(&one));
        let action = request.action.as_deref().unwrap_or_default();
        if let Some(field) = action.strip_prefix("set:").or_else(|| action.strip_prefix("submit:")) {
            let enter = action.starts_with("submit:");
            if self.typed(field, raw) && enter {
                self.save();
            }
            return None;
        }
        if let Some(field) = action.strip_prefix("pick:") {
            self.pick_for(field);
            return None;
        }
        if let Some(index) = action.strip_prefix("saved:") {
            let all: Vec<Saved> = store::load(&request.data, SAVED);
            if let Some(one) = index.parse::<usize>().ok().and_then(|at| all.get(at)) {
                self.show(action, one.jql.clone());
            }
            return None;
        }
        match (action, item) {
            ("", None) => {}
            ("" | "open", Some(id)) => {
                if let Some(field) = id.strip_prefix("edit:") {
                    self.edit(field);
                } else if let Some(key) = branch::exact(id) {
                    self.open(&key);
                }
            }
            ("edit", Some(field)) => self.edit(field.strip_prefix("edit:").unwrap_or(field)),
            ("submit", _) if input.is_empty() => {}
            ("submit", _) => self.submit(input),
            ("back", _) => {
                let mut state = self.state();
                state.key = None;
                state.leave();
            }
            ("refresh", _) => shown.map_or_else(|| self.search(), |key| self.open(&key)),
            ("status", _) => target.map(|key| self.choose_status(&key))?,
            ("assign", _) => target.map(|key| self.choose_person(crate::state::Purpose::Assign(key), ""))?,
            ("assign-me", _) => target.map(|key| self.assign_me(&key))?,
            // 在清單上按「留言」就是打開那張單，框在最上面
            ("reply", Some(key)) => branch::exact(key).map(|key| self.open(&key))?,
            ("comment", _) => shown.map(|key| self.comment(&key))?,
            ("edit-comment", Some(id)) => shown.map(|key| self.edit_comment(&key, id))?,
            ("delete-comment", Some(id)) => shown.map(|key| self.delete_comment(&key, id))?,
            ("save", _) => self.save(),
            ("cancel", _) => self.state().form = None,
            ("picked", Some(token)) => self.picked(&request.data, token, input),
            ("typed", Some(token)) => self.answered(&request.data, token, input),
            ("confirm", Some(token)) => self.confirmed(token),
            ("create", _) => self.create(request.directory.as_deref().and_then(branch::key)),
            ("worklog", _) => shown.map(|key| self.worklog(&key))?,
            ("link", _) => shown.map(|key| self.link(&key))?,
            ("watch" | "unwatch", _) => {
                shown.map(|key| self.state().confirm(Write::Watch { key, on: action == "watch" }))?;
            }
            ("sprint", _) => self.current_sprint(&request.data),
            ("board", _) => self.choose_board(""),
            ("save-search", _) => self.state().prompt(Asking::SaveName),
            ("forget-search", _) => self.forget_search(&request.data),
            ("disconnect", _) => self.disconnect(&request.data),
            (preset, _) if PRESETS.iter().any(|one| one.0 == preset) => self.preset(preset),
            _ => return Some(request.tr("Unknown action")),
        }
        None
    }

    fn confirmed(&self, token: &str) {
        let mut state = self.state();
        let wanted = token.parse::<u64>().ok();
        // 只認最後一次問的那一件，而且只送一次
        if state.acting {
            state.told.push(Note::Say("Still working on the previous one"));
            return;
        }
        let Some((_, write)) = state.pending.take_if(|one| Some(one.0) == wanted) else {
            state.told.push(Note::Say("That confirmation is out of date; do it again"));
            return;
        };
        drop(state);
        self.write(write);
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
        self.data.clone_from(&request.data);
        if self.client.is_none()
            && let Some(account) = Account::load(&request.data)
        {
            self.client = Some(Client::new(account.clone()));
            self.state().account = Some(account);
        }
        let connected = self.state().account.is_some();
        let message = if connected {
            let message = self.act(request);
            self.settle();
            message
        } else {
            self.fill(request);
            None
        };
        let here = request.directory.as_deref().and_then(branch::key);
        let saved: Vec<Saved> = store::load(&request.data, SAVED);
        let mut response = view::draw(request, &mut self.state(), here.as_deref(), &saved);
        if let Some(message) = message {
            response.message = message;
        }
        response
    }

    /// 第一次打開、換條件、清單太舊、開完新單之後要自己做的事
    fn settle(&self) {
        let state = self.state();
        // 剛中斷連線：沒有東西可問
        if state.account.is_none() {
            return;
        }
        let first = state.jql.is_empty() && state.key.is_none();
        let opening = state.key.clone().filter(|_| !state.detail.busy && state.detail.found.is_none());
        let boards = !state.boards.busy && state.boards.found.is_none();
        drop(state);
        if first {
            self.preset("mine");
        }
        self.look();
        if let Some(key) = opening {
            self.open(&key);
        }
        if boards {
            let turn = self.state().boards.begin();
            self.ask(
                |client| {
                    let found = client.boards("")?;
                    let all = found.0.into_iter().map(|(id, name)| crate::state::Board { id, name }).collect();
                    Ok::<_, Problem>((all, found.1))
                },
                move |state, found| state.boards.end(turn, found),
            );
        }
    }
}
