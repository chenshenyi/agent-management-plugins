//! 整個分頁對假 Jira 走一遍，Cloud 與自架兩種。

use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use am_plugin_sdk::{FieldKind, Request, Response};
use serde_json::{Value, json};

use crate::listing::{FILE, now};
use crate::server::{Scratch, Server};
use crate::tab::{Tab, query};

struct Stage {
    data: Scratch,
    jira: Server,
    tab: Tab,
    cloud: bool,
}

fn issue(key: &str, status: &str) -> Value {
    json!({ "key": key, "names": { "customfield_1": "Story Points", "customfield_2": "Sprint", "summary": "Summary",
            "priority": "Priority", "labels": "Labels", "assignee": "Assignee", "duedate": "Due date" },
        "fields": {
            "summary": "Login fails", "description": "x".repeat(60), "customfield_1": 3.0, "customfield_2": null,
            "priority": { "id": "3", "name": "Medium" }, "labels": ["api"], "assignee": null,
            "watches": { "isWatching": false },
            "status": { "name": status, "statusCategory": { "key": "new" } },
            "comment": { "total": 2, "comments": [
                { "id": "100", "author": { "accountId": "a1", "name": "mei", "displayName": "Mei" }, "body": "mine",
                  "created": "2026-12-29T01:02:03.000+0000" },
                { "id": "101", "author": { "accountId": "b2", "name": "lin", "displayName": "Lin" }, "body": "theirs",
                  "created": "2026-12-30T01:02:03.000+0000" },
            ] } } })
}

fn editmeta() -> Value {
    json!({ "fields": {
        "summary": { "name": "Summary", "required": true, "operations": ["set"], "schema": { "type": "string", "system": "summary" } },
        "description": { "name": "Description", "operations": ["set"], "schema": { "type": "string", "system": "description" } },
        "priority": { "name": "Priority", "operations": ["set"], "schema": { "type": "priority", "system": "priority" },
            "allowedValues": [{ "id": "2", "name": "High" }, { "id": "3", "name": "Medium" }] },
        "labels": { "name": "Labels", "operations": ["add", "set", "remove"], "schema": { "type": "array", "items": "string", "system": "labels" } },
        "assignee": { "name": "Assignee", "operations": ["set"], "schema": { "type": "user", "system": "assignee" } },
        "duedate": { "name": "Due date", "operations": ["set"], "schema": { "type": "date", "system": "duedate" } },
        "customfield_1": { "name": "Story Points", "operations": ["set"], "schema": { "type": "number" } },
        "customfield_2": { "name": "Sprint", "operations": ["set"], "schema": { "type": "array", "custom": "com.pyxis.greenhopper.jira:gh-sprint" } },
    } })
}

fn ask(data: &Path, action: Option<&str>, item: Option<&str>, input: Option<&str>) -> Request {
    let value = json!({ "protocol": 3, "method": "tab", "data": data, "action": action, "item": item, "input": input });
    serde_json::from_value(value).unwrap()
}

impl Stage {
    /// 寫入用的 API 開頭
    fn api(&self) -> &'static str {
        if self.cloud { "/rest/api/3" } else { "/rest/api/2" }
    }

    fn answer(&self, method: &str, path: &str, status: u16, body: &Value) {
        self.jira.answer(&format!("{method} {}/{path}", self.api()), status, body);
    }

    fn new(cloud: bool) -> Self {
        let made = Self { data: Scratch::new(), jira: Server::start(), tab: Tab::default(), cloud };
        let kind = if cloud { "Cloud" } else { "Server" };
        made.jira.answer("GET serverInfo", 200, &json!({ "deploymentType": kind }));
        made.jira.answer("GET myself", 200, &json!({ "accountId": "a1", "name": "mei", "displayName": "Mei" }));
        let list = json!({ "total": 60, "issues": [issue("ABC-1", "To Do")] });
        made.jira.answer(if cloud { "GET search/jql" } else { "GET search" }, 200, &list);
        made.jira.answer("GET issue/ABC-1", 200, &issue("ABC-1", "To Do"));
        made.answer("GET", "issue/ABC-1/editmeta", 200, &editmeta());
        made
    }

    /// 送一個動作，等到背景都做完；中途的回答裡要主程式做的事與要說的話都留著
    fn send(&mut self, action: Option<&str>, item: Option<&str>, input: Option<&str>) -> Response {
        let mut answer = self.tab.handle(&ask(self.data.path(), action, item, input));
        for _ in 0..300 {
            if !answer.pending {
                return answer;
            }
            sleep(Duration::from_millis(10));
            let mut next = self.tab.handle(&ask(self.data.path(), None, None, None));
            next.confirm = next.confirm.or(answer.confirm.take());
            next.choose = next.choose.or(answer.choose.take());
            next.prompt = next.prompt.or(answer.prompt.take());
            if next.message.is_empty() {
                next.message = std::mem::take(&mut answer.message);
            }
            let told = answer.lines.into_iter().filter(|one| one != "Loading…" && !next.lines.contains(one));
            next.lines.splice(0..0, told.collect::<Vec<_>>());
            answer = next;
        }
        panic!("still busy");
    }

    fn connect(&mut self) -> Response {
        let site = self.jira.site.clone();
        let email = if self.cloud { "mei@example.com" } else { "" };
        for (field, value) in [("set:site", site.as_str()), ("set:email", email), ("set:token", " secret-token ")] {
            self.send(Some(field), None, Some(value));
        }
        let shown = self.send(Some("connect"), None, None);
        self.jira.seen();
        shown
    }

    fn opened(cloud: bool) -> (Self, Response) {
        let mut made = Self::new(cloud);
        made.connect();
        let shown = made.send(None, Some("ABC-1"), None);
        made.jira.seen();
        (made, shown)
    }

    /// 收到的寫入，`方法 路徑 內容`
    fn wrote(&self) -> Vec<String> {
        let all = self.jira.seen();
        let writes = all.iter().filter(|one| !one.starts_with("GET"));
        writes
            .map(|one| {
                let first = one.lines().next().unwrap_or_default().trim_end_matches(" HTTP/1.1");
                format!("{first} {}", one.split_once("\r\n\r\n").map_or("", |(_, body)| body))
            })
            .collect()
    }

    fn pick(&mut self, shown: &Response, text: &str) -> Response {
        let choose = shown.choose.as_ref().unwrap_or_else(|| panic!("nothing to choose: {shown:?}"));
        let found = choose.options.iter().find(|one| one.text == text);
        let id = found.unwrap_or_else(|| panic!("no {text} in {:?}", choose.options)).id.clone();
        let item = choose.item.clone();
        self.send(Some("picked"), Some(&item), Some(&id))
    }

    /// 按下確認框的「送出」
    fn agree(&mut self, shown: &Response) -> Response {
        let item = shown.confirm.as_ref().unwrap_or_else(|| panic!("no confirm: {shown:?}")).item.clone();
        assert_eq!(self.wrote(), Vec::<String>::new(), "sent before the user agreed");
        self.send(Some("confirm"), Some(&item), None)
    }

    fn type_into(&mut self, shown: &Response, name: &str, text: &str) {
        let field = shown.fields.iter().find(|one| !one.note && one.id.ends_with(&format!(":{name}")));
        let id = field.unwrap_or_else(|| panic!("no field {name}: {:?}", shown.fields)).id.clone();
        self.send(Some(&format!("set:{id}")), None, Some(text));
    }
}

fn nothing_secret(response: &Response) {
    let all = serde_json::to_string(response).unwrap();
    for secret in ["secret-token", "mei@example.com", "bWVpQGV4YW1wbGUuY29tOnNlY3JldC10b2tlbg"] {
        assert!(!all.contains(secret), "{all}");
    }
}

fn row<'a>(response: &'a Response, id: &str) -> &'a am_plugin_sdk::Row {
    let found = response.rows.iter().find(|one| one.id == id);
    found.unwrap_or_else(|| panic!("no row {id}: {:?}", response.rows))
}

#[test]
fn connects_and_lists_with_status_priority_and_assignee() {
    let mut stage = Stage::new(false);
    assert!(stage.send(None, None, None).fields.len() > 2, "asks where Jira is");
    stage.jira.answer("GET myself", 401, &Value::Null);
    let refused = stage.connect();
    assert!(refused.message.contains("sign-in") && !stage.data.path().join("account.json").exists());
    stage.jira.answer("GET myself", 200, &json!({ "name": "mei", "displayName": "Mei" }));
    let shown = stage.connect();
    let one = row(&shown, "ABC-1");
    assert_eq!((one.text.as_str(), one.detail.as_str()), ("ABC-1  Login fails\nMedium · Unassigned", "To Do"));
    let menu: Vec<_> = one.menu.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(menu, ["status", "assign-me", "assign", "reply"]);
    assert!(shown.lines.iter().any(|line| line.contains("first 1")), "{:?}", shown.lines);
    assert_eq!(shown.commands[0].id, "create");
    nothing_secret(&shown);
    // 重新開啟時還連著；中斷之後 token 不在了
    stage.tab = Tab::default();
    assert_eq!(row(&stage.send(None, None, None), "ABC-1").detail, "To Do");
    let left = stage.send(Some("disconnect"), None, None);
    assert!(!left.fields.is_empty() && !stage.data.path().join("account.json").exists());
    nothing_secret(&left);
}

#[test]
fn the_common_actions_are_on_top_of_an_issue() {
    for cloud in [false, true] {
        let (mut stage, shown) = Stage::opened(cloud);
        let commands: Vec<_> = shown.commands.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(commands, ["status", "assign-me", "assign", "comment"]);
        assert!(shown.fields[0].multiline);
        assert_eq!(row(&shown, "edit:assignee").detail, "Not set");
        assert_eq!(row(&shown, "edit:priority").detail, "Medium");
        assert_eq!(row(&shown, "edit:customfield_1").detail, "3");
        // 沒有值的常用欄位也列出來，才填得了
        assert_eq!(row(&shown, "edit:duedate").detail, "Not set");
        assert_eq!(row(&shown, "edit:customfield_2").detail, "Not set");
        // 只有自己的留言能改、能刪
        assert_eq!(row(&shown, "100").buttons.len(), 2);
        assert!(row(&shown, "101").buttons.is_empty());
        let more: Vec<_> = shown.more.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(more, ["worklog", "link", "watch", "disconnect"]);
        nothing_secret(&shown);
        stage.send(Some("back"), None, None);
    }
}

#[test]
fn a_status_changes_only_after_the_user_agrees() {
    for cloud in [false, true] {
        let (mut stage, _) = Stage::opened(cloud);
        stage.answer(
            "GET",
            "issue/ABC-1/transitions",
            200,
            &json!({ "transitions": [
            { "id": "11", "name": "Start", "to": { "name": "In Progress" } } ] }),
        );
        let choose = stage.send(Some("status"), None, None);
        let asked = stage.pick(&choose, "In Progress");
        assert!(asked.confirm.as_ref().unwrap().text.contains("In Progress"));
        stage.answer("POST", "issue/ABC-1/transitions", 204, &Value::Null);
        stage.jira.answer("GET issue/ABC-1", 200, &issue("ABC-1", "In Progress"));
        let moved = stage.agree(&asked);
        assert!(moved.lines.iter().any(|line| line.contains("In Progress")), "{:?}", moved.lines);
        let sent = stage.wrote();
        assert_eq!(sent, [format!(r#"POST {}/issue/ABC-1/transitions {{"transition":{{"id":"11"}}}}"#, stage.api())]);
        // 同一個確認不能送第二次
        let item = asked.confirm.unwrap().item;
        assert!(stage.send(Some("confirm"), Some(&item), None).message.contains("out of date"));
        assert_eq!(stage.wrote(), Vec::<String>::new());
        assert_eq!(row(&stage.send(Some("back"), None, None), "ABC-1").detail, "In Progress");
    }
}

#[test]
fn a_status_that_needs_a_resolution_is_filled_in_here() {
    let (mut stage, _) = Stage::opened(true);
    stage.answer(
        "GET",
        "issue/ABC-1/transitions",
        200,
        &json!({ "transitions": [
        { "id": "31", "name": "Close", "to": { "name": "Done" }, "fields": { "resolution": {
            "required": true, "name": "Resolution", "schema": { "type": "resolution" },
            "allowedValues": [{ "id": "10", "name": "Fixed" }] } } } ] }),
    );
    let choose = stage.send(Some("status"), None, None);
    let form = stage.pick(&choose, "Done");
    assert!(form.confirm.is_none());
    assert!(stage.send(Some("save"), None, None).message.contains("Resolution"), "required");
    let field = form.fields.iter().find(|one| one.label == "Resolution").unwrap();
    assert_eq!(
        (field.kind, field.optional, field.options.len()),
        (FieldKind::Choice, false, 1),
        "必填的沒有「沒有設」"
    );
    stage.type_into(&form, "resolution", "Nope");
    assert!(stage.send(Some("save"), None, None).message.contains("choices"));
    stage.type_into(&form, "resolution", "Fixed");
    let form = stage.send(None, None, None);
    assert!(form.fields.iter().any(|one| one.label == "Resolution" && one.value == "Fixed"), "{:?}", form.fields);
    let asked = stage.send(Some("save"), None, None);
    assert!(asked.confirm.as_ref().unwrap().text.contains("Resolution: Fixed"));
    stage.answer("POST", "issue/ABC-1/transitions", 204, &Value::Null);
    stage.jira.answer("GET issue/ABC-1", 200, &issue("ABC-1", "Done"));
    stage.agree(&asked);
    let sent = stage.wrote();
    assert!(sent[0].contains(r#""fields":{"resolution":{"id":"10"}}"#), "{sent:?}");
}

#[test]
fn assigns_to_me_or_to_someone_found_by_name() {
    for cloud in [false, true] {
        let (mut stage, _) = Stage::opened(cloud);
        let asked = stage.send(Some("assign-me"), None, None);
        assert!(asked.confirm.as_ref().unwrap().text.contains("Mei"));
        stage.answer("PUT", "issue/ABC-1/assignee", 204, &Value::Null);
        let mut now = issue("ABC-1", "To Do");
        now["fields"]["assignee"] = json!({ "accountId": "a1", "name": "mei", "displayName": "Mei" });
        stage.jira.answer("GET issue/ABC-1", 200, &now);
        stage.answer("GET", "issue/ABC-1", 200, &now);
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        assert!(done.commands.iter().all(|one| one.id != "assign-me"), "already mine");
        let body = if cloud { r#"{"accountId":"a1"}"# } else { r#"{"name":"mei"}"# };
        assert_eq!(stage.wrote(), [format!("PUT {}/issue/ABC-1/assignee {body}", stage.api())]);

        stage.answer(
            "GET",
            "user/assignable/search",
            200,
            &json!([{ "accountId": "b2", "name": "lin", "displayName": "Lin" }]),
        );
        let people = stage.send(Some("assign"), None, None);
        let search = stage.pick(&people, "Search for someone else…");
        let item = search.prompt.unwrap().item;
        let people = stage.send(Some("typed"), Some(&item), Some("li"));
        let by = if cloud { "query=li" } else { "username=li" };
        assert!(stage.jira.seen().iter().any(|one| one.contains(by)));
        let asked = stage.pick(&people, "Lin");
        assert!(asked.confirm.unwrap().text.contains("Lin"));
    }
}

#[test]
fn comments_are_written_edited_and_deleted() {
    for cloud in [false, true] {
        let (mut stage, shown) = Stage::opened(cloud);
        assert!(stage.send(Some("comment"), None, None).message.contains("box above"));
        let box_id = shown.fields[0].id.clone();
        stage.send(Some(&format!("set:{box_id}")), None, Some("one\n\ntwo"));
        let asked = stage.send(Some("comment"), None, None);
        let confirm = asked.confirm.as_ref().unwrap();
        assert!(confirm.text.ends_with("one\n\ntwo") && confirm.safe);
        let body = |text: &str| if cloud { crate::adf::from_text(text) } else { json!(text) };
        stage.answer("POST", "issue/ABC-1/comment", 201, &json!({ "id": "102" }));
        stage.answer("GET", "issue/ABC-1/comment/102", 200, &json!({ "id": "102", "body": body("one\n\ntwo") }));
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        assert!(done.fields[0].id != box_id && done.fields[0].value.is_empty(), "the box is emptied");
        let sent = stage.wrote();
        assert_eq!(
            sent,
            [format!("POST {}/issue/ABC-1/comment {}", stage.api(), json!({ "body": body("one\n\ntwo") }))]
        );

        // 改自己的：只給某些人看的設定原樣送回去
        let seen = json!({ "type": "role", "value": "Developers" });
        stage.answer(
            "GET",
            "issue/ABC-1/comment/100",
            200,
            &json!({ "id": "100", "body": body("mine"), "visibility": seen }),
        );
        let form = stage.send(Some("edit-comment"), Some("100"), None);
        stage.type_into(&form, "comment", "better");
        let asked = stage.send(Some("save"), None, None);
        stage.answer("PUT", "issue/ABC-1/comment/100", 200, &json!({ "id": "100" }));
        stage.answer("GET", "issue/ABC-1/comment/100", 200, &json!({ "id": "100", "body": body("better") }));
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        let sent = stage.wrote();
        assert!(sent[0].contains(r#""visibility":{"type":"role","value":"Developers"}"#), "{sent:?}");

        let asked = stage.send(Some("delete-comment"), Some("100"), None);
        let confirm = asked.confirm.as_ref().unwrap();
        assert!(confirm.text.contains("mine") && !confirm.safe);
        stage.answer("DELETE", "issue/ABC-1/comment/100", 204, &Value::Null);
        stage.answer("GET", "issue/ABC-1/comment/100", 404, &Value::Null);
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        assert!(stage.wrote()[0].starts_with(&format!("DELETE {}/issue/ABC-1/comment/100", stage.api())));
    }
}

#[test]
fn a_lost_comment_is_not_sent_again() {
    let (mut stage, shown) = Stage::opened(false);
    let box_id = shown.fields[0].id.clone();
    stage.send(Some(&format!("set:{box_id}")), None, Some("hello"));
    let asked = stage.send(Some("comment"), None, None);
    stage.answer("POST", "issue/ABC-1/comment", 0, &Value::Null);
    let lost = stage.agree(&asked);
    assert!(lost.message.contains("connection broke"), "{lost:?}");
    assert_eq!((lost.fields[0].id.as_str(), lost.fields[0].value.as_str()), (box_id.as_str(), "hello"));
    assert_eq!(stage.wrote().len(), 1);
}

#[test]
fn a_comment_the_site_took_is_not_offered_again_when_it_reads_differently() {
    let (mut stage, shown) = Stage::opened(false);
    let box_id = shown.fields[0].id.clone();
    stage.send(Some(&format!("set:{box_id}")), None, Some("hello"));
    let asked = stage.send(Some("comment"), None, None);
    stage.answer("POST", "issue/ABC-1/comment", 201, &json!({ "id": "102" }));
    stage.answer("GET", "issue/ABC-1/comment/102", 200, &json!({ "id": "102", "body": "hello (edited)" }));
    let done = stage.agree(&asked);
    assert!(done.message.contains("does not show"), "{done:?}");
    assert!(done.fields[0].id != box_id && done.fields[0].value.is_empty());
    assert!(stage.send(Some("comment"), None, None).confirm.is_none());
    assert_eq!(stage.wrote().len(), 1);
}

#[test]
fn a_refused_reread_does_not_count_as_deleted() {
    let (mut stage, _) = Stage::opened(false);
    let asked = stage.send(Some("delete-comment"), Some("100"), None);
    stage.answer("DELETE", "issue/ABC-1/comment/100", 0, &Value::Null);
    stage.answer("GET", "issue/ABC-1/comment/100", 500, &json!({ "errorMessages": ["broken"] }));
    let lost = stage.agree(&asked);
    assert!(lost.message.contains("connection broke"), "{lost:?}");
}

#[test]
fn a_board_without_sprints_is_not_remembered_and_saved_searches_outlive_the_token() {
    let mut stage = Stage::new(false);
    stage.jira.answer("GET /rest/agile/1.0/board", 200, &json!({ "values": [{ "id": 7, "name": "Flow" }] }));
    stage.connect();
    stage.jira.answer("GET /rest/agile/1.0/board/7/sprint", 400, &json!({ "errorMessages": ["no sprints"] }));
    assert!(stage.send(Some("sprint"), None, None).message.contains("no sprints"));
    assert!(!stage.data.path().join("board.json").exists());
    stage.send(Some("submit"), None, Some("project = ABC"));
    let item = stage.send(Some("save-search"), None, None).prompt.unwrap().item;
    stage.send(Some("typed"), Some(&item), Some("All"));
    stage.send(Some("disconnect"), None, None);
    assert!(stage.data.path().join("searches.json").exists());
}

#[test]
fn a_cloud_description_with_formatting_warns_before_it_is_flattened() {
    let (mut stage, _) = Stage::opened(true);
    let rich = json!({ "fields": { "description": { "type": "doc", "version": 1, "content": [
        { "type": "paragraph", "content": [{ "type": "text", "text": "old", "marks": [{ "type": "strong" }] }] } ] } } });
    stage.answer("GET", "issue/ABC-1", 200, &rich);
    let form = stage.send(Some("edit"), Some("edit:description"), None);
    assert!(form.fields.iter().any(|one| one.value == "old"), "{:?}", form.fields);
    assert!(form.fields.iter().any(|one| one.note && one.placeholder.contains("formatting")));
    stage.type_into(&form, "description", "new");
    let asked = stage.send(Some("save"), None, None);
    let confirm = asked.confirm.as_ref().unwrap();
    assert!(!confirm.warning.is_empty() && !confirm.safe);
    stage.answer("PUT", "issue/ABC-1", 204, &Value::Null);
    stage.answer("GET", "issue/ABC-1", 200, &json!({ "fields": { "description": crate::adf::from_text("new") } }));
    let done = stage.agree(&asked);
    assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
    // 比值不比字串：整個 workspace 一起編時 JSON 的欄位順序不同
    let sent = stage.wrote();
    let body: Value = serde_json::from_str(&sent[0][sent[0].find('{').unwrap()..]).unwrap();
    assert_eq!(body["fields"]["description"], crate::adf::from_text("new"));
}

#[test]
fn fields_are_changed_by_clicking_them() {
    for cloud in [false, true] {
        let (mut stage, _) = Stage::opened(cloud);
        stage.answer("PUT", "issue/ABC-1", 204, &Value::Null);
        // 挑得出來的直接挑
        let choose = stage.send(None, Some("edit:priority"), None);
        let asked = stage.pick(&choose, "High");
        stage.answer("GET", "issue/ABC-1", 200, &json!({ "fields": { "priority": { "id": "2" } } }));
        let done = stage.agree(&asked);
        // 自架的重讀跟打開用同一個路徑，假的回答沒有整張單
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        assert!(stage.wrote()[0].ends_with(r#"{"fields":{"priority":{"id":"2"}}}"#));
    }
}

#[test]
fn typed_fields_are_checked_and_labels_are_sent_as_a_difference() {
    let (mut stage, _) = Stage::opened(true);
    let form = stage.send(None, Some("edit:duedate"), None);
    stage.type_into(&form, "duedate", "tomorrow");
    let refused = stage.send(Some("save"), None, None);
    assert!(refused.message.contains("2027-01-31") && refused.confirm.is_none(), "{refused:?}");
    stage.send(Some("cancel"), None, None);

    let form = stage.send(None, Some("edit:labels"), None);
    assert!(stage.send(Some("save"), None, None).message.contains("Nothing changed"));
    stage.type_into(&form, "labels", "web ui");
    let asked = stage.send(Some("save"), None, None);
    stage.answer("PUT", "issue/ABC-1", 204, &Value::Null);
    stage.answer("GET", "issue/ABC-1", 200, &json!({ "fields": { "labels": ["web", "ui"] } }));
    stage.agree(&asked);
    let sent = stage.wrote();
    assert!(sent[0].ends_with(r#"{"update":{"labels":[{"add":"web"},{"add":"ui"},{"remove":"api"}]}}"#), "{sent:?}");
}

#[test]
fn what_the_site_refuses_is_said_without_the_token() {
    let (mut stage, _) = Stage::opened(true);
    let form = stage.send(None, Some("edit:customfield_1"), None);
    stage.type_into(&form, "customfield_1", "8");
    let asked = stage.send(Some("save"), None, None);
    let said = json!({ "errorMessages": ["mei@example.com may not, token secret-token"],
        "errors": { "customfield_1": "is locked" } });
    stage.answer("PUT", "issue/ABC-1", 400, &said);
    let refused = stage.agree(&asked);
    assert!(refused.message.contains("Story Points: is locked"), "{refused:?}");
    nothing_secret(&refused);
    assert!(refused.commands.iter().any(|one| one.id == "save"), "the form stays");
}

#[test]
fn a_new_issue_is_filled_in_from_createmeta_and_then_opened() {
    for cloud in [false, true] {
        let mut stage = Stage::new(cloud);
        stage.connect();
        let project = json!({ "key": "ABC", "name": "App" });
        if cloud {
            stage.answer("GET", "project/search", 200, &json!({ "isLast": true, "values": [project] }));
        } else {
            stage.answer("GET", "project", 200, &json!([project]));
        }
        let types = if cloud { "issueTypes" } else { "values" };
        let fields = if cloud { "fields" } else { "values" };
        stage.answer(
            "GET",
            "issue/createmeta/ABC/issuetypes",
            200,
            &json!({ "total": 1, types: [{ "id": "1", "name": "Bug" }] }),
        );
        stage.answer("GET", "issue/createmeta/ABC/issuetypes/1", 200, &json!({ "total": 5, fields: [
            { "fieldId": "issuetype", "required": true, "name": "Issue Type", "schema": { "type": "issuetype" } },
            { "fieldId": "summary", "required": true, "name": "Summary", "schema": { "type": "string", "system": "summary" } },
            { "fieldId": "description", "required": false, "name": "Description", "schema": { "type": "string", "system": "description" } },
            { "fieldId": "reporter", "required": true, "name": "Reporter", "schema": { "type": "user" } },
            { "fieldId": "customfield_9", "required": true, "name": "Team", "schema": { "type": "option" },
              "allowedValues": [{ "id": "5", "value": "Web" }] },
        ] }));
        let choose = stage.send(Some("create"), None, None);
        let types = stage.pick(&choose, "ABC  App");
        let form = stage.pick(&types, "Bug");
        assert!(form.fields.iter().any(|one| one.placeholder == "Reporter: Mei"), "{:?}", form.fields);
        stage.type_into(&form, "summary", "Crash");
        stage.type_into(&form, "description", "steps");
        assert!(stage.send(Some("save"), None, None).message.contains("Team"));
        stage.type_into(&form, "customfield_9", "Web");
        let asked = stage.send(Some("save"), None, None);
        assert!(asked.confirm.as_ref().unwrap().text.contains("Summary: Crash"));
        stage.answer("POST", "issue", 201, &json!({ "key": "ABC-9" }));
        stage.jira.answer("GET issue/ABC-9", 200, &issue("ABC-9", "To Do"));
        let made = stage.agree(&asked);
        assert!(made.rows[0].text.starts_with("ABC-9"), "{made:?}");
        assert!(made.lines.iter().any(|line| line.contains("created")), "{made:?}");
        let sent = stage.wrote();
        assert!(
            sent[0].contains(r#""project":{"key":"ABC"}"#) && sent[0].contains(r#""customfield_9":{"id":"5"}"#),
            "{sent:?}"
        );
        assert_eq!(sent[0].contains(r#""type":"doc""#), cloud);
        // 清單裡該有新的單：存著的不算數，回去就重查
        assert!(!stage.data.path().join(FILE).exists());
        stage.send(Some("back"), None, None);
        assert!(stage.jira.seen().iter().any(|one| one.contains("search")) && stage.data.path().join(FILE).exists());
    }
}

#[test]
fn the_current_sprint_and_saved_searches_are_in_the_list() {
    let mut stage = Stage::new(false);
    let shown = stage.connect();
    assert!(shown.filters.iter().all(|one| one.id != "sprint"), "no boards, no sprint");
    stage.jira.answer(
        "GET /rest/agile/1.0/board",
        200,
        &json!({ "isLast": true, "values": [{ "id": 7, "name": "Web", "type": "simple" }] }),
    );
    stage.tab = Tab::default();
    let shown = stage.send(None, None, None);
    assert!(shown.filters.iter().any(|one| one.id == "sprint"), "{:?}", shown.filters);
    stage.jira.answer(
        "GET /rest/agile/1.0/board/7/sprint",
        200,
        &json!({ "values": [{ "id": 42, "name": "S1", "state": "active" }] }),
    );
    stage.jira.seen();
    let sprint = stage.send(Some("sprint"), None, None);
    assert!(sprint.filters.iter().any(|one| one.id == "sprint" && one.checked));
    assert!(stage.jira.seen().iter().any(|one| one.contains("jql=sprint%20in%20%2842%29")));

    let found = stage.send(Some("submit"), None, Some("project = ABC"));
    assert!(found.commands.iter().any(|one| one.id == "save-search"));
    let item = stage.send(Some("save-search"), None, None).prompt.unwrap().item;
    let saved = stage.send(Some("typed"), Some(&item), Some("All of ABC"));
    assert!(saved.filters.iter().any(|one| one.id == "saved:0" && one.title == "All of ABC"));
    let run = stage.send(Some("saved:0"), None, None);
    assert!(run.filters.iter().any(|one| one.id == "saved:0" && one.checked));
    let which = stage.send(Some("forget-search"), None, None);
    let gone = stage.pick(&which, "All of ABC");
    assert!(gone.filters.iter().all(|one| one.id != "saved:0"));
}

#[test]
fn work_is_logged_issues_are_linked_and_watched() {
    for cloud in [false, true] {
        let (mut stage, _) = Stage::opened(cloud);
        let form = stage.send(Some("worklog"), None, None);
        stage.type_into(&form, "timeSpent", "1h");
        let asked = stage.send(Some("save"), None, None);
        stage.answer("POST", "issue/ABC-1/worklog", 201, &json!({ "id": "5" }));
        stage.answer("GET", "issue/ABC-1/worklog/5", 200, &json!({ "id": "5" }));
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        assert!(stage.wrote()[0].ends_with(r#"{"timeSpent":"1h"}"#));

        stage.answer(
            "GET",
            "issueLinkType",
            200,
            &json!({ "issueLinkTypes": [
            { "name": "Blocks", "inward": "is blocked by", "outward": "blocks" } ] }),
        );
        let kinds = stage.send(Some("link"), None, None);
        let form = stage.pick(&kinds, "blocks");
        stage.type_into(&form, "other", "abc-2");
        let asked = stage.send(Some("save"), None, None);
        assert_eq!(asked.confirm.as_ref().unwrap().text, "ABC-1 blocks ABC-2");
        stage.answer("POST", "issueLink", 201, &Value::Null);
        let mut now = issue("ABC-1", "To Do");
        now["fields"]["issuelinks"] = json!([{ "type": { "inward": "is blocked by", "outward": "blocks" },
            "outwardIssue": { "key": "ABC-2" } }]);
        stage.jira.answer("GET issue/ABC-1", 200, &now);
        let done = stage.agree(&asked);
        assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
        let sent = stage.wrote();
        assert!(sent[0].contains(r#""inwardIssue":{"key":"ABC-1"},"outwardIssue":{"key":"ABC-2"}"#), "{sent:?}");

        let asked = stage.send(Some("watch"), None, None);
        stage.answer("POST", "issue/ABC-1/watchers", 204, &Value::Null);
        now["fields"]["watches"] = json!({ "isWatching": true });
        stage.jira.answer("GET issue/ABC-1", 200, &now);
        let done = stage.agree(&asked);
        assert!(done.more.iter().any(|one| one.id == "unwatch"), "{done:?}");
        let who = if cloud { "\"a1\"" } else { "\"mei\"" };
        assert!(stage.wrote()[0].ends_with(who));
    }
}

#[test]
fn a_sprint_is_set_through_the_agile_api() {
    let (mut stage, _) = Stage::opened(true);
    stage.jira.answer("GET /rest/agile/1.0/board", 200, &json!({ "values": [{ "id": 7, "name": "Web" }] }));
    stage.jira.answer(
        "GET /rest/agile/1.0/board/7/sprint",
        200,
        &json!({ "values": [{ "id": 42, "name": "S1", "state": "active" }] }),
    );
    let choose = stage.send(None, Some("edit:customfield_2"), None);
    let asked = stage.pick(&choose, "S1");
    stage.jira.answer("POST /rest/agile/1.0/sprint/42/issue", 204, &Value::Null);
    let mut now = issue("ABC-1", "To Do");
    now["fields"]["customfield_2"] = json!([{ "id": 42, "name": "S1", "state": "active", "boardId": 7 }]);
    stage.jira.answer("GET issue/ABC-1", 200, &now);
    let done = stage.agree(&asked);
    assert!(done.lines.iter().any(|line| line.contains("updated")), "{done:?}");
    assert_eq!(stage.wrote(), [r#"POST /rest/agile/1.0/sprint/42/issue {"issues":["ABC-1"]}"#]);
    assert_eq!(row(&done, "edit:customfield_2").detail, "S1");
}

#[test]
fn odd_keys_are_not_sent_and_text_becomes_a_search() {
    let mut stage = Stage::new(false);
    stage.connect();
    stage.jira.answer("GET search", 400, &json!({ "errorMessages": ["Field 'x' does not exist"] }));
    let refused = stage.send(Some("submit"), None, Some("x = 1"));
    assert!(refused.lines.iter().any(|line| line.contains("does not exist")), "{:?}", refused.lines);
    stage.jira.seen();
    stage.send(Some("status"), Some("../myself"), None);
    stage.send(Some("assign-me"), Some("../myself"), None);
    assert_eq!(stage.jira.seen(), Vec::<String>::new());
    assert_eq!(query("login (page)"), "text ~ \"login page\" ORDER BY updated DESC");
    assert_eq!(query("status is not empty"), "status is not empty");
    assert_eq!(query("project = ABC"), "project = ABC");
}

fn searches(stage: &Stage) -> usize {
    stage.jira.seen().iter().filter(|one| one.starts_with("GET /rest/api/2/search")).count()
}

/// 存著的清單當作 `seconds` 秒前查的
fn aged(stage: &Stage, seconds: u64) {
    let file = stage.data.path().join(FILE);
    let mut all: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for one in all.as_array_mut().unwrap() {
        one["at"] = json!(now() - seconds);
    }
    fs::write(file, all.to_string()).unwrap();
}

#[test]
fn a_list_is_kept_for_ten_minutes_and_shown_at_once_after_a_restart() {
    let mut stage = Stage::new(false);
    stage.connect();
    stage.send(Some("reported"), None, None);
    assert_eq!(searches(&stage), 1);
    let back = stage.send(Some("mine"), None, None);
    assert_eq!(
        (row(&back, "ABC-1").detail.as_str(), back.summary.as_str(), searches(&stage)),
        ("To Do", "just now", 0)
    );
    stage.send(Some("refresh"), None, None);
    assert_eq!(searches(&stage), 1, "refresh always asks");

    stage.tab = Tab::default();
    assert_eq!(row(&stage.send(None, None, None), "ABC-1").detail, "To Do");
    assert_eq!(searches(&stage), 0);

    // 太舊的先給舊的，同時重查
    aged(&stage, 900);
    stage.jira.answer("GET search", 200, &json!({ "total": 1, "issues": [issue("ABC-1", "Done")] }));
    stage.tab = Tab::default();
    let first = stage.tab.handle(&ask(stage.data.path(), None, None, None));
    assert_eq!(
        (row(&first, "ABC-1").detail.as_str(), first.summary.as_str(), first.pending),
        ("To Do", "15 min ago", true)
    );
    let fresh = stage.send(None, None, None);
    assert_eq!(
        (row(&fresh, "ABC-1").detail.as_str(), fresh.summary.as_str(), searches(&stage)),
        ("Done", "just now", 1)
    );
}

#[test]
fn a_refresh_that_fails_keeps_the_list_and_says_why() {
    let mut stage = Stage::new(false);
    stage.connect();
    aged(&stage, 7300);
    stage.jira.answer("GET search", 500, &json!({ "errorMessages": ["down for maintenance"] }));
    stage.tab = Tab::default();
    for _ in 0..2 {
        let shown = stage.send(None, None, None);
        assert_eq!((row(&shown, "ABC-1").detail.as_str(), shown.summary.as_str()), ("To Do", "2 h ago"));
        assert!(shown.lines.iter().any(|one| one.contains("down for maintenance")), "{:?}", shown.lines);
    }
    assert_eq!(searches(&stage), 1, "not asked again right away");
}

#[test]
fn what_was_changed_here_is_in_the_kept_lists_and_the_other_ones_are_asked_again() {
    let mut stage = Stage::new(false);
    stage.connect();
    stage.send(Some("reported"), None, None);
    stage.send(None, Some("ABC-1"), None);
    stage.jira.seen();
    let asked = stage.send(Some("assign-me"), None, None);
    stage.answer("PUT", "issue/ABC-1/assignee", 204, &Value::Null);
    let mut now = issue("ABC-1", "To Do");
    now["fields"]["assignee"] = json!({ "name": "mei", "displayName": "Mei" });
    stage.jira.answer("GET issue/ABC-1", 200, &now);
    stage.agree(&asked);
    let back = stage.send(Some("back"), None, None);
    assert!(row(&back, "ABC-1").text.ends_with("Medium · Mei"));
    assert_eq!(searches(&stage), 0);
    // 「交給我的」現在多了一張，只有網站知道：先給舊的，同時重查
    stage.jira.answer("GET search", 200, &json!({ "total": 2, "issues": [issue("ABC-2", "To Do"), now] }));
    let first = stage.tab.handle(&ask(stage.data.path(), Some("mine"), None, None));
    assert!(row(&first, "ABC-1").text.ends_with("Medium · Mei") && first.pending && first.summary == "just now");
    assert_eq!(row(&stage.send(None, None, None), "ABC-2").detail, "To Do");
    assert_eq!(searches(&stage), 1);
}

#[test]
fn disconnecting_deletes_the_kept_lists_even_while_one_is_on_its_way() {
    let mut stage = Stage::new(false);
    stage.connect();
    let file = stage.data.path().join(FILE);
    assert!(file.exists());
    for _ in 0..10 {
        stage.tab.handle(&ask(stage.data.path(), Some("refresh"), None, None));
        stage.tab.handle(&ask(stage.data.path(), Some("disconnect"), None, None));
        sleep(Duration::from_millis(40));
        assert!(!file.exists());
        stage.connect();
    }
}

/// 畫面上的字都有中文：直接寫在 `tr("…")`、`button(request, …, "…")` 裡的，語系檔裡都要找得到
#[test]
fn what_is_written_on_the_tab_is_translated() {
    let view = include_str!("view.rs");
    let after = |start: &str| -> Vec<String> {
        let found = view.split(start).skip(1).map(str::trim_start).filter_map(|rest| rest.strip_prefix('"'));
        found.filter_map(|rest| rest.split_once('"')).map(|(text, _)| text.to_owned()).collect()
    };
    let titles = view.split("button(request, \"").skip(1).filter_map(|rest| {
        let (_, title) = rest.split_once("\", \"")?;
        Some(title.split_once('"')?.0.to_owned())
    });
    let all: Vec<String> = after("request.tr(").into_iter().chain(titles).collect();
    assert!(all.len() > 50, "{}", all.len());
    for (name, locale) in
        [("zh-Hant", include_str!("../locales/zh-Hant.toml")), ("zh-Hans", include_str!("../locales/zh-Hans.toml"))]
    {
        let missing: Vec<_> = all.iter().filter(|text| !locale.contains(&format!("\n\"{text}\" = "))).collect();
        assert!(missing.is_empty(), "{name}: {missing:?}");
    }
}
