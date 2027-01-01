//! 會改到網站的每一件事：先說要送什麼，送出，再重讀確認。開單、留言、記工時、連結單送出後斷線不重送。

use serde_json::{Map, Value, json};

use crate::adf;
use crate::api::{Base, Client, Method, Outcome, Person, Problem, id_of, plain};
use crate::issue::{Detail, sprint_ids};

#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub id: String,
    pub name: String,
    pub value: Value,
    /// 確認時給人看的
    pub shown: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Editing {
    pub id: String,
    /// 留言只給某個角色或群組看的設定，原樣送回去
    pub visibility: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Write {
    Move { key: String, id: String, to: String, fields: Vec<Changed> },
    Assign { key: String, who: Option<Person> },
    Comment { key: String, text: String, edit: Option<Editing>, lossy: bool },
    Delete { key: String, id: String, excerpt: String },
    Set { key: String, changed: Changed, lossy: bool },
    Labels { key: String, name: String, add: Vec<String>, remove: Vec<String> },
    Sprint { key: String, sprint: Option<(String, String)> },
    Create { project: String, kind: String, fields: Vec<Changed> },
    Worklog { key: String, time: String, comment: String },
    Link { key: String, other: String, kind: String, phrase: String, outward: bool },
    Watch { key: String, on: bool },
}

/// 做完要說的
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    /// 哪張單現在是什麼狀態
    Moved(String, String),
    Done(String),
    Created(String),
    /// 送出之後斷線：不知道成不成功
    Unsure(String),
    /// 網站沒報錯，但重讀的值跟送的不一樣
    Differs(String),
    /// 已經送出，但重讀不到
    Unread(String),
    Failed(Problem),
    /// 已經不能這樣換狀態了
    NoMove,
}

pub struct Ran {
    pub told: Told,
    /// 成功：表單與草稿可以丟掉
    pub done: bool,
    /// 重讀到的單
    pub detail: Option<Outcome<Detail>>,
}

/// 網站回的值有沒有包含送的每一項（網站可能多附東西）
pub fn matches(sent: &Value, got: &Value) -> bool {
    match sent {
        Value::Null => got.is_null() || got.as_array().is_some_and(Vec::is_empty) || got.as_str() == Some(""),
        Value::Array(all) => got.as_array().map_or_else(
            || all.is_empty() && got.is_null(),
            |got| got.len() == all.len() && all.iter().all(|one| got.iter().any(|other| matches(one, other))),
        ),
        Value::Object(all) => all.iter().all(|(name, one)| matches(one, got.get(name).unwrap_or(&Value::Null))),
        Value::String(one) => got.as_str().is_some_and(|got| got.replace('\r', "").trim() == one.trim()),
        Value::Number(one) => got.as_f64().is_some_and(|got| one.as_f64().is_some_and(|one| (one - got).abs() < 1e-9)),
        Value::Bool(one) => got.as_bool() == Some(*one),
    }
}

impl Write {
    /// 動到哪張單（開單時還沒有）
    pub fn key(&self) -> &str {
        match self {
            Self::Move { key, .. }
            | Self::Assign { key, .. }
            | Self::Comment { key, .. }
            | Self::Delete { key, .. }
            | Self::Set { key, .. }
            | Self::Labels { key, .. }
            | Self::Sprint { key, .. }
            | Self::Worklog { key, .. }
            | Self::Link { key, .. }
            | Self::Watch { key, .. } => key,
            Self::Create { .. } => "",
        }
    }

    /// 網站說錯在哪個欄位時用的是代號，換成看得懂的名稱
    fn named(&self, problem: Problem) -> Problem {
        let Problem::Said(mut text) = problem else {
            return problem;
        };
        let all: &[Changed] = match self {
            Self::Move { fields, .. } | Self::Create { fields, .. } => fields,
            Self::Set { changed, .. } => std::slice::from_ref(changed),
            _ => &[],
        };
        for one in all.iter().filter(|one| one.id.starts_with("customfield_")) {
            text = text.replace(&one.id, &one.name);
        }
        Problem::Said(text)
    }

    fn comment_body(client: &Client, text: &str) -> Value {
        if client.cloud() { adf::from_text(text) } else { Value::String(text.replace('\r', "")) }
    }

    fn post(&self, client: &Client) -> Outcome<Value> {
        let issue = |rest: &str| Ok::<_, Problem>(format!("issue/{}{rest}", plain(self.key())?));
        let send = |method, path: &str, query: &[(&str, &str)], body: Option<&Value>| {
            client.send(method, Base::Write, path, query, body)
        };
        let map = |fields: &[Changed]| -> Map<String, Value> {
            fields.iter().map(|one| (one.id.clone(), one.value.clone())).collect()
        };
        match self {
            Self::Move { id, fields, .. } => {
                let mut body = json!({ "transition": { "id": id } });
                if !fields.is_empty() {
                    body["fields"] = map(fields).into();
                }
                send(Method::Post, &issue("/transitions")?, &[], Some(&body))
            }
            Self::Assign { who, .. } => {
                send(Method::Put, &issue("/assignee")?, &[], Some(&client.reference(who.as_ref())))
            }
            Self::Comment { text, edit, .. } => {
                let mut body = json!({ "body": Self::comment_body(client, text) });
                match edit {
                    None => send(Method::Post, &issue("/comment")?, &[], Some(&body)),
                    Some(edit) => {
                        if !edit.visibility.is_null() {
                            body["visibility"] = edit.visibility.clone();
                        }
                        let path = issue(&format!("/comment/{}", plain(&edit.id)?))?;
                        send(Method::Put, &path, &[], Some(&body))
                    }
                }
            }
            Self::Delete { id, .. } => send(Method::Delete, &issue(&format!("/comment/{}", plain(id)?))?, &[], None),
            Self::Set { changed, .. } => {
                let body = json!({ "fields": map(std::slice::from_ref(changed)) });
                send(Method::Put, &issue("")?, &[], Some(&body))
            }
            Self::Labels { add, remove, .. } => {
                let operations: Vec<Value> = add
                    .iter()
                    .map(|one| json!({ "add": one }))
                    .chain(remove.iter().map(|one| json!({ "remove": one })))
                    .collect();
                send(Method::Put, &issue("")?, &[], Some(&json!({ "update": { "labels": operations } })))
            }
            Self::Sprint { key, sprint } => {
                let body = json!({ "issues": [key] });
                let path = match sprint {
                    Some((id, _)) => format!("sprint/{}/issue", plain(id)?),
                    None => "backlog/issue".to_owned(),
                };
                client.send(Method::Post, Base::Agile, &path, &[], Some(&body))
            }
            Self::Create { fields, .. } => send(Method::Post, "issue", &[], Some(&json!({ "fields": map(fields) }))),
            Self::Worklog { time, comment, .. } => {
                let mut body = json!({ "timeSpent": time });
                if !comment.is_empty() {
                    body["comment"] = Self::comment_body(client, comment);
                }
                send(Method::Post, &issue("/worklog")?, &[], Some(&body))
            }
            Self::Link { key, other, kind, outward, .. } => {
                // Jira 的命名是反的：讀 A 時顯示「往外的說法 B」的連結，要用 inwardIssue = A、outwardIssue = B 建
                let (inward, outer) = if *outward { (key, other) } else { (other, key) };
                let body = json!({ "type": { "name": kind }, "inwardIssue": { "key": inward },
                    "outwardIssue": { "key": outer } });
                send(Method::Post, "issueLink", &[], Some(&body))
            }
            Self::Watch { on, .. } => {
                let me = client.me()?;
                let path = issue("/watchers")?;
                if *on {
                    send(Method::Post, &path, &[], Some(&Value::String(me.id)))
                } else {
                    let by = if client.cloud() { "accountId" } else { "username" };
                    send(Method::Delete, &path, &[(by, &me.id)], None)
                }
            }
        }
    }

    /// 重讀一次看是不是真的變成那樣。`answer` 是寫入的回答
    fn check(&self, client: &Client, answer: &Value, now: &Outcome<Detail>) -> Outcome<bool> {
        let issue = now.as_ref().map_err(Clone::clone);
        let key = self.key();
        match self {
            Self::Move { to, .. } => Ok(issue?.summary.status == *to),
            Self::Assign { who, .. } => {
                let got = client.field(key, "assignee")?;
                Ok(matches(&who.as_ref().map_or(Value::Null, |who| client.reference(Some(who))), &got))
            }
            Self::Comment { text, edit, .. } => {
                let id = edit.as_ref().map_or_else(|| id_of(answer), |edit| edit.id.clone());
                let path = format!("issue/{}/comment/{}", plain(key)?, plain(&id)?);
                let got = client.get(Base::Write, &path, &[])?;
                Ok(matches(&Self::comment_body(client, text), got.get("body").unwrap_or(&Value::Null)))
            }
            Self::Delete { id, .. } => {
                let path = format!("issue/{}/comment/{}", plain(key)?, plain(id)?);
                match client.get(Base::Write, &path, &[]) {
                    Err(Problem::Missing | Problem::Said(_)) => Ok(true),
                    other => other.map(|_| false),
                }
            }
            Self::Set { changed, .. } => {
                let got = client.field(key, &changed.id)?;
                Ok(matches(&changed.value, &got))
            }
            Self::Labels { add, remove, .. } => {
                let got = client.field(key, "labels")?;
                let has = |name: &String| got.as_array().is_some_and(|all| all.iter().any(|one| one == name.as_str()));
                Ok(add.iter().all(has) && !remove.iter().any(has))
            }
            Self::Sprint { sprint, .. } => {
                let issue = issue?;
                let now = sprint_ids(&issue.raw);
                Ok(match sprint {
                    Some((id, _)) => now.open.contains(id),
                    None => now.open.is_empty(),
                })
            }
            Self::Create { .. } => Ok(true),
            Self::Worklog { .. } => {
                let path = format!("issue/{}/worklog/{}", plain(key)?, plain(&id_of(answer))?);
                client.get(Base::Write, &path, &[]).map(|_| true)
            }
            Self::Link { other, phrase, .. } => {
                Ok(issue?.links.iter().any(|one| one.issue.key == *other && one.how == *phrase))
            }
            Self::Watch { on, .. } => Ok(issue?.watching == *on),
        }
    }

    /// 送兩次結果一樣，斷線後重讀就能判斷
    fn repeatable(&self) -> bool {
        !matches!(self, Self::Create { .. } | Self::Worklog { .. } | Self::Link { .. })
            && !matches!(self, Self::Comment { edit: None, .. })
    }

    pub fn run(&self, client: &Client) -> Ran {
        let failed = |told| Ran { told, done: false, detail: None };
        let key = self.key().to_owned();
        // 換狀態前再確認一次現在還能這樣換
        if let Self::Move { id, .. } = self {
            match client.moves(&key) {
                Ok(all) if all.iter().any(|one| one.id == *id) => {}
                Ok(_) => return failed(Told::NoMove),
                Err(problem) => return failed(Told::Failed(problem)),
            }
        }
        let sent = self.post(client);
        if let Self::Create { .. } = self {
            return match sent {
                Ok(answer) => match answer.get("key").and_then(Value::as_str) {
                    Some(made) => Ran { told: Told::Created(made.to_owned()), done: true, detail: None },
                    None => failed(Told::Unsure(String::new())),
                },
                Err(Problem::Network(_)) => failed(Told::Unsure(String::new())),
                Err(problem) => failed(Told::Failed(self.named(problem))),
            };
        }
        let lost = matches!(sent, Err(Problem::Network(_)));
        let answer = match sent {
            Ok(answer) => answer,
            Err(Problem::Network(_)) if self.repeatable() => Value::Null,
            Err(Problem::Network(_)) => {
                return Ran { told: Told::Unsure(key.clone()), done: false, detail: Some(client.issue(&key)) };
            }
            Err(problem) => return failed(Told::Failed(self.named(problem))),
        };
        let now = client.issue(&key);
        let status = match (&self, &now) {
            (Self::Move { .. }, Ok(detail)) => detail.summary.status.clone(),
            (Self::Move { to, .. }, Err(_)) => to.clone(),
            _ => String::new(),
        };
        let good = |told| (told, true);
        let (told, done) = match self.check(client, &answer, &now) {
            Ok(true) if matches!(self, Self::Move { .. }) => good(Told::Moved(key.clone(), status)),
            Ok(true) => good(Told::Done(key.clone())),
            Ok(false) if lost => (Told::Unsure(key.clone()), false),
            Ok(false) => (Told::Differs(key.clone()), false),
            Err(_) if lost => (Told::Unsure(key.clone()), false),
            // 網站收了：不能讓使用者以為要再送一次
            Err(_) => good(Told::Unread(key.clone())),
        };
        Ran { told, done, detail: Some(now) }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::matches;

    #[test]
    fn what_comes_back_may_say_more_than_what_was_sent() {
        assert!(matches(&json!({ "id": "3" }), &json!({ "id": "3", "name": "High" })));
        assert!(matches(&json!(["a", "b"]), &json!(["b", "a"])));
        assert!(!matches(&json!(["a"]), &json!(["a", "b"])));
        assert!(matches(&json!(5.0), &json!(5)));
        assert!(matches(&Value::Null, &json!([])));
        assert!(matches(&json!("a\nb"), &json!("a\r\nb ")));
        assert!(!matches(&json!({ "name": "mei" }), &Value::Null));
    }
}
