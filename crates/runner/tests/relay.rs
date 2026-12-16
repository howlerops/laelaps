//! M2B-018: the runner relays requests to the agents the user listed, and nothing else.
//! A small HTTP server on 127.0.0.1 stands in for an agent on the user's network.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use protocol::tunnel::{Frame, RelayErrorCode};
use runner::relay::{self, Relays};
use runner::trust::Audit;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves a few paths under `/agent`; answers `/agent/headers` with the request's header names.
async fn agent() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = buf[head_end..].to_vec();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let reply = match path.as_str() {
                    "/agent/card" => ok("application/json", br#"{"name":"lan agent"}"#.to_vec()),
                    "/agent/echo" => ok("text/plain", body),
                    "/agent/headers" => {
                        let names: Vec<String> = head
                            .lines()
                            .skip(1)
                            .filter_map(|line| line.split_once(':'))
                            .map(|(name, _)| name.trim().to_ascii_lowercase())
                            .collect();
                        ok("text/plain", names.join(",").into_bytes())
                    }
                    "/agent/big" => ok("text/plain", vec![b'x'; 100_000]),
                    "/agent/move" => b"HTTP/1.1 302 Found\r\nlocation: http://10.0.0.9/elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
                    "/agent/slow" => {
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        ok("text/plain", Vec::new())
                    }
                    _ => b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
                };
                let _ = socket.write_all(&reply).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}/agent")
}

fn ok(content_type: &str, body: Vec<u8>) -> Vec<u8> {
    let mut reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\nx-internal: secret\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend(body);
    reply
}

fn request(id: &str, method: &str, url: &str, body: Option<&[u8]>) -> Frame {
    Frame::RelayRequest {
        request_id: id.to_owned(),
        method: method.to_owned(),
        url: url.to_owned(),
        headers: vec![
            ("Accept".to_owned(), "application/json".to_owned()),
            ("Cookie".to_owned(), "session=hub".to_owned()),
            ("X-Forwarded-For".to_owned(), "1.2.3.4".to_owned()),
        ],
        body: body.map(|bytes| B64.encode(bytes)),
        timeout_ms: 5_000,
        max_bytes: 64 * 1024,
    }
}

/// The frames of one request, up to its last.
async fn answer(relays: &mut Relays) -> Vec<Frame> {
    let mut frames = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(8), relays.recv())
            .await
            .expect("the relay answers");
        let last = matches!(frame, Frame::RelayEnd { .. } | Frame::RelayError { .. });
        frames.push(frame);
        if last {
            return frames;
        }
    }
}

fn body_of(frames: &[Frame]) -> Vec<u8> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::RelayBody { data, .. } => Some(B64.decode(data).unwrap()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn error_of(frames: &[Frame]) -> Option<RelayErrorCode> {
    match frames.last() {
        Some(Frame::RelayError { code, .. }) => Some(*code),
        _ => None,
    }
}

#[tokio::test]
async fn relays_a_listed_agent_and_filters_headers() {
    let base = agent().await;
    let state = tempfile::tempdir().unwrap();
    let mut relays = Relays::new(
        vec![base.clone()],
        Some(Audit::new(state.path())),
        relay::client(),
    );

    relays.handle(request("r1", "GET", &format!("{base}/card"), None));
    let frames = answer(&mut relays).await;
    let Frame::RelayHead {
        status, headers, ..
    } = &frames[0]
    else {
        panic!("head first: {frames:?}");
    };
    assert_eq!(*status, 200);
    assert!(
        headers
            .iter()
            .any(|(n, v)| n == "content-type" && v == "application/json")
    );
    assert!(
        !headers.iter().any(|(n, _)| n == "x-internal"),
        "{headers:?}"
    );
    assert!(matches!(frames.last(), Some(Frame::RelayEnd { .. })));
    assert_eq!(body_of(&frames), br#"{"name":"lan agent"}"#);

    // Only the allowed request headers reach the agent.
    relays.handle(request("r2", "GET", &format!("{base}/headers"), None));
    let names = String::from_utf8(body_of(&answer(&mut relays).await)).unwrap();
    assert!(names.contains("accept"), "{names}");
    assert!(
        !names.contains("cookie") && !names.contains("x-forwarded-for"),
        "{names}"
    );

    // A POST body goes through.
    relays.handle(request(
        "r3",
        "POST",
        &format!("{base}/echo"),
        Some(b"{\"jsonrpc\":\"2.0\"}"),
    ));
    assert_eq!(
        body_of(&answer(&mut relays).await),
        b"{\"jsonrpc\":\"2.0\"}"
    );
}

#[tokio::test]
async fn refuses_and_audits_a_url_that_is_not_listed() {
    let base = agent().await;
    let state = tempfile::tempdir().unwrap();
    let mut relays = Relays::new(
        vec![format!("{base}/card")],
        Some(Audit::new(state.path())),
        relay::client(),
    );

    // A sibling path, a prefix trick and another host are all refused.
    for (id, url) in [
        ("n1", format!("{base}/echo")),
        ("n2", format!("{base}/cardx")),
        ("n3", "http://169.254.169.254/latest/meta-data".to_owned()),
    ] {
        relays.handle(request(id, "GET", &url, None));
        assert_eq!(
            error_of(&answer(&mut relays).await),
            Some(RelayErrorCode::NotListed),
            "{url}"
        );
    }
    let log = std::fs::read_to_string(state.path().join("audit.jsonl")).unwrap();
    assert_eq!(log.matches("\"relay_refused\"").count(), 3, "{log}");

    // A method other than GET and POST is refused before anything is sent.
    relays.handle(request("n4", "DELETE", &format!("{base}/card"), None));
    assert_eq!(
        error_of(&answer(&mut relays).await),
        Some(RelayErrorCode::Protocol)
    );
}

#[tokio::test]
async fn an_empty_list_relays_nothing() {
    let base = agent().await;
    let mut relays = Relays::new(Vec::new(), None, relay::client());
    relays.handle(request("o1", "GET", &format!("{base}/card"), None));
    assert_eq!(
        error_of(&answer(&mut relays).await),
        Some(RelayErrorCode::RelayOff)
    );
}

#[tokio::test]
async fn limits_redirects_size_and_time() {
    let base = agent().await;
    let mut relays = Relays::new(vec![base.clone()], None, relay::client());

    // A redirect is passed back, never followed.
    relays.handle(request("l1", "GET", &format!("{base}/move"), None));
    let frames = answer(&mut relays).await;
    let Frame::RelayHead {
        status, headers, ..
    } = &frames[0]
    else {
        panic!("{frames:?}");
    };
    assert_eq!(*status, 302);
    assert!(
        headers
            .iter()
            .any(|(n, v)| n == "location" && v == "http://10.0.0.9/elsewhere")
    );
    assert!(matches!(frames.last(), Some(Frame::RelayEnd { .. })));

    // An answer over max_bytes stops with too_large.
    relays.handle(request("l2", "GET", &format!("{base}/big"), None));
    assert_eq!(
        error_of(&answer(&mut relays).await),
        Some(RelayErrorCode::TooLarge)
    );

    // A slow agent stops with timeout.
    let Frame::RelayRequest {
        request_id,
        method,
        url,
        headers,
        body,
        max_bytes,
        ..
    } = request("l3", "GET", &format!("{base}/slow"), None)
    else {
        unreachable!()
    };
    relays.handle(Frame::RelayRequest {
        request_id,
        method,
        url,
        headers,
        body,
        timeout_ms: 300,
        max_bytes,
    });
    assert_eq!(
        error_of(&answer(&mut relays).await),
        Some(RelayErrorCode::Timeout)
    );
}

#[tokio::test]
async fn cancel_stops_a_request() {
    let base = agent().await;
    let mut relays = Relays::new(vec![base.clone()], None, relay::client());
    relays.handle(request("c1", "GET", &format!("{base}/slow"), None));
    relays.handle(Frame::RelayCancel {
        request_id: "c1".to_owned(),
    });
    // Nothing more comes for the cancelled request.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), relays.recv())
            .await
            .is_err()
    );
    // An unreachable agent says so.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = format!("http://{}/agent", closed.local_addr().unwrap());
    drop(closed);
    let mut relays = Relays::new(vec![dead.clone()], None, relay::client());
    relays.handle(request("c2", "GET", &format!("{dead}/card"), None));
    assert_eq!(
        error_of(&answer(&mut relays).await),
        Some(RelayErrorCode::Unreachable)
    );
}

#[test]
fn the_list_is_kept_normalized_and_audited() {
    let state = tempfile::tempdir().unwrap();
    let audit = Audit::new(state.path());
    assert!(relay::load(state.path()).is_empty());
    let url = relay::add(
        state.path(),
        &audit,
        "http://Agent.LAN:8080/a2a/",
        "sm relay add",
    )
    .unwrap();
    assert_eq!(url, "http://agent.lan:8080/a2a");
    // Listing it twice changes nothing.
    relay::add(
        state.path(),
        &audit,
        "http://agent.lan:8080/a2a",
        "sm relay add",
    )
    .unwrap();
    assert_eq!(relay::load(state.path()), vec![url.clone()]);
    // A URL with a password or a query is refused.
    assert!(
        relay::add(
            state.path(),
            &audit,
            "http://me:pw@agent.lan/",
            "sm relay add"
        )
        .is_err()
    );
    assert!(
        relay::add(
            state.path(),
            &audit,
            "http://agent.lan/?x=1",
            "sm relay add"
        )
        .is_err()
    );
    assert!(relay::add(state.path(), &audit, "file:///etc/passwd", "sm relay add").is_err());
    assert!(relay::remove(state.path(), &audit, &url, "sm relay remove").unwrap());
    assert!(!relay::remove(state.path(), &audit, &url, "sm relay remove").unwrap());
    assert!(relay::load(state.path()).is_empty());
    let log = std::fs::read_to_string(state.path().join("audit.jsonl")).unwrap();
    assert_eq!(log.matches("\"relay_approved\"").count(), 1, "{log}");
    assert_eq!(log.matches("\"relay_removed\"").count(), 1, "{log}");
}
