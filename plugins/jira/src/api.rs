//! 問 Jira：Cloud 與自架（Data Center）都用 REST API 第 2 版，文字欄位才是純文字。不跟轉址，token 不會跟著跑到別的主機。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::tls::TlsConfig;
use ureq::{Agent, Body, http};

use crate::account::Account;
use crate::issue::{Detail, Move, Summary, detail, moves, summary};

const TIMEOUT: Duration = Duration::from_secs(20);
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

type Outcome<T> = Result<T, Problem>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub issues: Vec<Summary>,
    /// 後面還有，沒列出來
    pub more: bool,
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
    account: Account,
}

/// 網站說的原因：`errorMessages` 與每個欄位的 `errors`
fn reason(body: &Value) -> String {
    let general = body.get("errorMessages").and_then(Value::as_array).into_iter().flatten();
    let fields = body.get("errors").and_then(Value::as_object).into_iter().flatten();
    let fields = fields.filter_map(|(name, text)| Some(format!("{name}: {}", text.as_str()?)));
    general.filter_map(Value::as_str).map(str::to_owned).chain(fields).collect::<Vec<_>>().join("; ")
}

fn read(answer: http::Response<Body>) -> Outcome<(u16, Value)> {
    let status = answer.status().as_u16();
    let mut body = answer.into_body();
    let bytes = body.with_config().limit(LIMIT).read_to_vec();
    let bytes = bytes.map_err(|error| Problem::Network(error.to_string()))?;
    let value = serde_json::from_slice(&bytes).unwrap_or_default();
    match status {
        200..=299 => Ok((status, value)),
        401 | 403 if reason(&value).is_empty() => Err(Problem::Denied),
        401 => Err(Problem::Denied),
        404 => Err(Problem::Missing),
        _ if reason(&value).is_empty() => Err(Problem::Said(format!("HTTP {status}"))),
        _ => Err(Problem::Said(reason(&value))),
    }
}

/// 單號放進網址；不是單號的樣子就不送
fn path(key: &str, rest: &str) -> Outcome<String> {
    let plain = !key.is_empty() && key.chars().all(|one| one.is_ascii_alphanumeric() || "-_".contains(one));
    if plain { Ok(format!("issue/{key}{rest}")) } else { Err(Problem::Missing) }
}

#[expect(deprecated, reason = "ring 沒有後量子的金鑰交換；有的那一個（aws-lc）要另外的建置工具，沙箱裡建不起來")]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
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
        Self { agent, account }
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Outcome<Value> {
        let url = format!("{}/rest/api/2/{path}", self.account.site);
        let asked = self.agent.get(url).query_pairs(query.iter().copied());
        let asked = asked.header("Authorization", self.account.authorization()).header("Accept", "application/json");
        let answer = asked.call().map_err(|error| Problem::Network(error.to_string()))?;
        read(answer).map(|(_, value)| value)
    }

    /// 登入的人叫什麼；token 不對的自架 Jira 會把搜尋當成沒登入的人照常回答，所以用這個確認
    pub fn me(&self) -> Outcome<String> {
        let value = self.get("myself", &[])?;
        value.get("displayName").and_then(Value::as_str).map(str::to_owned).ok_or(Problem::Unclear)
    }

    pub fn search(&self, jql: &str) -> Outcome<Found> {
        let count = PAGE.to_string();
        let query = [("jql", jql), ("maxResults", count.as_str()), ("fields", "summary,status")];
        // Cloud 拿掉了舊的搜尋，自架的沒有新的
        let (first, second) =
            if self.account.email.is_empty() { ("search", "search/jql") } else { ("search/jql", "search") };
        let value = match self.get(first, &query) {
            Err(Problem::Missing) => self.get(second, &query)?,
            other => other?,
        };
        let issues = value.get("issues").and_then(Value::as_array).ok_or(Problem::Unclear)?;
        let total = value.get("total").and_then(Value::as_u64).and_then(|one| usize::try_from(one).ok());
        let more =
            value.get("nextPageToken").is_some_and(Value::is_string) || total.is_some_and(|one| one > issues.len());
        Ok(Found { issues: issues.iter().filter_map(summary).collect(), more })
    }

    pub fn issue(&self, key: &str) -> Outcome<Detail> {
        let value = self.get(&path(key, "")?, &[("expand", "names")])?;
        detail(&value).ok_or(Problem::Unclear)
    }

    /// 這張單現在能換到哪些狀態；照它的工作流程，不是全部的狀態
    pub fn moves(&self, key: &str) -> Outcome<Vec<Move>> {
        let value = self.get(&path(key, "/transitions")?, &[("expand", "transitions.fields")])?;
        moves(&value).ok_or(Problem::Unclear)
    }

    /// 換狀態。連線在送出之後斷掉時不知道成不成功，由呼叫的人重查
    pub fn change(&self, key: &str, transition: &str) -> Outcome<()> {
        let url = format!("{}/rest/api/2/{}", self.account.site, path(key, "/transitions")?);
        let asked = self.agent.post(url).header("Authorization", self.account.authorization());
        let body = json!({ "transition": { "id": transition } }).to_string();
        let answer = asked.header("Content-Type", "application/json").send(body);
        read(answer.map_err(|error| Problem::Network(error.to_string()))?).map(drop)
    }
}
