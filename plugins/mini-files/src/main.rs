//! 檔案樹分頁：點資料夾展開或收合（記在 plugin 的資料夾），點檔案請主程式打開。

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use am_plugin_sdk::{Open, Request, Response, Row, run};

const LIMIT: usize = 500;

fn walk(root: &Path, relative: &str, depth: u32, open: &BTreeSet<String>, rows: &mut Vec<Row>) {
    let Ok(entries) = fs::read_dir(root.join(relative)) else {
        return;
    };
    let mut found: Vec<(bool, String)> = entries
        .filter_map(Result::ok)
        .map(|entry| (entry.file_type().is_ok_and(|kind| kind.is_dir()), entry.file_name().to_string_lossy().into_owned()))
        .filter(|(_, name)| name != ".git" && name != ".DS_Store")
        .collect();
    found.sort_by_key(|(directory, name)| (!*directory, name.clone()));
    for (directory, name) in found {
        if rows.len() >= LIMIT {
            return;
        }
        let path = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
        let expanded = directory && open.contains(&path);
        let mark = match (directory, expanded) {
            (true, true) => "▾ ",
            (true, false) => "▸ ",
            (false, _) => "   ",
        };
        let kind = if directory { "d" } else { "f" };
        rows.push(Row { id: format!("{kind}:{path}"), text: format!("{mark}{name}"), detail: String::new(), depth });
        if expanded {
            walk(root, &path, depth + 1, open, rows);
        }
    }
}

fn handle(request: Request) -> Response {
    let Some(directory) = request.directory.as_deref() else {
        return Response::default();
    };
    let state = request.data.join("expanded");
    let mut open: BTreeSet<String> = fs::read_to_string(&state).unwrap_or_default().lines().map(str::to_owned).collect();
    let mut answer = Response::default();
    match request.item.as_deref().and_then(|item| item.split_once(':')) {
        Some(("d", path)) => {
            if !open.remove(path) {
                open.insert(path.to_owned());
            }
            let _ = fs::write(&state, open.iter().cloned().collect::<Vec<_>>().join("\n"));
        }
        Some(("f", path)) => answer.open = Some(Open { path: path.to_owned(), line: 0 }),
        _ => {}
    }
    walk(directory, "", 0, &open, &mut answer.rows);
    if answer.rows.is_empty() {
        answer.message = "讀不到檔案（有沒有給「讀取匯入的資料夾」權限？）".to_owned();
    }
    answer
}

fn main() -> ExitCode {
    run(handle)
}
