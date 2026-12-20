//! 搜尋分頁：逐檔比對字串，點結果打開那一行。

use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use am_plugin_sdk::{Open, Request, Response, Row, run};

const LIMIT: usize = 200;
const FILE_LIMIT: u64 = 1024 * 1024;
/// 主程式 10 秒沒回答就放棄
const BUDGET: Duration = Duration::from_secs(5);

fn walk(root: &Path, relative: &str, query: &str, started: Instant, rows: &mut Vec<Row>) {
    let Ok(entries) = fs::read_dir(root.join(relative)) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        if rows.len() >= LIMIT || started.elapsed() > BUDGET {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        let path = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            walk(root, &path, query, started, rows);
        } else if entry.metadata().is_ok_and(|found| found.is_file() && found.len() <= FILE_LIMIT) {
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            for (index, line) in text.lines().enumerate().filter(|(_, line)| line.contains(query)) {
                let number = index + 1;
                let id = format!("{number}:{path}");
                rows.push(Row { id, text: line.trim().to_owned(), detail: format!("{path}:{number}"), depth: 0 });
                if rows.len() >= LIMIT {
                    return;
                }
            }
        }
    }
}

fn handle(request: Request) -> Response {
    let mut answer = Response { placeholder: "搜尋檔案內容".to_owned(), ..Response::default() };
    let query = request.input.unwrap_or_default();
    let Some(directory) = request.directory.filter(|_| !query.is_empty()) else {
        return answer;
    };
    walk(&directory, "", &query, Instant::now(), &mut answer.rows);
    if answer.rows.is_empty() {
        answer.message = "沒有找到".to_owned();
    }
    if let Some((line, path)) = request.item.as_deref().and_then(|item| item.split_once(':')) {
        answer.open = line.parse().ok().map(|line| Open { path: path.to_owned(), line });
    }
    answer
}

fn main() -> ExitCode {
    run(handle)
}
