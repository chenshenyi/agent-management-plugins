//! 寫在檔案裡的請求變成要送出去的內容：代換變數、決定走哪一種連線、把內容編成位元組。
//! 這裡不連網，做不到的直接拒絕，不會改送別的。

use std::io::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use serde_json::{Value, json};

use crate::parse::{Request, Variables};

/// 變數裡再引用變數最多幾層（也擋住繞圈）
const DEPTH: u32 = 10;
/// 代換後最長多少：幾層互相引用會倍增
const LONGEST: usize = 1024 * 1024;
/// 一個請求最多代換幾次：代出來是空的時候長度擋不住
const EXPANSIONS: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    Http,
    Tcp,
    /// 包在 TLS 裡的 TCP
    Tls,
    WebSocket,
}

/// 代換好、可以送的請求
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ready {
    pub transport: Transport,
    pub method: String,
    /// TCP 是 `主機:埠`
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// HTTP 的內容，或 TCP 連上後送的位元組
    pub body: Vec<u8>,
    /// WebSocket 連上後依序送的訊息
    pub messages: Vec<String>,
    pub graphql: bool,
    pub crlf: bool,
}

/// 為什麼不送
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Undefined(Vec<String>),
    FromFile,
    BadHeader(String),
    Address(String),
    /// 內容照寫的方式編不出來：是哪一種
    Body(String),
    /// 這個寫法還不支援
    Unsupported(String),
    /// 要簽章或雜湊的認證方式：照寫的送等於把密鑰交出去
    Authorization(String),
    /// 環境設定檔讀不懂，代出來的值可能不是使用者要的
    BrokenEnvironment(String),
    /// 整份清單代換出來太大
    TooLarge,
}

impl Ready {
    pub fn size(&self) -> usize {
        let headers: usize = self
            .headers
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        let messages: usize = self.messages.iter().map(String::len).sum();
        self.url.len() + headers + self.body.len() + messages
    }
}

struct Lookup<'data> {
    file: &'data Variables,
    environment: &'data Variables,
    missing: Vec<String>,
    expanded: u32,
    /// 前面幾段代換出來一共多長
    produced: usize,
}

impl Lookup<'_> {
    /// 檔案的變數優先於環境的
    fn expand(&mut self, text: &str, depth: u32, out: &mut String) {
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("{{") {
            let Some((inside, after)) = after.split_once("}}") else {
                break;
            };
            out.push_str(before);
            rest = after;
            let name = inside.trim();
            match self.file.get(name).or_else(|| self.environment.get(name)) {
                Some(value)
                    if depth < DEPTH
                        && self.produced + out.len() < LONGEST
                        && self.expanded < EXPANSIONS =>
                {
                    self.expanded += 1;
                    self.expand(value, depth + 1, out);
                }
                _ => {
                    if !self.missing.iter().any(|one| one == name) {
                        self.missing.push(name.to_owned());
                    }
                }
            }
        }
        out.push_str(rest);
    }

    fn value(&mut self, text: &str) -> String {
        let mut out = String::new();
        self.expand(text, 0, &mut out);
        self.produced += out.len();
        out
    }
}

/// REST Client 的寫法：`Basic 使用者:密碼`（或用空白分開）要編碼才送；已經編好的照送
fn basic(value: String) -> String {
    let Some((scheme, rest)) = value
        .split_once(' ')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
    else {
        return value;
    };
    let rest = rest.trim();
    // 使用者名稱沒有冒號的是空白分開的寫法，密碼裡可以有冒號
    let pair = if rest
        .split_whitespace()
        .next()
        .is_some_and(|user| user.contains(':'))
    {
        rest.to_owned()
    } else {
        match rest.split_once(' ') {
            Some((user, password)) => format!("{user}:{}", password.trim_start()),
            None => return value,
        }
    };
    format!("{scheme} {}", STANDARD.encode(pair))
}

/// REST Client 會代為簽章（AWS）或雜湊（Digest）的寫法；已經算好的標頭照送
fn unsupported(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once(' ')?;
    let mut words = rest.split_whitespace();
    let (first, second) = (words.next()?, words.next());
    let raw = if scheme.eq_ignore_ascii_case("digest") {
        !rest.contains('=')
    } else {
        scheme.eq_ignore_ascii_case("aws") && !first.contains(':') && second.is_some()
    };
    raw.then_some(scheme)
}

pub fn header<'data>(headers: &'data [(String, String)], wanted: &str) -> Option<&'data str> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
        .map(|(_, value)| value.as_str())
}

fn scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once("://")?;
    (!scheme.contains(['/', '?'])).then(|| scheme.to_ascii_lowercase())
}

/// 沒寫 `http://`（`ws://`）的補上；只寫路徑的用 `Host` 標頭
fn address(url: &str, headers: &[(String, String)], allowed: [&str; 2]) -> Result<String, Refusal> {
    let refused = || Refusal::Address(url.to_owned());
    if url.contains(char::is_whitespace) || url.is_empty() {
        return Err(refused());
    }
    if let Some(scheme) = scheme(url) {
        return if allowed.contains(&scheme.as_str()) {
            Ok(url.to_owned())
        } else {
            Err(refused())
        };
    }
    if url.starts_with('/') {
        let host = header(headers, "host").ok_or_else(refused)?;
        // TLS 慣用的埠：走明碼會把標頭裡的金鑰露出去
        let secure = host.ends_with(":443") || host.ends_with(":8443");
        return Ok(format!("{}://{host}{url}", allowed[usize::from(secure)]));
    }
    Ok(format!("{}://{url}", allowed[0]))
}

/// `主機:埠`
fn socket_address(url: &str) -> Result<String, Refusal> {
    let bare = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .trim_end_matches('/');
    match bare.rsplit_once(':') {
        Some((host, port))
            if !host.is_empty()
                && port.parse::<u16>().is_ok()
                && !bare.contains([' ', '/', '?', '@']) =>
        {
            Ok(bare.to_owned())
        }
        _ => Err(Refusal::Address(url.to_owned())),
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<char> = text.chars().filter(|one| !one.is_whitespace()).collect();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| u8::try_from(pair[0].to_digit(16)? * 16 + pair[1].to_digit(16)?).ok())
        .collect()
}

/// `# @body hex|base64`
fn binary(encoding: &str, text: &str) -> Result<Vec<u8>, Refusal> {
    let refused = || Refusal::Body(encoding.to_owned());
    match encoding {
        "hex" => unhex(text).ok_or_else(refused),
        "base64" => {
            let joined: String = text.chars().filter(|one| !one.is_whitespace()).collect();
            STANDARD.decode(joined).map_err(|_error| refused())
        }
        _ => Err(Refusal::Unsupported(format!("@body {encoding}"))),
    }
}

/// JSON 的數字換成整數或浮點；放不下的整數拒絕，不能改掉數值
enum Number {
    Signed(i64),
    Unsigned(u64),
    Float(f64),
}

fn number(value: &serde_json::Number) -> Option<Number> {
    if let Some(one) = value.as_u64() {
        return Some(Number::Unsigned(one));
    }
    if let Some(one) = value.as_i64() {
        return Some(Number::Signed(one));
    }
    value
        .to_string()
        .contains(['.', 'e', 'E'])
        .then(|| value.as_f64())
        .flatten()
        .map(Number::Float)
}

fn msgpack(value: &Value) -> Option<rmpv::Value> {
    Some(match value {
        Value::Null => rmpv::Value::Nil,
        Value::Bool(one) => (*one).into(),
        Value::Number(one) => match number(one)? {
            Number::Signed(one) => one.into(),
            Number::Unsigned(one) => one.into(),
            Number::Float(one) => one.into(),
        },
        Value::String(one) => one.as_str().into(),
        Value::Array(all) => rmpv::Value::Array(all.iter().map(msgpack).collect::<Option<_>>()?),
        Value::Object(all) => rmpv::Value::Map(
            all.iter()
                .map(|(name, one)| Some((name.as_str().into(), msgpack(one)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

fn cbor(value: &Value) -> Option<ciborium::Value> {
    use ciborium::Value as Cbor;
    Some(match value {
        Value::Null => Cbor::Null,
        Value::Bool(one) => Cbor::Bool(*one),
        Value::Number(one) => match number(one)? {
            Number::Signed(one) => Cbor::Integer(one.into()),
            Number::Unsigned(one) => Cbor::Integer(one.into()),
            Number::Float(one) => Cbor::Float(one),
        },
        Value::String(one) => Cbor::Text(one.clone()),
        Value::Array(all) => Cbor::Array(all.iter().map(cbor).collect::<Option<_>>()?),
        Value::Object(all) => Cbor::Map(
            all.iter()
                .map(|(name, one)| Some((Cbor::Text(name.clone()), cbor(one)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

/// 依標頭把文字內容編成二進位格式、再壓縮
fn encode(text: Vec<u8>, raw: bool, headers: &[(String, String)]) -> Result<Vec<u8>, Refusal> {
    let kind = header(headers, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut body = text;
    if !raw && !body.is_empty() && (kind.contains("msgpack") || kind.contains("cbor")) {
        let name = if kind.contains("cbor") {
            "CBOR"
        } else {
            "MessagePack"
        };
        let refused = || Refusal::Body(name.to_owned());
        let value: Value = serde_json::from_slice(&body).map_err(|_error| refused())?;
        let mut out = Vec::new();
        if name == "CBOR" {
            ciborium::into_writer(&cbor(&value).ok_or_else(refused)?, &mut out)
                .map_err(|_error| refused())?;
        } else {
            rmpv::encode::write_value(&mut out, &msgpack(&value).ok_or_else(refused)?)
                .map_err(|_error| refused())?;
        }
        body = out;
    }
    let compression = header(headers, "content-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let refused = |_error| Refusal::Body(compression.clone());
    // `# @body` 寫的就是最後的位元組，不再壓
    if raw || body.is_empty() {
        return Ok(body);
    }
    match compression.as_str() {
        "" | "identity" => Ok(body),
        "gzip" => {
            let mut out = GzEncoder::new(Vec::new(), Compression::default());
            out.write_all(&body).map_err(refused)?;
            out.finish().map_err(refused)
        }
        "deflate" => {
            let mut out = ZlibEncoder::new(Vec::new(), Compression::default());
            out.write_all(&body).map_err(refused)?;
            out.finish().map_err(refused)
        }
        other => Err(Refusal::Unsupported(format!("Content-Encoding: {other}"))),
    }
}

/// GraphQL 的寫法：查詢、空一行、變數（JSON 物件，可以省略）
fn graphql(text: &str) -> Result<Value, Refusal> {
    let text = text.trim_end();
    for (at, _) in text
        .match_indices("\n\n")
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let (query, rest) = (text[..at].trim(), text[at..].trim());
        if !rest.starts_with('{') || query.is_empty() {
            continue;
        }
        if let Ok(Value::Object(variables)) = serde_json::from_str(rest) {
            return Ok(json!({ "query": query, "variables": variables }));
        }
        // 長得像變數（`{"名稱":`）卻讀不懂：不能當成查詢的一部分送出去
        if rest[1..].trim_start().starts_with('"') {
            return Err(Refusal::Body("GraphQL variables".to_owned()));
        }
    }
    if text.trim().is_empty() {
        return Err(Refusal::Body("GraphQL".to_owned()));
    }
    Ok(json!({ "query": text.trim() }))
}

/// `===` 分開的訊息
fn messages(body: &[String]) -> Result<Vec<String>, Refusal> {
    let mut found = vec![String::new()];
    for line in body {
        if let Some(rest) = line.strip_prefix("===") {
            if !rest.trim().is_empty() {
                return Err(Refusal::Unsupported(line.trim().to_owned()));
            }
            found.push(String::new());
        } else if let Some(last) = found.last_mut() {
            last.push_str(line);
            last.push('\n');
        }
    }
    Ok(found
        .into_iter()
        .map(|one| one.trim_matches('\n').to_owned())
        .filter(|one| !one.is_empty())
        .collect())
}

fn joined(request: &Request, kind: &str) -> String {
    if kind.contains("x-www-form-urlencoded") {
        // 一個參數一行的寫法：`&` 開頭的接回上一行
        let mut joined = String::new();
        for (index, line) in request.body.iter().enumerate() {
            if index > 0 && !line.trim_start().starts_with('&') {
                joined.push('\n');
            }
            joined.push_str(if index > 0 { line.trim_start() } else { line });
        }
        joined
    } else if kind.starts_with("multipart/") {
        // 格式規定用 CRLF，最後一行也要
        request
            .body
            .iter()
            .map(|line| format!("{line}\r\n"))
            .collect()
    } else {
        request.body.join("\n")
    }
}

pub fn resolve(
    request: &Request,
    file: &Variables,
    environment: &Variables,
) -> Result<Ready, Refusal> {
    if request.from_file {
        return Err(Refusal::FromFile);
    }
    if let Some(line) = &request.bad_header {
        return Err(Refusal::BadHeader(line.clone()));
    }
    let mut lookup = Lookup {
        file,
        environment,
        missing: Vec::new(),
        expanded: 0,
        produced: 0,
    };
    let url = lookup.value(&request.url);
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|(name, value)| {
            let value = lookup.value(value);
            let value = if name.eq_ignore_ascii_case("authorization") {
                basic(value)
            } else {
                value
            };
            (name.clone(), value)
        })
        .collect();
    if let Some(scheme) = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        .find_map(|(_, value)| unsupported(value))
    {
        return Err(Refusal::Authorization(scheme.to_owned()));
    }
    let kind = header(&headers, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let transport = match (request.method.as_str(), scheme(&url).as_deref()) {
        ("TCP", _) | (_, Some("tcp")) => Transport::Tcp,
        ("TLS", _) | (_, Some("tls")) => Transport::Tls,
        ("WEBSOCKET" | "WS", _) | (_, Some("ws" | "wss")) => Transport::WebSocket,
        _ => Transport::Http,
    };
    // 內容只代換一次（次數與長度有上限）：HTTP 整段，socket 要一則一則分所以一行一行
    let (lines, text) = if transport == Transport::Http {
        (Vec::new(), lookup.value(&joined(request, &kind)))
    } else {
        let lines: Vec<String> = request.body.iter().map(|line| lookup.value(line)).collect();
        (lines, String::new())
    };
    if !lookup.missing.is_empty() {
        return Err(Refusal::Undefined(lookup.missing));
    }
    let is_graphql = request.method == "GRAPHQL"
        || header(&headers, "x-request-type")
            .is_some_and(|one| one.eq_ignore_ascii_case("graphql"));
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("x-request-type"));
    let mut ready = Ready {
        transport,
        method: request.method.clone(),
        url: String::new(),
        headers,
        body: Vec::new(),
        messages: Vec::new(),
        graphql: is_graphql,
        crlf: request.crlf,
    };
    let encoding = request.encoding.as_deref();
    match transport {
        Transport::Http => {
            ready.url = address(&url, &ready.headers, ["http", "https"])?;
            let mut text = text;
            // 一行一筆的格式最後一行也要換行
            let by_line = ["ndjson", "jsonlines"].iter().any(|one| kind.contains(one))
                || ["/_bulk", "/_msearch"].iter().any(|one| {
                    url.split('?')
                        .next()
                        .is_some_and(|path| path.ends_with(one))
                });
            if by_line && !text.is_empty() {
                text.push('\n');
            }
            let mut body = text.into_bytes();
            if is_graphql {
                if ready.method == "GRAPHQL" {
                    "POST".clone_into(&mut ready.method);
                }
                body = graphql(&String::from_utf8_lossy(&body))?
                    .to_string()
                    .into_bytes();
                if header(&ready.headers, "content-type").is_none() {
                    ready
                        .headers
                        .push(("Content-Type".to_owned(), "application/json".to_owned()));
                }
            }
            if let Some(encoding) = encoding {
                body = binary(encoding, &String::from_utf8_lossy(&body))?;
            }
            ready.body = encode(body, encoding.is_some(), &ready.headers)?;
        }
        Transport::WebSocket => {
            // 訊息只送文字：照送的話 hex 原文會被當成內容
            if let Some(encoding) = encoding {
                return Err(Refusal::Unsupported(format!(
                    "@body {encoding} (WebSocket)"
                )));
            }
            ready.url = address(&url, &ready.headers, ["ws", "wss"])?;
            "WEBSOCKET".clone_into(&mut ready.method);
            ready.messages = if is_graphql {
                vec![graphql(&lines.join("\n"))?.to_string()]
            } else {
                messages(&lines)?
            };
        }
        Transport::Tcp | Transport::Tls => {
            ready.url = socket_address(&url)?;
            if let Some((name, value)) = ready.headers.first() {
                return Err(Refusal::BadHeader(format!("{name}: {value}")));
            }
            let end = if request.crlf { "\r\n" } else { "\n" };
            ready.body = match encoding {
                Some(encoding) => binary(encoding, &lines.join("\n"))?,
                None if lines.is_empty() => Vec::new(),
                None => lines
                    .iter()
                    .map(|line| format!("{line}{end}"))
                    .collect::<String>()
                    .into_bytes(),
            };
        }
    }
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use super::{Refusal, Transport, resolve};
    use crate::parse::{Variables, parse};

    fn environment(all: &[(&str, &str)]) -> Variables {
        all.iter()
            .map(|&(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    #[test]
    fn reads_the_usual_shapes() {
        let file = parse(
            "\u{feff}@host = http://{{address}}\r\n@address=127.0.0.1:1\r\n\r\n### List\r\n# a comment\r\nGET {{host}}/users\r\n    ?page=1\r\n    &size=2 HTTP/1.1\r\nAccept: application/json\r\n// another\r\n\r\n###\r\n# @name create\r\nPOST {{host}}/users\r\nContent-Type: application/json\r\n\r\n{\r\n  \"a\": \"{{ who }}\"\r\n}\r\n\r\n> {%\r\n client.log(1)\r\n%}\r\n\r\n### only a note\r\n# nothing\r\n###\r\nexample.test/ping\r\n",
        );
        assert_eq!(file.requests.len(), 3);
        let [list, create, bare] = &file.requests[..] else {
            panic!()
        };
        assert_eq!(
            (list.name.as_str(), list.line, create.name.as_str()),
            ("List", 6, "create")
        );
        let ready = resolve(list, &file.variables, &Variables::new()).unwrap();
        assert_eq!(ready.url, "http://127.0.0.1:1/users?page=1&size=2");
        assert_eq!(
            ready.headers,
            [("Accept".to_owned(), "application/json".to_owned())]
        );
        let ready = resolve(
            create,
            &file.variables,
            &environment(&[("who", "me"), ("host", "ignored")]),
        )
        .unwrap();
        assert_eq!(ready.body, b"{\n  \"a\": \"me\"\n}", "腳本不能跟著送出去");
        assert_eq!(ready.url, "http://127.0.0.1:1/users");
        assert_eq!(
            (bare.method.as_str(), bare.url.as_str()),
            ("GET", "example.test/ping")
        );
        assert_eq!(
            resolve(bare, &file.variables, &Variables::new())
                .unwrap()
                .url,
            "http://example.test/ping"
        );
    }

    #[test]
    fn refuses_instead_of_sending_something_else() {
        let none = Variables::new();
        let refusal = |text: &str| {
            let file = parse(text);
            resolve(&file.requests[0], &file.variables, &none).unwrap_err()
        };
        assert_eq!(
            refusal("GET http://{{host}}/{{$guid}}/{{host}}"),
            Refusal::Undefined(vec!["host".to_owned(), "$guid".to_owned()])
        );
        assert_eq!(
            refusal("@a = {{b}}\n@b = {{a}}\nGET {{a}}"),
            Refusal::Undefined(vec!["a".to_owned()])
        );
        assert_eq!(
            refusal("POST http://x\n\n< ./secret.json"),
            Refusal::FromFile
        );
        assert_eq!(
            refusal("GET http://x\nnot a header"),
            Refusal::BadHeader("not a header".to_owned())
        );
        assert!(matches!(
            refusal("GET file:///etc/passwd"),
            Refusal::Address(_)
        ));
        assert!(matches!(refusal("GET /no/host"), Refusal::Address(_)));
        // 每層兩倍：不能吃光記憶體
        let mut bomb = String::new();
        for level in 0..9 {
            bomb.push_str(&format!(
                "@v{level} = {{{{v{}}}}}{{{{v{}}}}}{{{{v{}}}}}{{{{v{}}}}}{{{{v{}}}}}\n",
                level + 1,
                level + 1,
                level + 1,
                level + 1,
                level + 1
            ));
        }
        bomb.push_str(&format!(
            "@v9 = {}\nGET http://x/{{{{v0}}}}",
            "y".repeat(1000)
        ));
        assert!(matches!(refusal(&bomb), Refusal::Undefined(_)));
    }

    #[test]
    fn small_habits_of_rest_client() {
        let none = Variables::new();
        let ready = |text: &str| {
            let file = parse(text);
            resolve(&file.requests[0], &file.variables, &none).unwrap()
        };
        let found = ready("post http://x\n?a=1\n# &b=2\n&c=3");
        assert_eq!(
            (found.method.as_str(), found.url.as_str()),
            ("POST", "http://x?a=1&c=3")
        );
        for written in [
            "Basic admin:secret",
            "Basic admin secret",
            "Basic YWRtaW46c2VjcmV0",
        ] {
            let found = ready(&format!("GET http://x\nAuthorization: {written}"));
            assert_eq!(found.headers[0].1, "Basic YWRtaW46c2VjcmV0", "{written}");
        }
    }

    #[test]
    fn variables_that_expand_to_nothing_stop_too() {
        let mut bomb = String::new();
        for level in 0..9 {
            bomb.push_str(&format!(
                "@v{level} = {}\n",
                format!("{{{{v{}}}}}", level + 1).repeat(20)
            ));
        }
        bomb.push_str("@v9 =\nGET http://x/{{v0}}");
        let file = parse(&bomb);
        let outcome = resolve(&file.requests[0], &file.variables, &Variables::new());
        assert!(matches!(outcome, Err(Refusal::Undefined(_))));
    }

    #[test]
    fn form_and_multipart_bodies_and_a_host_header() {
        let file = parse(
            "POST /a\nHost: h:1\nContent-Type: application/x-www-form-urlencoded\n\na=1\n  &b=2",
        );
        let ready = resolve(&file.requests[0], &file.variables, &Variables::new()).unwrap();
        assert_eq!(
            (ready.url.as_str(), &ready.body[..]),
            ("http://h:1/a", &b"a=1&b=2"[..])
        );
        let file = parse(
            "POST http://x\nContent-Type: multipart/form-data; boundary=b\n\n--b\n\nv\n--b--",
        );
        let ready = resolve(&file.requests[0], &file.variables, &Variables::new()).unwrap();
        assert_eq!(ready.body, b"--b\r\n\r\nv\r\n--b--\r\n");
    }

    #[test]
    fn credentials_are_not_sent_raw_or_in_the_clear() {
        let none = Variables::new();
        let outcome = |text: &str| {
            let file = parse(text);
            resolve(&file.requests[0], &file.variables, &none)
        };
        for written in ["AWS AKIA secret", "Digest me password"] {
            let found = outcome(&format!("GET http://x\nAuthorization: {written}"));
            assert!(matches!(found, Err(Refusal::Authorization(_))), "{written}");
        }
        for written in [
            "AWS AKIA:signature",
            "Digest username=\"a\", nonce=\"b\"",
            "Bearer a b",
        ] {
            assert!(
                outcome(&format!("GET http://x\nAuthorization: {written}")).is_ok(),
                "{written}"
            );
        }
        assert_eq!(
            outcome("GET /me\nHost: h:443").unwrap().url,
            "https://h:443/me"
        );
        let found = outcome("GET http://x\nAuthorization: Basic admin se:cret").unwrap();
        assert_eq!(found.headers[0].1, "Basic YWRtaW46c2U6Y3JldA==");
        assert_eq!(
            outcome("POST http://x/_bulk\n\n{}\n{}\n").unwrap().body,
            b"{}\n{}\n"
        );
    }

    fn ready(text: &str) -> Result<super::Ready, Refusal> {
        let file = parse(text);
        resolve(&file.requests[0], &file.variables, &Variables::new())
    }

    #[test]
    fn graphql_becomes_json() {
        let json = |text: &str| {
            let found = ready(text).unwrap();
            assert!(found.graphql && found.method == "POST", "{found:?}");
            assert_eq!(
                found.headers,
                [("Content-Type".to_owned(), "application/json".to_owned())]
            );
            serde_json::from_slice::<serde_json::Value>(&found.body).unwrap()
        };
        let found = json(
            "POST http://x\nX-REQUEST-TYPE: GraphQL\n\nquery A($id: ID) {\n  a(id: $id)\n}\n\n{\"id\": 1}",
        );
        assert_eq!(
            found,
            serde_json::json!({"query": "query A($id: ID) {\n  a(id: $id)\n}", "variables": {"id": 1}})
        );
        // 匿名查詢也以 `{` 開頭、中間有空行
        assert_eq!(
            json("GRAPHQL http://x\n\n{\n  a\n\n  b\n}")["query"],
            "{\n  a\n\n  b\n}"
        );
        assert!(matches!(
            ready("GRAPHQL http://x\n\n{ a }\n\n{\"id\": }"),
            Err(Refusal::Body(_))
        ));
    }

    #[test]
    fn sockets_and_their_messages() {
        let found = ready("WEBSOCKET example.test/a\n\n{\"a\": 1}\n===\ntwo\nlines").unwrap();
        assert_eq!(
            (found.transport, found.url.as_str()),
            (Transport::WebSocket, "ws://example.test/a")
        );
        assert_eq!(found.messages, ["{\"a\": 1}", "two\nlines"]);
        assert_eq!(ready("wss://h/p").unwrap().transport, Transport::WebSocket);
        let found = ready("# @crlf\nTCP h:6379\n\nPING").unwrap();
        assert_eq!(
            (found.transport, &found.body[..]),
            (Transport::Tcp, &b"PING\r\n"[..])
        );
        assert_eq!(ready("tls://h:443").unwrap().transport, Transport::Tls);
        assert!(matches!(ready("TCP h"), Err(Refusal::Address(_))));
        assert!(matches!(ready("TCP h:1\nA: b"), Err(Refusal::BadHeader(_))));
        assert!(matches!(
            ready("WS h\n\na\n=== wait-for-server\nb"),
            Err(Refusal::Unsupported(_))
        ));
    }

    #[test]
    fn many_variables_in_a_body_are_fine() {
        let body = "{{a}}\n".repeat(600);
        for first in ["POST http://x", "TCP h:1"] {
            let found = ready(&format!("@a = 1\n{first}\n\n{body}")).unwrap();
            assert!(found.body.starts_with(b"1\n1\n"), "{first}");
        }
    }

    #[test]
    fn a_socket_never_sends_the_spelling_of_bytes() {
        let found = ready("# @body hex\nWEBSOCKET h\n\n0a ff");
        assert!(matches!(found, Err(Refusal::Unsupported(_))), "{found:?}");
    }

    #[test]
    fn bodies_become_bytes() {
        assert_eq!(
            ready("# @body hex\nPOST http://x\n\n0a FF\n10")
                .unwrap()
                .body,
            [10, 255, 16]
        );
        assert_eq!(
            ready("# @body base64\nPOST http://x\n\nAQID").unwrap().body,
            [1, 2, 3]
        );
        assert!(matches!(
            ready("# @body hex\nPOST http://x\n\nzz"),
            Err(Refusal::Body(_))
        ));
        let found =
            ready("POST http://x\nContent-Type: application/msgpack\n\n{\"a\": 1}").unwrap();
        assert_eq!(found.body, [0x81, 0xa1, b'a', 1]);
        let found = ready("POST http://x\nContent-Type: application/cbor\n\n{\"a\": 1}").unwrap();
        assert_eq!(found.body, [0xa1, 0x61, b'a', 1]);
        let found = ready("POST http://x\nContent-Encoding: gzip\n\nhello").unwrap();
        assert_eq!(&found.body[..2], [0x1f, 0x8b]);
        assert!(matches!(
            ready("POST http://x\nContent-Encoding: br\n\nhello"),
            Err(Refusal::Unsupported(_))
        ));
        let large =
            "POST http://x\nContent-Type: application/cbor\n\n123456789012345678901234567890";
        assert!(
            matches!(ready(large), Err(Refusal::Body(_))),
            "放不下的整數不能改成別的值"
        );
    }
}
