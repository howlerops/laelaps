//! M2-007b live tests of the AG-UI routes against a running hub (`wrangler dev --local`):
//! `POST /agui/threads/{id}/runs` streams its run, `GET /agui/threads/{id}/events` streams the
//! thread live and resumes from `Last-Event-ID`.
//!
//! Run it with `bash scripts/hub-test.sh agui` (builds the Worker, starts wrangler with
//! `DEV_FIXTURES=1`, sets `HUB_URL`). Without `HUB_URL` every test fails with a message saying
//! so. The `live` feature keeps this file out of a plain `cargo test -p hub`. The SSE client is
//! a few lines of `std::net`, so the hub needs no HTTP dependency.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

const READ_TIMEOUT: Duration = Duration::from_secs(20);

fn authority() -> String {
    let url = match std::env::var("HUB_URL") {
        Ok(url) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_owned(),
        _ => panic!(
            "HUB_URL is not set: this test needs a running hub. \
             Run it with `bash scripts/hub-test.sh agui`."
        ),
    };
    url.strip_prefix("http://")
        .unwrap_or_else(|| panic!("HUB_URL must look like http://host:port, got {url}"))
        .to_owned()
}

fn connect() -> TcpStream {
    let authority = authority();
    let stream = TcpStream::connect(&authority)
        .unwrap_or_else(|error| panic!("cannot connect to HUB_URL {authority}: {error}"));
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .expect("set read timeout");
    stream
}

fn write_request(
    stream: &mut TcpStream,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: Option<&Value>,
) {
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAuthorization: Bearer dev\r\n",
        authority()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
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
}

/// A plain request; `(status, body)`.
fn http(method: &str, path: &str, key: Option<&str>, body: Option<&Value>) -> (u16, String) {
    let mut stream = connect();
    let headers: Vec<(&str, String)> = key
        .map(|key| vec![("Idempotency-Key", key.to_owned())])
        .unwrap_or_default();
    write_request(&mut stream, method, path, &headers, body);
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("HTTP response");
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status");
    let body = if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut sse = Sse {
            stream,
            raw: body.as_bytes().to_vec(),
            text: String::new(),
            done: false,
        };
        sse.dechunk_all();
        sse.text
    } else {
        body.to_owned()
    };
    (status, body)
}

/// An open `text/event-stream` answer, read as it arrives.
struct Sse {
    stream: TcpStream,
    /// Undecoded chunked bytes.
    raw: Vec<u8>,
    /// Decoded body not yet split into frames.
    text: String,
    done: bool,
}

impl Sse {
    fn open(method: &str, path: &str, headers: &[(&str, String)], body: Option<&Value>) -> Self {
        let mut stream = connect();
        write_request(&mut stream, method, path, headers, body);
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            let n = stream.read(&mut byte).expect("read response head");
            assert_eq!(n, 1, "connection closed in the head: {head:?}");
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
        assert!(head.starts_with("http/1.1 200"), "expected 200: {head}");
        assert!(
            head.contains("content-type: text/event-stream"),
            "SSE content type: {head}"
        );
        assert!(
            head.contains("transfer-encoding: chunked"),
            "a streamed body: {head}"
        );
        Self {
            stream,
            raw: Vec::new(),
            text: String::new(),
            done: false,
        }
    }

    /// Moves whole chunks from `raw` to `text`.
    fn dechunk_all(&mut self) {
        loop {
            let Some(line_end) = self.raw.windows(2).position(|w| w == b"\r\n") else {
                return;
            };
            let size_line = String::from_utf8_lossy(&self.raw[..line_end]).into_owned();
            let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16)
                .unwrap_or_else(|_| panic!("bad chunk size {size_line:?}"));
            if size == 0 {
                self.done = true;
                self.raw.clear();
                return;
            }
            let start = line_end + 2;
            if self.raw.len() < start + size + 2 {
                return;
            }
            self.text
                .push_str(&String::from_utf8_lossy(&self.raw[start..start + size]));
            self.raw.drain(..start + size + 2);
        }
    }

    /// The next `(id, event)` frame; `None` once the server ended the stream.
    fn next(&mut self) -> Option<(u64, Value)> {
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            while let Some(end) = self.text.find("\n\n") {
                let block: String = self.text.drain(..end + 2).collect();
                let mut id = None;
                let mut data = None;
                for line in block.lines() {
                    if let Some(value) = line.strip_prefix("id: ") {
                        id = value.parse::<u64>().ok();
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = Some(serde_json::from_str::<Value>(value).expect("data is JSON"));
                    }
                }
                if let (Some(id), Some(data)) = (id, data) {
                    return Some((id, data));
                }
            }
            if self.done {
                return None;
            }
            assert!(
                Instant::now() < deadline,
                "no SSE frame in time; have {:?}",
                self.text
            );
            let mut buf = [0u8; 4096];
            let n = self.stream.read(&mut buf).expect("read SSE");
            if n == 0 {
                self.done = true;
            }
            self.raw.extend_from_slice(&buf[..n]);
            self.dechunk_all();
        }
    }

    /// Frames until the one whose type is `kind` (included).
    fn until(&mut self, kind: &str) -> Vec<(u64, Value)> {
        let mut seen = Vec::new();
        loop {
            let frame = self
                .next()
                .unwrap_or_else(|| panic!("stream ended before {kind}: {seen:?}"));
            let last = frame.1["type"] == kind;
            seen.push(frame);
            if last {
                return seen;
            }
        }
    }
}

fn unique_thread(name: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let thread = format!("th_{name}_{}_{nanos:x}", std::process::id());
    let (status, body) = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/host"),
        None,
        Some(&json!({ "machine_id": "mch_agui" })),
    );
    assert_eq!(status, 200, "host thread: {body}");
    thread
}

fn runner_event(thread: &str, task: &str, run: &str, event: Value) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default();
    let envelope = json!({
        "v": 1, "seq": 0, "thread_id": thread, "task_id": task, "run_id": run,
        "ts": format_timestamp(now), "event": event,
    });
    let (status, body) = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        None,
        Some(&envelope),
    );
    assert_eq!(status, 200, "dev append: {body}");
}

fn run_input(thread: &str, run_id: &str, text: &str) -> Value {
    json!({
        "threadId": thread, "runId": run_id, "tools": [], "context": [],
        "messages": [{ "role": "user", "id": format!("msg_{run_id}"), "content": text }],
    })
}

fn kinds(frames: &[(u64, Value)]) -> Vec<String> {
    frames
        .iter()
        .map(|(_, e)| e["type"].as_str().unwrap_or("?").to_owned())
        .collect()
}

#[test]
fn a_run_streams_until_it_finishes_and_events_resume_from_last_event_id() {
    let thread = unique_thread("agui");
    let mut watcher = Sse::open("GET", &format!("/agui/threads/{thread}/events"), &[], None);

    let mut run = Sse::open(
        "POST",
        &format!("/agui/threads/{thread}/runs"),
        &[],
        Some(&run_input(&thread, "r1", "say hi")),
    );
    let task = "tk_r1";
    runner_event(
        &thread,
        task,
        "run_1",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    runner_event(
        &thread,
        task,
        "run_1",
        json!({ "type": "TextMessageStart", "message_id": "m1", "role": "assistant" }),
    );
    runner_event(
        &thread,
        task,
        "run_1",
        json!({ "type": "TextMessageContent", "message_id": "m1", "delta": "hi" }),
    );
    runner_event(
        &thread,
        task,
        "run_1",
        json!({ "type": "TextMessageEnd", "message_id": "m1" }),
    );
    runner_event(
        &thread,
        task,
        "run_1",
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    );

    let streamed = run.until("RUN_FINISHED");
    let streamed_kinds = kinds(&streamed);
    assert_eq!(
        streamed_kinds.first().map(String::as_str),
        Some("RUN_STARTED"),
        "{streamed_kinds:?}"
    );
    assert!(
        streamed_kinds.iter().any(|k| k == "TEXT_MESSAGE_CONTENT"),
        "{streamed_kinds:?}"
    );
    assert!(
        streamed
            .iter()
            .any(|(_, e)| e["type"] == "TEXT_MESSAGE_CONTENT" && e["delta"] == "hi")
    );
    assert!(
        run.next().is_none(),
        "the run's stream ends after RUN_FINISHED"
    );

    let watched = watcher.until("RUN_FINISHED");
    assert_eq!(
        watched, streamed,
        "the thread stream saw the same frames, live"
    );

    // Reconnect from the middle: exactly the frames after that id.
    let middle = watched[watched.len() / 2].0;
    let mut again = Sse::open(
        "GET",
        &format!("/agui/threads/{thread}/events"),
        &[("Last-Event-ID", middle.to_string())],
        None,
    );
    let tail = again.until("RUN_FINISHED");
    let expected: Vec<(u64, Value)> = watched
        .iter()
        .filter(|(id, _)| *id > middle)
        .cloned()
        .collect();
    assert_eq!(tail, expected);

    // A retried POST replays the finished run and ends at once, queuing nothing.
    let mut retry = Sse::open(
        "POST",
        &format!("/agui/threads/{thread}/runs"),
        &[],
        Some(&run_input(&thread, "r1", "say hi")),
    );
    let replayed = retry.until("RUN_FINISHED");
    assert_eq!(kinds(&replayed), streamed_kinds);
    assert!(retry.next().is_none());
    let (status, pending) = http("GET", &format!("/v1/threads/{thread}/pending"), None, None);
    assert_eq!(status, 200);
    assert!(
        !pending.contains("tk_r1"),
        "nothing queued twice: {pending}"
    );
}

#[test]
fn a_resume_answers_the_interrupt_and_streams_the_resumed_run() {
    let thread = unique_thread("aguir");
    let mut first = Sse::open(
        "POST",
        &format!("/agui/threads/{thread}/runs"),
        &[],
        Some(&run_input(&thread, "r2", "run the tests")),
    );
    let task = "tk_r2";
    let expires = {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        format_timestamp(now + 600_000)
    };
    runner_event(
        &thread,
        task,
        "run_a",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    runner_event(
        &thread,
        task,
        "run_a",
        json!({
            "type": "Interrupt", "interrupt_id": "int_a", "kind": "approval", "title": "Run cargo test?",
            "expires_at": expires,
            "options": [{ "option_id": "allow", "name": "Allow", "kind": "allow_once" }],
        }),
    );
    runner_event(
        &thread,
        task,
        "run_a",
        json!({ "type": "RunFinished", "outcome": { "type": "interrupt", "interrupt_ids": ["int_a"] } }),
    );
    let paused = first.until("RUN_FINISHED");
    let end = &paused.last().unwrap().1;
    assert_eq!(end["outcome"]["type"], "interrupt", "{end}");
    assert_eq!(end["outcome"]["interrupts"][0]["id"], "int_a", "{end}");
    assert!(first.next().is_none(), "a pause ends the AG-UI run");

    let resume = json!({
        "threadId": thread, "runId": "r2b", "messages": [],
        "resume": [{ "interruptId": "int_a", "status": "resolved", "payload": { "optionId": "allow" } }],
    });
    let mut second = Sse::open(
        "POST",
        &format!("/agui/threads/{thread}/runs"),
        &[],
        Some(&resume),
    );
    runner_event(
        &thread,
        task,
        "run_b",
        json!({ "type": "RunStarted", "reason": "resume", "parent_run_id": "run_a" }),
    );
    runner_event(
        &thread,
        task,
        "run_b",
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    );
    let resumed = second.until("RUN_FINISHED");
    assert_eq!(
        resumed.first().unwrap().1["type"],
        "RUN_STARTED",
        "{:?}",
        kinds(&resumed)
    );
    assert!(second.next().is_none());

    // The interrupt is answered: the native route now reports the winner.
    let (status, body) = http(
        "POST",
        &format!("/v1/threads/{thread}/interrupts/int_a"),
        Some("idk_late"),
        Some(&json!({ "outcome": { "type": "selected", "option_id": "allow" } })),
    );
    assert_eq!(status, 409, "{body}");
}

#[test]
fn the_routes_need_a_token() {
    let thread = unique_thread("aguia");
    let mut stream = connect();
    let request = format!(
        "GET /agui/threads/{thread}/events HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        authority()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    assert!(raw.starts_with("HTTP/1.1 401"), "{raw}");
}
