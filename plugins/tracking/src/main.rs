//! 側欄卡片上跟上游的差距。git 在另一條執行緒問（一個 repo 一次），結果留一段時間，有變就主動推給畫面。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use am_plugin_sdk::{Chip, Request, Response, Target, push, run_persistent};

/// 查過的結果至少留多久；commit 之後最慢這麼久才看得到
const FRESH: Duration = Duration::from_secs(30);
/// repo 多的時候每個再多留這麼久：查一個要幾毫秒的 CPU，固定間隔會讓背景一直忙（1000 個是 150 秒重查一輪）
const PER_REPOSITORY: Duration = Duration::from_millis(150);
/// 多久看一次有沒有過期的
const LOOK: Duration = Duration::from_secs(2);
/// 第一次問時最多等多久；沒查完的之後再推
const PATIENCE: Duration = Duration::from_secs(3);

/// 有上游的本機分支 → `↑2 ↓1`（一樣新是空的）
type Branches = BTreeMap<String, String>;

/// `ahead 2, behind 1` 換成 `↑2 ↓1`
fn label(difference: &str) -> String {
    let count =
        |name: &str| difference.split(", ").find_map(|part| part.strip_prefix(name)?.trim().parse::<u32>().ok());
    [('↑', count("ahead ")), ('↓', count("behind "))]
        .into_iter()
        .filter_map(|(arrow, count)| count.filter(|&count| count > 0).map(|count| format!("{arrow}{count}")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `分支<tab>上游<tab>ahead 2, behind 1`；沒有上游或上游已經刪掉的不列
fn parse(output: &str) -> Branches {
    let line = |line: &str| {
        let mut fields = line.split('\t');
        let (branch, upstream, difference) = (fields.next()?, fields.next()?, fields.next().unwrap_or_default());
        (!upstream.is_empty() && difference != "gone").then(|| (branch.to_owned(), label(difference)))
    };
    output.lines().filter_map(line).collect()
}

/// 跟本機記得的上游比（不連網）；讀不到（例：repo 剛被刪掉）當作沒有
fn branches(directory: &Path) -> Branches {
    let format = "--format=%(refname:short)%09%(upstream)%09%(upstream:track,nobracket)";
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["--no-optional-locks", "for-each-ref", format, "refs/heads"])
        .output();
    output.map(|one| parse(&String::from_utf8_lossy(&one.stdout))).unwrap_or_default()
}

/// 同一個 repo 的 worktree 共用分支，只要問一次：worktree 的 `.git` 是檔案，指到主要 checkout 的 `.git/worktrees/<名稱>`
fn repository(directory: &Path) -> PathBuf {
    let main = || {
        let text = fs::read_to_string(directory.join(".git")).ok()?;
        let place = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
        let worktrees = place.parent().filter(|one| one.ends_with("worktrees"))?;
        worktrees.parent().map(Path::to_path_buf)
    };
    main().unwrap_or_else(|| directory.join(".git"))
}

struct Found {
    at: Instant,
    branches: Branches,
}

/// 卡片上的一個分支：在哪個資料夾、屬於哪個 repo
#[derive(Clone)]
struct Card {
    repository: PathBuf,
    target: Target,
}

#[derive(Default)]
struct State {
    cards: Vec<Card>,
    found: HashMap<PathBuf, Found>,
}

impl State {
    fn stale(&self, repository: &Path) -> bool {
        let count = u32::try_from(self.found.len()).unwrap_or(u32::MAX);
        let fresh = FRESH.max(PER_REPOSITORY.saturating_mul(count));
        self.found.get(repository).is_none_or(|one| one.at.elapsed() >= fresh)
    }

    /// 該查的 repo 與在哪個資料夾問；一個 repo 一筆
    fn wanted(&self) -> BTreeMap<PathBuf, PathBuf> {
        let stale = self.cards.iter().filter(|one| self.stale(&one.repository));
        stale.map(|one| (one.repository.clone(), one.target.path.clone())).collect()
    }

    fn complete(&self) -> bool {
        self.cards.iter().all(|one| self.found.contains_key(&one.repository))
    }

    /// 過期的先照舊顯示，免得重查時閃爍
    fn chips(&self) -> Vec<Chip> {
        let chip = |one: &Card| {
            let text = self.found.get(&one.repository)?.branches.get(&one.target.branch)?;
            let shown = || Chip { path: one.target.path.clone(), text: text.clone(), tone: "muted".to_owned() };
            (!text.is_empty()).then(shown)
        };
        self.cards.iter().filter_map(chip).collect()
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// 有新的卡片要查，或查完一輪
    changed: Condvar,
}

/// 一直查過期的；鎖壞了或寫不出去（主程式不在了）就結束
fn watch(shared: &Shared) -> Option<()> {
    loop {
        let wanted = shared.state.lock().ok()?.wanted();
        let mut different = false;
        for (repository, directory) in &wanted {
            let branches = branches(directory);
            let mut state = shared.state.lock().ok()?;
            let before =
                state.found.insert(repository.clone(), Found { at: Instant::now(), branches: branches.clone() });
            different |= before.is_none_or(|old| old.branches != branches);
        }
        shared.changed.notify_all();
        let state = shared.state.lock().ok()?;
        if different {
            push("card", &Response { chips: state.chips(), ..Response::default() }).ok()?;
        }
        drop(shared.changed.wait_timeout(state, LOOK).ok()?);
    }
}

fn answer(shared: &Shared, request: Request) -> Option<Response> {
    if request.method != "card" {
        return Some(Response { message: request.tr("Unknown action"), ..Response::default() });
    }
    let cards: Vec<Card> =
        request.targets.into_iter().map(|target| Card { repository: repository(&target.path), target }).collect();
    let mut state = shared.state.lock().ok()?;
    state.found.retain(|known, _| cards.iter().any(|one| one.repository == *known));
    state.cards = cards;
    shared.changed.notify_all();
    let (state, _) = shared.changed.wait_timeout_while(state, PATIENCE, |one| !one.complete()).ok()?;
    Some(Response { chips: state.chips(), ..Response::default() })
}

fn main() -> ExitCode {
    let shared = Arc::new(Shared::default());
    let watching = Arc::clone(&shared);
    thread::spawn(move || watch(&watching));
    run_persistent(move |request| answer(&shared, request).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::{env, fs, process};

    use super::{parse, repository};

    #[test]
    fn counts_only_branches_that_still_have_an_upstream() {
        let found = parse("a\to/a\tahead 2, behind 1\nb\t\t\nc\to/c\tgone\nd\to/d\tbehind 3\ne\to/e");
        let found: Vec<_> = found.iter().map(|(branch, text)| (branch.as_str(), text.as_str())).collect();
        assert_eq!(found, [("a", "↑2 ↓1"), ("d", "↓3"), ("e", "")]);
    }

    #[test]
    fn worktrees_belong_to_their_main_checkout() {
        let root = env::temp_dir().join(format!("am-tracking-{}", process::id()));
        for (name, text) in
            [("tree", "gitdir: /a b/main/.git/worktrees/x\n"), ("module", "gitdir: ../.git/modules/m\n")]
        {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join(".git"), text).unwrap();
        }
        assert_eq!(repository(&root.join("tree")), PathBuf::from("/a b/main/.git"));
        assert_eq!(repository(&root.join("module")), root.join("module/.git"));
        assert_eq!(repository(Path::new("/nowhere")), PathBuf::from("/nowhere/.git"));
        fs::remove_dir_all(root).unwrap();
    }
}
