//! 右側欄分頁：自己的在上面，上層資料夾的一層一層列在下面。

use std::fs;
use std::path::{Path, PathBuf};

use am_plugin_sdk::{Action, Browse, Choose, Confirm, Field, Request, Response, Row};
use serde::{Deserialize, Serialize};

use crate::address::short;
use crate::say::{Say, folder};
use crate::store::{Bookmark, Store};

/// 新增或編輯中的內容；`id` 是正在改的那一個。一個請求一個行程，所以記在檔案裡
#[derive(Debug, Default, Serialize, Deserialize)]
struct Form {
    id: Option<String>,
    title: String,
    address: String,
}

struct Tab<'a> {
    request: &'a Request,
    say: &'a Say,
    store: Store<'a>,
    directory: &'a Path,
}

fn button(id: &str, title: String) -> Action {
    Action { id: id.to_owned(), title, ..Action::default() }
}

fn icon(id: &str, title: String, name: &str) -> Action {
    Action { icon: name.to_owned(), ..button(id, title) }
}

impl Tab<'_> {
    fn form_file(&self) -> PathBuf {
        self.request.data.join("form.json")
    }

    fn form(&self) -> Option<Form> {
        serde_json::from_slice(&fs::read(self.form_file()).ok()?).ok()
    }

    /// `None` 是關掉表單
    fn keep(&self, form: Option<&Form>) -> Result<(), String> {
        let done = match form {
            Some(form) => fs::write(self.form_file(), serde_json::to_vec(form).unwrap_or_default()),
            None => match fs::remove_file(self.form_file()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        };
        done.map_err(|error| self.say.with("Could not save the bookmarks: {error}", &[("error", &error.to_string())]))
    }

    /// 表單關掉之後才到的輸入沒有地方放，不是錯誤
    fn fill(&self, field: &str) -> Result<(), String> {
        let Some(mut form) = self.form() else {
            return Ok(());
        };
        let input = self.request.input.clone().unwrap_or_default();
        if field == "title" {
            form.title = input;
        } else {
            form.address = input;
        }
        self.keep(Some(&form))
    }

    fn save(&self) -> Result<(), String> {
        let Some(form) = self.form() else {
            return Ok(());
        };
        match &form.id {
            Some(id) => self.store.edit(id, Some(&form.title), Some(&form.address))?,
            None => self.store.add(self.directory, &form.title, &form.address)?,
        };
        self.keep(None)
    }

    /// 做一個動作；要主程式做的事寫進 `out`
    fn act(&self, out: &mut Response) -> Result<(), String> {
        let item = self.request.item.as_deref().unwrap_or_default();
        let input = self.request.input.as_deref().unwrap_or_default();
        let get = || self.store.get(item);
        let browse = |external| get().map(|one| Some(Browse { address: one.address, external }));
        match self.request.action.as_deref() {
            None if item.is_empty() => {}
            None | Some("open") => out.browse = browse(false)?,
            Some("browser") => out.browse = browse(true)?,
            Some("copy") => out.copy = Some(get()?.address),
            Some("new") => self.keep(Some(&Form::default()))?,
            Some("edit") => {
                let Bookmark { id, title, address, .. } = get()?;
                self.keep(Some(&Form { id: Some(id), title, address }))?;
            }
            Some("cancel") => self.keep(None)?,
            // 欄位裡按 Enter 也是儲存；最後打的字先收下
            Some("submit:title") => {
                self.fill("title")?;
                self.save()?;
            }
            Some("submit:address") => {
                self.fill("address")?;
                self.save()?;
            }
            Some("save") => self.save()?,
            Some("set:title") => self.fill("title")?,
            Some("set:address") => self.fill("address")?,
            Some("move") => {
                let one = get()?;
                out.choose = Some(Choose {
                    title: self.say.with("Move “{title}” to", &[("title", &one.title)]),
                    folders: Some(one.directory.display().to_string()),
                    action: "move-to".to_owned(),
                    item: one.id,
                    ..Choose::default()
                });
            }
            Some("move-to") => {
                let moved = self.store.relocate(item, Path::new(input))?;
                out.message = self.say.with("Moved to {folder}", &[("folder", &folder(&moved.directory))]);
            }
            Some("remove") => {
                let one = get()?;
                let values = [("title", one.title.as_str()), ("folder", &folder(&one.directory))];
                out.confirm = Some(Confirm {
                    title: self.say.tr("Remove bookmark"),
                    text: self.say.with("“{title}” will be removed from {folder} and the folders inside it.", &values),
                    label: self.say.tr("Remove"),
                    action: "confirm-remove".to_owned(),
                    item: one.id,
                    ..Confirm::default()
                });
            }
            Some("confirm-remove") => self.store.remove(item)?,
            Some(action) => return Err(self.say.with("Unknown action: {action}", &[("action", action)])),
        }
        Ok(())
    }

    fn row(&self, one: Bookmark, depth: u32) -> Row {
        let mut menu = vec![
            button("open", self.say.tr("Open")),
            button("browser", self.say.tr("Open in browser")),
            button("copy", self.say.tr("Copy address")),
            button("edit", self.say.tr("Edit…")),
            button("move", self.say.tr("Move to…")),
            button("remove", self.say.tr("Remove…")),
        ];
        if !self.request.webview {
            // 沒有內建網頁時「打開」就是用瀏覽器
            menu.retain(|action| action.id != "browser");
        }
        let detail = short(&one.address);
        Row {
            refer: format!("bookmark:{}", one.id),
            detail: if detail == one.title { String::new() } else { detail.to_owned() },
            id: one.id,
            text: one.title,
            depth,
            icon: "bookmark".to_owned(),
            // 編輯、移除只在右鍵選單：側欄最窄時按鈕多了，名稱會被擠成一欄
            buttons: vec![icon("browser", self.say.tr("Open in browser"), "external")],
            menu,
            ..Row::default()
        }
    }

    fn show(&self, out: &mut Response) -> Result<(), String> {
        if let Some(form) = self.form() {
            let field = |id: &str, label: &str, value: String| Field {
                id: id.to_owned(),
                label: self.say.tr(label),
                value,
                ..Field::default()
            };
            out.fields = vec![
                Field { placeholder: "localhost:5173".to_owned(), ..field("address", "Address", form.address) },
                Field {
                    optional: true,
                    placeholder: self.say.tr("The address if empty"),
                    ..field("title", "Name", form.title)
                },
            ];
            let save = if form.id.is_some() { "Save" } else { "Add" };
            out.commands = vec![button("save", self.say.tr(save)), button("cancel", self.say.tr("Cancel"))];
            return Ok(());
        }
        let here = fs::canonicalize(self.directory).ok();
        for (place, found) in self.store.levels(&self.request.levels)? {
            let own = Some(&place) == here.as_ref();
            if !own {
                out.rows.push(Row {
                    text: self.say.with("From {folder}", &[("folder", &folder(&place))]),
                    tone: "muted".to_owned(),
                    strong: true,
                    ..Row::default()
                });
            }
            out.rows.extend(found.into_iter().map(|one| self.row(one, u32::from(!own))));
        }
        let new = || self.say.tr("New bookmark");
        if out.rows.is_empty() {
            out.footer = vec![button("new", new())];
            out.lines =
                vec![self.say.tr("No bookmarks yet. Press + to add one; folders inside this one will see it too.")];
        } else {
            out.lines = vec![self.say.with("Bookmarks for {folder}", &[("folder", &folder(self.directory))])];
        }
        out.corner = vec![icon("new", new(), "plus")];
        out.menu = vec![button("new", self.say.tr("New bookmark…"))];
        Ok(())
    }
}

pub fn answer(request: &Request, say: &Say) -> Response {
    let Some(directory) = request.directory.as_deref() else {
        return Response { message: say.tr("No folder is selected"), ..Response::default() };
    };
    let tab = Tab { request, say, store: Store::new(&request.data, say), directory };
    let mut out = Response::default();
    if let Err(problem) = tab.act(&mut out) {
        out.message = problem;
    }
    if let Err(problem) = tab.show(&mut out) {
        out.message = problem;
    }
    out
}
