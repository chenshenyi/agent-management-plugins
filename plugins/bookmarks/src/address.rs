//! 網址的整理：跟 App 的網頁用同一套規則。

use std::net::Ipv4Addr;

/// 開發中的網站常在本機或區域網路上，沒有 https
fn is_local(host: &str) -> bool {
    host == "localhost"
        || host.starts_with('[')
        || [".localhost", ".local"].iter().any(|end| host.ends_with(end))
        || host.parse::<Ipv4Addr>().is_ok_and(|one| one.is_loopback() || one.is_private() || one.is_unspecified())
}

/// 使用者打的字變成完整的網址：沒寫 `http(s)://` 的補上，本機與區域網路用 `http`，其他用 `https`。
/// 不是網址的是 `None`
pub fn complete(text: &str) -> Option<String> {
    let text = text.trim();
    if text.chars().any(|one| one.is_whitespace() || one.is_control()) {
        return None;
    }
    let (scheme, rest) =
        text.split_once("://").map_or((None, text), |(scheme, rest)| (Some(scheme.to_lowercase()), rest));
    let place = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match place.rsplit_once(':') {
        // `[::1]` 裡的冒號不是連接埠
        Some((host, port)) if !port.ends_with(']') => (host, Some(port)),
        _ => (place, None),
    };
    let host = host.to_lowercase();
    if host.is_empty() || port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return None;
    }
    match scheme.as_deref() {
        Some("http" | "https") => Some(text.to_owned()),
        None if is_local(&host) || (port.is_some() && !host.contains('.')) => Some(format!("http://{text}")),
        None if host.contains('.') && !host.contains('@') => Some(format!("https://{text}")),
        _ => None,
    }
}

/// 給人看的簡短網址：網域加路徑
pub fn short(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.split(['?', '#']).next().unwrap_or(rest).trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::{complete, short};

    #[test]
    fn typed_text_becomes_a_full_address() {
        let cases = [
            ("example.com", "https://example.com"),
            (" example.com/a?b#c ", "https://example.com/a?b#c"),
            ("HTTP://Example.com", "HTTP://Example.com"),
            ("localhost:5173/app", "http://localhost:5173/app"),
            ("192.168.1.4:80", "http://192.168.1.4:80"),
            ("[::1]:3000", "http://[::1]:3000"),
            ("devbox:8080", "http://devbox:8080"),
        ];
        for (typed, expected) in cases {
            assert_eq!(complete(typed).as_deref(), Some(expected), "{typed}");
        }
        for typed in ["", "hello", "two words.com", "javascript:alert(1)", "file:///etc/passwd", "a@b.com", "x.com:99999"] {
            assert_eq!(complete(typed), None, "{typed}");
        }
        assert_eq!(short("https://a.com/x/?q#h"), "a.com/x");
    }
}
