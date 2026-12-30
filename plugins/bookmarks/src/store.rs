//! 書籤存在自己資料夾的 `bookmarks.json`，格式跟原本內建的一樣。每個書籤屬於一個資料夾，裡面的資料夾都看得到。
//! 一個請求一個行程，改的時候鎖著檔案。

use std::fs::{self, File};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::address;
use crate::say::Say;

/// 檔案格式版本
const VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bookmark {
    /// 短代號，命令列用它指定
    pub id: String,
    pub title: String,
    /// 完整的網址
    pub address: String,
    /// 屬於哪個資料夾（正規化過）
    pub directory: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    version: u32,
    /// 舊的在前
    bookmarks: Vec<Bookmark>,
}

pub struct Store<'say> {
    data: PathBuf,
    say: &'say Say,
}

impl<'say> Store<'say> {
    pub fn new(data: &Path, say: &'say Say) -> Self {
        Self { data: data.to_path_buf(), say }
    }

    fn file(&self) -> PathBuf {
        self.data.join("bookmarks.json")
    }

    /// 讀不懂的檔案不能當成空的：之後一寫就蓋掉了
    pub fn all(&self) -> Result<Vec<Bookmark>, String> {
        match fs::read(self.file()) {
            Ok(bytes) => serde_json::from_slice::<Content>(&bytes)
                .map(|one| one.bookmarks)
                .map_err(|error| self.say.with("Could not read the bookmarks: {error}", &[("error", &error.to_string())])),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(self.say.with("Could not read the bookmarks: {error}", &[("error", &error.to_string())])),
        }
    }

    fn failed(&self, error: &dyn ToString) -> String {
        self.say.with("Could not save the bookmarks: {error}", &[("error", &error.to_string())])
    }

    /// 讀、改、寫整段持有鎖；先寫到旁邊再換上
    fn update<T>(&self, change: impl FnOnce(&mut Vec<Bookmark>) -> Result<T, String>) -> Result<T, String> {
        let lock = File::create(self.data.join("lock")).map_err(|error| self.failed(&error))?;
        lock.lock().map_err(|error| self.failed(&error))?;
        let mut bookmarks = self.all()?;
        let done = change(&mut bookmarks)?;
        let bytes = serde_json::to_vec_pretty(&Content { version: VERSION, bookmarks })
            .map_err(|error| self.failed(&error))?;
        let next = self.data.join("bookmarks.json.new");
        fs::write(&next, bytes).and_then(|()| fs::rename(&next, self.file())).map_err(|error| self.failed(&error))?;
        Ok(done)
    }

    /// 用代號（或它的開頭）找第幾個；不唯一或找不到都是錯誤
    fn position(&self, all: &[Bookmark], prefix: &str) -> Result<usize, String> {
        let mut matching =
            all.iter().enumerate().filter(|(_, one)| !prefix.is_empty() && one.id.starts_with(prefix));
        match (matching.next(), matching.next()) {
            (Some((at, _)), None) => Ok(at),
            (None, _) => Err(self.say.with("No bookmark {prefix}", &[("prefix", prefix)])),
            (Some(_), Some(_)) => {
                Err(self.say.with("{prefix} matches more than one; give more of it", &[("prefix", prefix)]))
            }
        }
    }

    pub fn get(&self, prefix: &str) -> Result<Bookmark, String> {
        let mut all = self.all()?;
        let at = self.position(&all, prefix)?;
        Ok(all.swap_remove(at))
    }

    /// 使用者給的資料夾，正規化過
    pub fn key(&self, directory: &Path) -> Result<PathBuf, String> {
        fs::canonicalize(directory)
            .ok()
            .filter(|one| one.is_dir())
            .ok_or_else(|| self.say.with("No folder at {path}", &[("path", &directory.display().to_string())]))
    }

    fn address(&self, text: &str) -> Result<String, String> {
        address::complete(text).ok_or_else(|| self.say.with("“{text}” is not a web address", &[("text", text.trim())]))
    }

    /// 同一個資料夾裡已經有這個網址（`except` 是正在改的那一個）
    fn refuse_double(&self, all: &[Bookmark], wanted: &Bookmark) -> Result<(), String> {
        let same =
            |one: &&Bookmark| one.id != wanted.id && one.directory == wanted.directory && one.address == wanted.address;
        all.iter()
            .find(same)
            .map_or(Ok(()), |one| Err(self.say.with("This folder already has it as “{title}”", &[("title", &one.title)])))
    }

    /// 新增；沒取名字的用網址
    pub fn add(&self, directory: &Path, title: &str, text: &str) -> Result<Bookmark, String> {
        let address = self.address(text)?;
        let made = Bookmark {
            id: random_id().map_err(|error| self.failed(&error))?,
            title: named(title, &address),
            address,
            directory: self.key(directory)?,
        };
        self.update(|all| {
            self.refuse_double(all, &made)?;
            all.push(made.clone());
            Ok(made.clone())
        })
    }

    fn change(&self, prefix: &str, change: impl FnOnce(&mut Bookmark)) -> Result<Bookmark, String> {
        self.update(|all| {
            let at = self.position(all, prefix)?;
            let mut wanted = all.get(at).cloned().unwrap_or_default();
            change(&mut wanted);
            self.refuse_double(all, &wanted)?;
            if let Some(one) = all.get_mut(at) {
                one.clone_from(&wanted);
            }
            Ok(wanted)
        })
    }

    /// 改名稱或網址；`None` 是不改，名稱是空的就用網址
    pub fn edit(&self, prefix: &str, title: Option<&str>, text: Option<&str>) -> Result<Bookmark, String> {
        let address = text.map(|one| self.address(one)).transpose()?;
        self.change(prefix, |one| {
            if let Some(address) = address {
                one.address = address;
            }
            if let Some(title) = title {
                one.title = named(title, &one.address);
            }
        })
    }

    /// 換到別的資料夾
    pub fn relocate(&self, prefix: &str, directory: &Path) -> Result<Bookmark, String> {
        let directory = self.key(directory)?;
        self.change(prefix, |one| one.directory = directory)
    }

    pub fn remove(&self, prefix: &str) -> Result<(), String> {
        self.update(|all| {
            let at = self.position(all, prefix)?;
            all.remove(at);
            Ok(())
        })
    }

    /// 每一層資料夾與它的書籤，自己的在最前、越外層越後面；沒有書籤的不列。`levels` 由外到內
    pub fn levels(&self, levels: &[PathBuf]) -> Result<Vec<(PathBuf, Vec<Bookmark>)>, String> {
        let all = self.all()?;
        let own = |place: &PathBuf| {
            let found: Vec<Bookmark> = all.iter().filter(|one| one.directory == *place).cloned().collect();
            (place.clone(), found)
        };
        Ok(levels.iter().rev().map(own).filter(|(_, found)| !found.is_empty()).collect())
    }
}

fn named(title: &str, address: &str) -> String {
    match title.trim() {
        "" => address::short(address).to_owned(),
        title => title.to_owned(),
    }
}

/// 8 個十六進位字
fn random_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 4];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:08x}", u32::from_ne_bytes(bytes)))
}
