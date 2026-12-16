//! M2-006 live: an outside agent that pushes updates, against `wrangler dev --local`. The agent
//! is a mock on a loopback port (allowed only because the hub runs with dev fixtures) whose card
//! says it pushes and does not stream. The ask hands it a push config (a URL on the hub and a
//! token for that one task); the mock answers a working task, and the test then posts the
//! agent's later updates to that URL, as the agent would. The webhook queues each push and the
//! A2A Worker's Queue consumer reads it into the thread: a repeated push adds nothing, a wrong
//! token is refused, a push about another task is dropped, and once the task ends its token
//! stops working.
//!
//! Run with `bash scripts/hub-test.sh a2a_push_in`.

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{READ_TIMEOUT, Reply, authority, connect, find, http, parse_reply, serial, unique};
use serde_json::{Value, json};

/// How long a queued push may take to reach the thread.
const PUSH_TIMEOUT: Duration = Duration::from_secs(30);

/// An outside agent on a loopback port that pushes: the card on GET; every JSON-RPC call is
/// logged and answered with a working task `rt_push`.
struct MockAgent {
    port: u16,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl MockAgent {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the mock agent");
        let port = listener.local_addr().expect("addr").port();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&calls);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, port, &log);
            }
        });
        Self { port, calls }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/agent/", self.port)
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

fn card(port: u16) -> Value {
    json!({
        "name": "pusher",
        "description": "A mock outside agent that pushes its updates.",
        "supportedInterfaces": [{
            "url": format!("http://127.0.0.1:{port}/agent/a2a"),
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.0.0",
        "capabilities": { "streaming": false, "pushNotifications": true },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{ "id": "work", "name": "Work", "description": "Works.", "tags": [] }]
    })
}

fn serve(mut stream: TcpStream, port: u16, calls: &Mutex<Vec<Value>>) {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let start = lines.next().unwrap_or_default().to_owned();
    let length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buffer.len() < head_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
    let body = if start.starts_with("GET ") {
        card(port)
    } else {
        let call: Value = serde_json::from_slice(&buffer[head_end..]).unwrap_or(Value::Null);
        let id = call["id"].clone();
        calls.lock().unwrap().push(call);
        json!({ "jsonrpc": "2.0", "id": id, "result": { "task": {
            "id": "rt_push", "contextId": "ctx_push",
            "status": { "state": "TASK_STATE_WORKING" }
        } } })
    }
    .to_string();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(answer.as_bytes()).ok();
}

fn add_outside(mock: &MockAgent) -> String {
    let added = http(
        "POST",
        "/v1/agents",
        true,
        None,
        Some(&json!({
            "kind": "byo",
            "name": unique("agent", "push").to_ascii_lowercase(),
            "url": mock.url(),
        })),
    );
    assert_eq!(added.status, 201, "add: {}", added.body);
    added.json()["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned()
}

/// A thread of the dev org with no task yet.
fn thread() -> String {
    let machine = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({ "name": unique("mch", "push") })),
    );
    assert_eq!(machine.status, 201, "machine: {}", machine.body);
    let machine_id = machine.json()["machine"]["id"]
        .as_str()
        .expect("machine id")
        .to_owned();
    let created = http(
        "POST",
        "/v1/threads",
        true,
        Some(&unique("idk", "push")),
        Some(&json!({
            "machine_id": machine_id,
            "agent": "claude",
            "workspace": { "path": "/tmp/work" },
            "permission_mode": "default",
            "title": "Outside agent that pushes",
        })),
    );
    assert_eq!(created.status, 201, "thread: {}", created.body);
    let out = created.json();
    out["thread"]["thread_id"]
        .as_str()
        .or_else(|| out["thread_id"].as_str())
        .expect("thread id")
        .to_owned()
}

/// A push as the agent sends it: the token in its header, one stream item as the body.
fn push(path: &str, token: Option<&str>, item: &Value) -> Reply {
    let payload = item.to_string();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
         Content-Type: application/json\r\n",
        authority()
    );
    if let Some(token) = token {
        request.push_str(&format!("X-A2A-Notification-Token: {token}\r\n"));
    }
    request.push_str(&format!(
        "Content-Length: {}\r\n\r\n{payload}",
        payload.len()
    ));
    let mut stream = connect();
    stream.write_all(request.as_bytes()).expect("send push");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read answer");
    parse_reply(&String::from_utf8_lossy(&raw))
}

fn status(task: &str, state: &str, text: Option<&str>) -> Value {
    let mut status = json!({ "state": state });
    if let Some(text) = text {
        status["message"] = json!({ "messageId": format!("m_{state}_{text}"), "role": "ROLE_AGENT",
            "parts": [{ "text": text }] });
    }
    json!({ "statusUpdate": { "taskId": task, "contextId": "ctx_push", "status": status } })
}

/// The thread's events of one task, from its export.
fn task_events(thread: &str, task: &str) -> Vec<Value> {
    let export = http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    );
    assert_eq!(export.status, 200, "export: {}", export.body);
    export
        .body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("an envelope"))
        .filter(|envelope| envelope["task_id"] == task)
        .collect()
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| e["event"]["type"].as_str().unwrap_or("?").to_owned())
        .collect()
}

fn text_of(events: &[Value]) -> String {
    events
        .iter()
        .filter(|e| e["event"]["type"] == "TextMessageContent")
        .filter_map(|e| e["event"]["delta"].as_str())
        .collect()
}

/// Waits until the task's events pass `done` (the Queue consumer runs a moment later).
fn wait_events(thread: &str, task: &str, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let start = Instant::now();
    loop {
        let events = task_events(thread, task);
        if done(&events) {
            return events;
        }
        assert!(
            start.elapsed() < PUSH_TIMEOUT,
            "the pushes did not reach the thread: {:?}",
            types(&events)
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[test]
fn an_agent_pushes_its_updates_into_the_thread_once_until_the_task_ends() {
    let _serial = serial();
    let mock = MockAgent::start();
    let agent = add_outside(&mock);
    let thread = thread();

    let asked = http(
        "POST",
        &format!("/v1/agents/{agent}/messages"),
        true,
        None,
        Some(&json!({ "thread_id": thread, "text": "take your time" })),
    );
    assert_eq!(asked.status, 200, "ask: {}", asked.body);
    let answer = asked.json();
    assert_eq!(answer["state"], "open", "{answer}");
    assert_eq!(answer["push"], true, "{answer}");
    assert_eq!(answer["remote_task_id"], "rt_push", "{answer}");
    let task = answer["task_id"].as_str().expect("task id").to_owned();

    // The agent got one SendMessage with a push config for this task.
    let calls = mock.calls();
    assert_eq!(calls.len(), 1, "one call: {calls:?}");
    assert_eq!(calls[0]["method"], "SendMessage");
    let config = &calls[0]["params"]["configuration"]["taskPushNotificationConfig"];
    let url = config["url"].as_str().expect("a push url");
    let token = config["token"].as_str().expect("a push token").to_owned();
    assert!(token.starts_with("smp_"), "{config}");
    let at = url.find("/a2a/push/").expect("the hub's push path");
    let path = url[at..].to_owned();

    // A push without the token, or with a wrong one, is refused.
    let update = status("rt_push", "TASK_STATE_WORKING", Some("halfway"));
    assert_eq!(push(&path, None, &update).status, 401);
    assert_eq!(push(&path, Some("smp_wrong"), &update).status, 401);
    assert_eq!(
        push("/a2a/push/pcf_nowhere", Some(&token), &update).status,
        404
    );
    let malformed = push(&path, Some(&token), &json!({ "nothing": true }));
    assert_eq!(malformed.status, 400, "{}", malformed.body);

    // A push is queued and reaches the thread; the same push again adds nothing.
    let queued = push(&path, Some(&token), &update);
    assert_eq!(queued.status, 202, "{}", queued.body);
    assert_eq!(queued.json()["queued"], true);
    let events = wait_events(&thread, &task, |events| text_of(events).contains("halfway"));
    assert_eq!(push(&path, Some(&token), &update).status, 202);
    // A push about another task is dropped (queued, never read into this task).
    let foreign = status("rt_other", "TASK_STATE_WORKING", Some("not yours"));
    assert_eq!(push(&path, Some(&token), &foreign).status, 202);

    // The task ends; the earlier pushes were read by then (the consumer keeps their order).
    let done = status("rt_push", "TASK_STATE_COMPLETED", Some("all done"));
    assert_eq!(push(&path, Some(&token), &done).status, 202);
    let ended = wait_events(&thread, &task, |events| {
        types(events).last().map(String::as_str) == Some("RunFinished")
    });
    let text = text_of(&ended);
    assert_eq!(text.matches("halfway").count(), 1, "once: {text:?}");
    assert!(!text.contains("not yours"), "{text:?}");
    assert!(text.contains("all done"), "{text:?}");
    assert!(ended.len() > events.len());

    // The task ended: the token no longer works.
    let closed = push(&path, Some(&token), &update);
    assert_eq!(closed.status, 410, "{}", closed.body);
    assert_eq!(closed.json()["error"], "push_closed");
    assert_eq!(mock.calls().len(), 1, "the agent was asked once");
}
