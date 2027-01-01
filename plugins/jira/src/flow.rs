//! 一件事要好幾步的：先問網站有哪些可以挑，挑完或填完才到確認。

use std::path::Path;

use serde_json::{Value, json};

use crate::api::{Client, Outcome, Person, Problem};
use crate::meta::{Control, Input, Kind, Meta, current, meta, settable};
use crate::state::{Asking, Board, FormKind, Note, Opened, Opt, Pick, Purpose, Saved, State};
use crate::store::{self, BOARD, SAVED};
use crate::tab::Tab;
use crate::write::{Changed, Editing, Write};

/// 讀一張單與它能改哪些欄位
pub fn opened(client: &Client, key: &str) -> Outcome<Opened> {
    let detail = client.issue(key)?;
    let (metas, locked) = match client.editmeta(key) {
        Ok(all) => {
            let all = all.as_object().into_iter().flatten();
            (all.filter(|(_, one)| settable(one)).map(|(id, one)| meta(id, one)).collect(), None)
        }
        Err(problem) => (Vec::new(), Some(problem)),
    };
    Ok(Opened { detail, metas, locked })
}

/// 這次寫入是不是那張表單的
pub fn wrote(form: &FormKind, write: &Write) -> bool {
    match (form, write) {
        (FormKind::Edit { key }, Write::Set { key: other, .. } | Write::Labels { key: other, .. }) => key == other,
        (FormKind::Comment { id, .. }, Write::Comment { edit: Some(edit), .. }) => *id == edit.id,
        (FormKind::Move { key, .. }, Write::Move { key: other, .. }) => key == other,
        (FormKind::Worklog { key }, Write::Worklog { key: other, .. }) => key == other,
        (FormKind::Link { key, .. }, Write::Link { key: other, .. }) => key == other,
        (FormKind::Create { .. }, Write::Create { .. }) => true,
        _ => false,
    }
}

fn simple(id: &str, name: &str, kind: Kind, required: bool) -> Control {
    let meta = Meta { id: id.to_owned(), name: name.to_owned(), kind, required, has_default: false, points: false };
    Control::new(meta, Input::Text(String::new()))
}

fn people_options(all: Vec<Person>, me: Option<&Person>, clear: bool, project_search: bool) -> Vec<Opt> {
    let mut options = Vec::new();
    if let Some(me) = me.filter(|one| !one.id.is_empty()) {
        options.push(Opt::new("Me", me.name.clone(), Pick::Person(Some(me.clone()))));
    }
    if clear {
        options.push(Opt::new("Nobody", "", Pick::Person(None)));
    }
    let others = all.into_iter().filter(|one| me.is_none_or(|me| me.id != one.id));
    options.extend(others.map(|one| Opt::new(one.name.clone(), "", Pick::Person(Some(one)))));
    if project_search {
        options.push(Opt::new("Search for someone else…", "", Pick::SearchPeople));
    }
    options
}

impl Tab {
    pub fn choose_status(&self, key: &str) {
        let key = key.to_owned();
        let asked = key.clone();
        self.act_once(
            move |client| client.moves(&asked),
            move |state, found| match found {
                Ok(all) if all.is_empty() => state.told.push(Note::NoMove),
                Ok(all) => {
                    let options = all
                        .into_iter()
                        .map(|one| {
                            let text = if one.to.is_empty() { one.name.clone() } else { one.to.clone() };
                            Opt::new(text, one.name.clone(), Pick::Move(Box::new(one)))
                        })
                        .collect();
                    state.pick(Purpose::Move(key), options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    /// 挑人：先列可以指派的前幾個，找不到再打字找
    pub fn choose_person(&self, purpose: Purpose, text: &str) {
        let state = self.state();
        let (key, project, clear) = match &purpose {
            Purpose::Assign(key) => (key.clone(), String::new(), true),
            Purpose::Field { key, .. } => (key.clone(), String::new(), true),
            Purpose::Control(id) => match state.form.as_ref() {
                Some(form) => {
                    let project = match &form.kind {
                        FormKind::Create { project, .. } => project.clone(),
                        _ => String::new(),
                    };
                    let required = form.controls.iter().any(|one| one.meta.id == *id && one.meta.required);
                    (form.kind.key().unwrap_or_default().to_owned(), project, !required)
                }
                None => return,
            },
            _ => return,
        };
        let known = state.me.clone();
        drop(state);
        let text = text.to_owned();
        self.act_once(
            move |client| {
                let me = known.or_else(|| client.me().ok());
                (client.people(&key, &project, &text), me)
            },
            move |state, (found, me)| {
                state.me.clone_from(&me);
                match found {
                    Ok(all) => {
                        let options = people_options(all, me.as_ref(), clear, true);
                        state.pick(purpose, options);
                    }
                    Err(problem) => state.told.push(Note::Failed(problem)),
                }
            },
        );
    }

    pub fn assign_me(&self, key: &str) {
        let known = self.state().me.clone();
        let key = key.to_owned();
        self.act_once(
            move |client| known.map_or_else(|| client.me(), Ok),
            move |state, found| match found {
                Ok(me) if !me.id.is_empty() => {
                    state.me = Some(me.clone());
                    state.confirm(Write::Assign { key, who: Some(me) });
                }
                Ok(_) => state.told.push(Note::Failed(Problem::Unclear)),
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    pub fn comment(&self, key: &str) {
        let mut state = self.state();
        let text = state.draft_of(key).1.trim().to_owned();
        if text.is_empty() {
            state.told.push(Note::Say("Write the comment in the box above first"));
            return;
        }
        state.confirm(Write::Comment { key: key.to_owned(), text, edit: None, lossy: false });
    }

    /// 改自己的留言：Cloud 要讀 ADF 才知道存回去會不會弄丟格式
    pub fn edit_comment(&self, key: &str, id: &str) {
        let (key, id) = (key.to_owned(), id.to_owned());
        let (asked_key, asked) = (key.clone(), id.clone());
        self.act_once(
            move |client| {
                let path = format!("issue/{}/comment/{}", crate::api::plain(&asked_key)?, crate::api::plain(&asked)?);
                let found = client.get(crate::api::Base::Write, &path, &[])?;
                Ok::<_, Problem>(found)
            },
            move |state, found: Outcome<Value>| {
                if state.key.as_deref() != Some(&key) {
                    return;
                }
                match found {
                    Ok(comment) => {
                        let body = comment.get("body").cloned().unwrap_or_default();
                        let lossy = body.is_object() && !crate::adf::is_plain(&body);
                        let visibility = comment.get("visibility").cloned().unwrap_or_default();
                        let mut control = simple("comment", "Comment", Kind::Long, true);
                        control.input = current(&control.meta, &body);
                        state.open_form(FormKind::Comment { key, id, visibility }, vec![control], lossy);
                    }
                    Err(problem) => state.told.push(Note::Failed(problem)),
                }
            },
        );
    }

    pub fn delete_comment(&self, key: &str, id: &str) {
        let mut state = self.state();
        let Some(said) = state.opened(key).and_then(|one| one.detail.comments.iter().find(|said| said.id == id)) else {
            return;
        };
        let excerpt: String = said.body.chars().take(300).collect();
        state.confirm(Write::Delete { key: key.to_owned(), id: id.to_owned(), excerpt });
    }

    /// 點了欄位：挑得出來的直接挑，其他的打開一格的表單
    pub fn edit(&self, id: &str) {
        let state = self.state();
        let Some(key) = state.key.clone() else {
            return;
        };
        if id == "status" {
            drop(state);
            self.choose_status(&key);
            return;
        }
        let Some(opened) = state.opened(&key) else {
            return;
        };
        let Some(found) = opened.metas.iter().find(|one| one.id == id).cloned() else {
            return;
        };
        let (raw, project, cloud) =
            (opened.detail.raw.get(id).cloned().unwrap_or_default(), opened.detail.project.clone(), state.cloud);
        drop(state);
        let purpose = Purpose::Field { key: key.clone(), id: id.to_owned() };
        match &found.kind {
            Kind::One(choices) => {
                let mut options: Vec<Opt> =
                    choices.iter().map(|one| Opt::new(one.label.clone(), "", Pick::Value(Some(one.clone())))).collect();
                if !found.required {
                    options.push(Opt::new("Clear", "", Pick::Value(None)));
                }
                self.state().pick(purpose, options);
            }
            Kind::User => self.choose_person(purpose, ""),
            Kind::Sprint => self.choose_sprint(&key, &project),
            Kind::Unsupported(_) => self.state().told.push(Note::Needs(vec![found.name])),
            Kind::Long if cloud => self.edit_long(&key, found),
            _ => {
                let input = current(&found, &raw);
                let control = Control::new(found, input);
                self.state().open_form(FormKind::Edit { key }, vec![control], false);
            }
        }
    }

    fn edit_long(&self, key: &str, found: Meta) {
        let (key, id) = (key.to_owned(), found.id.clone());
        let asked = key.clone();
        self.act_once(
            move |client| client.field(&asked, &id),
            move |state, raw| {
                if state.key.as_deref() != Some(&key) {
                    return;
                }
                match raw {
                    Ok(raw) => {
                        let lossy = raw.is_object() && !crate::adf::is_plain(&raw);
                        let control = Control::new(found.clone(), current(&found, &raw));
                        state.open_form(FormKind::Edit { key }, vec![control], lossy);
                    }
                    Err(problem) => state.told.push(Note::Failed(problem)),
                }
            },
        );
    }

    fn choose_sprint(&self, key: &str, project: &str) {
        let (key, project) = (key.to_owned(), project.to_owned());
        self.act_once(
            move |client| client.sprints_of(&project),
            move |state, found| match found {
                Ok(all) => {
                    let mut options: Vec<Opt> = all
                        .into_iter()
                        .map(|(id, name, when)| Opt::new(name.clone(), when, Pick::Sprint(Some((id, name)))))
                        .collect();
                    options.push(Opt::new("Backlog (no sprint)", "", Pick::Sprint(None)));
                    state.pick(Purpose::Sprint(key), options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    /// 打字進表單或留言框；`true` 是認得這一格
    pub fn typed(&self, field: &str, text: &str) -> bool {
        let mut state = self.state();
        let Some((head, id)) = field.split_once(':') else {
            return false;
        };
        let (kind, number) = head.split_at(1.min(head.len()));
        let number: u64 = number.parse().unwrap_or_default();
        if kind == "c" {
            if let Some(draft) = state.drafts.get_mut(id)
                && draft.0 == number
            {
                text.clone_into(&mut draft.1);
            }
            return false;
        }
        let Some(form) = state.form.as_mut().filter(|form| form.number == number) else {
            return false;
        };
        let Some(control) = form.controls.iter_mut().find(|one| one.meta.id == id) else {
            return false;
        };
        control.input = Input::Text(text.to_owned());
        true
    }

    /// 表單裡要挑的欄位按了「選…」
    pub fn pick_for(&self, id: &str) {
        let mut state = self.state();
        let Some(control) = state.form.as_ref().and_then(|form| form.controls.iter().find(|one| one.meta.id == id))
        else {
            return;
        };
        let chosen = match &control.input {
            Input::Picked(all) => all.clone(),
            Input::Text(_) => Vec::new(),
        };
        let purpose = Purpose::Control(id.to_owned());
        match &control.meta.kind {
            Kind::One(choices) | Kind::Many(choices) => {
                let mut options: Vec<Opt> = choices
                    .iter()
                    .map(|one| {
                        let mark = if chosen.contains(one) { "✓" } else { "" };
                        Opt::new(one.label.clone(), mark, Pick::Value(Some(one.clone())))
                    })
                    .collect();
                if !control.meta.required {
                    options.push(Opt::new("Clear", "", Pick::Value(None)));
                }
                state.pick(purpose, options);
            }
            Kind::User | Kind::Users => {
                drop(state);
                self.choose_person(purpose, "");
            }
            _ => {}
        }
    }

    /// 清單挑好了
    pub fn picked(&self, data: &Path, token: &str, index: &str) {
        let mut state = self.state();
        let Some(picker) = state.picker.take_if(|one| token.parse() == Ok(one.token)) else {
            return;
        };
        let Some(pick) = index.parse::<usize>().ok().and_then(|at| picker.options.get(at)).map(|one| one.pick.clone())
        else {
            return;
        };
        let cloud = state.cloud;
        match (picker.purpose, pick) {
            (Purpose::Move(key), Pick::Move(chosen)) => {
                drop(state);
                self.start_move(&key, *chosen);
            }
            (purpose, Pick::SearchPeople) => state.prompt(Asking::People(purpose)),
            (Purpose::Assign(key), Pick::Person(who)) => state.confirm(Write::Assign { key, who }),
            (Purpose::Field { key, id }, Pick::Person(who)) => {
                let name = field_name(&state, &key, &id);
                let reference = |who: &Person| {
                    let by = if cloud { "accountId" } else { "name" };
                    json!({ by: who.id })
                };
                let value = who.as_ref().map_or(Value::Null, reference);
                let shown = who.map(|one| one.name).unwrap_or_default();
                state.confirm(Write::Set { key, changed: Changed { id, name, value, shown }, lossy: false });
            }
            (Purpose::Field { key, id }, Pick::Value(choice)) => {
                let name = field_name(&state, &key, &id);
                let shown = choice.as_ref().map(|one| one.label.clone()).unwrap_or_default();
                let value = choice.map_or(Value::Null, |one| one.value);
                state.confirm(Write::Set { key, changed: Changed { id, name, value, shown }, lossy: false });
            }
            (Purpose::Control(id), pick) => control_picked(&mut state, cloud, &id, pick),
            (Purpose::Sprint(key), Pick::Sprint(sprint)) => state.confirm(Write::Sprint { key, sprint }),
            (Purpose::Project, Pick::Project(project)) => {
                drop(state);
                self.choose_type(&project);
            }
            (Purpose::Project, Pick::SearchProjects) => state.prompt(Asking::Projects),
            (Purpose::IssueType(project), Pick::IssueType(kind, name)) => {
                drop(state);
                self.new_form(&project, &kind, &name);
            }
            (Purpose::Board, Pick::SearchBoards) => state.prompt(Asking::Boards),
            (Purpose::Board, Pick::Board(board)) => {
                drop(state);
                self.sprint_of(board, data);
            }
            (Purpose::Relation(key), Pick::Relation(kind, phrase, outward)) => {
                let control = simple("other", "Issue key", Kind::Text, true);
                state.open_form(FormKind::Link { key, kind, phrase, outward }, vec![control], false);
            }
            (Purpose::Forget, Pick::Saved(at)) => {
                let mut all: Vec<Saved> = store::load(data, SAVED);
                if at < all.len() {
                    all.remove(at);
                    if let Err(error) = store::save(data, SAVED, &all) {
                        state.told.push(Note::Unwritten(error.to_string()));
                    }
                }
                if state.preset.starts_with("saved:") {
                    state.preset.clear();
                }
            }
            _ => {}
        }
    }

    /// 打字的對話框填好了
    pub fn answered(&self, data: &Path, token: &str, text: &str) {
        let mut state = self.state();
        let Some(prompting) = state.prompting.take_if(|one| token.parse() == Ok(one.token)) else {
            return;
        };
        drop(state);
        match prompting.asking {
            Asking::People(purpose) => self.choose_person(purpose, text),
            Asking::Projects => self.choose_project(None, text),
            Asking::Boards => self.choose_board(text),
            Asking::SaveName => self.save_search(data, text),
        }
    }

    /// 要一起填欄位的狀態先填；不用的直接確認
    fn start_move(&self, key: &str, chosen: crate::issue::Move) {
        let to = if chosen.to.is_empty() { chosen.name.clone() } else { chosen.to.clone() };
        if chosen.needs.is_empty() {
            self.state().confirm(Write::Move { key: key.to_owned(), id: chosen.id, to, fields: Vec::new() });
            return;
        }
        let controls: Vec<Control> = chosen.needs.iter().map(|(id, one)| Control::empty(meta(id, one))).collect();
        let cannot: Vec<String> = controls
            .iter()
            .filter(|one| matches!(one.meta.kind, Kind::Unsupported(_) | Kind::Sprint))
            .map(|one| one.meta.name.clone())
            .collect();
        if !cannot.is_empty() {
            self.state().told.push(Note::Needs(cannot));
            return;
        }
        // 表單畫在那張單上面
        if self.state().key.as_deref() != Some(key) {
            self.open(key);
        }
        self.state().open_form(FormKind::Move { key: key.to_owned(), id: chosen.id, to }, controls, false);
    }

    /// 表單按了儲存：查過填的字，再請使用者確認
    pub fn save(&self) {
        let mut state = self.state();
        let Some(form) = &state.form else {
            return;
        };
        let (cloud, kind, lossy) = (state.cloud, form.kind.clone(), form.lossy);
        let mut changed = Vec::new();
        for control in &form.controls {
            // 開單時沒填的就不送，讓網站用它的預設
            if matches!(kind, FormKind::Create { .. }) && control.is_empty() && !control.meta.required {
                continue;
            }
            match control.encode(cloud) {
                Ok(value) => changed.push(Changed {
                    id: control.meta.id.clone(),
                    name: control.meta.name.clone(),
                    value,
                    shown: control.shown(),
                }),
                Err(bad) => {
                    let why = match bad {
                        crate::meta::Bad::Number => "must be a number",
                        crate::meta::Bad::Date => "must be a date like 2027-01-31",
                        crate::meta::Bad::Required => "cannot be empty",
                        crate::meta::Bad::Unsupported => "cannot be filled in here",
                    };
                    let name = control.meta.name.clone();
                    state.told.push(Note::Bad(name, why));
                    return;
                }
            }
        }
        let text_of = |id: &str| {
            let found = form.controls.iter().find(|one| one.meta.id == id);
            found.map(Control::shown).unwrap_or_default()
        };
        let write = match kind {
            FormKind::Comment { key, id, visibility } => {
                let edit = Some(Editing { id, visibility });
                Write::Comment { key, text: text_of("comment"), edit, lossy }
            }
            FormKind::Worklog { key } => {
                Write::Worklog { key, time: text_of("timeSpent"), comment: text_of("comment") }
            }
            FormKind::Link { key, kind, phrase, outward } => {
                let Some(other) = crate::branch::exact(&text_of("other")) else {
                    state.told.push(Note::Say("That does not look like an issue key"));
                    return;
                };
                Write::Link { key, other, kind, phrase, outward }
            }
            FormKind::Move { key, id, to } => Write::Move { key, id, to, fields: changed },
            FormKind::Create { project, kind, name } => {
                // 專案與類型不在表單裡
                let fixed = |id: &str, value: Value, shown: &str| Changed {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    value,
                    shown: shown.to_owned(),
                };
                changed.insert(0, fixed("issuetype", json!({ "id": kind }), &name));
                changed.insert(0, fixed("project", json!({ "key": project }), &project));
                Write::Create { project, kind: name, fields: changed }
            }
            FormKind::Edit { key } => {
                let Some(one) = changed.into_iter().next() else {
                    return;
                };
                let raw = state.opened(&key).and_then(|opened| opened.detail.raw.get(&one.id).cloned());
                let raw = raw.unwrap_or_default();
                if one.id == "labels" {
                    let before: Vec<String> =
                        raw.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                    let after = crate::meta::labels(&text_of("labels"));
                    let add: Vec<String> = after.iter().filter(|one| !before.contains(one)).cloned().collect();
                    let remove: Vec<String> = before.iter().filter(|one| !after.contains(one)).cloned().collect();
                    if add.is_empty() && remove.is_empty() {
                        state.told.push(Note::Say("Nothing changed"));
                        return;
                    }
                    Write::Labels { key, name: one.name, add, remove }
                } else {
                    // Cloud 的多行欄位讀回來是另一種樣子，比不出來
                    let control = &form.controls[0];
                    let long_cloud = cloud && control.meta.kind == Kind::Long;
                    if !long_cloud && current(&control.meta, &raw) == control.input {
                        state.told.push(Note::Say("Nothing changed"));
                        return;
                    }
                    Write::Set { key, changed: one, lossy }
                }
            }
        };
        state.confirm(write);
    }

    pub fn create(&self, branch: Option<String>) {
        let project = branch.and_then(|key| key.split_once('-').map(|(one, _)| one.to_owned()));
        self.choose_project(project, "");
    }

    pub fn choose_project(&self, here: Option<String>, text: &str) {
        let text = text.to_owned();
        self.act_once(
            move |client| client.projects(&text),
            move |state, found| match found {
                Ok((mut all, more)) => {
                    // 目前分支的專案排最前面
                    all.sort_by_key(|(key, _)| Some(key) != here.as_ref());
                    let mut options: Vec<Opt> = all
                        .into_iter()
                        .map(|(key, name)| Opt::new(format!("{key}  {name}"), "", Pick::Project(key)))
                        .collect();
                    if more {
                        options.push(Opt::new("Search for another project…", "", Pick::SearchProjects));
                    }
                    state.leave();
                    state.pick(Purpose::Project, options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    fn choose_type(&self, project: &str) {
        let project = project.to_owned();
        let asked = project.clone();
        self.act_once(
            move |client| client.issue_types(&asked),
            move |state, found| match found {
                Ok(all) => {
                    let options = all
                        .into_iter()
                        .map(|(id, name)| Opt::new(name.clone(), "", Pick::IssueType(id, name)))
                        .collect();
                    state.pick(Purpose::IssueType(project), options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    fn new_form(&self, project: &str, kind: &str, name: &str) {
        let (project, kind, name) = (project.to_owned(), kind.to_owned(), name.to_owned());
        let (asked_project, asked) = (project.clone(), kind.clone());
        let known = self.state().me.clone();
        self.act_once(
            move |client| {
                let found = client.create_fields(&asked_project, &asked);
                (found, client.cloud(), known.or_else(|| client.me().ok()))
            },
            move |state, (found, cloud, me)| {
                (state.cloud, state.me) = (cloud, me.clone());
                let all = match found {
                    Ok(all) => all,
                    Err(problem) => {
                        state.told.push(Note::Failed(problem));
                        return;
                    }
                };
                let mut controls: Vec<Control> = Vec::new();
                for (id, one) in &all {
                    let found = meta(id, one);
                    let wanted =
                        matches!(id.as_str(), "summary" | "description") || (found.required && !found.has_default);
                    if !wanted || matches!(id.as_str(), "project" | "issuetype") {
                        continue;
                    }
                    let mut control = Control::empty(found);
                    if id == "reporter"
                        && let Some(me) = &me
                    {
                        let by = if cloud { "accountId" } else { "name" };
                        let value = json!({ by: me.id });
                        control.input = Input::Picked(vec![crate::meta::Choice { label: me.name.clone(), value }]);
                    }
                    controls.push(control);
                }
                // 摘要與描述在最前面
                controls.sort_by_key(|one| match one.meta.id.as_str() {
                    "summary" => 0,
                    "description" => 1,
                    _ => 2,
                });
                state.leave();
                state.key = None;
                state.open_form(FormKind::Create { project, kind, name }, controls, false);
            },
        );
    }

    pub fn worklog(&self, key: &str) {
        let controls = vec![
            simple("timeSpent", "Time spent, for example 1h 30m", Kind::Text, true),
            simple("comment", "What was done (optional)", Kind::Long, false),
        ];
        self.state().open_form(FormKind::Worklog { key: key.to_owned() }, controls, false);
    }

    pub fn link(&self, key: &str) {
        let key = key.to_owned();
        self.act_once(
            |client| client.link_types(),
            move |state, found| match found {
                Ok(all) => {
                    let mut options = Vec::new();
                    for (kind, outward, inward) in all {
                        let pick = |phrase: &str, out| Pick::Relation(kind.clone(), phrase.to_owned(), out);
                        options.push(Opt::new(outward.clone(), kind.clone(), pick(&outward, true)));
                        if inward != outward {
                            options.push(Opt::new(inward.clone(), kind.clone(), pick(&inward, false)));
                        }
                    }
                    state.pick(Purpose::Relation(key), options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    pub fn current_sprint(&self, data: &Path) {
        let board: Board = store::load(data, BOARD);
        if !board.id.is_empty() {
            self.sprint_of(board, data);
            return;
        }
        let only = match &self.state().boards.found {
            Some(Ok((all, false))) if all.len() == 1 => all.first().cloned(),
            _ => None,
        };
        match only {
            Some(board) => self.sprint_of(board, data),
            None => self.choose_board(""),
        }
    }

    pub fn choose_board(&self, text: &str) {
        let text = text.to_owned();
        self.act_once(
            move |client| client.boards(&text),
            |state, found| match found {
                Ok((all, more)) => {
                    let mut options: Vec<Opt> = all
                        .into_iter()
                        .map(|(id, name)| Opt::new(name.clone(), "", Pick::Board(Board { id, name })))
                        .collect();
                    if more {
                        options.push(Opt::new("Search for another board…", "", Pick::SearchBoards));
                    }
                    state.pick(Purpose::Board, options);
                }
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    /// 列出看板進行中的 sprint；問得到才記住這個看板（看板式的會被拒絕）
    fn sprint_of(&self, board: Board, data: &Path) {
        let data = data.to_path_buf();
        self.act_once(
            move |client| {
                let found = client.sprints(&board.id, "active")?;
                let unsaved = store::save(&data, BOARD, &board).err().map(|error| error.to_string());
                let ids: Vec<String> = found.into_iter().map(|one| one.0).collect();
                let jql = (!ids.is_empty())
                    .then(|| format!("sprint in ({}) ORDER BY priority DESC, updated DESC", ids.join(", ")));
                Ok::<_, Problem>((jql, unsaved))
            },
            |state, found| match found.map(|(jql, unsaved)| {
                state.told.extend(unsaved.map(Note::Unwritten));
                jql
            }) {
                Ok(Some(jql)) => {
                    (state.preset, state.jql, state.key) = ("sprint".to_owned(), jql, None);
                    state.leave();
                    state.list.clear();
                    state.search_wanted = true;
                }
                Ok(None) => state.told.push(Note::Say("That board has no sprint in progress")),
                Err(problem) => state.told.push(Note::Failed(problem)),
            },
        );
    }

    pub fn forget_search(&self, data: &Path) {
        let all: Vec<Saved> = store::load(data, SAVED);
        let options =
            all.into_iter().enumerate().map(|(at, one)| Opt::new(one.name, one.jql, Pick::Saved(at))).collect();
        self.state().pick(Purpose::Forget, options);
    }
}

fn field_name(state: &State, key: &str, id: &str) -> String {
    let found = state.opened(key).and_then(|one| one.metas.iter().find(|meta| meta.id == id));
    found.map_or_else(|| id.to_owned(), |one| one.name.clone())
}

fn control_picked(state: &mut State, cloud: bool, id: &str, pick: Pick) {
    let Some(control) = state.form.as_mut().and_then(|form| form.controls.iter_mut().find(|one| one.meta.id == id))
    else {
        return;
    };
    let choice = match pick {
        Pick::Value(choice) => choice,
        Pick::Person(who) => who.map(|who| {
            let by = if cloud { "accountId" } else { "name" };
            crate::meta::Choice { label: who.name, value: json!({ by: who.id }) }
        }),
        _ => return,
    };
    let many = matches!(control.meta.kind, Kind::Many(_) | Kind::Users);
    let mut all = match &control.input {
        Input::Picked(all) if many => all.clone(),
        _ => Vec::new(),
    };
    match choice {
        // 可以挑好幾個的：挑已經選的就是拿掉
        Some(choice) if all.contains(&choice) => all.retain(|one| *one != choice),
        Some(choice) => all.push(choice),
        None => all.clear(),
    }
    control.input = Input::Picked(all);
}
