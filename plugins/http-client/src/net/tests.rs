use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use super::{Failure, Note, Phase, Progress, Session, start, start_within};
use crate::parse::{Variables, parse};
use crate::prepare::{Ready, resolve};
use crate::server::Server;

fn ready(text: &str) -> Ready {
    let file = parse(text);
    resolve(&file.requests[0], &file.variables, &Variables::new()).unwrap()
}

fn until(session: &Arc<Session>, wanted: impl Fn(&Progress) -> bool) -> Progress {
    let began = Instant::now();
    loop {
        let found = session.snapshot();
        if wanted(&found) {
            return found;
        }
        assert!(began.elapsed() < Duration::from_secs(10), "{found:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn finished(text: &str) -> Progress {
    let (session, _) = start(ready(text));
    until(&session, |one| one.phase == Phase::Done)
}

/// 收一條連線交給 `serve`；第二個在對方斷線時收到通知
fn once(serve: impl FnOnce(std::net::TcpStream) + Send + 'static) -> (u16, Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, gone) = mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        serve(stream);
        let _ = sender.send(());
    });
    (port, gone)
}

fn events(mut stream: std::net::TcpStream, parts: &[&[u8]]) {
    let mut request = [0; 4096];
    let _ = stream.read(&mut request).unwrap();
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
        .unwrap();
    for part in parts {
        stream.write_all(part).unwrap();
        thread::sleep(Duration::from_millis(30));
    }
    // 之後安靜，直到對方斷線
    while stream.read(&mut request).is_ok_and(|count| count > 0) {}
}

#[test]
fn sse_events_arrive_as_they_come_and_stop_disconnects() {
    let (port, gone) = once(|stream| {
        events(
            stream,
            &[
                b"data: a\r\n\r\ndata: \xe4",
                b"\xb8\xad\rdata: 2\r\revent: tick\ndata: {}\n\n: note\n\n",
            ],
        );
    });
    // 一般請求的期限很短：串流開了就放寬，安靜也不斷
    let (session, thread) = start_within(
        ready(&format!("GET http://127.0.0.1:{port}/")),
        Duration::from_millis(500),
    );
    let found = until(&session, |one| one.log.received == 3);
    assert_eq!(
        (found.phase, found.status.as_str()),
        (Phase::Open, "200 OK")
    );
    assert_eq!(found.log.entries, ["← a", "← 中\n2", "← tick: {}"]);
    thread::sleep(Duration::from_millis(900));
    assert_eq!(session.phase(), Phase::Open);
    session.control.stop();
    gone.recv_timeout(Duration::from_secs(3))
        .expect("停止要真的斷線");
    thread.join().unwrap();
    assert_eq!(session.snapshot().notes, [Note::Stopped]);
}

#[test]
fn a_flood_keeps_only_the_latest() {
    let (port, _gone) = once(|stream| {
        let many: String = (0..500).map(|index| format!("data: {index}\n\n")).collect();
        events(stream, &[many.as_bytes()]);
    });
    let (session, _) = start(ready(&format!("GET http://127.0.0.1:{port}/")));
    let found = until(&session, |one| one.log.received == 500);
    assert!(
        found.log.entries.len() == 100 && found.log.dropped && found.log.entries[99] == "← 499"
    );
    session.control.stop();
}

#[test]
fn any_method_sends_its_body_and_errors_are_results() {
    let server = Server::start(
        "HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope",
    );
    for method in ["GET", "DELETE", "POST", "PATCH", "PURGE"] {
        let found = finished(&format!(
            "{method} {}\nX-Test: 1\n\nhello",
            server.url("/x")
        ));
        assert_eq!(
            (found.status.as_str(), found.body.as_str()),
            ("404 Not Found", "nope"),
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
    for method in ["POST", "PUT", "PATCH"] {
        finished(&format!("{method} {}", server.url("/empty")));
        let seen = server.seen().pop().unwrap().to_ascii_lowercase();
        assert!(
            seen.contains("content-length: 0") && !seen.contains("chunked"),
            "{seen}"
        );
    }
}

#[test]
fn redirects_compression_and_slow_answers() {
    let server = Server::start(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let found = finished(&format!("POST {}\n\nbody", server.url("/a")));
    assert!(
        found.notes.contains(&Note::Redirect("/next".to_owned())),
        "{found:?}"
    );
    assert_eq!(server.seen().len(), 1);
    let bad =
        Server::start("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 4\r\n\r\nnope");
    let found = finished(&format!("GET {}", bad.url("/")));
    assert_eq!(found.status, "200 OK");
    assert!(
        matches!(found.notes.first(), Some(Note::BadEncoding(_))),
        "{found:?}"
    );
    let stuck = Server::holding("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart");
    let (session, _) = start_within(
        ready(&format!("GET {}", stuck.url("/"))),
        Duration::from_millis(500),
    );
    let found = until(&session, |one| one.phase == Phase::Done);
    assert_eq!((found.body.as_str(), found.failure), ("part", None));
    assert!(found.notes.contains(&Note::Cut));
    let silent = Server::holding("");
    let (session, _) = start_within(
        ready(&format!("GET {}", silent.url("/"))),
        Duration::from_millis(300),
    );
    assert_eq!(
        until(&session, |one| one.phase == Phase::Done).failure,
        Some(Failure::TimedOut(30))
    );
    assert!(matches!(
        finished("GET http://127.0.0.1:1/").failure,
        Some(Failure::Other(_))
    ));
    let graphql = Server::start(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"errors\":[{\"message\":\"no\"}]}",
    );
    let found = finished(&format!("GRAPHQL {}\n\n{{ a }}", graphql.url("/")));
    assert_eq!(
        (found.tone, found.notes),
        ("warning", vec![Note::GraphqlErrors("no".to_owned())])
    );
}

#[test]
fn tcp_sends_receives_and_takes_typed_messages() {
    let (port, gone) = once(|mut stream| {
        let mut chunk = [0; 4096];
        for reply in ["+PONG\r\n", "+OK\r\n"] {
            let count = stream.read(&mut chunk).unwrap();
            assert!(count > 0);
            stream.write_all(reply.as_bytes()).unwrap();
        }
        while stream.read(&mut chunk).is_ok_and(|count| count > 0) {}
    });
    let (session, _) = start(ready(&format!("TCP 127.0.0.1:{port}\n\nPING")));
    until(&session, |one| one.log.received == 1);
    assert!(session.queue("SET a 1".to_owned()));
    let found = until(&session, |one| one.log.received == 2);
    assert_eq!(
        found.log.entries,
        ["→ PING", "← +PONG", "→ SET a 1", "← +OK"]
    );
    session.control.stop();
    gone.recv_timeout(Duration::from_secs(3)).unwrap();
}

#[test]
fn websocket_echoes_pings_and_closes() {
    let (port, _gone) = once(|stream| {
        let mut socket = tungstenite::accept(stream).unwrap();
        socket
            .send(tungstenite::Message::Ping(Vec::new().into()))
            .unwrap();
        for _ in 0..3 {
            let message = loop {
                if let tungstenite::Message::Text(text) = socket.read().unwrap() {
                    break text;
                }
            };
            socket
                .send(tungstenite::Message::text(format!("got {message}")))
                .unwrap();
        }
        socket.close(None).unwrap();
        while socket.read().is_ok() {}
    });
    let (session, thread) = start(ready(&format!(
        "WEBSOCKET ws://127.0.0.1:{port}/\n\none\n===\ntwo"
    )));
    until(&session, |one| one.log.received == 2);
    assert!(session.queue("three".to_owned()));
    let found = until(&session, |one| one.phase == Phase::Done);
    assert_eq!(
        found
            .log
            .entries
            .iter()
            .filter(|one| one.starts_with('←'))
            .count(),
        3
    );
    assert!(
        matches!(found.notes.first(), Some(Note::Closed(_))),
        "{found:?}"
    );
    thread.join().unwrap();
    let plain = Server::start(
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let found = finished(&format!(
        "WEBSOCKET {}",
        plain.url("/").replace("http:", "ws:")
    ));
    assert!(found.status.starts_with("401"), "{found:?}");
}

#[test]
fn graphql_subscriptions_over_websocket() {
    let (port, _gone) = once(|stream| {
        let mut socket = tungstenite::accept_hdr(
            stream,
            |_: &tungstenite::handshake::server::Request,
             mut response: tungstenite::handshake::server::Response| {
                response.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    "graphql-transport-ws".parse().unwrap(),
                );
                Ok(response)
            },
        )
        .unwrap();
        assert!(
            socket
                .read()
                .unwrap()
                .to_string()
                .contains("connection_init")
        );
        socket
            .send(tungstenite::Message::text(r#"{"type":"connection_ack"}"#))
            .unwrap();
        assert!(socket.read().unwrap().to_string().contains("subscription"));
        for text in [
            r#"{"type":"next","id":"1","payload":{"data":1}}"#,
            r#"{"type":"complete","id":"1"}"#,
        ] {
            socket.send(tungstenite::Message::text(text)).unwrap();
        }
        while socket.read().is_ok() {}
    });
    let found = finished(&format!(
        "GRAPHQL ws://127.0.0.1:{port}/\n\nsubscription {{ tick }}"
    ));
    assert_eq!(found.log.entries.back().unwrap(), "← {\"data\":1}");
}

#[test]
fn a_broken_answer_is_not_shown_as_complete() {
    let server =
        Server::start("HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npart");
    // 照抄來的長度是錯的：不能照送
    let found = finished(&format!(
        "POST {}\nContent-Length: 1\n\nhello",
        server.url("/")
    ));
    assert!(
        matches!(found.notes[..], [Note::Broken(_), ..]),
        "{found:?}"
    );
    assert_eq!((found.body.as_str(), found.tone), ("part", "danger"));
    assert!(server.seen().pop().unwrap().ends_with("hello"));
}

#[test]
fn a_server_that_stops_reading_does_not_hang_the_send() {
    let (port, done) = once(|stream| {
        std::thread::sleep(Duration::from_secs(8));
        drop(stream);
    });
    let mut large = ready(&format!("POST http://127.0.0.1:{port}/\n\nx"));
    large.body = vec![b'x'; 32 << 20];
    let began = std::time::Instant::now();
    let (session, _) = start_within(large, Duration::from_secs(1));
    let found = until(&session, |one| one.phase == Phase::Done);
    assert!(began.elapsed() < Duration::from_secs(5), "{found:?}");
    assert!(found.failure.is_some(), "{found:?}");
    drop(done);
}

#[test]
fn answers_without_content_are_not_decompressed() {
    for (method, status) in [("HEAD", "200 OK"), ("GET", "304 Not Modified")] {
        let server = Server::start(&format!(
            "HTTP/1.1 {status}\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n"
        ));
        let found = finished(&format!("{method} {}", server.url("/")));
        assert_eq!(found.notes, [Note::Empty], "{method} {found:?}");
        assert_ne!(found.tone, "danger");
    }
}

#[test]
fn the_last_line_and_an_empty_compressed_answer() {
    let server = Server::start(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n{\"a\":1}\n{\"b\":2}",
    );
    let found = finished(&format!("GET {}", server.url("/")));
    assert_eq!(found.log.received, 2, "{found:?}");
    let server = Server::start(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n",
    );
    let found = finished(&format!("GET {}", server.url("/")));
    assert_eq!(found.notes, [Note::Empty], "{found:?}");
}
