//! 查到的清單：留十分鐘，重開先給上次的，同時在背景重查；沒問到就留著上一次的，另外說原因。
//! 存在自己的資料夾裡（[`FILE`]），只有使用者讀得到；中斷連線時刪掉。

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::account::Account;
use crate::api::{Found, Outcome, Problem};
use crate::issue::Summary;
use crate::state::Slot;
use crate::store;

pub const FILE: &str = "lists.json";
/// 多久（秒）之內不再問網站
pub const FRESH: u64 = 600;
/// 連不上時多久之後再試。登入被拒絕的不會這麼快再試：一直送錯的 token 會被 Jira 鎖住
const RETRY: u64 = 60;
/// 最多留幾份，舊的先丟
const MOST: usize = 12;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |one| one.as_secs())
}

#[derive(Default)]
pub struct Listing {
    slot: Slot<Found>,
    /// 上一次問的時候（Unix 秒），沒問到的也算；`None` 是下次看就要問
    asked: Option<u64>,
    /// 看到的這一份是什麼時候的
    pub seen: u64,
    /// 最近一次沒問到的原因；看到的是更早的
    pub trouble: Option<Problem>,
}

impl Listing {
    pub const fn busy(&self) -> bool {
        self.slot.busy
    }

    pub const fn found(&self) -> Option<&Outcome<Found>> {
        self.slot.found.as_ref()
    }

    /// 換條件：看到的與還在路上的都不要了
    pub fn clear(&mut self) {
        let mut slot = std::mem::take(&mut self.slot);
        slot.clear();
        *self = Self { slot, ..Self::default() };
    }

    pub fn begin(&mut self) -> u64 {
        self.slot.begin()
    }

    /// `at` 是問的時候。回傳要不要存：途中換了條件的、沒問到的都不存
    pub fn end(&mut self, turn: u64, at: u64, found: Outcome<Found>) -> Option<&Found> {
        if !self.slot.current(turn) {
            return None;
        }
        self.asked = Some(at);
        match (found, &self.slot.found) {
            (Err(problem), Some(Ok(_))) => {
                (self.slot.busy, self.trouble) = (false, Some(problem));
                return None;
            }
            (found, _) => {
                self.slot.end(turn, found);
                (self.seen, self.trouble) = (at, None);
            }
        }
        self.slot.found.as_ref().and_then(|one| one.as_ref().ok())
    }

    /// 放進上次存的；作廢的先給看，同時重查
    pub fn restore(&mut self, kept: Kept) {
        (self.asked, self.seen) = ((!kept.stale).then_some(kept.at), kept.at);
        self.slot.found = Some(Ok(kept.found));
    }

    /// 該（再）問了沒有。時鐘往回調過的也算舊
    pub fn due(&self, now: u64) -> bool {
        let lost = matches!(
            (&self.trouble, &self.slot.found),
            (Some(Problem::Network(_)), _) | (_, Some(Err(Problem::Network(_))))
        );
        let age = if lost { RETRY } else { FRESH };
        let asked = self.asked.and_then(|asked| now.checked_sub(asked));
        !self.slot.busy && asked.is_none_or(|one| one >= age)
    }

    /// 改了一張單。重讀得到的只換那一列：Jira 的搜尋會慢一點，馬上重查可能又變回改之前的。
    /// 沒重讀到，或有一次查詢還在路上（答案可能是改之前的），就不要那個答案，下一次看再問
    pub fn wrote(&mut self, new: Option<&Summary>) {
        if let (Some(new), Some(Ok(found))) = (new, &mut self.slot.found) {
            found.amend(new);
        }
        if new.is_none() || self.slot.busy {
            self.slot.drop_answer();
            self.asked = None;
        }
    }
}

impl Found {
    /// 改過的那一張換成新的
    fn amend(&mut self, new: &Summary) {
        self.issues.iter_mut().filter(|one| one.key == new.key).for_each(|one| one.clone_from(new));
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// 哪個網站的哪個人：「交給我的」每個人不同
    site: String,
    email: String,
    jql: String,
    at: u64,
    /// 之後在這裡改過單：該不該列在這一份，只有網站知道
    #[serde(default)]
    stale: bool,
    found: Found,
}

impl Kept {
    fn of(&self, account: &Account) -> bool {
        self.site == account.site && self.email == account.email
    }
}

pub fn recall(data: &Path, account: &Account, jql: &str) -> Option<Kept> {
    let all: Vec<Kept> = store::load(data, FILE);
    all.into_iter().find(|one| one.of(account) && one.jql == jql)
}

/// 存不了不算失敗：下次重開多等一下而已
pub fn keep(data: &Path, account: &Account, jql: &str, at: u64, found: &Found) {
    let mut all: Vec<Kept> = store::load(data, FILE);
    all.retain(|one| one.of(account) && one.jql != jql);
    all.sort_by_key(|one| std::cmp::Reverse(one.at));
    all.truncate(MOST - 1);
    let (site, email) = (account.site.clone(), account.email.clone());
    all.push(Kept { site, email, jql: jql.to_owned(), at, stale: false, found: found.clone() });
    drop(store::save(data, FILE, &all));
}

/// 改了一張單（`new` 是重讀到的）：存著的每一份都換掉那一列；除了正在看的 `jql`，下次看都要重查
pub fn wrote(data: &Path, jql: &str, new: Option<&Summary>) {
    let mut all: Vec<Kept> = store::load(data, FILE);
    for one in &mut all {
        if let Some(new) = new {
            one.found.amend(new);
        }
        one.stale |= new.is_none() || one.jql != jql;
    }
    drop(store::save(data, FILE, &all));
}

pub fn forget(data: &Path) -> io::Result<()> {
    match fs::remove_file(data.join(FILE)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{FILE, FRESH, Found, Listing, MOST, Problem, RETRY, Summary, keep, recall, wrote};
    use crate::account::Account;
    use crate::server::Scratch;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    fn one(key: &str, status: &str) -> Found {
        let summary = Summary { key: key.to_owned(), status: status.to_owned(), ..Summary::default() };
        Found { issues: vec![summary], more: false }
    }

    fn account(email: &str) -> Account {
        Account { site: "https://jira.example.com".to_owned(), email: email.to_owned(), token: "t".to_owned() }
    }

    #[test]
    fn a_failed_refresh_keeps_the_list_and_is_tried_again_sooner_only_without_a_network() {
        for (problem, age) in [(Problem::Network("down".to_owned()), RETRY), (Problem::Denied, FRESH)] {
            let mut list = Listing::default();
            assert!(list.due(5));
            let turn = list.begin();
            assert!(!list.due(5) && list.end(turn, 5, Ok(one("A-1", "Open"))).is_some());
            assert!(!list.due(4 + FRESH) && list.due(5 + FRESH) && list.due(0));
            let turn = list.begin();
            assert!(list.end(turn, 1000, Err(problem.clone())).is_none());
            assert_eq!((list.found().unwrap().as_ref().unwrap(), list.seen), (&one("A-1", "Open"), 5));
            assert!(list.trouble == Some(problem) && !list.busy());
            assert!(!list.due(999 + age) && list.due(1000 + age));
        }
    }

    #[test]
    fn an_answer_to_an_older_question_is_not_used() {
        let mut list = Listing::default();
        let turn = list.begin();
        list.clear();
        assert!(list.end(turn, 5, Ok(one("A-1", "Open"))).is_none() && list.found().is_none());

        // 改單之前問的：答案是改之前的
        let turn = list.begin();
        assert!(list.end(turn, 5, Ok(one("A-1", "Open"))).is_some());
        list.wrote(Some(&one("A-1", "Doing").issues[0]));
        assert!(!list.due(6), "the changed row is already right");
        let turn = list.begin();
        list.wrote(Some(&one("A-1", "Done").issues[0]));
        assert!(list.end(turn, 7, Ok(one("A-1", "Open"))).is_none() && list.due(8));
        assert_eq!((list.found().unwrap().as_ref().unwrap(), list.seen), (&one("A-1", "Done"), 5));
    }

    #[test]
    fn kept_lists_belong_to_one_person_and_only_they_can_read_them() {
        let (data, mei, lin) = (Scratch::new(), account("mei@example.com"), account("lin@example.com"));
        for at in 0..20 {
            keep(data.path(), &mei, &format!("q{at}"), at, &one("A-1", "Open"));
        }
        assert!(recall(data.path(), &mei, "q19").is_some() && recall(data.path(), &lin, "q19").is_none());
        let oldest = 20 - u64::try_from(MOST).unwrap();
        assert!(recall(data.path(), &mei, &format!("q{oldest}")).is_some());
        assert!(recall(data.path(), &mei, &format!("q{}", oldest - 1)).is_none());
        wrote(data.path(), "q18", Some(&one("A-1", "Done").issues[0]));
        let [seen, other] = ["q18", "q19"].map(|jql| recall(data.path(), &mei, jql).unwrap());
        assert_eq!((seen.at, seen.stale, &seen.found), (18, false, &one("A-1", "Done")));
        assert!(other.stale && other.found == seen.found);
        wrote(data.path(), "q18", None);
        assert!(recall(data.path(), &mei, "q18").unwrap().stale, "could not be read again");
        let file = data.path().join(FILE);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!fs::read_to_string(&file).unwrap().contains("\"t\""));
        // 換了人，上一個人的不留
        keep(data.path(), &lin, "q", 30, &one("A-1", "Open"));
        assert!(recall(data.path(), &mei, "q19").is_none());
    }
}
