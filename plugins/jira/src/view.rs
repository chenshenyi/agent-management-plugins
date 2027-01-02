//! 把狀態畫成分頁：連線表單、清單、一張單，或填到一半的表單。常用的動作直接露出，少用的收進「⋯」。

use am_plugin_sdk::{Action, Choice, Choose, Confirm, Field, FieldKind, Prompt, Request, Response, Row};

use crate::account::{Account, clean};
use crate::api::{Found, Person, Problem};
use crate::issue::{Related, Said, Stage, Summary, identities};
use crate::listing::now;
use crate::meta::{self, Control, Input, Kind, Meta, ids};
use crate::state::{Asking, Form, FormKind, Note, Opened, Opt, PRESETS, Pick, Purpose, Saved, State};
use crate::write::{Told, Write};

/// 欄位的值超過這麼長（或有好幾行）就自己一張卡片
const LONG: usize = 40;
/// 一張卡片最多多少字
const BODY: usize = 6000;
/// 直接改的欄位裡，這些沒有值也列出來（才填得了）
const COMMON: [&str; 5] = ["assignee", "priority", "labels", "duedate", "parent"];
/// 排在前面的順序
const ORDER: [&str; 7] = ["assignee", "priority", "labels", "duedate", "parent", "components", "fixVersions"];

fn action(id: &str, title: String, icon: &str) -> Action {
    Action { id: id.to_owned(), title, icon: icon.to_owned(), ..Action::default() }
}

fn button(request: &Request, id: &str, title: &str) -> Action {
    action(id, request.tr(title), "")
}

fn fill(text: &str, pairs: &[(&str, &str)]) -> String {
    pairs.iter().fold(text.to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

fn explain(request: &Request, problem: &Problem) -> String {
    match problem {
        Problem::Denied => request.tr("Jira refused the sign-in or you may not see this. Check the token"),
        Problem::Missing => request.tr("Jira has no such issue, or you may not see it"),
        Problem::Said(reason) => fill(&request.tr("Jira: {reason}"), &[("reason", reason)]),
        Problem::Network(reason) => fill(
            &request
                .tr("Could not reach Jira. Check the address and that this extension may use the network: {reason}"),
            &[("reason", reason)],
        ),
        Problem::Unclear => request.tr("The answer does not look like Jira. Check the address"),
    }
}

/// 要說的話，與是不是警告
fn note(request: &Request, note: &Note) -> (String, bool) {
    let keyed = |text: &str, key: &str| fill(&request.tr(text), &[("key", key)]);
    match note {
        Note::Failed(problem) | Note::Wrote(Told::Failed(problem)) => (explain(request, problem), true),
        Note::Wrote(Told::Moved(key, status)) => {
            (fill(&request.tr("{key} is now “{status}”"), &[("key", key), ("status", status)]), false)
        }
        Note::Wrote(Told::Done(key)) => (keyed("{key} was updated", key), false),
        Note::Wrote(Told::Created(key)) => (keyed("{key} was created", key), false),
        Note::Wrote(Told::Unsure(key)) if key.is_empty() => {
            let text = "The connection broke after sending. Check on the website whether the issue was created";
            (request.tr(text), true)
        }
        Note::Wrote(Told::Unsure(key)) => {
            (keyed("The connection broke after sending. Check {key} before doing it again", key), true)
        }
        Note::Wrote(Told::Differs(key)) => (keyed("Sent, but {key} does not show what was sent. Check it", key), true),
        Note::Wrote(Told::Unread(key)) => (keyed("Sent, but {key} could not be read back", key), true),
        Note::Wrote(Told::NoMove) | Note::NoMove => {
            (request.tr("The status of this issue cannot be changed that way now"), true)
        }
        Note::Needs(names) => {
            let text = request.tr("{fields} cannot be filled in here; use the website");
            (fill(&text, &[("fields", &names.join(", "))]), true)
        }
        Note::Unwritten(reason) => (fill(&request.tr("Could not save: {reason}"), &[("reason", reason)]), true),
        Note::Say(text) => (request.tr(text), true),
        Note::Bad(name, why) => (format!("{name}: {}", request.tr(why)), true),
    }
}

/// 確認框：標題、要送的內容、警告
fn describe(request: &Request, write: &Write) -> (String, String, String) {
    let tr = |text: &str| request.tr(text);
    let keyed = |text: &str, key: &str| fill(&request.tr(text), &[("key", key)]);
    let or_empty = |text: &str| if text.is_empty() { tr("(empty)") } else { text.to_owned() };
    let lines = |all: &[crate::write::Changed]| {
        all.iter().map(|one| format!("{}: {}", one.name, or_empty(&one.shown))).collect::<Vec<_>>().join("\n")
    };
    let lossy = |on: bool| {
        if on {
            tr("This has formatting, mentions or images that plain text cannot keep; saving removes them")
        } else {
            String::new()
        }
    };
    match write {
        Write::Move { key, to, fields, .. } => {
            let mut text = fill(&tr("Change the status of {key} to “{status}”"), &[("key", key), ("status", to)]);
            if !fields.is_empty() {
                text = format!("{text}\n\n{}", lines(fields));
            }
            (tr("Change status"), text, String::new())
        }
        Write::Assign { key, who: Some(who) } => {
            (tr("Assign"), fill(&tr("Assign {key} to {name}"), &[("key", key), ("name", &who.name)]), String::new())
        }
        Write::Assign { key, who: None } => (tr("Assign"), keyed("Remove the assignee of {key}", key), String::new()),
        Write::Comment { key, text, edit, lossy: on } => {
            let title = if edit.is_some() { "Edit your comment on {key}" } else { "Comment on {key}" };
            (tr("Comment"), format!("{}\n\n{text}", keyed(title, key)), lossy(*on))
        }
        Write::Delete { key, excerpt, .. } => (
            tr("Delete comment"),
            format!("{}\n\n{excerpt}", keyed("Delete your comment on {key}", key)),
            tr("This cannot be undone"),
        ),
        Write::Set { key, changed, lossy: on } => {
            let text = format!("{}\n\n{}", keyed("Change {key}", key), lines(std::slice::from_ref(changed)));
            (tr("Save"), text, lossy(*on))
        }
        Write::Labels { key, name, add, remove } => {
            let mut text = keyed("Change {key}", key);
            if !add.is_empty() {
                text = format!("{text}\n\n{name} + {}", add.join(", "));
            }
            if !remove.is_empty() {
                text = format!("{text}\n\n{name} − {}", remove.join(", "));
            }
            (tr("Save"), text, String::new())
        }
        Write::Sprint { key, sprint } => {
            let text = match sprint {
                Some((_, name)) => fill(&tr("Move {key} to {name}"), &[("key", key), ("name", name)]),
                None => keyed("Move {key} to the backlog", key),
            };
            (tr("Save"), text, String::new())
        }
        Write::Create { project, kind, fields } => {
            let head = fill(&tr("Create a {type} in {project}"), &[("type", kind), ("project", project)]);
            let rest: Vec<_> =
                fields.iter().filter(|one| !matches!(one.id.as_str(), "project" | "issuetype")).cloned().collect();
            (tr("Create issue"), format!("{head}\n\n{}", lines(&rest)), String::new())
        }
        Write::Worklog { key, time, comment } => {
            let text = fill(&tr("Log {time} on {key}"), &[("time", time), ("key", key)]);
            (tr("Log work"), format!("{text}\n\n{comment}").trim_end().to_owned(), String::new())
        }
        Write::Link { key, other, phrase, .. } => (tr("Link issues"), format!("{key} {phrase} {other}"), String::new()),
        Write::Watch { key, on } => {
            let text = if *on { "Start watching {key}" } else { "Stop watching {key}" };
            (tr("Watch"), keyed(text, key), String::new())
        }
    }
}

fn choose(request: &Request, purpose: &Purpose, token: u64, options: &[Opt]) -> Choose {
    let title = match purpose {
        Purpose::Move(key) => fill(&request.tr("Change the status of {key} to"), &[("key", key)]),
        Purpose::Assign(key) => fill(&request.tr("Assign {key} to"), &[("key", key)]),
        Purpose::Field { .. } | Purpose::Control(_) => request.tr("Choose a value"),
        Purpose::Project => request.tr("Project of the new issue"),
        Purpose::IssueType(_) => request.tr("Type of the new issue"),
        Purpose::Board => request.tr("Board whose current sprint to list"),
        Purpose::Sprint(key) => fill(&request.tr("Move {key} to"), &[("key", key)]),
        Purpose::Relation(key) => fill(&request.tr("How is {key} linked?"), &[("key", key)]),
        Purpose::Forget => request.tr("Delete which saved search?"),
    };
    let option = |(at, one): (usize, &Opt)| {
        // 固定的字才翻；人名、狀態名照網站的
        let fixed = matches!(
            one.pick,
            Pick::SearchPeople
                | Pick::SearchProjects
                | Pick::SearchBoards
                | Pick::Person(None)
                | Pick::Value(None)
                | Pick::Sprint(None)
        ) || matches!(&one.pick, Pick::Person(Some(_)) if one.text == "Me");
        let text = if fixed { request.tr(&one.text) } else { one.text.clone() };
        Choice { id: at.to_string(), text, detail: one.detail.clone() }
    };
    Choose {
        title,
        options: options.iter().enumerate().map(option).collect(),
        action: "picked".to_owned(),
        item: token.to_string(),
        ..Choose::default()
    }
}

fn prompt(request: &Request, asking: &Asking, token: u64) -> Prompt {
    let title = match asking {
        Asking::People(_) => "Name or email to search for",
        Asking::Projects => "Project name or key to search for",
        Asking::Boards => "Board name to search for",
        Asking::SaveName => "Name for this search",
    };
    Prompt { title: request.tr(title), value: String::new(), action: "typed".to_owned(), item: token.to_string() }
}

fn label(text: String) -> Field {
    Field { placeholder: text, note: true, ..Field::default() }
}

fn connect(request: &Request, state: &State, response: &mut Response) {
    let field = |id: &str, title: &str, example: &str| Field {
        id: id.to_owned(),
        label: request.tr(title),
        placeholder: example.to_owned(),
        ..Field::default()
    };
    response.fields = vec![
        Field { value: state.draft.site.clone(), ..field("site", "Address", "example.atlassian.net") },
        // 信箱與 token 不放回回答裡
        Field {
            optional: true,
            ..field("email", "Email", &request.tr("Only for Jira Cloud; leave it empty for your own server"))
        },
        field("token", "API token or personal access token", ""),
        label(request.tr(
            "The token is saved unencrypted in this extension's own folder; only your account on this Mac can read it.",
        )),
    ];
    if clean(&state.draft.site).starts_with("http://") {
        response.lines.push(request.tr("This address is not encrypted: others on the network can read the token"));
    }
    response.commands = vec![button(request, "connect", "Connect")];
}

const fn tone(stage: Stage) -> &'static str {
    match stage {
        Stage::Waiting => "",
        Stage::Doing => "accent",
        Stage::Done => "success",
    }
}

fn row_menu(request: &Request) -> Vec<Action> {
    vec![
        button(request, "status", "Change status…"),
        button(request, "assign-me", "Assign to me"),
        button(request, "assign", "Assign…"),
        button(request, "reply", "Comment"),
    ]
}

/// 清單上的一張單：第二行是優先度與負責人
fn listed(request: &Request, one: &Summary, depth: u32) -> Row {
    let mut text = format!("{}  {}", one.key, one.title);
    let who = if one.assignee.is_empty() { request.tr("Unassigned") } else { one.assignee.clone() };
    let below: Vec<&str> = [one.priority.as_str(), who.as_str()].into_iter().filter(|one| !one.is_empty()).collect();
    if depth == 0 {
        text = format!("{text}\n{}", below.join(" · "));
    }
    Row {
        id: one.key.clone(),
        text,
        detail: one.status.clone(),
        detail_tone: tone(one.stage).to_owned(),
        depth,
        menu: row_menu(request),
        ..Row::default()
    }
}

/// 看到的是多久以前的
fn ago(request: &Request, seconds: u64) -> String {
    let (text, count) = match seconds {
        ..60 => return request.tr("just now"),
        60..3600 => ("{count} min ago", seconds / 60),
        3600..86400 => ("{count} h ago", seconds / 3600),
        _ => ("{count} d ago", seconds / 86400),
    };
    fill(&request.tr(text), &[("count", &count.to_string())])
}

fn heading(text: String) -> Row {
    Row { text, strong: true, ..Row::default() }
}

fn muted(text: String) -> Row {
    Row { text, tone: "muted".to_owned(), ..Row::default() }
}

fn list(request: &Request, state: &State, here: Option<&str>, saved: &[Saved], response: &mut Response) {
    let chip = |id: &str, title: String, section: &str| Action {
        checked: id == state.preset,
        section: section.to_owned(),
        ..action(id, title, "")
    };
    response.filters = PRESETS.iter().map(|(id, title, _)| chip(id, request.tr(title), "")).collect();
    let boards = matches!(&state.boards.found, Some(Ok((all, _))) if !all.is_empty());
    if boards {
        response.filters.push(chip("sprint", request.tr("Current sprint"), ""));
        response.more.push(button(request, "board", "Choose another board…"));
    }
    response
        .filters
        .extend(saved.iter().enumerate().map(|(at, one)| chip(&format!("saved:{at}"), one.name.clone(), "saved")));
    if !saved.is_empty() {
        response.more.push(button(request, "forget-search", "Delete a saved search…"));
    }
    response.commands = vec![button(request, "create", "New issue")];
    if state.preset.is_empty() && !state.jql.is_empty() {
        response.commands.push(button(request, "save-search", "Save this search"));
        response.lines.push(state.jql.clone());
    }
    if let Some(key) = here {
        let text = fill(&request.tr("This branch: {key}"), &[("key", key)]);
        response.rows.push(Row { id: key.to_owned(), text, strong: true, ..Row::default() });
    }
    if let Some(problem) = &state.list.trouble {
        response.lines.push(explain(request, problem));
    }
    match state.list.found() {
        Some(Ok(Found { issues, more })) => {
            response.summary = ago(request, now().saturating_sub(state.list.seen));
            if issues.is_empty() {
                response.lines.push(request.tr("No issues"));
            }
            if *more {
                let text = request.tr("Only the first {count} are listed; narrow the search to see others");
                response.lines.push(fill(&text, &[("count", &issues.len().to_string())]));
            }
            response.rows.extend(issues.iter().map(|one| listed(request, one, 0)));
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
        let row = listed(request, &one.issue, 1);
        let how = if one.how.is_empty() { String::new() } else { format!("{}: ", one.how) };
        Row { text: format!("{how}{}", row.text), ..row }
    }));
}

fn long(value: &str) -> bool {
    value.contains('\n') || value.chars().count() > LONG
}

fn story_points(meta: &Meta) -> bool {
    meta.points || meta.name.to_lowercase().contains("story point")
}

/// 點了就能改的欄位：順序與現在的值。沒有值的只列常用的
fn editable(opened: &Opened) -> Vec<(&Meta, String)> {
    let detail = &opened.detail;
    let value = |meta: &Meta| match meta.id.as_str() {
        "description" => detail.description.clone(),
        "parent" => detail.parent.as_ref().map(|one| one.issue.key.clone()).unwrap_or_default(),
        id => detail.fields.iter().find(|one| one.id == id).map(|one| one.value.clone()).unwrap_or_default(),
    };
    let place = |meta: &Meta| {
        let sprint = meta.kind == Kind::Sprint;
        ORDER.iter().position(|one| *one == meta.id).unwrap_or_else(|| {
            if sprint {
                4
            } else if story_points(meta) {
                5
            } else {
                ORDER.len()
            }
        })
    };
    let mut all: Vec<(&Meta, String)> = opened
        .metas
        .iter()
        .filter(|one| !matches!(one.kind, Kind::Unsupported(_)) && one.id != "summary")
        .map(|one| (one, value(one)))
        .filter(|(meta, value)| {
            !value.is_empty()
                || COMMON.contains(&meta.id.as_str())
                || meta.id == "description"
                || meta.kind == Kind::Sprint
                || story_points(meta)
        })
        .collect();
    all.sort_by_key(|(meta, _)| (place(meta), meta.name.to_lowercase()));
    all
}

fn comment_card(request: &Request, said: &Said, me: Option<&Person>) -> Row {
    let mut row = card(request, said.author.clone(), said.at.clone(), &said.body);
    row.id.clone_from(&said.id);
    if me.is_some_and(|me| said.author_ids.contains(&me.id)) {
        row.buttons = vec![button(request, "edit-comment", "Edit"), button(request, "delete-comment", "Delete")];
    }
    row
}

fn detail(request: &Request, opened: &Opened, me: Option<&Person>) -> Vec<Row> {
    let one = &opened.detail;
    let status = &one.summary;
    let mut rows = vec![Row {
        id: "edit:status".to_owned(),
        text: request.tr("Status"),
        detail: status.status.clone(),
        detail_tone: tone(status.stage).to_owned(),
        ..Row::default()
    }];
    let can = editable(opened);
    let not_set = request.tr("Not set");
    let mut cards = Vec::new();
    let mut click = Vec::new();
    for (meta, value) in &can {
        let id = format!("edit:{}", meta.id);
        let name = if meta.id == "description" { request.tr("Description") } else { meta.name.clone() };
        if meta.kind == Kind::Long || long(value) {
            let body = if value.is_empty() { &not_set } else { value };
            let mut made = card(request, name, String::new(), body);
            made.id = id;
            made.buttons = vec![button(request, "edit", "Edit")];
            cards.push(made);
        } else {
            let detail = if value.is_empty() { not_set.clone() } else { value.clone() };
            click.push(Row { id, text: name, detail, ..Row::default() });
        }
    }
    if !click.is_empty() {
        rows.push(heading(request.tr("Click a field to change it")));
        rows.extend(click);
    }
    let done = |id: &str| can.iter().any(|(meta, _)| meta.id == id);
    let rest: Vec<_> = one.fields.iter().filter(|line| !done(&line.id)).collect();
    let (wide, short): (Vec<_>, Vec<_>) = rest.into_iter().partition(|line| long(&line.value));
    if !short.is_empty() {
        rows.push(heading(request.tr("Other fields")));
    }
    rows.extend(short.into_iter().map(|line| Row {
        text: line.name.clone(),
        detail: line.value.clone(),
        ..Row::default()
    }));
    if !one.description.is_empty() && !done("description") {
        rows.push(card(request, request.tr("Description"), String::new(), &one.description));
    }
    rows.extend(cards);
    rows.extend(wide.into_iter().map(|line| card(request, line.name.clone(), String::new(), &line.value)));
    family(request, "Parent", one.parent.as_slice(), &mut rows);
    family(request, "Child issues", &one.children, &mut rows);
    family(request, "Linked issues", &one.links, &mut rows);
    if !one.comments.is_empty() {
        let title = fill(&request.tr("Comments ({count})"), &[("count", &one.said.to_string())]);
        rows.push(heading(title));
        rows.extend(one.comments.iter().map(|said| comment_card(request, said, me)));
        if one.said > one.comments.len() {
            rows.push(muted(request.tr("The website has more comments than are listed here")));
        }
    }
    rows
}

/// 從選項裡挑的欄位；只能選一個又可以不填的，最前面多一個「沒有設」
fn pick(request: &Request, field: Field, all: &[meta::Choice], control: &Control) -> Field {
    let names = ids(all);
    let chosen = match &control.input {
        Input::Picked(chosen) => chosen.as_slice(),
        Input::Text(_) => &[],
    };
    let value: Vec<&str> =
        all.iter().zip(&names).filter(|(one, _)| chosen.contains(one)).map(|(_, id)| id.as_str()).collect();
    let none = (field.kind == FieldKind::Choice && field.optional)
        .then(|| Choice { text: request.tr("Not set"), ..Choice::default() });
    let named =
        all.iter().zip(&names).map(|(one, id)| Choice { id: id.clone(), text: one.label.clone(), ..Choice::default() });
    Field {
        // 認不得的字（舊版的 App 打的）留著給人改
        value: if value.is_empty() { field.value } else { value.join(",") },
        options: none.into_iter().chain(named).collect(),
        ..field
    }
}

/// 填到一半的表單畫在最上面
fn form(request: &Request, form: &Form, response: &mut Response) {
    let number = form.number;
    let title = match &form.kind {
        FormKind::Edit { key } => fill(&request.tr("Change {key}"), &[("key", key)]),
        FormKind::Comment { key, .. } => fill(&request.tr("Edit your comment on {key}"), &[("key", key)]),
        FormKind::Move { key, to, .. } => {
            fill(&request.tr("Change the status of {key} to “{status}”"), &[("key", key), ("status", to)])
        }
        FormKind::Create { project, name, .. } => {
            fill(&request.tr("Create a {type} in {project}"), &[("type", name), ("project", project)])
        }
        FormKind::Worklog { key } => fill(&request.tr("Log work on {key}"), &[("key", key)]),
        FormKind::Link { key, phrase, .. } => format!("{key} {phrase} …"),
    };
    response.fields.push(label(title));
    if form.lossy {
        response.fields.push(label(
            request.tr("This has formatting, mentions or images that plain text cannot keep; saving removes them"),
        ));
    }
    for control in &form.controls {
        let meta = &control.meta;
        // 表單裡固定的那幾格名字是英文原文
        let own = matches!(form.kind, FormKind::Worklog { .. } | FormKind::Link { .. } | FormKind::Comment { .. });
        let name = if own { request.tr(&meta.name) } else { meta.name.clone() };
        let id = format!("f{number}:{}", meta.id);
        let field = |kind: FieldKind, example: &str| Field {
            id: id.clone(),
            kind,
            label: name.clone(),
            optional: !meta.required && meta.id != "summary",
            placeholder: example.to_owned(),
            value: match &control.input {
                Input::Text(one) => one.clone(),
                Input::Picked(_) => String::new(),
            },
            ..Field::default()
        };
        response.fields.push(match &meta.kind {
            Kind::One(all) => pick(request, field(FieldKind::Choice, ""), all, control),
            Kind::Many(all) => pick(request, field(FieldKind::Choices, ""), all, control),
            Kind::User | Kind::Users => {
                let shown = control.shown();
                let shown = if shown.is_empty() { request.tr("Not set") } else { shown };
                Field {
                    id: id.clone(),
                    buttons: vec![button(request, &format!("pick:{}", meta.id), "Choose…")],
                    ..label(format!("{name}: {shown}"))
                }
            }
            Kind::Sprint | Kind::Unsupported(_) => {
                let text = request.tr("{fields} cannot be filled in here; use the website");
                label(fill(&text, &[("fields", &name)]))
            }
            Kind::Long => Field { multiline: true, tall: true, ..field(FieldKind::Text, "") },
            Kind::Date => field(FieldKind::Date, "YYYY-MM-DD"),
            Kind::DateTime => field(FieldKind::Text, "2027-01-31T13:00:00.000+0800"),
            Kind::Labels => field(FieldKind::Text, &request.tr("separated by spaces")),
            Kind::Parent => field(FieldKind::Text, &request.tr("Issue key; empty removes it")),
            Kind::Text if meta.id == "timeSpent" => field(FieldKind::Text, "1h 30m"),
            Kind::Text | Kind::Number => field(FieldKind::Text, ""),
        });
    }
    let send = match form.kind {
        FormKind::Create { .. } => "Create",
        FormKind::Worklog { .. } => "Log work",
        FormKind::Link { .. } => "Link issues",
        _ => "Save",
    };
    response.commands = vec![button(request, "save", send), button(request, "cancel", "Cancel")];
}

fn issue(request: &Request, state: &mut State, account: &Account, key: &str, response: &mut Response) {
    response.corner.insert(0, action("back", request.tr("Back to the list"), "undo"));
    let (number, draft) = state.draft_of(key).clone();
    let filling = state.form.as_ref().is_some_and(|one| one.kind.key() == Some(key));
    let me = state.me.clone();
    let opened = match &state.detail.found {
        Some(Ok(one)) => one,
        Some(Err(problem)) => {
            response.lines.push(format!("{key}: {}", explain(request, problem)));
            return;
        }
        None => return,
    };
    let assignee = opened.detail.raw.get("assignee").map(identities).unwrap_or_default();
    let mine = me.as_ref().is_some_and(|me| assignee.contains(&me.id));
    if let Some(filled) = state.form.as_ref().filter(|_| filling) {
        form(request, filled, response);
    } else {
        response.fields = vec![Field {
            id: format!("c{number}:{key}"),
            placeholder: request.tr("Write a comment"),
            value: draft,
            multiline: true,
            ..Field::default()
        }];
        response.commands = vec![button(request, "status", "Change status…")];
        if !mine {
            response.commands.push(button(request, "assign-me", "Assign to me"));
        }
        response.commands.extend([button(request, "assign", "Assign…"), button(request, "comment", "Comment")]);
    }
    let watch = if opened.detail.watching { ("unwatch", "Stop watching") } else { ("watch", "Watch") };
    response.more.splice(
        0..0,
        [
            button(request, "worklog", "Log work…"),
            button(request, "link", "Link an issue…"),
            button(request, watch.0, watch.1),
        ],
    );
    let editable_summary = opened.metas.iter().any(|one| one.id == "summary");
    let mut title = heading(format!("{key}  {}", opened.detail.summary.title));
    if editable_summary {
        title.id = "edit:summary".to_owned();
    }
    if let Some(problem) = &opened.locked {
        let text = request.tr("Could not find out what can be changed: {reason}");
        response.lines.push(fill(&text, &[("reason", &explain(request, problem))]));
    }
    response.rows = vec![title, muted(account.browse(key))];
    response.rows.extend(detail(request, opened, me.as_ref()));
}

pub fn draw(request: &Request, state: &mut State, here: Option<&str>, saved: &[Saved]) -> Response {
    let mut response = Response { pending: state.busy(), ..Response::default() };
    for (text, warning) in std::mem::take(&mut state.told).iter().map(|one| note(request, one)) {
        if warning {
            if !response.message.is_empty() {
                response.message.push('\n');
            }
            response.message.push_str(&text);
        } else {
            response.lines.push(text);
        }
    }
    if std::mem::take(&mut state.ask)
        && let Some((token, write)) = &state.pending
    {
        let (title, text, warning) = describe(request, write);
        response.confirm = Some(Confirm {
            // 有警告的都是會弄丟東西的
            safe: warning.is_empty(),
            title,
            text,
            warning,
            label: request.tr("Send"),
            action: "confirm".to_owned(),
            item: token.to_string(),
        });
    }
    if let Some(picker) = state.picker.as_mut().filter(|one| !one.shown) {
        picker.shown = true;
        response.choose = Some(choose(request, &picker.purpose, picker.token, &picker.options));
    }
    if let Some(prompting) = state.prompting.as_mut().filter(|one| !one.shown) {
        prompting.shown = true;
        response.prompt = Some(prompt(request, &prompting.asking, prompting.token));
    }
    let Some(account) = state.account.clone() else {
        connect(request, state, &mut response);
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
    response.more = vec![button(request, "disconnect", "Disconnect and delete the token")];
    let creating = state.form.as_ref().filter(|one| matches!(one.kind, FormKind::Create { .. }));
    if let Some(key) = state.key.clone() {
        issue(request, state, &account, &key, &mut response);
    } else if let Some(creating) = creating {
        form(request, creating, &mut response);
    } else {
        let more = std::mem::take(&mut response.more);
        list(request, state, here, saved, &mut response);
        response.more.extend(more);
    }
    if state.busy() {
        response.lines.push(request.tr("Loading…"));
    }
    response
}
