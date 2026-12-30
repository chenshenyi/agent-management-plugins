//! 接進主程式其他地方：`agent-management bookmark …`、`bookmark:<代號>` 的引用、網頁工具列的按鈕。

use std::path::Path;

use am_plugin_sdk::{Browse, Referenced, Request, Response};
use serde_json::{Value, json};

use crate::say::{Say, folder};
use crate::store::{Bookmark, Store};

const USAGE: &str = "Usage: agent-management bookmark <command> [--dir FOLDER] [--json]

  list [--all]                          the ones a folder can use (its own and those of the folders above it)
  add ADDRESS [--title NAME]            add one to a folder
  edit ID [--title NAME] [--address A]  change its name or address
  move ID FOLDER                        move it to another folder
  rm ID                                 remove it
  open ID [--browser]                   open it";

fn value(one: &Bookmark) -> Value {
    json!({ "id": one.id, "title": one.title, "address": one.address, "directory": one.directory })
}

fn line(one: &Bookmark) -> String {
    [one.id.as_str(), &one.title, &one.address].join("  ")
}

/// 參數：位置參數、帶值的選項、開關
struct Args<'a> {
    given: Vec<&'a str>,
    title: Option<&'a str>,
    address: Option<&'a str>,
    all: bool,
    browser: bool,
}

fn parse(args: &[String]) -> Option<Args<'_>> {
    let mut out = Args { given: Vec::new(), title: None, address: None, all: false, browser: false };
    let mut rest = args.iter().map(String::as_str);
    let mut options = true;
    while let Some(one) = rest.next() {
        let (name, inline) = one.split_once('=').map_or((one, None), |(name, value)| (name, Some(value)));
        match name {
            "--title" if options => out.title = Some(inline.or_else(|| rest.next())?),
            "--address" if options => out.address = Some(inline.or_else(|| rest.next())?),
            "--all" if options && inline.is_none() => out.all = true,
            "--browser" if options && inline.is_none() => out.browser = true,
            "--" if options => options = false,
            _ if options && one.starts_with('-') => return None,
            _ => out.given.push(one),
        }
    }
    Some(out)
}

fn told(out: &mut Response, one: &Bookmark) {
    out.lines = vec![line(one)];
    out.output = Some(value(one));
}

fn run(request: &Request, store: &Store<'_>, directory: &Path, out: &mut Response) -> Option<Result<(), String>> {
    // 第一個是命令名稱（`bookmark`）
    let args = parse(request.args.get(1..)?)?;
    let allowed = |title: bool, address: bool, all: bool, browser: bool| {
        (title || args.title.is_none())
            && (address || args.address.is_none())
            && (all || !args.all)
            && (browser || !args.browser)
    };
    let done = match args.given.as_slice() {
        ["list"] if allowed(false, false, true, false) => {
            let found = if args.all {
                store.all()
            } else {
                store.levels(&request.levels).map(|all| all.into_iter().flat_map(|(_, found)| found).collect())
            };
            found.map(|found| {
                out.lines = found.iter().map(line).collect();
                out.output = Some(Value::Array(found.iter().map(value).collect()));
            })
        }
        ["add", address] if allowed(true, false, false, false) => {
            store.add(directory, args.title.unwrap_or_default(), address).map(|one| told(out, &one))
        }
        ["edit", id] if allowed(true, true, false, false) => {
            store.edit(id, args.title, args.address).map(|one| told(out, &one))
        }
        ["move", id, to] if allowed(false, false, false, false) => {
            store.relocate(id, &directory.join(to)).map(|one| told(out, &one))
        }
        ["rm", id] if allowed(false, false, false, false) => store.remove(id),
        ["open", id] if allowed(false, false, false, true) => {
            store.get(id).map(|one| out.browse = Some(Browse { address: one.address, external: args.browser }))
        }
        _ => return None,
    };
    Some(done)
}

pub fn command(request: &Request, say: &Say) -> Response {
    let mut out = Response::default();
    let asked_for_help = request.args.iter().any(|one| one == "--help" || one == "-h" || one == "help");
    let Some(directory) = request.directory.as_deref() else {
        out.error = say.tr("No folder is selected");
        return out;
    };
    let store = Store::new(&request.data, say);
    match run(request, &store, directory, &mut out) {
        _ if asked_for_help => out = Response { lines: vec![USAGE.to_owned()], ..Response::default() },
        Some(Ok(())) => {}
        Some(Err(problem)) => out.error = problem,
        None => out.error = USAGE.to_owned(),
    }
    out
}

pub fn refer(request: &Request, say: &Say) -> Response {
    let store = Store::new(&request.data, say);
    let found = store.get(request.item.as_deref().unwrap_or_default());
    let one = match found {
        Ok(one) => one,
        Err(problem) => return Response { error: problem, ..Response::default() },
    };
    let folder = one.directory.display().to_string();
    let fact = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let edit = ["bookmark", "edit", &one.id, "--title", "…", "--address", "…"];
    Response {
        referenced: Some(Referenced {
            label: one.title.clone(),
            icon: "bookmark".to_owned(),
            facts: vec![
                fact("id", &one.id),
                fact("folder", &folder),
                fact("title", &one.title),
                fact("address", &one.address),
            ],
            commands: vec![edit.map(str::to_owned).to_vec()],
        }),
        ..Response::default()
    }
}

/// 把目前這一頁存到它所在的資料夾：`item` 是網址、`input` 是標題
pub fn web(request: &Request, say: &Say) -> Response {
    let store = Store::new(&request.data, say);
    let Some(directory) = request.directory.as_deref() else {
        return Response { error: say.tr("No folder is selected"), ..Response::default() };
    };
    let title = request.input.as_deref().unwrap_or_default();
    match store.add(directory, title, request.item.as_deref().unwrap_or_default()) {
        Ok(made) => Response {
            message: say.with("Bookmarked in {folder}", &[("folder", &folder(&made.directory))]),
            ..Response::default()
        },
        Err(problem) => Response { error: problem, ..Response::default() },
    }
}
