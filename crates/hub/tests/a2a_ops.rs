//! M1A-005c live: A2A `ListTasks`, `CancelTask` and extension negotiation against
//! `wrangler dev --local`. `ListTasks` pages an agent's tasks newest first and filters them by
//! state and context; `CancelTask` asks the Thread DO to cancel (the runner's
//! `RunError{cancelled}` makes it `CANCELED`), answers a cancelled task as it is, and refuses a
//! finished one with `TaskNotCancelableError`. A stream sends `ext/kind` parts only when the
//! request's `A2A-Extensions` header names the TurnEvent extension.
//!
//! Run with `bash scripts/hub-test.sh a2a_ops`.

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
    /// The response head, lower-cased.
    head: String,
    stream: TcpStream,
    raw: Vec<u8>,
    text: String,
    chunked: bool,
    done: bool,
}

impl Sse {
    /// Opens the stream; `extensions` is the `A2A-Extensions` request header, if any.
    fn open(agent: &str, secret: &str, body: &Value, extensions: Option<&str>) -> Self {
        let mut stream = connect();
        let payload = body.to_string();
        let extra = extensions
            .map(|list| format!("A2A-Extensions: {list}\r\n"))
            .unwrap_or_default();
        let request = format!(
            "POST /a2a/agents/{agent} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Authorization: Bearer {secret}\r\nA2A-Version: 1.0\r\n{extra}\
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
            head: head.clone(),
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

const EXT: &str = "https://github.com/howlerops/sprite-machine/a2a/ext/turn-event/v1";

fn run_events(context: &str, task: &str, events: &[Value]) {
    let run = unique("run", "a2ao");
    for event in events {
        runner_event(context, task, &run, event.clone());
    }
}

fn started() -> Value {
    json!({ "type": "RunStarted", "reason": "prompt" })
}

fn finished() -> Value {
    json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } })
}

/// A turn with a tool call (an `ext/kind` `tool` part) and one assistant message.
fn tool_turn() -> Vec<Value> {
    vec![
        started(),
        json!({ "type": "ToolCallStart", "tool_call_id": "tc_1", "title": "Read a file", "kind": "read" }),
        json!({ "type": "ToolCallEnd", "tool_call_id": "tc_1", "status": "completed" }),
        json!({ "type": "TextMessageStart", "message_id": "am_1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "Done." }),
        json!({ "type": "TextMessageEnd", "message_id": "am_1" }),
        finished(),
    ]
}

/// Sends a message on a new thread: (task id, context id).
fn new_task(agent: &str, secret: &str, text: &str) -> (String, String) {
    let reply = rpc(
        agent,
        secret,
        Some("1.0"),
        &message(&unique("msg", "ops"), text, None),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body = reply.json();
    let task = &body["result"]["task"];
    (
        task["id"]
            .as_str()
            .unwrap_or_else(|| panic!("task: {body}"))
            .to_owned(),
        task["contextId"].as_str().expect("context").to_owned(),
    )
}

fn call(agent: &str, secret: &str, method: &str, params: Value) -> Value {
    let reply = rpc(agent, secret, Some("1.0"), &streaming(method, params));
    assert_eq!(reply.status, 200, "{}", reply.body);
    reply.json()
}

fn ids(answer: &Value) -> Vec<String> {
    answer["result"]["tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("no tasks: {answer}"))
        .iter()
        .map(|task| task["id"].as_str().expect("id").to_owned())
        .collect()
}

#[test]
fn list_tasks_pages_and_filters_an_agents_tasks() {
    let _serial = serial();
    let agent = publish(&machine());
    let (_, secret) = key();
    let tasks: Vec<(String, String)> = (0..3)
        .map(|i| new_task(&agent, &secret, &format!("task {i}")))
        .collect();

    let first = call(&agent, &secret, "ListTasks", json!({ "pageSize": 2 }));
    assert_eq!(first["result"]["totalSize"], 3, "{first}");
    let token = first["result"]["nextPageToken"]
        .as_str()
        .expect("token")
        .to_owned();
    assert!(!token.is_empty(), "{first}");
    let second = call(
        &agent,
        &secret,
        "ListTasks",
        json!({ "pageSize": 2, "pageToken": token }),
    );
    assert_eq!(second["result"]["nextPageToken"], "", "{second}");
    let mut seen = ids(&first);
    assert_eq!(seen.len(), 2);
    seen.extend(ids(&second));
    seen.sort();
    let mut all: Vec<String> = tasks.iter().map(|(task, _)| task.clone()).collect();
    all.sort();
    assert_eq!(seen, all);

    let (done, context) = &tasks[1];
    run_events(context, done, &[started(), finished()]);
    let completed = call(
        &agent,
        &secret,
        "ListTasks",
        json!({ "status": "TASK_STATE_COMPLETED" }),
    );
    assert_eq!(ids(&completed), std::slice::from_ref(done), "{completed}");
    let in_context = call(
        &agent,
        &secret,
        "ListTasks",
        json!({ "contextId": context }),
    );
    assert_eq!(ids(&in_context), std::slice::from_ref(done), "{in_context}");
    assert_eq!(
        in_context["result"]["tasks"][0]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
}

#[test]
fn cancel_task_goes_through_the_thread() {
    let _serial = serial();
    let agent = publish(&machine());
    let (_, secret) = key();

    // A running task: the runner is asked, and its RunError{cancelled} makes it CANCELED.
    let (task, context) = new_task(&agent, &secret, "Run for a while");
    let run = unique("run", "a2ao");
    runner_event(&context, &task, &run, started());
    let asked = call(&agent, &secret, "CancelTask", json!({ "id": task }));
    assert_eq!(asked["result"]["id"], task.as_str(), "{asked}");
    assert_eq!(
        asked["result"]["status"]["state"], "TASK_STATE_WORKING",
        "{asked}"
    );
    runner_event(
        &context,
        &task,
        &run,
        json!({ "type": "RunError", "reason": "cancelled", "message": "Cancelled." }),
    );
    let got = call(&agent, &secret, "GetTask", json!({ "id": task }));
    assert_eq!(
        got["result"]["status"]["state"], "TASK_STATE_CANCELED",
        "{got}"
    );
    let again = call(&agent, &secret, "CancelTask", json!({ "id": task }));
    assert_eq!(
        again["result"]["status"]["state"], "TASK_STATE_CANCELED",
        "{again}"
    );

    // A task no runner started yet is dropped from the thread and reads as cancelled.
    let (queued, _) = new_task(&agent, &secret, "Never started");
    let dropped = call(&agent, &secret, "CancelTask", json!({ "id": queued }));
    assert_eq!(
        dropped["result"]["status"]["state"], "TASK_STATE_CANCELED",
        "{dropped}"
    );

    // A finished task cannot be cancelled; an unknown one is not found.
    let (done, done_context) = new_task(&agent, &secret, "Finish quickly");
    run_events(&done_context, &done, &[started(), finished()]);
    let refused = call(&agent, &secret, "CancelTask", json!({ "id": done }));
    assert_eq!(refused["error"]["code"], -32002, "{refused}");
    let unknown = call(&agent, &secret, "CancelTask", json!({ "id": "tk_nope" }));
    assert_eq!(unknown["error"]["code"], -32001, "{unknown}");
}

fn has_ext_part(frames: &[Value]) -> bool {
    frames.iter().any(|frame| {
        frame["result"]["statusUpdate"]["status"]["message"]["parts"]
            .as_array()
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["metadata"].get("ext/kind").is_some())
            })
    })
}

/// Streams one tool turn and answers the response head and the frames after the task.
fn stream_tool_turn(
    agent: &str,
    secret: &str,
    extensions: Option<&str>,
) -> (String, Vec<Value>, String) {
    let params = message(&unique("msg", "ext"), "Read it", None)["params"].clone();
    let mut sse = Sse::open(
        agent,
        secret,
        &streaming("SendStreamingMessage", params),
        extensions,
    );
    let first = sse.next().expect("the task");
    let task = first["result"]["task"]["id"]
        .as_str()
        .expect("task")
        .to_owned();
    let context = first["result"]["task"]["contextId"]
        .as_str()
        .expect("context")
        .to_owned();
    run_events(&context, &task, &tool_turn());
    let frames = sse.rest();
    assert_eq!(
        frames
            .last()
            .map(|frame| frame["result"]["statusUpdate"]["status"]["state"].clone()),
        Some(json!("TASK_STATE_COMPLETED")),
        "{frames:#?}"
    );
    for frame in &frames {
        assert!(
            frame["result"]["statusUpdate"]["metadata"]["ext/seq"].is_u64(),
            "ext/seq stays on every update: {frame}"
        );
    }
    (sse.head.clone(), frames, task)
}

#[test]
fn extension_parts_go_only_to_clients_that_ask_for_them() {
    let _serial = serial();
    let agent = publish(&machine());
    let (_, secret) = key();

    let (head, plain, task) = stream_tool_turn(&agent, &secret, None);
    assert!(!has_ext_part(&plain), "{plain:#?}");
    assert!(!head.contains("a2a-extensions:"), "{head}");

    let (head, rich, _) = stream_tool_turn(&agent, &secret, Some(&format!("urn:other, {EXT}")));
    assert!(has_ext_part(&rich), "{rich:#?}");
    assert!(
        head.contains(&format!("a2a-extensions: {}", EXT.to_ascii_lowercase())),
        "{head}"
    );

    // A plain answer follows the same rule: GetTask's history and status lose the tool parts.
    let auth = format!("Bearer {secret}");
    let get = streaming("GetTask", json!({ "id": task }));
    let path = format!("/a2a/agents/{agent}");
    let base = [("Authorization", auth.as_str()), ("A2A-Version", "1.0")];
    let plain = send("POST", &path, &base, Some(&get));
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert_eq!(
        plain.json()["result"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
    assert!(!plain.body.contains("ext/kind"), "{}", plain.body);
    let with = [base[0], base[1], ("A2A-Extensions", EXT)];
    let rich = send("POST", &path, &with, Some(&get));
    assert_eq!(rich.json()["result"]["id"], task.as_str(), "{}", rich.body);
}
