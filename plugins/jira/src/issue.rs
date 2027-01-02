//! 一張單：清單上的一行、每個欄位，與能換到哪些狀態。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::api::id_of;
use crate::fields::{text, time};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    #[default]
    Waiting,
    Doing,
    Done,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub key: String,
    pub title: String,
    pub status: String,
    pub stage: Stage,
    pub priority: String,
    /// 負責人的名字
    pub assignee: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    pub name: String,
    pub value: String,
}

/// 上層、子項目或連結的另一張單
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Related {
    /// `blocks`、`is blocked by`；上層與子項目是空的
    pub how: String,
    pub issue: Summary,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    pub id: String,
    pub author: String,
    /// 認人用的：Cloud 的 `accountId`，自架的使用者名稱
    pub author_ids: Vec<String>,
    /// 只給某些人看時的設定
    pub visibility: Value,
    pub at: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detail {
    pub summary: Summary,
    /// 網站給的 `fields`：改欄位時要知道現在的值
    pub raw: Value,
    /// 欄位代號對到名稱
    pub names: Value,
    pub project: String,
    /// 自己有沒有在追蹤
    pub watching: bool,
    pub description: String,
    /// 有值的欄位，常用的在前面
    pub fields: Vec<Line>,
    pub parent: Option<Related>,
    pub children: Vec<Related>,
    pub links: Vec<Related>,
    /// 最新的在前面
    pub comments: Vec<Said>,
    /// 網站上總共有幾則留言
    pub said: usize,
}

/// 一個能做的狀態變更
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Move {
    pub id: String,
    pub name: String,
    /// 做了之後是什麼狀態
    pub to: String,
    /// 網站要求一起填的欄位：代號與網站的說明
    pub needs: Vec<(String, Value)>,
}

/// 常用的欄位照這個順序排在前面，其他的照名稱
const FIRST: [&str; 12] = [
    "issuetype",
    "priority",
    "assignee",
    "reporter",
    "project",
    "labels",
    "components",
    "fixVersions",
    "versions",
    "duedate",
    "created",
    "updated",
];
/// 自己有位置的，與只有機器看得懂的
const ELSEWHERE: [&str; 11] = [
    "summary",
    "status",
    "description",
    "comment",
    "issuelinks",
    "subtasks",
    "parent",
    "statusCategory",
    "workratio",
    "lastViewed",
    "worklog",
];

fn string(value: &Value, name: &str) -> String {
    value.get(name).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// 一個人的代號：兩種 Jira 用的欄位不同
pub fn identities(user: &Value) -> Vec<String> {
    ["accountId", "name"].iter().filter_map(|key| user.get(key)?.as_str().map(str::to_owned)).collect()
}

pub fn summary(value: &Value) -> Option<Summary> {
    let key = value.get("key")?.as_str()?.to_owned();
    let fields = value.get("fields").unwrap_or(&Value::Null);
    let status = fields.get("status").unwrap_or(&Value::Null);
    let stage = match status.pointer("/statusCategory/key").and_then(Value::as_str) {
        Some("done") => Stage::Done,
        Some("indeterminate") => Stage::Doing,
        _ => Stage::Waiting,
    };
    let priority = fields.get("priority").map(text).unwrap_or_default();
    let assignee = fields.get("assignee").map(text).unwrap_or_default();
    Some(Summary { key, title: string(fields, "summary"), status: string(status, "name"), stage, priority, assignee })
}

/// 這張單在哪些 sprint：結束的不算
#[derive(Debug, Default)]
pub struct Sprints {
    pub open: Vec<String>,
}

/// sprint 欄位的代號隨網站不同，找值像 sprint 的那一個。Cloud 是物件，舊的自架是一串字
pub fn sprint_ids(fields: &Value) -> Sprints {
    let mut open = Vec::new();
    let all = fields.as_object().into_iter().flatten().filter(|(id, _)| id.starts_with("customfield_"));
    for one in all.filter_map(|(_, value)| value.as_array()).flatten() {
        if let Some(text) = one.as_str() {
            let inside = text.strip_prefix("com.atlassian.greenhopper").and_then(|rest| rest.split_once("[id="));
            if let Some((_, rest)) = inside
                && !rest.contains("state=CLOSED")
            {
                open.push(rest.split([',', ']']).next().unwrap_or_default().to_owned());
            }
        } else {
            let state = one.get("state").and_then(Value::as_str);
            let board = one.get("boardId").or_else(|| one.get("originBoardId")).is_some();
            if state != Some("closed") && (board || matches!(state, Some("active" | "future"))) {
                open.push(id_of(one));
            }
        }
    }
    Sprints { open }
}

fn related(value: &Value) -> Option<Related> {
    Some(Related { how: String::new(), issue: summary(value)? })
}

fn link(value: &Value) -> Option<Related> {
    let kind = value.get("type")?;
    let (issue, how) = value
        .get("outwardIssue")
        .map(|issue| (issue, "outward"))
        .or_else(|| value.get("inwardIssue").map(|issue| (issue, "inward")))?;
    Some(Related { how: string(kind, how), issue: summary(issue)? })
}

/// 看板排序用的（`0|i0001:`），給人看沒有意義
fn rank(value: &Value) -> bool {
    let digits = value.as_str().and_then(|one| one.split_once('|')).map(|(before, _)| before);
    digits.is_some_and(|one| !one.is_empty() && one.chars().all(|one| one.is_ascii_digit()))
}

fn lines(fields: &Map<String, Value>, names: &Value) -> Vec<Line> {
    let mut found: Vec<(usize, Line)> = fields
        .iter()
        .filter(|(id, value)| !ELSEWHERE.contains(&id.as_str()) && !rank(value))
        .map(|(id, value)| {
            let place = FIRST.iter().position(|one| one == id).unwrap_or(FIRST.len());
            let name = names.get(id).and_then(Value::as_str).unwrap_or(id).to_owned();
            (place, Line { id: id.clone(), name, value: text(value) })
        })
        .filter(|(_, line)| !line.value.is_empty())
        .collect();
    found.sort_by_key(|(place, line)| (*place, line.name.to_lowercase()));
    found.into_iter().map(|(_, line)| line).collect()
}

fn list<'value>(fields: &'value Value, name: &str) -> impl Iterator<Item = &'value Value> {
    fields.get(name).and_then(Value::as_array).into_iter().flatten()
}

pub fn detail(value: &Value) -> Option<Detail> {
    let fields = value.get("fields")?;
    let talk = fields.get("comment").unwrap_or(&Value::Null);
    let mut comments: Vec<Said> = list(talk, "comments")
        .map(|one| {
            let created = string(one, "created");
            let at = time(&created).unwrap_or(created);
            let author = one.get("author").unwrap_or(&Value::Null);
            Said {
                id: id_of(one),
                author_ids: identities(author),
                visibility: one.get("visibility").cloned().unwrap_or_default(),
                author: one.get("author").map(text).unwrap_or_default(),
                at,
                body: string(one, "body").replace('\r', ""),
            }
        })
        .collect();
    let said = talk.get("total").and_then(Value::as_u64).and_then(|one| usize::try_from(one).ok());
    let said = said.unwrap_or(comments.len());
    comments.reverse();
    Some(Detail {
        summary: summary(value)?,
        raw: fields.clone(),
        names: value.get("names").cloned().unwrap_or_default(),
        project: fields.pointer("/project/key").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
            value
                .get("key")
                .and_then(Value::as_str)
                .and_then(|key| key.split_once('-'))
                .map(|(one, _)| one.to_owned())
                .unwrap_or_default()
        }),
        watching: fields.pointer("/watches/isWatching").and_then(Value::as_bool) == Some(true),
        description: fields.get("description").map(text).unwrap_or_default(),
        fields: lines(fields.as_object()?, value.get("names").unwrap_or(&Value::Null)),
        parent: fields.get("parent").and_then(related),
        children: list(fields, "subtasks").filter_map(related).collect(),
        links: list(fields, "issuelinks").filter_map(link).collect(),
        comments,
        said,
    })
}

pub fn moves(value: &Value) -> Option<Vec<Move>> {
    let one = |one: &Value| {
        let fields = one.get("fields").and_then(Value::as_object).into_iter().flatten();
        let yes = |field: &Value, name: &str| field.get(name).and_then(Value::as_bool) == Some(true);
        let needed = fields.filter(|(_, field)| yes(field, "required") && !yes(field, "hasDefaultValue"));
        Some(Move {
            id: one.get("id")?.as_str()?.to_owned(),
            name: string(one, "name"),
            to: one.get("to").map(|to| string(to, "name")).unwrap_or_default(),
            needs: needed.map(|(id, field)| (id.clone(), field.clone())).collect(),
        })
    };
    Some(value.get("transitions")?.as_array()?.iter().filter_map(one).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Stage, detail, moves};

    #[test]
    fn every_field_with_a_value_is_listed_under_the_name_people_see() {
        let found = detail(&json!({
            "key": "ABC-1",
            "names": { "customfield_1": "Story Points", "customfield_2": "Rank", "assignee": "Assignee", "priority": "Priority" },
            "fields": {
                "summary": "Login fails", "description": "Steps:\r\n1. open",
                "status": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } },
                "customfield_1": 3.0, "customfield_2": "0|i0001:", "customfield_3": null, "customfield_4": "?",
                "assignee": { "displayName": "Mei" }, "priority": { "name": "High" },
                "parent": { "key": "ABC-0", "fields": { "summary": "Sign in" } },
                "issuelinks": [
                    { "type": { "inward": "is blocked by", "outward": "blocks" }, "inwardIssue": { "key": "ABC-2" } },
                ],
                "comment": { "total": 9, "comments": [
                    { "author": { "displayName": "Lin" }, "created": "2026-12-28T01:02:03.000+0000", "body": "old" },
                    { "author": { "displayName": "Lin" }, "created": "2026-12-29T01:02:03.000+0000", "body": "new" },
                ] },
            },
        }))
        .unwrap();
        let shown: Vec<_> = found.fields.iter().map(|one| (one.name.as_str(), one.value.as_str())).collect();
        assert_eq!(shown, [("Priority", "High"), ("Assignee", "Mei"), ("customfield_4", "?"), ("Story Points", "3")]);
        assert_eq!((found.summary.stage, found.description.as_str()), (Stage::Doing, "Steps:\n1. open"));
        assert_eq!((found.links[0].how.as_str(), found.links[0].issue.key.as_str()), ("is blocked by", "ABC-2"));
        assert_eq!(
            (found.comments[0].body.as_str(), found.comments[0].at.as_str(), found.said),
            ("new", "2026-12-29 01:02", 9)
        );
        assert_eq!(found.parent.unwrap().issue.title, "Sign in");
    }

    #[test]
    fn a_move_that_needs_more_than_a_click_says_so() {
        let found = moves(&json!({ "transitions": [
            { "id": "11", "name": "Start", "to": { "name": "In Progress" } },
            { "id": "31", "name": "Close", "to": { "name": "Done" }, "fields": {
                "resolution": { "required": true, "hasDefaultValue": false, "name": "Resolution" },
                "priority": { "required": true, "hasDefaultValue": true, "name": "Priority" },
                "comment": { "required": false, "name": "Comment" },
            } },
        ] }))
        .unwrap();
        assert_eq!((found[0].to.as_str(), found[0].needs.len()), ("In Progress", 0));
        assert_eq!(found[1].needs[0].0, "resolution");
        assert_eq!(moves(&json!({})), None);
    }
}
