//! 連到哪個 Jira、用誰的 token。存在自己的資料夾裡，只有使用者讀得到（0600）；沙箱用不了鑰匙圈，所以沒有加密。

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

const FILE: &str = "account.json";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    /// `https://example.atlassian.net`；自架的可以有路徑
    pub site: String,
    /// Jira Cloud 登入用的信箱；自架用個人存取權杖時是空的
    pub email: String,
    pub token: String,
}

/// 使用者貼的網址整理成 API 的開頭：沒寫 `https://` 就補上，貼的是某一頁就只留前面
pub fn clean(site: &str) -> String {
    let site = site.trim();
    if site.is_empty() {
        return String::new();
    }
    let full = if site.contains("://") { site.to_owned() } else { format!("https://{site}") };
    let (scheme, rest) = full.split_once("://").unwrap_or_default();
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let host = rest.split('/').next().unwrap_or_default();
    let kept = if host.ends_with(".atlassian.net") {
        host
    } else {
        let page = ["/browse/", "/secure/", "/projects/", "/issues/"];
        page.iter().filter_map(|one| rest.find(one)).min().map_or(rest, |at| &rest[..at])
    };
    format!("{}://{}", scheme.to_ascii_lowercase(), kept.trim_end_matches('/'))
}

impl Account {
    pub fn load(data: &Path) -> Option<Self> {
        let account: Self = serde_json::from_slice(&fs::read(data.join(FILE)).ok()?).ok()?;
        (!account.site.is_empty() && !account.token.is_empty()).then_some(account)
    }

    /// 先寫好暫存檔再換上；從建立的那一刻起就只有使用者讀得到
    pub fn save(&self, data: &Path) -> io::Result<()> {
        let draft = data.join(format!("{FILE}.new"));
        match fs::remove_file(&draft) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&draft)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        fs::rename(draft, data.join(FILE))
    }

    pub fn forget(data: &Path) -> io::Result<()> {
        match fs::remove_file(data.join(FILE)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// 有信箱（或使用者名稱）的用 Basic，只有 token 的是自架的個人存取權杖
    pub fn authorization(&self) -> String {
        if self.email.is_empty() {
            return format!("Bearer {}", self.token);
        }
        format!("Basic {}", STANDARD.encode(format!("{}:{}", self.email, self.token)))
    }

    pub fn encrypted(&self) -> bool {
        self.site.starts_with("https://")
    }

    pub fn browse(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.site)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::{Account, clean};
    use crate::server::Scratch;

    #[test]
    fn a_pasted_page_becomes_the_site() {
        for (typed, expected) in [
            ("example.atlassian.net", "https://example.atlassian.net"),
            ("https://example.atlassian.net/jira/software/projects/A/boards/1", "https://example.atlassian.net"),
            (" https://jira.example.com/browse/ABC-1?x=1 ", "https://jira.example.com"),
            ("HTTP://host:8080/jira/secure/Dashboard.jspa", "http://host:8080/jira"),
            ("", ""),
        ] {
            assert_eq!(clean(typed), expected, "{typed}");
        }
    }

    #[test]
    fn the_token_is_only_readable_by_the_user_and_is_forgotten_on_request() {
        let data = Scratch::new();
        let site = "https://jira.example.com".to_owned();
        let account = Account { site, email: String::new(), token: "t".to_owned() };
        account.save(data.path()).unwrap();
        account.save(data.path()).unwrap();
        let mode = fs::metadata(data.path().join("account.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(Account::load(data.path()).unwrap() == account);
        Account::forget(data.path()).unwrap();
        Account::forget(data.path()).unwrap();
        assert!(Account::load(data.path()).is_none());
    }

    #[test]
    fn cloud_and_own_servers_sign_in_differently() {
        let mut account = Account { site: String::new(), email: "a@b.c".to_owned(), token: "t".to_owned() };
        assert_eq!(account.authorization(), "Basic YUBiLmM6dA==");
        account.email.clear();
        assert_eq!(account.authorization(), "Bearer t");
    }
}
