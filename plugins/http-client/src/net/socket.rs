//! TCP（可以包 TLS）與 WebSocket：連上、送寫好的內容，之後收到什麼記什麼，也能再打字送。

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::{HeaderName, HeaderValue};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, HandshakeError, Message, WebSocket};

use super::{Failure, Note, Session};
use crate::decode::render;
use crate::prepare::{Ready, Transport};

const CONNECT: Duration = Duration::from_secs(10);
/// 多久看一次有沒有按停止、有沒有要送的
const SLICE: Duration = Duration::from_millis(200);
/// TCP 這麼久沒有往來就關掉（很多協定不會自己關）
const IDLE: Duration = Duration::from_secs(30);
/// WebSocket 一則訊息最大
const MESSAGE: usize = 1024 * 1024;

/// aws-lc 建置時要更多工具，沙箱裡的安裝不一定有
#[expect(
    deprecated,
    reason = "rustls 建議 aws-lc（有後量子演算法）；這裡用 ring"
)]
pub(super) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Stream {
    fn socket(&self) -> &TcpStream {
        match self {
            Self::Plain(one) => one,
            Self::Tls(one) => &one.sock,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(one) => one.read(buffer),
            Self::Tls(one) => one.read(buffer),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(one) => one.write(buffer),
            Self::Tls(one) => one.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(one) => one.flush(),
            Self::Tls(one) => one.flush(),
        }
    }
}

fn failed(error: impl std::fmt::Display) -> Failure {
    Failure::Other(error.to_string())
}

fn waiting(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// `address` 是 `主機:埠`；`secure` 時做完 TLS 握手才回來
fn connect(address: &str, secure: bool) -> Result<Stream, Failure> {
    let mut last = io::Error::other("no address");
    let mut socket = None;
    for one in address.to_socket_addrs().map_err(failed)?.take(4) {
        match TcpStream::connect_timeout(&one, CONNECT) {
            Ok(found) => {
                socket = Some(found);
                break;
            }
            Err(error) => last = error,
        }
    }
    let mut socket = socket.ok_or_else(|| failed(last))?;
    // 握手時給長一點，之後才改短
    socket.set_read_timeout(Some(CONNECT)).map_err(failed)?;
    socket.set_write_timeout(Some(CONNECT)).map_err(failed)?;
    if !secure {
        return Ok(Stream::Plain(socket));
    }
    let host = address
        .rsplit_once(':')
        .map_or(address, |(host, _)| host)
        .trim_start_matches('[')
        .trim_end_matches(']');
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(failed)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(host.to_owned()).map_err(failed)?;
    let mut tls = ClientConnection::new(Arc::new(config), name).map_err(failed)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut socket).map_err(failed)?;
    }
    Ok(Stream::Tls(Box::new(StreamOwned::new(tls, socket))))
}

/// 收到的位元組：文字照顯示，二進位的排版過
fn shown(bytes: &[u8]) -> String {
    let (format, text) = render("", bytes, false);
    if format.is_empty() {
        text.trim_end().to_owned()
    } else {
        format!("{format}\n{text}")
    }
}

pub(super) fn tcp(session: &Arc<Session>, ready: &Ready) -> Result<(), Failure> {
    let started = Instant::now();
    let mut stream = connect(&ready.url, ready.transport == Transport::Tls)?;
    if !session.control.go() {
        return Ok(());
    }
    session.opened("Connected".to_owned(), "success", started);
    if !ready.body.is_empty() {
        stream
            .write_all(&ready.body)
            .and_then(|()| stream.flush())
            .map_err(failed)?;
        session.sent(&shown(&ready.body));
    }
    stream
        .socket()
        .set_read_timeout(Some(SLICE))
        .map_err(failed)?;
    let mut last = Instant::now();
    let mut chunk = [0; 4096];
    while session.control.go() {
        while let Some(message) = session.next_message() {
            let end = if ready.crlf { "\r\n" } else { "\n" };
            stream
                .write_all(format!("{message}{end}").as_bytes())
                .and_then(|()| stream.flush())
                .map_err(failed)?;
            session.sent(&message);
            last = Instant::now();
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                session.update(|one| one.notes.push(Note::Closed(String::new())));
                break;
            }
            Ok(count) => {
                session.received(shown(&chunk[..count]));
                last = Instant::now();
            }
            Err(error) if waiting(&error) => {
                if last.elapsed() >= IDLE {
                    session.update(|one| one.notes.push(Note::Idle));
                    break;
                }
            }
            Err(error) => return Err(failed(error)),
        }
    }
    Ok(())
}

/// graphql-transport-ws：初始化、等回覆、訂閱，之後的 `next` 都是結果。回傳訂閱結束了沒
fn graphql(
    session: &Session,
    socket: &mut WebSocket<Stream>,
    ready: &Ready,
    text: &str,
) -> Result<bool, Failure> {
    let message: Value = serde_json::from_str(text).unwrap_or_default();
    let mut send = |value: Value| {
        socket
            .send(Message::text(value.to_string()))
            .map_err(failed)
    };
    match message.get("type").and_then(Value::as_str) {
        Some("connection_ack") => {
            let query = ready
                .messages
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            let payload: Value = serde_json::from_str(query).map_err(failed)?;
            send(json!({ "id": "1", "type": "subscribe", "payload": payload }))?;
            session.sent(query);
        }
        Some("ping") => send(json!({ "type": "pong" }))?,
        Some("next") => session.received(
            message
                .get("payload")
                .map(Value::to_string)
                .unwrap_or_default(),
        ),
        Some("error") => {
            let errors = message
                .get("payload")
                .map(Value::to_string)
                .unwrap_or_default();
            session.update(|one| {
                one.tone = "warning";
                one.notes.push(Note::GraphqlErrors(errors));
            });
            return Ok(true);
        }
        Some("complete") => return Ok(true),
        _ => {}
    }
    Ok(false)
}

pub(super) fn websocket(session: &Arc<Session>, ready: &Ready) -> Result<(), Failure> {
    let started = Instant::now();
    let mut request = ready.url.as_str().into_client_request().map_err(failed)?;
    let secure = request.uri().scheme_str() == Some("wss");
    let host = request
        .uri()
        .host()
        .ok_or_else(|| failed("no host"))?
        .to_owned();
    let port = request
        .uri()
        .port_u16()
        .unwrap_or(if secure { 443 } else { 80 });
    for (name, value) in &ready.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(failed)?;
        request
            .headers_mut()
            .insert(name, HeaderValue::from_str(value).map_err(failed)?);
    }
    if ready.graphql {
        let protocol = HeaderValue::from_static("graphql-transport-ws");
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", protocol);
    }
    let stream = connect(&format!("{host}:{port}"), secure)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MESSAGE))
        .max_frame_size(Some(MESSAGE));
    let mut socket = match tungstenite::client::client_with_config(request, stream, Some(config)) {
        Ok((socket, _)) => socket,
        // 沒升級成 WebSocket：狀態碼是要看的結果
        Err(HandshakeError::Failure(Error::Http(response))) => {
            session.update(|one| {
                one.status = response.status().to_string();
                one.tone = "danger";
                one.elapsed = Some(started.elapsed());
            });
            return Ok(());
        }
        Err(error) => return Err(failed(error)),
    };
    if !session.control.go() {
        return Ok(());
    }
    session.opened("Connected".to_owned(), "success", started);
    socket
        .get_ref()
        .socket()
        .set_read_timeout(Some(SLICE))
        .map_err(failed)?;
    if ready.graphql {
        socket
            .send(Message::text(
                json!({ "type": "connection_init" }).to_string(),
            ))
            .map_err(failed)?;
    } else {
        for message in &ready.messages {
            socket
                .send(Message::text(message.clone()))
                .map_err(failed)?;
            session.sent(message);
        }
    }
    while session.control.go() {
        while let Some(message) = session.next_message() {
            socket
                .send(Message::text(message.clone()))
                .map_err(failed)?;
            session.sent(&message);
        }
        match socket.read() {
            Ok(Message::Text(text)) if ready.graphql => {
                if graphql(session, &mut socket, ready, &text)? {
                    break;
                }
            }
            Ok(Message::Text(text)) => session.received(shown(text.as_bytes())),
            Ok(Message::Binary(bytes)) => session.received(shown(&bytes)),
            Ok(Message::Close(frame)) => {
                let reason = frame
                    .map(|one| format!("{} {}", u16::from(one.code), one.reason))
                    .unwrap_or_default();
                session.update(|one| one.notes.push(Note::Closed(reason.trim().to_owned())));
                break;
            }
            // ping 由套件回
            Ok(_) => {}
            Err(Error::Io(error)) if waiting(&error) => {}
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => break,
            Err(error) => return Err(failed(error)),
        }
    }
    // 對方不收也沒關係：行程不會留著這條連線
    drop(socket.close(None));
    drop(socket.flush());
    Ok(())
}
