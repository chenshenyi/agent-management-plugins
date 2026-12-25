//! `.http`／`.rest` 檔的格式（VS Code REST Client 那一套）：`###` 分開請求、`@名稱 = 值` 是檔案的變數、
//! `{{名稱}}` 代換。回應處理腳本、讀檔當內容之類的不做。

use std::collections::BTreeMap;

pub type Variables = BTreeMap<String, String>;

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
    /// `# @body hex`、`# @body base64`：內容是二進位的寫法
    pub encoding: Option<String>,
    /// `# @crlf`：TCP 的每一行用 CRLF 結尾
    pub crlf: bool,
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

fn is_comment(line: &str) -> bool {
    line.starts_with('#') || line.starts_with("//")
}

/// `# @crlf`、`# @body hex` 這種指示；回後面接的字
fn directive<'line>(line: &'line str, name: &str) -> Option<&'line str> {
    let rest = line
        .strip_prefix('#')
        .or_else(|| line.strip_prefix("//"))?
        .trim_start()
        .strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| rest.trim())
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
            "GET",
            "HEAD",
            "POST",
            "PUT",
            "PATCH",
            "DELETE",
            "OPTIONS",
            "TRACE",
            "CONNECT",
            "GRAPHQL",
            "WEBSOCKET",
            "WS",
            "TCP",
            "TLS",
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
        } else if let Some(encoding) = directive(line, "@body") {
            request.encoding = Some(encoding.to_ascii_lowercase());
        } else if directive(line, "@crlf").is_some() {
            request.crlf = true;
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
