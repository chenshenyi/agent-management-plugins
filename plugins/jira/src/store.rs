//! 自己資料夾裡的小檔案：存起來的搜尋與選的看板。

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

pub const SAVED: &str = "searches.json";
pub const BOARD: &str = "board.json";

pub fn load<T: DeserializeOwned + Default>(data: &Path, file: &str) -> T {
    fs::read(data.join(file)).ok().and_then(|one| serde_json::from_slice(&one).ok()).unwrap_or_default()
}

/// 只有使用者讀得到：清單裡有單子的標題
pub fn save<T: Serialize>(data: &Path, file: &str, value: &T) -> io::Result<()> {
    let draft = data.join(format!("{file}.new"));
    match fs::remove_file(&draft) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&draft)?;
    out.write_all(&serde_json::to_vec(value)?)?;
    fs::rename(draft, data.join(file))
}

/// 換帳號或中斷連線時看板不能留著；存起的搜尋是使用者寫的，留著
pub fn forget(data: &Path) {
    drop(fs::remove_file(data.join(BOARD)));
}
