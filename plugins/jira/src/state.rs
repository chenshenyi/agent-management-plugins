//! 分頁記著的東西：看哪裡、填到一半的表單、等使用者挑或確認的事。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::account::Account;
use crate::api::{Person, Problem};
use crate::issue::{Detail, Move};
use crate::listing::Listing;
use crate::meta::{Choice, Control, Meta};
use crate::write::{Told, Write};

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
    /// 這個答案是不是最後問的那一次的
    pub const fn current(&self, turn: u64) -> bool {
        self.turn == turn
    }

    pub fn begin(&mut self) -> u64 {
        self.turn += 1;
        self.busy = true;
        self.turn
    }

    pub fn end(&mut self, turn: u64, found: Result<T, Problem>) {
        if self.turn == turn {
            (self.busy, self.found) = (false, Some(found));
        }
    }

    /// 還在路上的答案不要了，看到的留著
    pub const fn drop_answer(&mut self) {
        (self.turn, self.busy) = (self.turn + 1, false);
    }

    pub fn clear(&mut self) {
        (self.turn, self.busy, self.found) = (self.turn + 1, false, None);
    }
}

/// 打開的一張單，與它能改哪些欄位
pub struct Opened {
    pub detail: Detail,
    pub metas: Vec<Meta>,
    /// 問不到能改什麼的原因
    pub locked: Option<Problem>,
}

/// 存起來的搜尋
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub jql: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub id: String,
    pub name: String,
}

/// 要說的一句
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Wrote(Told),
    Failed(Problem),
    Unwritten(String),
    /// 沒有可以換的狀態
    NoMove,
    /// 這些欄位這裡填不了
    Needs(Vec<String>),
    /// 固定的一句（英文原文）
    Say(&'static str),
    /// 哪個欄位填得不對
    Bad(String, &'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    Move(String),
    Assign(String),
    /// 直接改一個欄位
    Field {
        key: String,
        id: String,
    },
    /// 表單裡的一個欄位
    Control(String),
    Project,
    IssueType(String),
    Board,
    Sprint(String),
    Relation(String),
    Forget,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Move(Box<Move>),
    Person(Option<Person>),
    SearchPeople,
    SearchProjects,
    SearchBoards,
    Value(Option<Choice>),
    Project(String),
    IssueType(String, String),
    Board(Board),
    Sprint(Option<(String, String)>),
    /// 連結的種類、說法、是不是往外的
    Relation(String, String, bool),
    Saved(usize),
}

/// 清單上的一項：字與小字（英文原文的由畫面翻）
#[derive(Debug, Clone)]
pub struct Opt {
    pub text: String,
    pub detail: String,
    pub pick: Pick,
}

impl Opt {
    pub fn new(text: impl Into<String>, detail: impl Into<String>, pick: Pick) -> Self {
        Self { text: text.into(), detail: detail.into(), pick }
    }
}

pub struct Picker {
    pub token: u64,
    pub purpose: Purpose,
    pub options: Vec<Opt>,
    /// 已經交給主程式開了
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Asking {
    People(Purpose),
    Projects,
    Boards,
    SaveName,
}

pub struct Prompting {
    pub token: u64,
    pub asking: Asking,
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FormKind {
    Edit { key: String },
    Comment { key: String, id: String, visibility: Value },
    Move { key: String, id: String, to: String },
    Create { project: String, kind: String, name: String },
    Worklog { key: String },
    Link { key: String, kind: String, phrase: String, outward: bool },
}

pub struct Form {
    /// 每份表單一個號碼，欄位代號帶著它：主程式看到新的代號才會換掉輸入框裡的字
    pub number: u64,
    pub kind: FormKind,
    pub controls: Vec<Control>,
    /// 存了會弄丟格式
    pub lossy: bool,
}

impl FormKind {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Edit { key }
            | Self::Comment { key, .. }
            | Self::Move { key, .. }
            | Self::Worklog { key }
            | Self::Link { key, .. } => Some(key),
            Self::Create { .. } => None,
        }
    }
}

#[derive(Default)]
pub struct State {
    pub account: Option<Account>,
    /// 連線表單填到一半的
    pub draft: Account,
    /// 現成條件的代號；搜尋時是空的
    pub preset: String,
    pub jql: String,
    pub list: Listing,
    /// 正在看哪一張單
    pub key: Option<String>,
    pub detail: Slot<Opened>,
    /// 正在連線、查要挑的東西或送出
    pub acting: bool,
    pub told: Vec<Note>,
    pub me: Option<Person>,
    pub cloud: bool,
    /// 有看板的話（有「目前 sprint」）
    pub boards: Slot<(Vec<Board>, bool)>,
    /// 留言框裡打到一半的，與它的代號（送出後換一個，框才會清空）
    pub drafts: BTreeMap<String, (u64, String)>,
    pub form: Option<Form>,
    pub picker: Option<Picker>,
    pub prompting: Option<Prompting>,
    /// 等使用者按確認的那一件
    pub pending: Option<(u64, Write)>,
    /// 要請主程式開確認框
    pub ask: bool,
    pub number: u64,
}

impl State {
    pub const fn busy(&self) -> bool {
        // 最後一個是下一輪請求要自己做的事，主程式要再問一次
        let unread = match self.key {
            Some(_) => self.detail.found.is_none(),
            None => !self.jql.is_empty() && self.list.found().is_none(),
        };
        self.acting || self.list.busy() || self.detail.busy || self.boards.busy || unread
    }

    pub const fn next(&mut self) -> u64 {
        self.number += 1;
        self.number
    }

    /// 換到別的地方：開著的表單與等著挑的事都不算了
    pub fn leave(&mut self) {
        (self.form, self.picker, self.prompting, self.pending, self.ask) = (None, None, None, None, false);
    }

    /// 打開的那張單的內容（只在它就是 `key` 時）
    pub fn opened(&self, key: &str) -> Option<&Opened> {
        match &self.detail.found {
            Some(Ok(one)) if self.key.as_deref() == Some(key) => Some(one),
            _ => None,
        }
    }

    pub fn confirm(&mut self, write: Write) {
        let token = self.next();
        (self.pending, self.ask) = (Some((token, write)), true);
    }

    pub fn pick(&mut self, purpose: Purpose, options: Vec<Opt>) {
        let token = self.next();
        self.picker = Some(Picker { token, purpose, options, shown: false });
    }

    pub fn prompt(&mut self, asking: Asking) {
        let token = self.next();
        self.prompting = Some(Prompting { token, asking, shown: false });
    }

    pub fn open_form(&mut self, kind: FormKind, controls: Vec<Control>, lossy: bool) {
        let number = self.next();
        self.form = Some(Form { number, kind, controls, lossy });
    }

    pub fn draft_of(&mut self, key: &str) -> &mut (u64, String) {
        if !self.drafts.contains_key(key) {
            let number = self.next();
            self.drafts.insert(key.to_owned(), (number, String::new()));
        }
        self.drafts.entry(key.to_owned()).or_default()
    }
}
