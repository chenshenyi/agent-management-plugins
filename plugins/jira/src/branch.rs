//! 目前分支名稱裡的單號（`feature/ABC-12-login` → `ABC-12`）。只讀 `.git/HEAD`，不執行 git；沒給權限就是沒有。

use std::fs;
use std::path::Path;

/// `.git` 是資料夾，或 worktree 裡指到真正位置的檔案
fn head(directory: &Path) -> Option<String> {
    let git = directory.ancestors().map(|one| one.join(".git")).find(|one| one.exists())?;
    let real = if git.is_dir() {
        git
    } else {
        let text = fs::read_to_string(&git).ok()?;
        git.parent()?.join(text.trim().strip_prefix("gitdir: ")?)
    };
    let text = fs::read_to_string(real.join("HEAD")).ok()?;
    text.trim().strip_prefix("ref: refs/heads/").map(str::to_owned)
}

/// 整段字就是一個單號時回傳大寫的
pub fn exact(text: &str) -> Option<String> {
    let (project, number) = text.trim().split_once('-')?;
    let named = project.len() > 1
        && project.starts_with(|one: char| one.is_ascii_alphabetic())
        && project.chars().all(|one| one.is_ascii_alphanumeric() || one == '_');
    let numbered = !number.is_empty() && number.chars().all(|one| one.is_ascii_digit());
    (named && numbered).then(|| format!("{}-{number}", project.to_ascii_uppercase()))
}

/// 名稱裡第一個像單號的
fn within(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(|one: char| !one.is_ascii_alphanumeric()).collect();
    parts.windows(2).find_map(|pair| {
        exact(&format!("{}-{}", pair[0], pair[1])).filter(|key| name.to_ascii_uppercase().contains(key))
    })
}

pub fn key(directory: &Path) -> Option<String> {
    within(&head(directory)?)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{exact, key, within};
    use crate::server::Scratch;

    #[test]
    fn finds_the_key_in_a_branch_name() {
        for (name, expected) in [
            ("feature/ABC-12-login", Some("ABC-12")),
            ("abc-7", Some("ABC-7")),
            ("fix/login-page", None),
            ("release/2026-12", None),
            ("a-1", None),
            ("mei/abc/12", None),
        ] {
            assert_eq!(within(name).as_deref(), expected, "{name}");
        }
        assert_eq!(exact("ABC-12 login"), None);
    }

    #[test]
    fn follows_a_worktree_to_its_branch() {
        let root = Scratch::new();
        let (git, tree) = (root.path().join("repo/.git/worktrees/w"), root.path().join("w/src"));
        fs::create_dir_all(&git).unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/ABC-3\n").unwrap();
        fs::write(root.path().join("w/.git"), format!("gitdir: {}\n", git.display())).unwrap();
        assert_eq!(key(&tree).as_deref(), Some("ABC-3"));
        fs::write(git.join("HEAD"), "0123\n").unwrap();
        assert_eq!(key(&tree), None);
    }
}
