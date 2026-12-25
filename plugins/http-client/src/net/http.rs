//! HTTP，含 `text/event-stream`（SSE）與 NDJSON 的串流。轉址不跟、串流斷了不重連（重連等於再送一次）。

use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::tls::TlsConfig;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, NextTimeout, RustlsConnector, TcpConnector, Transport,
};
use ureq::{Agent, Error, http};

use super::{Failure, Note, Phase, Session};
use crate::decode::{self, decompress, read_limited, render};
use crate::prepare::{Ready, header};

/// 多久看一次有沒有按停止
const SLICE: Duration = Duration::from_millis(200);
/// 送出時對方多久不收就放棄
const STALLED: Duration = Duration::from_secs(10);
const CONNECT: Duration = Duration::from_secs(10);
/// 串流的一行最長多少
const LINE: usize = 64 * 1024;

/// 夾在 TCP 與 TLS 中間：讀取切成小段，每段之間看要不要停。在 TLS 底下重試不會弄壞它的狀態
#[derive(Debug)]
struct Watch(Arc<Session>);

#[derive(Debug)]
struct Watched<Inner> {
    inner: Inner,
    session: Arc<Session>,
}

impl<In: Transport> Connector<In> for Watch {
    type Out = Watched<In>;

    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        Ok(chained.map(|inner| Watched {
            inner,
            session: Arc::clone(&self.0),
        }))
    }
}

impl<Inner: Transport> Transport for Watched<Inner> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        if !self.session.control.go() {
            return Err(Error::Io(io::Error::other("stopped")));
        }
        // 寫到一半不能切小段重試：對方一直不收的話，最久等這麼久
        let after = self.session.control.left().min(STALLED);
        let timeout = NextTimeout {
            after: after.into(),
            ..timeout
        };
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        loop {
            if !self.session.control.go() {
                return Err(Error::Io(io::Error::other("stopped")));
            }
            let slice = NextTimeout {
                after: SLICE.into(),
                per_read: None,
                ..timeout
            };
            match self.inner.await_input(slice) {
                Err(Error::Timeout(_)) => {}
                other => return other,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

/// 記下從網路讀了多少、有沒有出錯
struct Counting<Inner>(Inner, Arc<AtomicUsize>, Arc<AtomicBool>);

impl<Inner: Read> Read for Counting<Inner> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self
            .0
            .read(buffer)
            .inspect_err(|_| self.2.store(true, Ordering::Relaxed))?;
        self.1.fetch_add(count, Ordering::Relaxed);
        Ok(count)
    }
}

/// `text/event-stream` 與 NDJSON 的位元組切成一則一則。`\n`、`\r\n`、`\r` 都是換行
#[derive(Default)]
struct Events {
    line: Vec<u8>,
    after_return: bool,
    name: String,
    data: Vec<String>,
    size: usize,
    /// 每一行就是一則（NDJSON）
    plain: bool,
}

impl Events {
    fn line(&mut self) -> Option<String> {
        let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
        if self.plain {
            return (!line.is_empty()).then_some(line);
        }
        if line.is_empty() {
            let name = std::mem::take(&mut self.name);
            let data = std::mem::take(&mut self.data);
            self.size = 0;
            if data.is_empty() {
                return None;
            }
            let data = data.join("\n");
            return Some(if name.is_empty() || name == "message" {
                data
            } else {
                format!("{name}: {data}")
            });
        }
        let (field, value) = line.split_once(':').unwrap_or((&line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => value.clone_into(&mut self.name),
            "data" if self.size < LINE => {
                self.size += value.len() + 1;
                self.data.push(value.to_owned());
            }
            _ => {}
        }
        None
    }

    fn feed(&mut self, bytes: &[u8], mut found: impl FnMut(String)) {
        for &byte in bytes {
            if std::mem::take(&mut self.after_return) && byte == b'\n' {
                continue;
            }
            if byte == b'\n' || byte == b'\r' {
                self.after_return = byte == b'\r';
                if let Some(event) = self.line() {
                    found(event);
                }
            } else if self.line.len() < LINE {
                self.line.push(byte);
            }
        }
    }
}

fn decodable(accept: &str) -> bool {
    accept.split(',').all(|one| {
        let name = one.split(';').next().unwrap_or_default().trim();
        ["gzip", "deflate", "br", "zstd", "identity"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
    })
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Timeout(reason) => Failure::TimedOut(match reason {
            ureq::Timeout::Resolve | ureq::Timeout::Connect => CONNECT.as_secs(),
            _ => STALLED.as_secs(),
        }),
        other => Failure::Other(other.to_string()),
    }
}

fn graphql_errors(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let messages: Vec<&str> = value
        .get("errors")?
        .as_array()?
        .iter()
        .filter_map(|one| one.get("message")?.as_str())
        .collect();
    (!messages.is_empty()).then(|| decode::head(&messages.join("; ")).0)
}

fn agent(session: &Arc<Session>) -> Agent {
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(super::socket::provider())
        .build();
    let config: Config = Agent::config_builder()
        .tls_config(tls)
        // 整段的期限由 `Control` 管（串流要能放寬）
        .timeout_resolve(Some(CONNECT))
        .timeout_connect(Some(CONNECT))
        // 4xx、5xx 是要看的結果，不是錯誤
        .http_status_as_error(false)
        // 轉址照原樣顯示：標頭裡的金鑰不會跟著跑到別的主機
        .max_redirects(0)
        .max_redirects_will_error(false)
        .allow_non_standard_methods(true)
        .proxy(None)
        .user_agent("agent-management-http-client")
        .build();
    let connector =
        ().chain(TcpConnector::default())
            .chain(Watch(Arc::clone(session)))
            .chain(RustlsConnector::default());
    Agent::with_parts(config, connector, DefaultResolver::default())
}

pub(super) fn run(session: &Arc<Session>, ready: &Ready) -> Result<(), Failure> {
    let agent = agent(session);
    let invalid = |error: &dyn std::fmt::Display| Failure::Other(error.to_string());
    let method =
        http::Method::from_bytes(ready.method.as_bytes()).map_err(|error| invalid(&error))?;
    let mut builder = http::Request::builder().method(method).uri(&ready.url);
    // 長度照實際內容算、壓縮方式只要解得開的：照抄來的這兩個會弄壞請求或回應
    let readable = header(&ready.headers, "accept-encoding").is_some_and(decodable);
    let managed = |name: &str| {
        name.eq_ignore_ascii_case("content-length")
            || (!readable && name.eq_ignore_ascii_case("accept-encoding"))
    };
    for (name, value) in ready.headers.iter().filter(|(name, _)| !managed(name)) {
        builder = builder.header(name, value);
    }
    if !readable {
        let events =
            header(&ready.headers, "accept").is_some_and(|one| one.contains("text/event-stream"));
        builder = builder.header(
            "Accept-Encoding",
            if events {
                "identity"
            } else {
                "gzip, deflate, br, zstd"
            },
        );
    }
    let started = Instant::now();
    // 這幾個方法沒內容時也要寫 `Content-Length: 0`，不給的話 ureq 用 chunked
    let expects_body = matches!(ready.method.as_str(), "POST" | "PUT" | "PATCH");
    let response = if ready.body.is_empty() && !expects_body {
        agent
            .run(builder.body(()).map_err(|error| invalid(&error))?)
            .map_err(failure)?
    } else {
        agent
            .run(
                builder
                    .body(&ready.body[..])
                    .map_err(|error| invalid(&error))?,
            )
            .map_err(failure)?
    };
    let text = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|one| String::from_utf8_lossy(one.as_bytes()).into_owned())
            .unwrap_or_default()
    };
    let (kind, encoding, location) = (
        text("content-type"),
        text("content-encoding"),
        text("location"),
    );
    let status = response.status();
    // 這些回應照標頭寫著壓縮也沒有內容可以解
    let bodiless = ready.method == "HEAD"
        || matches!(status.as_u16(), 204 | 304)
        || text("content-length") == "0";
    let encoding = if bodiless { String::new() } else { encoding };
    let line = format!(
        "{} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or_default()
    )
    .trim_end()
    .to_owned();
    let tone = match status.as_u16() {
        200..300 => "success",
        300..400 => "warning",
        400.. => "danger",
        _ => "muted",
    };
    let mime = kind
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let lines = matches!(
        mime.as_str(),
        "application/x-ndjson" | "application/jsonl" | "application/x-jsonlines"
    );
    let streaming = status.is_success() && (mime == "text/event-stream" || lines);
    session.update(|one| {
        one.status.clone_from(&line);
        one.tone = tone;
        one.kind.clone_from(&kind);
        one.elapsed = Some(started.elapsed());
        if !location.is_empty() {
            one.notes.push(Note::Redirect(location.clone()));
        }
    });
    if streaming {
        session.opened(line, tone, started);
    }
    let wire = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let raw = Counting(
        response.into_body().into_reader(),
        Arc::clone(&wire),
        Arc::clone(&failed),
    );
    let mut reader = match decompress(&encoding, Box::new(raw)) {
        Ok(reader) => reader,
        Err(name) => {
            session.update(|one| one.notes.push(Note::BadEncoding(name)));
            return Ok(());
        }
    };
    if streaming {
        let mut events = Events {
            plain: lines,
            ..Events::default()
        };
        let mut chunk = [0; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => {
                    // NDJSON 的最後一行可以不換行；SSE 沒有空行結尾的照規格丟掉
                    if events.plain
                        && let Some(last) = events.line()
                    {
                        session.received(last);
                    }
                    break;
                }
                Ok(count) => events.feed(&chunk[..count], |event| session.received(event)),
                Err(error) => {
                    // 停止與到時間的另外交代
                    if session.control.go() {
                        session.update(|one| {
                            one.tone = "danger";
                            one.notes.push(Note::Broken(error.to_string()));
                        });
                        return Ok(());
                    }
                    break;
                }
            }
        }
        if session.control.go() {
            session.update(|one| one.notes.push(Note::Closed(String::new())));
        }
        return Ok(());
    }
    let (bytes, mut problem, mut whole) = read_limited(&mut reader);
    // 一個位元組都沒收到、連線也沒出錯：是空回應，不是解不開
    if wire.load(Ordering::Relaxed) == 0 && !failed.load(Ordering::Relaxed) {
        (problem, whole) = (None, true);
    }
    let (format, shown) = if bytes.is_empty() {
        (String::new(), String::new())
    } else {
        render(&kind, &bytes, !whole)
    };
    let (shown, clipped) = decode::head(&shown);
    let errors = (ready.graphql && whole)
        .then(|| graphql_errors(&bytes))
        .flatten();
    let compressed = wire.load(Ordering::Relaxed);
    let interrupted = !session.control.go();
    session.update(|one| {
        if !format.is_empty() {
            one.kind = format!("{}\n{format}", one.kind).trim().to_owned();
        }
        if let Some(problem) = &problem
            && !interrupted
        {
            one.tone = "danger";
            one.notes.push(if encoding.is_empty() {
                Note::Broken(problem.to_string())
            } else {
                Note::BadEncoding(format!("{encoding}: {problem}"))
            });
        }
        if !encoding.is_empty() && encoding != "identity" && !bytes.is_empty() {
            one.notes
                .push(Note::Compressed(encoding.clone(), compressed, bytes.len()));
        }
        if bytes.is_empty() && whole {
            one.notes.push(Note::Empty);
        }
        if let Some(errors) = errors {
            one.tone = "warning";
            one.notes.push(Note::GraphqlErrors(errors));
        }
        if !whole || clipped {
            one.notes.push(Note::Cut);
        }
        one.body = shown;
        // 狀態碼已經拿到了：之後斷掉或到時間，內容有多少顯示多少
        one.phase = Phase::Done;
    });
    Ok(())
}
