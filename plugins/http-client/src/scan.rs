//! 找資料夾裡的 `.http`、`.rest` 檔。自己走訪（沒有 `exec:git` 權限），有深度、數量、大小與時間上限。

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::parse::{File, parse};

const DEPTH: usize = 8;
const ENTRIES: usize = 20_000;
pub const FILES: usize = 50;
const LARGEST: u64 = 256 * 1024;
/// 主程式 10 秒沒回答就停掉行程
const BUDGET: Duration = Duration::from_secs(3);
/// 別人的程式碼與建置產物
const SKIPPED: [&str; 5] = ["node_modules", "target", "vendor", "build", "dist"];

pub struct Found {
    /// 相對分頁的資料夾
    pub path: PathBuf,
    pub file: File,
}

/// 是不是沒找完
pub fn scan(top: &Path) -> (Vec<Found>, bool) {
    let started = Instant::now();
    let mut paths = Vec::new();
    let mut seen = 0;
    let mut partial = false;
    // 淺的先找：超過上限時留下的是靠近根目錄的
    let mut folders = std::collections::VecDeque::from([(top.to_path_buf(), 0)]);
    'walk: while let Some((folder, depth)) = folders.pop_front() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        let mut entries: Vec<fs::DirEntry> = entries.flatten().take(ENTRIES + 1).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            seen += 1;
            if seen > ENTRIES || started.elapsed() > BUDGET {
                partial = true;
                break 'walk;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // 不跟連結：可能指到資料夾外面或繞圈
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < DEPTH && !name.starts_with('.') && !SKIPPED.contains(&name.as_ref()) {
                    folders.push_back((entry.path(), depth + 1));
                }
            } else if kind.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|one| one == "http" || one == "rest")
            {
                paths.push(entry.path());
            }
        }
    }
    // 走訪是淺的先：超過上限時留下靠近根目錄的，再照路徑排
    partial |= paths.len() > FILES;
    paths.truncate(FILES);
    paths.sort();
    let found = paths
        .into_iter()
        .filter_map(|path| {
            let mut bytes = Vec::new();
            fs::File::open(&path)
                .ok()?
                .take(LARGEST + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            // 只讀一半會送出不完整的請求
            if bytes.len() as u64 > LARGEST {
                partial = true;
                return None;
            }
            let file = parse(&String::from_utf8_lossy(&bytes));
            Some(Found {
                path: path.strip_prefix(top).ok()?.to_path_buf(),
                file,
            })
        })
        .collect();
    (found, partial)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{FILES, LARGEST, scan};

    #[test]
    fn limits_keep_the_shallow_files_and_never_half_a_file() {
        let root = std::env::temp_dir().join(format!("am-http-scan-{}", std::process::id()));
        drop(fs::remove_dir_all(&root));
        fs::create_dir_all(root.join("api")).unwrap();
        for index in 0..FILES + 5 {
            fs::write(root.join(format!("api/{index}.http")), "GET http://x").unwrap();
        }
        fs::write(root.join("z.http"), "GET http://x").unwrap();
        let large = format!(
            "POST http://x\n\n{}",
            "a".repeat(usize::try_from(LARGEST).unwrap())
        );
        fs::write(root.join("large.http"), large).unwrap();
        let (found, partial) = scan(&root);
        let names: Vec<_> = found
            .iter()
            .map(|one| one.path.display().to_string())
            .collect();
        assert!(
            partial
                && names.contains(&"z.http".to_owned())
                && !names.contains(&"large.http".to_owned()),
            "{names:?}"
        );
        drop(fs::remove_dir_all(&root));
    }
}
