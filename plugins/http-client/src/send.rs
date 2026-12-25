//! 送一個請求，只留回應的開頭。在另一條執行緒跑：主程式 10 秒沒回答就停掉行程。

use std::io::Read as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::tls::TlsConfig;
use ureq::{Agent, http};

use crate::parse::Ready;

/// 整個請求最久多久
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// 回應最多讀多少
const READ: usize = 64 * 1024;
/// 分頁上最多顯示幾個字、幾行
const SHOWN_CHARS: usize = 1500;
const SHOWN_LINES: usize = 30;

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub reason: String,
    pub kind: String,
    /// 轉址的目的地（不跟著走）
    pub location: String,
    pub elapsed: Duration,
    pub body: Body,
    /// 內容讀到一半出錯（不是時限到了）
    pub broken: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Body {
    Empty,
    /// 二進位內容的大小（讀到的部分）
    Binary(usize),
    /// 開頭與是不是截短了
    Text(String, bool),
}

#[derive(Debug)]
pub enum Failure {
    TimedOut,
    Other(String),
}

impl From<ureq::Error> for Failure {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(_) => Self::TimedOut,
            other => Self::Other(other.to_string()),
        }
    }
}

fn preview(bytes: &[u8], cut: bool) -> Body {
    if bytes.is_empty() {
        return if cut {
            Body::Text(String::new(), true)
        } else {
            Body::Empty
        };
    }
    if bytes.contains(&0) {
        return Body::Binary(bytes.len());
    }
    // 整份讀完的 JSON 排版過比較看得懂
    let pretty = (!cut)
        .then(|| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .flatten()
        .filter(|value| value.is_object() || value.is_array())
        .and_then(|value| serde_json::to_string_pretty(&value).ok());
    let text = pretty.map_or_else(|| String::from_utf8_lossy(bytes), Into::into);
    let mut shown: String = text.split_inclusive('\n').take(SHOWN_LINES).collect();
    if let Some((end, _)) = shown.char_indices().nth(SHOWN_CHARS) {
        shown.truncate(end);
    }
    let shortened = cut || shown.len() < text.len();
    Body::Text(shown.trim_end().to_owned(), shortened)
}

/// aws-lc 建置時要更多工具，沙箱裡的安裝不一定有
#[expect(
    deprecated,
    reason = "rustls 建議 aws-lc（有後量子演算法）；這裡用 ring"
)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn exchange(ready: &Ready, timeout: Duration) -> Result<Answer, Failure> {
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(provider()))
        .build();
    let agent: Agent = Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(timeout))
        // 4xx、5xx 是要看的結果，不是錯誤
        .http_status_as_error(false)
        // 轉址照原樣顯示：標頭裡的金鑰不會跟著跑到別的主機
        .max_redirects(0)
        .max_redirects_will_error(false)
        .allow_non_standard_methods(true)
        .proxy(None)
        .user_agent("agent-management-http-client")
        .build()
        .into();
    let invalid = |error: &dyn std::fmt::Display| Failure::Other(error.to_string());
    let method =
        http::Method::from_bytes(ready.method.as_bytes()).map_err(|error| invalid(&error))?;
    let mut builder = http::Request::builder().method(method).uri(&ready.url);
    // 長度照實際內容算、壓縮方式只要解得開的：照抄來的這兩個會弄壞請求或回應
    let managed = |name: &str| {
        name.eq_ignore_ascii_case("content-length") || name.eq_ignore_ascii_case("accept-encoding")
    };
    for (name, value) in ready.headers.iter().filter(|(name, _)| !managed(name)) {
        builder = builder.header(name, value);
    }
    let started = Instant::now();
    // 這幾個方法沒內容時也要寫 `Content-Length: 0`，不給的話 ureq 用 chunked
    let expects_body = matches!(ready.method.as_str(), "POST" | "PUT" | "PATCH");
    let mut response = if ready.body.is_empty() && !expects_body {
        agent.run(builder.body(()).map_err(|error| invalid(&error))?)?
    } else {
        agent.run(
            builder
                .body(ready.body.as_str())
                .map_err(|error| invalid(&error))?,
        )?
    };
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|one| String::from_utf8_lossy(one.as_bytes()).into_owned())
            .unwrap_or_default()
    };
    let (kind, location) = (header("content-type"), header("location"));
    let status = response.status();
    let mut reader = response.body_mut().as_reader();
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let mut broken = None;
    let cut = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break false,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            // 串流的回應到時限還沒結束：狀態碼已經拿到了，內容有多少顯示多少
            Err(error) => {
                let timed_out = error.kind() == std::io::ErrorKind::TimedOut
                    || error
                        .get_ref()
                        .and_then(|one| one.downcast_ref::<ureq::Error>())
                        .is_some_and(|one| matches!(one, ureq::Error::Timeout(_)));
                broken = (!timed_out).then(|| error.to_string());
                break true;
            }
        }
        if bytes.len() > READ {
            bytes.truncate(READ);
            break true;
        }
    };
    Ok(Answer {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or_default().to_owned(),
        kind,
        location,
        elapsed: started.elapsed(),
        body: preview(&bytes, cut),
        broken,
    })
}

pub fn send(ready: &Ready) -> Result<Answer, Failure> {
    exchange(ready, TIMEOUT)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Body, Failure, exchange, preview, send};
    use crate::parse::Ready;
    use crate::server::Server;

    fn ready(method: &str, url: String, body: &str) -> Ready {
        let headers = vec![("X-Test".to_owned(), "1".to_owned())];
        Ready {
            method: method.to_owned(),
            url,
            headers,
            body: body.to_owned(),
        }
    }

    #[test]
    fn any_method_sends_its_body_and_errors_are_results() {
        let server = Server::start(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope",
        );
        for method in ["GET", "DELETE", "POST", "PATCH", "PURGE"] {
            let answer = send(&ready(method, server.url("/x"), "hello")).unwrap();
            assert_eq!(
                (answer.status, &answer.body),
                (404, &Body::Text("nope".to_owned(), false)),
                "{method}"
            );
            let seen = server.seen().pop().unwrap();
            assert!(
                seen.starts_with(&format!("{method} /x HTTP/1.1\r\n")),
                "{seen}"
            );
            assert!(
                seen.to_ascii_lowercase().contains("x-test: 1") && seen.ends_with("hello"),
                "{seen}"
            );
        }
        send(&ready("GET", server.url("/y"), "")).unwrap();
        for method in ["POST", "PUT", "PATCH"] {
            send(&ready(method, server.url("/empty"), "")).unwrap();
            let seen = server.seen().pop().unwrap().to_ascii_lowercase();
            assert!(
                seen.contains("content-length: 0") && !seen.contains("chunked"),
                "{seen}"
            );
        }
        assert_eq!(server.seen().len(), 9);
    }

    #[test]
    fn redirects_are_shown_not_followed() {
        let server = Server::start(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let answer = send(&ready("POST", server.url("/a"), "body")).unwrap();
        assert_eq!(
            (answer.status, answer.location.as_str(), server.seen().len()),
            (307, "/next", 1)
        );
    }

    #[test]
    fn large_slow_and_missing_answers() {
        let large = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{}",
            "a".repeat(1 << 20)
        );
        let server = Server::start(&large);
        let answer = send(&ready("GET", server.url("/"), "")).unwrap();
        let Body::Text(text, true) = answer.body else {
            panic!("{:?}", answer.body)
        };
        assert_eq!(text.len(), 1500);
        // 只回一部分就不動了
        let stuck = Server::holding("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart");
        let answer = exchange(
            &ready("GET", stuck.url("/"), ""),
            Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(answer.body, Body::Text("part".to_owned(), true));
        // 標頭到了、內容一直不來
        let headers = Server::holding("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n");
        let answer = exchange(
            &ready("GET", headers.url("/"), ""),
            Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(
            (answer.status, answer.body),
            (200, Body::Text(String::new(), true))
        );
        let silent = Server::holding("");
        let outcome = exchange(
            &ready("GET", silent.url("/"), ""),
            Duration::from_millis(300),
        );
        assert!(matches!(outcome, Err(Failure::TimedOut)), "{outcome:?}");
        let nobody = ready("GET", "http://127.0.0.1:1/".to_owned(), "");
        assert!(matches!(send(&nobody), Err(Failure::Other(_))));
    }

    #[test]
    fn a_broken_answer_is_not_shown_as_complete() {
        let server = Server::start(
            "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npart",
        );
        let mut request = ready("POST", server.url("/"), "hello");
        request.headers = vec![("Content-Length".to_owned(), "1".to_owned())];
        let answer = send(&request).unwrap();
        assert!(answer.broken.is_some(), "{answer:?}");
        assert!(server.seen().pop().unwrap().ends_with("hello"));
    }

    #[test]
    fn previews() {
        assert_eq!(preview(b"", false), Body::Empty);
        assert_eq!(preview(b"a\0b", false), Body::Binary(3));
        // 排版不能改掉順序與數值
        let shown = "{\n  \"b\": 123456789012345678901234567890,\n  \"a\": 1.10\n}";
        let sent = br#"{"b":123456789012345678901234567890,"a":1.10}"#;
        assert_eq!(preview(sent, false), Body::Text(shown.to_owned(), false));
        let Body::Text(text, cut) = preview("行\n".repeat(100).as_bytes(), false) else {
            panic!()
        };
        assert_eq!((text.lines().count(), cut), (30, true));
    }
}
