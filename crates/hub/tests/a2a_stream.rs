//! M1A-005b live: A2A streaming against `wrangler dev --local`. `SendStreamingMessage` answers
//! the task first, then the status updates of the runner's events in log order (each with
//! `ext/seq`), and ends at the final state. Two `SubscribeToTask` streams of one task see the
//! same updates; a final task answers itself alone; an unknown task is `TaskNotFoundError`.
//!
//! Run with `bash scripts/hub-test.sh a2a_stream`.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use common::{READ_TIMEOUT, Reply, connect, http, parse_reply, serial, unique};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

/// One request with any headers.
fn send(method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> Reply {
    let mut stream = connect();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        common::authority()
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
    stream.write_all(request.as_bytes()).expect("send");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    parse_reply(&String::from_utf8_lossy(&raw))
}

fn rpc(agent: &str, secret: &str, version: Option<&str>, body: &Value) -> Reply {
    let auth = format!("Bearer {secret}");
    let mut headers = vec![("Authorization", auth.as_str())];
    if let Some(version) = version {
        headers.push(("A2A-Version", version));
    }
    send(
        "POST",
        &format!("/a2a/agents/{agent}"),
        &headers,
        Some(body),
    )
}

fn message(id: &str, text: &str, context: Option<&str>) -> Value {
    let mut message = json!({
        "messageId": id,
        "role": "ROLE_USER",
        "parts": [{ "text": text }],
    });
    if let Some(context) = context {
        message["contextId"] = json!(context);
    }
    json!({ "jsonrpc": "2.0", "id": 7, "method": "SendMessage", "params": { "message": message } })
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
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        true,
        None,
        Some(&envelope),
    );
    assert_eq!(reply.status, 200, "dev append: {}", reply.body);
}

/// A machine of the dev org with a D1 row, as `POST /v1/threads` needs.
fn machine() -> String {
    let reply = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({ "name": unique("mch", "a2a") })),
    );
    assert_eq!(reply.status, 201, "machine: {}", reply.body);
    reply.json()["machine"]["id"]
        .as_str()
        .expect("machine id")
        .to_owned()
}

fn key() -> (String, String) {
    let reply = http(
        "POST",
        "/v1/a2a/keys",
        true,
        None,
        Some(&json!({ "name": unique("k", "a2a").to_ascii_lowercase() })),
    );
    assert_eq!(reply.status, 201, "key: {}", reply.body);
    let body = reply.json();
    (
        body["key"]["id"].as_str().expect("key id").to_owned(),
        body["secret"].as_str().expect("secret").to_owned(),
    )
}

fn publish(machine: &str) -> String {
    let name = unique("agent", "a2a").to_ascii_lowercase();
    let reply = http(
        "PUT",
        &format!("/v1/a2a/agents/{name}"),
        true,
        None,
        Some(&json!({
            "machine_id": machine,
            "harness": "omp",
            "workspace": { "path": "/tmp/work" },
            "description": "A live test agent.",
        })),
    );
    assert_eq!(reply.status, 201, "publish: {}", reply.body);
    reply.json()["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned()
}

fn streaming(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 9, "method": method, "params": params })
}

/// An open A2A SSE answer, read frame by frame (`data:` lines only).
struct Sse {
    stream: TcpStream,
    raw: Vec<u8>,
    text: String,
    chunked: bool,
    done: bool,
}

impl Sse {
    fn open(agent: &str, secret: &str, body: &Value) -> Self {
        let mut stream = connect();
        let payload = body.to_string();
        let request = format!(
            "POST /a2a/agents/{agent} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Authorization: Bearer {secret}\r\nA2A-Version: 1.0\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            common::authority(),
            payload.len()
        );
        stream.write_all(request.as_bytes()).expect("send");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            let n = stream.read(&mut byte).expect("read head");
            assert_eq!(n, 1, "closed in the head: {head:?}");
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
        assert!(head.starts_with("http/1.1 200"), "expected 200: {head}");
        assert!(
            head.contains("content-type: text/event-stream"),
            "SSE content type: {head}"
        );
        Self {
            stream,
            raw: Vec::new(),
            text: String::new(),
            chunked: head.contains("transfer-encoding: chunked"),
            done: false,
        }
    }

    fn decode(&mut self) {
        if !self.chunked {
            self.text.push_str(&String::from_utf8_lossy(&self.raw));
            self.raw.clear();
            return;
        }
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

    /// The next JSON-RPC response; `None` once the server ended the stream.
    fn next(&mut self) -> Option<Value> {
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            while let Some(end) = self.text.find("\n\n") {
                let block: String = self.text.drain(..end + 2).collect();
                if let Some(data) = block.lines().find_map(|line| line.strip_prefix("data: ")) {
                    return Some(serde_json::from_str(data).expect("data is JSON"));
                }
            }
            if self.done {
                return None;
            }
            assert!(
                Instant::now() < deadline,
                "no frame in time; have {:?}",
                self.text
            );
            let mut buf = [0u8; 4096];
            let n = self.stream.read(&mut buf).expect("read SSE");
            if n == 0 {
                self.done = true;
            }
            self.raw.extend_from_slice(&buf[..n]);
            self.decode();
        }
    }

    /// Every frame until the server ends the stream.
    fn rest(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.next()).collect()
    }
}

/// The runner's events of one short successful turn.
fn work(context: &str, task: &str) {
    let run = unique("run", "a2as");
    for event in [
        json!({ "type": "RunStarted", "reason": "prompt" }),
        json!({ "type": "TextMessageStart", "message_id": "am_1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "Hello " }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "there." }),
        json!({ "type": "TextMessageEnd", "message_id": "am_1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    ] {
        runner_event(context, task, &run, event);
    }
}

/// The status updates of a turn like [`work`]'s, in order, with rising `ext/seq`.
fn assert_worked(frames: &[Value]) {
    let updates: Vec<&Value> = frames
        .iter()
        .map(|frame| {
            assert_eq!(frame["id"], 9, "{frame}");
            &frame["result"]["statusUpdate"]
        })
        .collect();
    let states: Vec<&str> = updates
        .iter()
        .map(|update| update["status"]["state"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        states,
        [
            "TASK_STATE_WORKING",
            "TASK_STATE_WORKING",
            "TASK_STATE_COMPLETED"
        ],
        "{frames:#?}"
    );
    assert_eq!(
        updates[1]["status"]["message"]["parts"][0]["text"],
        "Hello there."
    );
    assert_eq!(
        updates[2]["status"]["message"]["parts"][0]["text"],
        "Hello there."
    );
    let seqs: Vec<u64> = updates
        .iter()
        .map(|update| update["metadata"]["ext/seq"].as_u64().expect("ext/seq"))
        .collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
}

#[test]
fn a_streaming_message_answers_the_task_then_its_updates_until_it_is_done() {
    let _serial = serial();
    let agent = publish(&machine());
    let (_, secret) = key();

    let card = send(
        "GET",
        &format!("/a2a/agents/{agent}/.well-known/agent-card.json"),
        &[("Authorization", &format!("Bearer {secret}"))],
        None,
    )
    .json();
    assert_eq!(card["capabilities"]["streaming"], true, "{card}");

    let send_params = message(&unique("msg", "stream"), "Say hello", None)["params"].clone();
    let mut sse = Sse::open(
        &agent,
        &secret,
        &streaming("SendStreamingMessage", send_params),
    );
    let first = sse.next().expect("the task");
    let task = &first["result"]["task"];
    assert_eq!(task["status"]["state"], "TASK_STATE_SUBMITTED", "{first}");
    assert_eq!(
        task["history"][0]["parts"][0]["text"], "Say hello",
        "{first}"
    );
    let task_id = task["id"].as_str().expect("task id").to_owned();
    let context = task["contextId"].as_str().expect("context").to_owned();

    work(&context, &task_id);
    let frames = sse.rest();
    assert_worked(&frames);
    for frame in &frames {
        assert_eq!(frame["result"]["statusUpdate"]["taskId"], task_id.as_str());
    }
}

#[test]
fn subscribers_of_a_task_see_the_same_updates() {
    let _serial = serial();
    let agent = publish(&machine());
    let (_, secret) = key();
    let sent = rpc(
        &agent,
        &secret,
        Some("1.0"),
        &message(&unique("msg", "sub"), "Say hello", None),
    )
    .json();
    let task_id = sent["result"]["task"]["id"]
        .as_str()
        .expect("task")
        .to_owned();
    let context = sent["result"]["task"]["contextId"]
        .as_str()
        .expect("context")
        .to_owned();

    let subscribe = streaming("SubscribeToTask", json!({ "id": task_id }));
    let mut one = Sse::open(&agent, &secret, &subscribe);
    let mut two = Sse::open(&agent, &secret, &subscribe);
    for sse in [&mut one, &mut two] {
        let first = sse.next().expect("the task");
        assert_eq!(first["result"]["task"]["id"], task_id.as_str(), "{first}");
        assert_eq!(
            first["result"]["task"]["status"]["state"],
            "TASK_STATE_SUBMITTED"
        );
    }

    work(&context, &task_id);
    let (one, two) = (one.rest(), two.rest());
    assert_worked(&one);
    assert_eq!(one, two);

    // A final task answers itself alone.
    let mut late = Sse::open(&agent, &secret, &subscribe);
    let frames = late.rest();
    assert_eq!(frames.len(), 1, "{frames:#?}");
    assert_eq!(
        frames[0]["result"]["task"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );

    // An unknown task, and a stream without the version header, are JSON-RPC errors.
    let unknown = rpc(
        &agent,
        &secret,
        Some("1.0"),
        &streaming("SubscribeToTask", json!({ "id": "tk_nope" })),
    );
    assert_eq!(unknown.status, 200, "{}", unknown.body);
    assert_eq!(unknown.json()["error"]["code"], -32001, "{}", unknown.body);
    let old = rpc(&agent, &secret, None, &subscribe).json();
    assert_eq!(old["error"]["code"], -32009, "{old}");
}
