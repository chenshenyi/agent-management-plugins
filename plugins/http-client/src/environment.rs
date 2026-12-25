//! 環境變數：`.vscode/settings.json` 的 `rest-client.environmentVariables`（REST Client 的寫法），
//! 與 `http-client.env.json`、`http-client.private.env.json`（放在分頁的資料夾或 `.http` 檔那一層往上）。
//! `$shared` 是每個環境都有的。

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::parse::Variables;

const SHARED: &str = "$shared";
const LARGEST: u64 = 256 * 1024;

/// 拿掉註解與多的逗號（VS Code 的設定檔允許）
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    let mut quoted = false;
    while let Some(letter) = letters.next() {
        if quoted {
            out.push(letter);
            match letter {
                '\\' => out.extend(letters.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match (letter, letters.peek()) {
            ('/', Some('/')) => while letters.next_if(|&one| one != '\n').is_some() {},
            ('/', Some('*')) => {
                letters.next();
                let mut last = ' ';
                for one in letters.by_ref() {
                    if last == '*' && one == '/' {
                        break;
                    }
                    last = one;
                }
            }
            ('}' | ']', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.remove(kept - 1);
                }
                out.push(letter);
            }
            _ => {
                quoted = letter == '"';
                out.push(letter);
            }
        }
    }
    out
}

/// `top` 是解開連結後的分頁資料夾。沒有這個檔是 `Ok(None)`，有但讀不懂是 `Err`
fn object(top: &Path, path: &Path) -> Result<Option<Map<String, Value>>, ()> {
    // 連到資料夾外的不讀：別人的 repo 可以用連結把另一個專案的金鑰帶進來。只讀一般檔案：管線之類的會卡住
    let Some(path) = fs::canonicalize(path)
        .ok()
        .filter(|one| one.starts_with(top) && one.is_file())
    else {
        return Ok(None);
    };
    let mut text = String::new();
    let read =
        fs::File::open(path).and_then(|file| file.take(LARGEST + 1).read_to_string(&mut text));
    if read.map_err(drop)? as u64 > LARGEST {
        return Err(());
    }
    match serde_json::from_str(&plain_json(text.trim_start_matches('\u{feff}'))) {
        Ok(Value::Object(found)) => Ok(Some(found)),
        _ => Err(()),
    }
}

/// 一個 `.http` 檔看得到的各份設定，後面的蓋過前面的
#[derive(Default)]
pub struct Sources {
    found: Vec<Map<String, Value>>,
    /// 第一個讀不懂的設定檔
    pub broken: Option<PathBuf>,
}

impl Sources {
    /// `folder` 是 `.http` 檔所在的資料夾，在 `top` 裡面
    pub fn read(top: &Path, folder: &Path) -> Self {
        let mut sources = Self::default();
        let Ok(real) = fs::canonicalize(top) else {
            return sources;
        };
        let settings = top.join(".vscode/settings.json");
        match object(&real, &settings) {
            Ok(all) => {
                let all = all.and_then(|mut one| one.remove("rest-client.environmentVariables"));
                if let Some(Value::Object(all)) = all {
                    sources.found.push(all);
                }
            }
            Err(()) => sources.broken = Some(settings),
        }
        let mut folders: Vec<&Path> = folder
            .ancestors()
            .take_while(|one| one.starts_with(top))
            .collect();
        folders.reverse();
        for one in folders {
            for name in ["http-client.env.json", "http-client.private.env.json"] {
                match object(&real, &one.join(name)) {
                    Ok(all) => sources.found.extend(all),
                    Err(()) => {
                        sources.broken.get_or_insert_with(|| one.join(name));
                    }
                }
            }
        }
        sources
    }

    /// 可以選的環境名稱
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.found
            .iter()
            .flatten()
            .filter(|(name, one)| *name != SHARED && one.is_object())
            .map(|(name, _)| name)
    }

    /// 在環境 `chosen`（空的是不選）下看得到的變數
    pub fn variables(&self, chosen: &str) -> Variables {
        let mut found = Variables::new();
        for section in [SHARED, chosen] {
            for source in &self.found {
                let Some(Value::Object(values)) = source.get(section) else {
                    continue;
                };
                for (name, value) in values {
                    let value = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    found.insert(name.clone(), value);
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::{Sources, plain_json};

    #[test]
    fn links_that_leave_the_folder_are_not_read() {
        let root = std::env::temp_dir().join(format!("am-http-env-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        let top = root.join("repo");
        fs::create_dir_all(&top).unwrap();
        fs::write(root.join("other.json"), r#"{"dev": {"token": "secret"}}"#).unwrap();
        symlink("../other.json", top.join("http-client.env.json")).unwrap();
        assert_eq!(Sources::read(&top, &top).names().count(), 0);
        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn comments_and_trailing_commas_are_removed_outside_strings() {
        let text = "{\n// one\n\"a\": \"http://x/*y*/,}\", /* two */\n\"b\": [1, 2,],\n}";
        let found: serde_json::Value = serde_json::from_str(&plain_json(text)).unwrap();
        assert_eq!(
            found,
            serde_json::json!({"a": "http://x/*y*/,}", "b": [1, 2]})
        );
    }

    #[test]
    fn an_unreadable_file_is_reported() {
        let top = std::env::temp_dir().join(format!("am-http-broken-{}", std::process::id()));
        drop(fs::remove_dir_all(&top));
        fs::create_dir_all(&top).unwrap();
        assert_eq!(Sources::read(&top, &top).broken, None);
        fs::write(top.join("http-client.private.env.json"), "{ oops").unwrap();
        assert_eq!(
            Sources::read(&top, &top).broken,
            Some(top.join("http-client.private.env.json"))
        );
        drop(fs::remove_dir_all(&top));
    }
}
