use std::path::{Path, PathBuf};
use std::{env, fs, process};

use am_plugin_sdk::{Request, Response};
use serde_json::json;

use super::answer;

struct Stage {
    root: PathBuf,
}

impl Stage {
    fn new(name: &str) -> Self {
        let root = env::temp_dir().join(format!("am-bookmarks-{}-{name}", process::id()));
        for folder in ["data", "shop/web", "other"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        Self { root: fs::canonicalize(root).unwrap() }
    }

    fn ask(&self, folder: &str, mut request: serde_json::Value) -> Response {
        let directory = self.root.join(folder);
        let levels: Vec<&Path> = directory.ancestors().collect::<Vec<_>>().into_iter().rev().collect();
        for (key, value) in [
            ("protocol", json!(6)),
            ("data", json!(self.root.join("data"))),
            ("directory", json!(directory)),
            ("levels", json!(levels)),
        ] {
            request[key] = value;
        }
        answer(serde_json::from_value::<Request>(request).unwrap())
    }

    fn tab(&self, folder: &str, action: &str, item: &str, input: &str) -> Response {
        let given = |text: &str| (!text.is_empty()).then(|| text.to_owned());
        self.ask(folder, json!({"method": "tab", "action": given(action), "item": given(item), "input": input}))
    }

    fn command(&self, folder: &str, words: &str) -> Response {
        let args: Vec<&str> = ["bookmark"].into_iter().chain(words.split_whitespace()).collect();
        self.ask(folder, json!({"method": "command", "args": args}))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.root));
    }
}

fn texts(response: &Response) -> Vec<(u32, &str)> {
    response.rows.iter().map(|row| (row.depth, row.text.as_str())).collect()
}

/// 跟原本內建分頁的測試對照
#[test]
fn bookmarks_are_added_edited_and_seen_from_inside() {
    let stage = Stage::new("tab");
    assert!(stage.tab("shop", "", "", "").lines[0].contains("No bookmarks yet"));
    let form = stage.tab("shop", "new", "", "");
    assert_eq!(form.fields.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(), ["address", "title"]);
    stage.tab("shop", "set:address", "", "nonsense");
    // 寫錯時表單留著，字也還在
    let wrong = stage.tab("shop", "save", "", "");
    assert!(wrong.message.contains("not a web address") && wrong.fields[0].value == "nonsense");
    stage.tab("shop", "set:address", "", "wiki.example.com/start");
    let saved = stage.tab("shop", "submit:title", "", "Wiki");
    assert_eq!((texts(&saved), saved.rows[0].detail.as_str()), (vec![(0, "Wiki")], "wiki.example.com/start"));

    // 裡面的資料夾看得到，標出是哪一層的
    stage.tab("shop/web", "new", "", "");
    let inside = stage.tab("shop/web", "submit:address", "", "localhost:5173");
    assert_eq!(texts(&inside), [(0, "localhost:5173"), (0, "From shop"), (1, "Wiki")]);

    let id = saved.rows[0].id.clone();
    let editing = stage.tab("shop/web", "edit", &id, "");
    assert_eq!((editing.fields[1].value.as_str(), editing.commands[0].title.as_str()), ("Wiki", "Save"));
    stage.tab("shop/web", "cancel", "", "");
    assert!(stage.tab("shop/web", "move", &id, "").choose.unwrap().folders.unwrap().ends_with("shop"));
    let here = stage.root.join("shop/web");
    let moved = stage.tab("shop/web", "move-to", &id, here.to_str().unwrap());
    assert_eq!((moved.message.as_str(), moved.rows.len()), ("Moved to web", 2));

    assert_eq!(stage.tab("shop/web", "", &id, "").browse.unwrap().address, "https://wiki.example.com/start");
    assert!(stage.tab("shop/web", "copy", &id, "").copy.is_some());
    // 刪除先問
    let asked = stage.tab("shop/web", "remove", &id, "");
    assert_eq!((asked.rows.len(), asked.confirm.unwrap().action.as_str()), (2, "confirm-remove"));
    assert_eq!(texts(&stage.tab("shop/web", "confirm-remove", &id, "")), [(0, "localhost:5173")]);
    assert!(stage.tab("shop/web", "nonsense", "", "").message.contains("Unknown action"));
}

#[test]
fn the_commands_work_as_before() {
    let stage = Stage::new("command");
    let added = stage.command("shop", "add example.com --title Wiki");
    let id = added.output.unwrap()["id"].as_str().unwrap().to_owned();
    assert!(added.error.is_empty() && added.lines[0].ends_with("Wiki  https://example.com"));
    assert!(stage.command("shop", "add https://example.com").error.contains("Wiki"));
    assert_eq!(stage.command("shop/web", "list").lines.len(), 1);
    assert_eq!(stage.command("other", "list").lines.len(), 0);
    assert_eq!(stage.command("other", "list --all").output.unwrap().as_array().unwrap().len(), 1);
    // 相對的資料夾照目前的位置
    assert!(stage.command("shop", &format!("move {id} web")).error.is_empty());
    assert_eq!(stage.command("shop", "list").lines.len(), 0);
    assert!(stage.command("shop", &format!("edit {id} --title=New")).lines[0].contains("New"));
    let open = stage.command("shop", &format!("open {id} --browser"));
    assert!(open.browse.unwrap().external);
    for wrong in ["", "list --title x", "add", "rm", "add example.com --nope", "frobnicate"] {
        assert!(stage.command("shop", wrong).error.starts_with("Usage"), "{wrong}");
    }
    assert!(stage.command("shop", "--help").lines[0].starts_with("Usage"));
    assert!(stage.command("shop", &format!("rm {id}")).error.is_empty());
    assert!(stage.command("shop", &format!("rm {id}")).error.contains("No bookmark"));
}

#[test]
fn a_page_is_saved_and_referenced() {
    let stage = Stage::new("hooks");
    let saved = stage.ask("shop", json!({"method": "web", "action": "add", "item": "https://a.com/x", "input": "A"}));
    assert_eq!(saved.message, "Bookmarked in shop");
    let id = stage.tab("shop", "", "", "").rows[0].id.clone();
    let found = stage.ask("shop", json!({"method": "refer", "item": id})).referenced.unwrap();
    assert_eq!((found.label.as_str(), found.commands[0][0].as_str()), ("A", "bookmark"));
    assert!(found.facts.iter().any(|(name, value)| name == "address" && value == "https://a.com/x"));
}

/// 舊檔原樣接手；壞掉的檔案不能被當成空的蓋掉
#[test]
fn the_old_file_is_read_and_a_broken_one_is_left_alone() {
    let stage = Stage::new("file");
    let file = stage.root.join("data/bookmarks.json");
    let old = json!({"version": 1, "bookmarks": [{"id": "0a1b2c3d", "title": "Old",
        "address": "https://old.example", "directory": stage.root.join("shop")}]});
    fs::write(&file, old.to_string()).unwrap();
    assert_eq!(texts(&stage.tab("shop", "", "", "")), [(0, "Old")]);
    fs::write(&file, "{broken").unwrap();
    assert!(!stage.command("shop", "add example.com").error.is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{broken");
}
