//! 把狀態畫成分頁：連線表單、清單，或一張單的每個欄位。

use am_plugin_sdk::{Action, Choice, Choose, Field, Request, Response, Row};

use crate::account::clean;
use crate::api::{Found, Problem};
use crate::issue::{Detail, Move, Related, Stage, Summary};
use crate::tab::{PRESETS, State, Told};

/// 欄位的值超過這麼長（或有好幾行）就自己一張卡片
const LONG: usize = 40;
/// 一張卡片最多多少字
const BODY: usize = 6000;

fn action(id: &str, title: String, icon: &str) -> Action {
    Action { id: id.to_owned(), title, icon: icon.to_owned(), ..Action::default() }
}

fn explain(request: &Request, problem: &Problem) -> String {
    match problem {
        Problem::Denied => request.tr("Jira refused the sign-in or you may not see this. Check the token"),
        Problem::Missing => request.tr("Jira has no such issue, or you may not see it"),
        Problem::Said(reason) => request.tr("Jira: {reason}").replace("{reason}", reason),
        Problem::Network(reason) => request
            .tr("Could not reach Jira. Check the address and that this extension may use the network: {reason}")
            .replace("{reason}", reason),
        Problem::Unclear => request.tr("The answer does not look like Jira. Check the address"),
    }
}

/// 要說的話，與是不是警告
fn told(request: &Request, told: &Told) -> (String, bool) {
    match told {
        Told::Failed(problem) => (explain(request, problem), true),
        Told::Moved(key, status) => {
            (request.tr("{key} is now “{status}”").replace("{key}", key).replace("{status}", status), false)
        }
        Told::Unsure(key) => {
            (request.tr("The connection broke after sending. Check the status of {key}").replace("{key}", key), true)
        }
        Told::Needs(names) => (needs(request, names), true),
        Told::NoMove => (request.tr("The status of this issue cannot be changed that way now"), true),
        Told::Unwritten(reason) => (request.tr("Could not save: {reason}").replace("{reason}", reason), true),
    }
}

fn needs(request: &Request, names: &[String]) -> String {
    let text = request.tr("Needs {fields} as well, so change it on the website");
    text.replace("{fields}", &names.join(", "))
}

fn form(request: &Request, state: &State, response: &mut Response) {
    let field = |id: &str, title: &str, value: &str| Field {
        id: id.to_owned(),
        placeholder: request.tr(title),
        value: value.to_owned(),
        ..Field::default()
    };
    let note = |text: &str| Field { placeholder: request.tr(text), note: true, ..Field::default() };
    response.fields = vec![
        field("site", "Address, for example example.atlassian.net", &state.draft.site),
        field(
            "email",
            "Email (Jira Cloud); leave empty for a personal access token of your own server",
            &state.draft.email,
        ),
        field("token", "API token or personal access token", ""),
        note(
            "The token is saved unencrypted in this extension's own folder; only your account on this Mac can read it.",
        ),
    ];
    if clean(&state.draft.site).starts_with("http://") {
        response.lines.push(request.tr("This address is not encrypted: others on the network can read the token"));
    }
    response.commands = vec![action("connect", request.tr("Connect"), "")];
}

const fn tone(stage: Stage) -> &'static str {
    match stage {
        Stage::Waiting => "",
        Stage::Doing => "accent",
        Stage::Done => "success",
    }
}

fn issue(request: &Request, one: &Summary, depth: u32) -> Row {
    Row {
        id: one.key.clone(),
        text: format!("{}  {}", one.key, one.title),
        detail: one.status.clone(),
        tone: tone(one.stage).to_owned(),
        depth,
        menu: vec![action("status", request.tr("Change status…"), "")],
        ..Row::default()
    }
}

fn heading(text: String) -> Row {
    Row { text, strong: true, ..Row::default() }
}

fn list(request: &Request, state: &State, here: Option<&str>, response: &mut Response) {
    response.filters = PRESETS
        .iter()
        .map(|(id, title, _)| Action { checked: *id == state.preset, ..action(id, request.tr(title), "") })
        .collect();
    if let Some(key) = here {
        let text = request.tr("This branch: {key}").replace("{key}", key);
        response.rows.push(Row { id: key.to_owned(), text, strong: true, ..Row::default() });
    }
    if state.preset.is_empty() {
        response.lines.push(state.jql.clone());
    }
    match &state.list.found {
        Some(Ok(Found { issues, more })) => {
            if issues.is_empty() {
                response.lines.push(request.tr("No issues"));
            }
            if *more {
                let text = request.tr("Only the first {count} are listed; narrow the search to see others");
                response.lines.push(text.replace("{count}", &issues.len().to_string()));
            }
            response.rows.extend(issues.iter().map(|one| issue(request, one, 0)));
        }
        Some(Err(problem)) => response.lines.push(explain(request, problem)),
        None => {}
    }
}

fn card(request: &Request, label: String, detail: String, body: &str) -> Row {
    let cut = body.char_indices().nth(BODY).map(|(at, _)| at);
    Row {
        card: true,
        label,
        detail,
        body: cut.map_or(body, |at| &body[..at]).to_owned(),
        status: cut.map(|_| request.tr("Only the beginning is shown")).unwrap_or_default(),
        ..Row::default()
    }
}

fn family(request: &Request, title: &str, all: &[Related], rows: &mut Vec<Row>) {
    if all.is_empty() {
        return;
    }
    rows.push(heading(request.tr(title)));
    rows.extend(all.iter().map(|one| {
        let row = issue(request, &one.issue, 1);
        let how = if one.how.is_empty() { String::new() } else { format!("{}: ", one.how) };
        Row { text: format!("{how}{}", row.text), ..row }
    }));
}

fn detail(request: &Request, one: &Detail) -> Vec<Row> {
    let mut rows = Vec::new();
    let status = &one.summary;
    rows.push(Row {
        id: status.key.clone(),
        text: request.tr("Status"),
        detail: status.status.clone(),
        tone: tone(status.stage).to_owned(),
        menu: vec![action("status", request.tr("Change status…"), "")],
        ..Row::default()
    });
    let long = |value: &str| value.contains('\n') || value.chars().count() > LONG;
    let (cards, short): (Vec<_>, Vec<_>) = one.fields.iter().partition(|line| long(&line.value));
    rows.extend(short.into_iter().map(|line| Row {
        text: line.name.clone(),
        detail: line.value.clone(),
        ..Row::default()
    }));
    if !one.description.is_empty() {
        rows.push(card(request, request.tr("Description"), String::new(), &one.description));
    }
    rows.extend(cards.into_iter().map(|line| card(request, line.name.clone(), String::new(), &line.value)));
    family(request, "Parent", one.parent.as_slice(), &mut rows);
    family(request, "Child issues", &one.children, &mut rows);
    family(request, "Linked issues", &one.links, &mut rows);
    if !one.comments.is_empty() {
        let title = request.tr("Comments ({count})").replace("{count}", &one.said.to_string());
        rows.push(heading(title));
        rows.extend(one.comments.iter().map(|said| card(request, said.author.clone(), said.at.clone(), &said.body)));
        if one.said > one.comments.len() {
            let text = request.tr("The website has more comments than are listed here");
            rows.push(Row { text, tone: "muted".to_owned(), ..Row::default() });
        }
    }
    rows
}

fn choose(request: &Request, key: &str, moves: &[Move]) -> Choose {
    let option = |one: &Move| Choice {
        id: one.id.clone(),
        text: if one.to.is_empty() { one.name.clone() } else { one.to.clone() },
        detail: if one.needs.is_empty() { one.name.clone() } else { needs(request, &one.needs) },
    };
    Choose {
        title: request.tr("Change the status of {key} to").replace("{key}", key),
        options: moves.iter().map(option).collect(),
        action: "move".to_owned(),
        item: key.to_owned(),
        ..Choose::default()
    }
}

pub fn draw(request: &Request, state: &mut State, here: Option<&str>) -> Response {
    let mut response = Response { pending: state.busy(), ..Response::default() };
    if let Some((text, warning)) = state.told.take().map(|one| told(request, &one)) {
        if warning {
            response.message = text;
        } else {
            response.lines.push(text);
        }
    }
    if let Some((key, moves)) = state.choosing.take() {
        response.choose = Some(choose(request, &key, &moves));
    }
    let Some(account) = &state.account else {
        form(request, state, &mut response);
        if state.busy() {
            response.lines.push(request.tr("Connecting…"));
        }
        return response;
    };
    if !account.encrypted() {
        response.lines.push(request.tr("This address is not encrypted: others on the network can read the token"));
    }
    response.placeholder = request.tr("Issue key, text or JQL");
    response.corner = vec![action("refresh", request.tr("Refresh"), "refresh")];
    response.more = vec![action("disconnect", request.tr("Disconnect and delete the token"), "")];
    if let Some(key) = &state.key {
        response.corner.insert(0, action("back", request.tr("Back to the list"), "undo"));
        response.commands = vec![action("status", request.tr("Change status…"), "")];
        match &state.detail.found {
            Some(Ok(one)) => {
                response.rows = vec![heading(format!("{key}  {}", one.summary.title))];
                response.rows.push(Row { text: account.browse(key), tone: "muted".to_owned(), ..Row::default() });
                response.rows.extend(detail(request, one));
            }
            Some(Err(problem)) => response.lines.push(format!("{key}: {}", explain(request, problem))),
            None => {}
        }
    } else {
        list(request, state, here, &mut response);
    }
    if state.busy() {
        response.lines.push(request.tr("Loading…"));
    }
    response
}
