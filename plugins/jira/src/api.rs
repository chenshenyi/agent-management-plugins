//! 問 Jira：Cloud 與自架（Data Center）。讀用 REST API 第 2 版（文字欄位是純文字）；Cloud 的寫入用第 3 版（ADF），
//! 自架用第 2 版（wiki 標記）。不跟轉址，token 不會跟著跑到別的主機。回到畫面的錯誤訊息裡不會有 token 與信箱。

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ureq::tls::TlsConfig;
use ureq::{Agent, Body, http};

use crate::account::Account;
use crate::issue::{Detail, Move, Summary, detail, moves, summary};

const TIMEOUT: Duration = Duration::from_secs(10);
/// 一個回答最多讀多少
const LIMIT: u64 = 16 * 1024 * 1024;
/// 一次列幾張單
pub const PAGE: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// 登入不對或過期
    Denied,
    /// 沒有這張單，或沒有權限看
    Missing,
    /// 網站說的原因
    Said(String),
    /// 連不上
    Network(String),
    /// 回答不是 Jira 的樣子
    Unclear,
}

pub type Outcome<T> = Result<T, Problem>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub issues: Vec<Summary>,
    /// 後面還有，沒列出來
    pub more: bool,
}

/// 一個人：Cloud 認 `accountId`，自架認使用者名稱
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

/// 哪一套 API
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    /// 第 2 版：兩種 Jira 都有
    Read,
    /// 寫入（與跟寫入同一種格式的讀取）：Cloud 第 3 版、自架第 2 版
    Write,
    Agile,
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
    account: Account,
    cloud: Arc<OnceLock<bool>>,
}

/// 網站說的原因：`errorMessages` 與每個欄位的 `errors`
fn reason(body: &Value) -> String {
    let general = body.get("errorMessages").and_then(Value::as_array).into_iter().flatten();
    let fields = body.get("errors").and_then(Value::as_object).into_iter().flatten();
    let fields = fields.filter_map(|(name, text)| Some(format!("{name}: {}", text.as_str()?)));
    general.filter_map(Value::as_str).map(str::to_owned).chain(fields).collect::<Vec<_>>().join("; ")
}

fn read(answer: http::Response<Body>) -> Outcome<Value> {
    let status = answer.status().as_u16();
    let mut body = answer.into_body();
    let bytes = body.with_config().limit(LIMIT).read_to_vec();
    let bytes = bytes.map_err(|error| Problem::Network(error.to_string()))?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let said = reason(&value);
    match status {
        200..=299 => Ok(value),
        401 => Err(Problem::Denied),
        403 if said.is_empty() => Err(Problem::Denied),
        404 if said.is_empty() => Err(Problem::Missing),
        _ if said.is_empty() => Err(Problem::Said(format!("HTTP {status}"))),
        _ => Err(Problem::Said(said)),
    }
}

/// 放進網址的代號（單號、留言代號…）；不是那個樣子就不送
pub fn plain(id: &str) -> Outcome<&str> {
    let ok = !id.is_empty() && id.chars().all(|one| one.is_ascii_alphanumeric() || "-_".contains(one));
    if ok { Ok(id) } else { Err(Problem::Missing) }
}

#[expect(deprecated, reason = "ring 沒有後量子的金鑰交換；有的那一個（aws-lc）要另外的建置工具，沙箱裡建不起來")]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn string(value: &Value, name: &str) -> String {
    value.get(name).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// 代號可能是字或數字
pub fn id_of(value: &Value) -> String {
    match value.get("id") {
        Some(Value::String(one)) => one.clone(),
        Some(Value::Number(one)) => one.to_string(),
        _ => String::new(),
    }
}

impl Client {
    pub fn new(account: Account) -> Self {
        let provider = provider();
        let tls = TlsConfig::builder().unversioned_rustls_crypto_provider(provider).build();
        let agent = Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .proxy(None)
            .user_agent("agent-management-jira")
            .build()
            .new_agent();
        Self { agent, account, cloud: Arc::default() }
    }

    /// Cloud 還是自架：問網站，問不到就看位址
    pub fn cloud(&self) -> bool {
        if let Some(known) = self.cloud.get() {
            return *known;
        }
        let by_address = self.account.site.ends_with(".atlassian.net")
            || self.account.site.starts_with("https://api.atlassian.com/");
        match self.get(Base::Read, "serverInfo", &[]) {
            Ok(info) => {
                let found = match info.get("deploymentType").and_then(Value::as_str) {
                    Some(kind) => kind.eq_ignore_ascii_case("cloud"),
                    None => by_address,
                };
                *self.cloud.get_or_init(|| found)
            }
            // 暫時連不上就下次再問
            Err(Problem::Network(_)) => by_address,
            Err(_) => *self.cloud.get_or_init(|| by_address),
        }
    }

    /// token、信箱與它們組出來的登入字串不留在任何要顯示的字裡
    fn scrub(&self, text: String) -> String {
        let header = self.account.authorization();
        let secret = header.split_once(' ').map_or("", |(_, one)| one);
        [secret, &self.account.token, &self.account.email]
            .into_iter()
            .filter(|one| !one.is_empty())
            .fold(text, |text, one| text.replace(one, "***"))
    }

    fn clean(&self, problem: Problem) -> Problem {
        match problem {
            Problem::Said(text) => Problem::Said(self.scrub(text)),
            Problem::Network(text) => Problem::Network(self.scrub(text)),
            other => other,
        }
    }

    fn url(&self, base: Base, path: &str) -> String {
        let prefix = match base {
            Base::Read => "rest/api/2",
            Base::Write if self.cloud() => "rest/api/3",
            Base::Write => "rest/api/2",
            Base::Agile => "rest/agile/1.0",
        };
        format!("{}/{prefix}/{path}", self.account.site)
    }

    /// 這個東西是不是已經不在了（404）。其他的拒絕照樣是錯誤
    pub fn gone(&self, base: Base, path: &str) -> Outcome<bool> {
        let answer = self.call(Method::Get, base, path, &[], None);
        match answer {
            Ok(answer) if answer.status().as_u16() == 404 => Ok(true),
            answer => answer.and_then(read).map(|_| false).map_err(|problem| self.clean(problem)),
        }
    }

    pub fn send(
        &self,
        method: Method,
        base: Base,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Outcome<Value> {
        let answer = self.call(method, base, path, query, body);
        answer.and_then(read).map_err(|problem| self.clean(problem))
    }

    fn call(
        &self,
        method: Method,
        base: Base,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Outcome<http::Response<Body>> {
        let url = self.url(base, path);
        let verb = match method {
            Method::Get => http::Method::GET,
            Method::Post => http::Method::POST,
            Method::Put => http::Method::PUT,
            Method::Delete => http::Method::DELETE,
        };
        let mut uri = url;
        for (index, (name, value)) in query.iter().enumerate() {
            let mark = if index == 0 { '?' } else { '&' };
            uri.push(mark);
            uri.push_str(name);
            uri.push('=');
            uri.push_str(&encode(value));
        }
        let asked = http::Request::builder()
            .method(verb)
            .uri(uri)
            .header("Authorization", self.account.authorization())
            .header("Accept", "application/json")
            // 不認得的客戶端寫入時，Jira 會當成跨站請求擋掉
            .header("X-Atlassian-Token", "no-check");
        let lost = |error: ureq::Error| Problem::Network(error.to_string());
        let answer = match body {
            Some(body) => {
                let asked = asked.header("Content-Type", "application/json").body(body.to_string());
                asked.map_err(|_| Problem::Unclear).and_then(|one| self.agent.run(one).map_err(lost))
            }
            None => {
                let asked = asked.body(());
                asked.map_err(|_| Problem::Unclear).and_then(|one| self.agent.run(one).map_err(lost))
            }
        };
        answer.map_err(|problem| self.clean(problem))
    }

    pub fn get(&self, base: Base, path: &str, query: &[(&str, &str)]) -> Outcome<Value> {
        self.send(Method::Get, base, path, query, None)
    }

    fn person(&self, value: &Value) -> Option<Person> {
        let id = string(value, if self.cloud() { "accountId" } else { "name" });
        (!id.is_empty()).then(|| Person { name: string(value, "displayName"), id })
    }

    /// 送給網站的「這個人」
    pub fn reference(&self, person: Option<&Person>) -> Value {
        let key = if self.cloud() { "accountId" } else { "name" };
        match person {
            Some(person) => json!({ key: person.id }),
            None => json!({ key: null }),
        }
    }

    /// 登入的人；token 不對的自架 Jira 會把搜尋當成沒登入的人照常回答，所以用這個確認
    pub fn me(&self) -> Outcome<Person> {
        let value = self.get(Base::Read, "myself", &[])?;
        value.get("displayName").and_then(Value::as_str).ok_or(Problem::Unclear)?;
        Ok(self.person(&value).unwrap_or_else(|| Person { id: String::new(), name: string(&value, "displayName") }))
    }

    pub fn search(&self, jql: &str) -> Outcome<Found> {
        let count = PAGE.to_string();
        let query = [("jql", jql), ("maxResults", count.as_str()), ("fields", "summary,status,priority,assignee")];
        // Cloud 拿掉了舊的搜尋，自架的沒有新的
        let (first, second) = if self.cloud() { ("search/jql", "search") } else { ("search", "search/jql") };
        let value = match self.get(Base::Read, first, &query) {
            Err(Problem::Missing) => self.get(Base::Read, second, &query)?,
            other => other?,
        };
        let issues = value.get("issues").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        let total = value.get("total").and_then(Value::as_u64).and_then(|one| usize::try_from(one).ok());
        let more =
            value.get("nextPageToken").is_some_and(Value::is_string) || total.is_some_and(|one| one > issues.len());
        Ok(Found { issues: issues.iter().filter_map(summary).collect(), more })
    }

    pub fn issue(&self, key: &str) -> Outcome<Detail> {
        let path = format!("issue/{}", plain(key)?);
        let value = self.get(Base::Read, &path, &[("expand", "names")])?;
        detail(&value).ok_or(Problem::Unclear)
    }

    /// 單一欄位在寫入那一版的樣子（Cloud 的描述是 ADF）
    pub fn field(&self, key: &str, field: &str) -> Outcome<Value> {
        let path = format!("issue/{}", plain(key)?);
        let value = self.get(Base::Write, &path, &[("fields", field)])?;
        let fields = value.get("fields").ok_or(Problem::Unclear)?;
        Ok(fields.get(field).cloned().unwrap_or(Value::Null))
    }

    /// 這張單能改哪些欄位
    pub fn editmeta(&self, key: &str) -> Outcome<Value> {
        let path = format!("issue/{}/editmeta", plain(key)?);
        let value = self.get(Base::Write, &path, &[])?;
        value.get("fields").cloned().ok_or(Problem::Unclear)
    }

    /// 這張單現在能換到哪些狀態；照它的工作流程，不是全部的狀態
    pub fn moves(&self, key: &str) -> Outcome<Vec<Move>> {
        let path = format!("issue/{}/transitions", plain(key)?);
        let value = self.get(Base::Write, &path, &[("expand", "transitions.fields")])?;
        moves(&value).ok_or(Problem::Unclear)
    }

    /// 可以指派給這張單（或這個專案）的人
    pub fn people(&self, key: &str, project: &str, text: &str) -> Outcome<Vec<Person>> {
        let by = if self.cloud() { "query" } else { "username" };
        let scope = if key.is_empty() { ("project", project) } else { ("issueKey", key) };
        let mut query = vec![scope, ("maxResults", "50")];
        // 自架沒給 `username` 會被拒絕
        if !text.is_empty() || !self.cloud() {
            query.push((by, text));
        }
        let value = self.get(Base::Write, "user/assignable/search", &query)?;
        let all = value.as_array().ok_or(Problem::Unclear)?;
        Ok(all.iter().filter_map(|one| self.person(one)).collect())
    }

    /// 專案的代號與名稱；後面還有時第二個是真的
    pub fn projects(&self, text: &str) -> Outcome<(Vec<(String, String)>, bool)> {
        let (value, more) = if self.cloud() {
            let value = self.get(Base::Write, "project/search", &[("maxResults", "100"), ("query", text)])?;
            let more = value.get("isLast").and_then(Value::as_bool) == Some(false);
            (value.get("values").cloned().unwrap_or_default(), more)
        } else {
            (self.get(Base::Write, "project", &[])?, false)
        };
        let all = value.as_array().ok_or(Problem::Unclear)?;
        let one = |one: &Value| (string(one, "key"), string(one, "name"));
        Ok((all.iter().map(one).filter(|(key, _)| !key.is_empty()).collect(), more))
    }

    /// 分頁拿完：Cloud 的陣列叫 `issueTypes`、`fields`，自架叫 `values`
    fn pages(&self, path: &str, name: &str) -> Outcome<Vec<Value>> {
        let mut all = Vec::new();
        for _ in 0..4 {
            let start = all.len().to_string();
            let value = self.get(Base::Write, path, &[("startAt", &start), ("maxResults", "50")])?;
            let page = value.get(name).or_else(|| value.get("values")).and_then(Value::as_array);
            let page = page.ok_or(Problem::Unclear)?;
            all.extend(page.iter().cloned());
            let total = value.get("total").and_then(Value::as_u64).and_then(|one| usize::try_from(one).ok());
            if page.is_empty() || total.is_none_or(|total| all.len() >= total) {
                break;
            }
        }
        Ok(all)
    }

    /// 這個專案可以開哪些類型的單（代號與名稱）
    pub fn issue_types(&self, project: &str) -> Outcome<Vec<(String, String)>> {
        let path = format!("issue/createmeta/{}/issuetypes", plain(project)?);
        let all = self.pages(&path, "issueTypes")?;
        Ok(all.iter().map(|one| (id_of(one), string(one, "name"))).collect())
    }

    /// 開這種單有哪些欄位，照網站給的順序
    pub fn create_fields(&self, project: &str, kind: &str) -> Outcome<Vec<(String, Value)>> {
        let path = format!("issue/createmeta/{}/issuetypes/{}", plain(project)?, plain(kind)?);
        let all = self.pages(&path, "fields")?;
        let id = |one: &Value| one.get("fieldId").or_else(|| one.get("key")).and_then(Value::as_str).map(str::to_owned);
        Ok(all.into_iter().filter_map(|one| Some((id(&one)?, one))).collect())
    }

    /// 看板（代號與名稱）；`text` 非空時照名稱找。後面還有時第二個是真的
    pub fn boards(&self, text: &str) -> Outcome<(Vec<(String, String)>, bool)> {
        let mut query = vec![("maxResults", "50")];
        if !text.is_empty() {
            query.push(("name", text));
        }
        let value = self.get(Base::Agile, "board", &query)?;
        let all = value.get("values").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        let more = value.get("isLast").and_then(Value::as_bool) == Some(false);
        Ok((all.iter().map(|one| (id_of(one), string(one, "name"))).collect(), more))
    }

    /// 專案的看板上進行中與未開始的 sprint（代號、名稱、狀態）；沒有 sprint 的看板（看板式）略過
    pub fn sprints_of(&self, project: &str) -> Outcome<Vec<(String, String, String)>> {
        let value = self.get(Base::Agile, "board", &[("projectKeyOrId", project), ("maxResults", "20")])?;
        let boards = value.get("values").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        let mut all: Vec<(String, String, String)> = Vec::new();
        for board in boards.iter().take(8) {
            let Ok(found) = self.sprints(&id_of(board), "active,future") else {
                continue;
            };
            for one in found {
                if !all.iter().any(|known| known.0 == one.0) {
                    all.push(one);
                }
            }
        }
        Ok(all)
    }

    pub fn sprints(&self, board: &str, state: &str) -> Outcome<Vec<(String, String, String)>> {
        let path = format!("board/{}/sprint", plain(board)?);
        let value = self.get(Base::Agile, &path, &[("state", state), ("maxResults", "50")])?;
        let all = value.get("values").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        Ok(all.iter().map(|one| (id_of(one), string(one, "name"), string(one, "state"))).collect())
    }

    /// 連結的種類：名稱、往外的說法、往內的說法
    pub fn link_types(&self) -> Outcome<Vec<(String, String, String)>> {
        let value = self.get(Base::Write, "issueLinkType", &[])?;
        let all = value.get("issueLinkTypes").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        Ok(all.iter().map(|one| (string(one, "name"), string(one, "outward"), string(one, "inward"))).collect())
    }
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
