//! Helpers shared by the live hub suites (M2B-014c): plain HTTP against `HUB_URL`, the dev
//! fixture routes, a minimal WebSocket client and runner ([`tunnel`]), a fake push service
//! with a browser's subscription keys ([`push`]), and a cloud workspace with a task ([`cloud`]).
//! Each suite uses some of them.

#![allow(dead_code)]

pub mod cloud;
pub mod push;
pub mod tunnel;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const READ_TIMEOUT: Duration = Duration::from_secs(20);
pub const POLL_TIMEOUT: Duration = Duration::from_secs(15);

// ---- plain HTTP -------------------------------------------------------------------------

pub struct Reply {
    pub status: u16,
    pub body: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {:?}", self.body))
    }
}

pub fn authority() -> String {
    let url = match std::env::var("HUB_URL") {
        Ok(url) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_owned(),
        _ => panic!(
            "HUB_URL is not set: this test needs a running hub. \
             Run it with `bash scripts/hub-test.sh <suite>`."
        ),
    };
    url.strip_prefix("http://")
        .unwrap_or_else(|| panic!("HUB_URL must look like http://host:port, got {url}"))
        .to_owned()
}

pub fn connect() -> TcpStream {
    let authority = authority();
    let stream = TcpStream::connect(&authority)
        .unwrap_or_else(|error| panic!("cannot connect to HUB_URL {authority}: {error}"));
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .expect("set read timeout");
    stream
}

/// One request with `Connection: close`; `auth` adds `Authorization: Bearer dev`.
pub fn http(
    method: &str,
    path: &str,
    auth: bool,
    idempotency_key: Option<&str>,
    body: Option<&Value>,
) -> Reply {
    http_as(method, path, auth.then_some("dev"), idempotency_key, body)
}

/// [`http`] with `Authorization: Bearer <token>` for any token.
pub fn http_as(
    method: &str,
    path: &str,
    token: Option<&str>,
    idempotency_key: Option<&str>,
    body: Option<&Value>,
) -> Reply {
    let mut stream = connect();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        authority()
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(key) = idempotency_key {
        request.push_str(&format!("Idempotency-Key: {key}\r\n"));
    }
    let payload = body.map(Value::to_string).unwrap_or_default();
    if body.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\n\r\n{payload}",
        payload.len()
    ));
    stream.write_all(request.as_bytes()).expect("send request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse_reply(&String::from_utf8_lossy(&raw))
}

pub fn parse_reply(text: &str) -> Reply {
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {text:?}"));
    let status_line = head.split("\r\n").next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("bad status line {status_line:?}"));
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        String::from_utf8_lossy(&dechunk(body.as_bytes())).into_owned()
    } else {
        body.to_owned()
    };
    Reply { status, body }
}

pub fn dechunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = find(rest, b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..line_end]).into_owned();
        let size_hex = size_line.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        let after = &rest[line_end + 2..];
        if size == 0 || after.len() < size {
            break;
        }
        out.extend_from_slice(&after[..size]);
        rest = after.get(size + 2..).unwrap_or_default();
    }
    out
}

pub fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---- ids, the dev fixture routes and the one-at-a-time lock ---------------------------

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

pub fn unique(prefix: &str, name: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{prefix}_{name}_{}_{nanos:x}", std::process::id())
}

/// A machine for the Machine DO named `machine`, through the DEV_FIXTURES credential route.
pub fn dev_credential(machine: &str) -> String {
    let reply = http(
        "POST",
        &format!("/v1/dev/machines/{machine}/credential"),
        true,
        None,
        None,
    );
    assert_eq!(reply.status, 201, "dev credential: {}", reply.body);
    reply.json()["credential"]
        .as_str()
        .expect("credential")
        .to_owned()
}

pub fn machine_state(machine: &str) -> Value {
    let reply = http(
        "GET",
        &format!("/v1/dev/machines/{machine}/state"),
        true,
        None,
        None,
    );
    assert_eq!(reply.status, 200, "machine state: {}", reply.body);
    reply.json()
}

/// Polls the Machine DO's state until `done` holds.
pub fn wait_state(machine: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + POLL_TIMEOUT;
    loop {
        let state = machine_state(machine);
        if done(&state) {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; state: {state}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Registers the Thread DO's host (the init hook that thread creation will call).
pub fn init_thread(thread: &str, machine: &str) {
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/init"),
        true,
        None,
        Some(&json!({
            "machine_id": machine,
            "agent": "claude",
            "title": "machine test",
            "workspace": {"path": "/tmp/work"},
            "permission_mode": "default",
        })),
    );
    assert_eq!(reply.status, 200, "thread init: {}", reply.body);
}

pub fn prompt(thread: &str, task: &str, key: &str) -> Reply {
    http(
        "POST",
        &format!("/v1/threads/{thread}/prompts"),
        true,
        Some(key),
        Some(&json!({"task_id": task, "parts": [{"type": "text", "text": "do it"}]})),
    )
}

/// Holds the suite's tests to one at a time (they share the dev org's subscriptions).
pub fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One request with a raw body and no `Authorization` (the signed attachment URLs).
pub fn http_bytes(method: &str, target: &str, body: &[u8]) -> Reply {
    let mut stream = connect();
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        authority()
    );
    if !body.is_empty() {
        head.push_str("Content-Type: application/octet-stream\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    stream.write_all(head.as_bytes()).expect("send head");
    stream.write_all(body).expect("send body");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse_reply(&String::from_utf8_lossy(&raw))
}

/// The path and query of a URL the hub returned (its origin is `HUB_URL`).
pub fn target_of(url: &str) -> String {
    let origin = format!("http://{}", authority());
    url.strip_prefix(&origin)
        .unwrap_or_else(|| panic!("a hub URL must start with {origin}: {url}"))
        .to_owned()
}
