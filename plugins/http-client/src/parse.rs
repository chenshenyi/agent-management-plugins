//! `.http`／`.rest` 檔的格式（VS Code REST Client 那一套）：`###` 分開請求、`@名稱 = 值` 是檔案的變數、
//! `{{名稱}}` 代換。回應處理腳本、讀檔當內容之類的不做。

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

pub type Variables = BTreeMap<String, String>;

/// 變數裡再引用變數最多幾層（也擋住繞圈）
const DEPTH: u32 = 10;
/// 代換後最長多少：幾層互相引用會倍增
const LONGEST: usize = 1024 * 1024;
/// 一個請求最多代換幾次：代出來是空的時候長度擋不住
const EXPANSIONS: u32 = 1000;

/// 寫在檔案裡、還沒代換的一個請求
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// 標頭裡看不懂的一行
    pub bad_header: Option<String>,
    pub body: Vec<String>,
    /// 內容要從另一個檔案讀（`< 路徑`）
    pub from_file: bool,
    /// 請求那一行在第幾行（1 起）
    pub line: u32,
}

impl Request {
    /// 有沒有要代換的地方
    pub fn templated(&self) -> bool {
        let headers = self.headers.iter().map(|(_, value)| value);
        std::iter::once(&self.url)
            .chain(headers)
            .chain(&self.body)
            .any(|one| one.contains("{{"))
    }
}

#[derive(Debug, Default)]
pub struct File {
    pub variables: Variables,
    pub requests: Vec<Request>,
}

/// 代換好、可以送的請求
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ready {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Ready {
    pub fn size(&self) -> usize {
        let headers: usize = self
            .headers
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum();
        self.url.len() + headers + self.body.len()
    }
}

/// 為什麼不送
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Undefined(Vec<String>),
    FromFile,
    BadHeader(String),
    Address(String),
    /// 要簽章或雜湊的認證方式：照寫的送等於把密鑰交出去
    Authorization(String),
    /// 環境設定檔讀不懂，代出來的值可能不是使用者要的
    BrokenEnvironment(String),
    /// 整份清單代換出來太大
    TooLarge,
}

fn is_comment(line: &str) -> bool {
    line.starts_with('#') || line.starts_with("//")
}

/// `# @name 名稱` 或 `// @name 名稱`
fn named(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix('#')
        .or_else(|| line.strip_prefix("//"))?
        .trim_start();
    let rest = rest.strip_prefix("@name")?;
    rest.starts_with([' ', '\t', '='])
        .then(|| rest.trim_start_matches([' ', '\t', '=']).trim_end())
}

fn variable(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.strip_prefix('@')?.split_once('=')?;
    let name = name.trim();
    (!name.is_empty() && !name.contains(char::is_whitespace)).then(|| (name, value.trim()))
}

/// `方法 網址 HTTP/1.1`（續行已經接上），方法與版本都可以省略
fn request_line(line: &str) -> (String, String) {
    let line = match line.rsplit_once(char::is_whitespace) {
        Some((rest, version)) if version.starts_with("HTTP/") => rest.trim_end(),
        _ => line,
    };
    let known = |word: &str| {
        [
            "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "CONNECT",
        ]
        .iter()
        .any(|one| word.eq_ignore_ascii_case(one))
    };
    // 常見的方法不分大小寫；自訂的要全大寫
    let custom = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|one| one.is_ascii_uppercase() || one == '-')
    };
    match line.split_once(char::is_whitespace) {
        Some((method, url)) if known(method) || custom(method) => {
            (method.to_ascii_uppercase(), url.trim().to_owned())
        }
        _ => ("GET".to_owned(), line.to_owned()),
    }
}

/// 內容裡不是要送出去的部分開始了：回應處理腳本、存回應、比對上次回應
fn after_body(line: &str) -> bool {
    line.starts_with("> {%")
        || line
            .strip_prefix("> ")
            .is_some_and(|path| path.trim_end().ends_with(".js"))
        || line.starts_with(">> ")
        || line.starts_with(">>! ")
        || line.starts_with("<> ")
}

/// 一段（兩個 `###` 之間）裡的請求；只有變數與註解的段落沒有
fn block(title: &str, lines: &[(u32, &str)], variables: &mut Variables) -> Option<Request> {
    let mut request = Request {
        name: title.to_owned(),
        ..Request::default()
    };
    let mut lines = lines.iter().copied();
    let mut script = false;
    let mut first = loop {
        let (number, line) = lines.next()?;
        let line = line.trim();
        // 送出前的腳本不執行，整段跳過
        if script || line.starts_with("< {%") {
            script = !line.ends_with("%}");
        } else if let Some(name) = named(line) {
            name.clone_into(&mut request.name);
        } else if let Some((name, value)) = variable(line) {
            variables.insert(name.to_owned(), value.to_owned());
        } else if !line.is_empty() && !is_comment(line) {
            request.line = number;
            break line.to_owned();
        }
    };
    let mut continuing = true;
    for (_, line) in lines.by_ref() {
        let trimmed = line.trim();
        if continuing && trimmed.starts_with(['?', '&']) {
            first.push_str(trimmed);
            continue;
        }
        // 暫時拿掉一個參數：續行還沒結束
        if continuing && is_comment(trimmed) {
            continue;
        }
        continuing = false;
        // 標頭到這裡為止；回應處理腳本直接接在標頭後面的，下面不會當成內容
        if trimmed.is_empty() || after_body(trimmed) {
            if !trimmed.is_empty() {
                lines.by_ref().for_each(drop);
            }
            break;
        }
        if is_comment(trimmed) {
            continue;
        }
        match trimmed.split_once(':') {
            Some((name, value)) if !name.is_empty() && !name.contains(char::is_whitespace) => {
                request
                    .headers
                    .push((name.to_owned(), value.trim().to_owned()));
            }
            _ => request.bad_header = Some(trimmed.to_owned()),
        }
    }
    (request.method, request.url) = request_line(&first);
    for (_, line) in lines {
        if after_body(line) {
            break;
        }
        request.from_file |= line.starts_with("< ") || line.starts_with("<@");
        request.body.push(line.to_owned());
    }
    while request
        .body
        .last()
        .is_some_and(|line| line.trim().is_empty())
    {
        request.body.pop();
    }
    Some(request)
}

pub fn parse(text: &str) -> File {
    let mut file = File::default();
    let mut title = "";
    let mut lines = Vec::new();
    for (number, line) in (1u32..).zip(text.trim_start_matches('\u{feff}').lines()) {
        if let Some(rest) = line.strip_prefix("###") {
            file.requests
                .extend(block(title, &lines, &mut file.variables));
            title = rest.trim_start_matches('#').trim();
            lines.clear();
        } else {
            lines.push((number, line));
        }
    }
    file.requests
        .extend(block(title, &lines, &mut file.variables));
    file
}

struct Lookup<'data> {
    file: &'data Variables,
    environment: &'data Variables,
    missing: Vec<String>,
    expanded: u32,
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
                    if depth < DEPTH && out.len() < LONGEST && self.expanded < EXPANSIONS =>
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
        out
    }
}

/// 沒寫 `http://` 的補上；只寫路徑的用 `Host` 標頭
fn address(url: &str, headers: &[(String, String)]) -> Result<String, Refusal> {
    let refused = || Refusal::Address(url.to_owned());
    if url.contains(char::is_whitespace) || url.is_empty() {
        return Err(refused());
    }
    if let Some((scheme, _)) = url.split_once("://")
        && !scheme.contains(['/', '?'])
    {
        return if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            Ok(url.to_owned())
        } else {
            Err(refused())
        };
    }
    if url.starts_with('/') {
        let host = &headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("host"))
            .ok_or_else(refused)?
            .1;
        // TLS 慣用的埠：走明碼會把標頭裡的金鑰露出去
        let scheme = if host.ends_with(":443") || host.ends_with(":8443") {
            "https"
        } else {
            "http"
        };
        return Ok(format!("{scheme}://{host}{url}"));
    }
    Ok(format!("http://{url}"))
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
    };
    let url = lookup.value(&request.url);
    let headers: Vec<(String, String)> = request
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
    let kind = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.to_ascii_lowercase())
        .unwrap_or_default();
    let body = if kind.contains("x-www-form-urlencoded") {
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
        let mut joined = request.body.join("\n");
        // 一行一筆的格式最後一行也要換行
        let by_line = ["ndjson", "jsonlines"].iter().any(|one| kind.contains(one))
            || ["/_bulk", "/_msearch"].iter().any(|one| {
                url.split('?')
                    .next()
                    .is_some_and(|path| path.ends_with(one))
            });
        if by_line && !joined.is_empty() {
            joined.push('\n');
        }
        joined
    };
    let body = lookup.value(&body);
    if !lookup.missing.is_empty() {
        return Err(Refusal::Undefined(lookup.missing));
    }
    let url = address(&url, &headers)?;
    Ok(Ready {
        method: request.method.clone(),
        url,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::{Refusal, Variables, parse, resolve};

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
        assert_eq!(ready.body, "{\n  \"a\": \"me\"\n}", "腳本不能跟著送出去");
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
            (ready.url.as_str(), ready.body.as_str()),
            ("http://h:1/a", "a=1&b=2")
        );
        let file = parse(
            "POST http://x\nContent-Type: multipart/form-data; boundary=b\n\n--b\n\nv\n--b--",
        );
        let ready = resolve(&file.requests[0], &file.variables, &Variables::new()).unwrap();
        assert_eq!(ready.body, "--b\r\n\r\nv\r\n--b--\r\n");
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
            "{}\n{}\n"
        );
    }
}
