//! 自己資料夾裡的小檔案：存起來的搜尋與選的看板。

use std::fs;
use std::io;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

pub const SAVED: &str = "searches.json";
pub const BOARD: &str = "board.json";

pub fn load<T: DeserializeOwned + Default>(data: &Path, file: &str) -> T {
    fs::read(data.join(file)).ok().and_then(|one| serde_json::from_slice(&one).ok()).unwrap_or_default()
}

pub fn save<T: Serialize>(data: &Path, file: &str, value: &T) -> io::Result<()> {
    let draft = data.join(format!("{file}.new"));
    fs::write(&draft, serde_json::to_vec(value)?)?;
    fs::rename(draft, data.join(file))
}

/// 換帳號或中斷連線時看板不能留著
pub fn forget(data: &Path) {
    for file in [SAVED, BOARD] {
        drop(fs::remove_file(data.join(file)));
    }
}
