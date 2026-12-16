//! M2-005 live: asking an outside agent into a thread, against `wrangler dev --local`. The agent
//! is a mock on a loopback port (allowed only because the hub runs with dev fixtures). Its
//! stream drops mid-event; the A2A Worker resubscribes with `SubscribeToTask` and the thread
//! gets each event once, the same events the golden case `byo_resubscribe` expects. Asking again
//! adds nothing and does not call the agent; an agent that fails ends its task, so the thread is
//! free for the next ask; a local agent is not asked.
//!
//! Run with `bash scripts/hub-test.sh a2a_ingest`.

mod common;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use common::{READ_TIMEOUT, find, http, serial, unique};
use serde_json::{Value, json};

/// What the mock does with one JSON-RPC call.
#[derive(Clone)]
enum Answer {
    /// An SSE body of these frames; `cut` adds half a frame and closes, as a dropped stream.
    Stream { frames: Vec<Value>, cut: bool },
    /// A status with a JSON body.
    Status(u16, Value),
}

/// An outside agent on a loopback port: the card on GET, the scripted answers on POST in
/// order, and a log of the JSON-RPC methods it was called with.
struct MockAgent {
    port: u16,
    answers: Arc<Mutex<VecDeque<Answer>>>,
    methods: Arc<Mutex<Vec<String>>>,
}

impl MockAgent {
    fn start(streaming: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the mock agent");
        let port = listener.local_addr().expect("addr").port();
        let answers = Arc::new(Mutex::new(VecDeque::new()));
        let methods = Arc::new(Mutex::new(Vec::new()));
        let (queue, log) = (Arc::clone(&answers), Arc::clone(&methods));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, port, streaming, &queue, &log);
            }
        });
        Self {
            port,
            answers,
            methods,
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/agent/", self.port)
    }

    fn then(&self, answer: Answer) {
        self.answers.lock().unwrap().push_back(answer);
    }

    fn methods(&self) -> Vec<String> {
        self.methods.lock().unwrap().clone()
    }
}

fn card(port: u16, streaming: bool) -> Value {
    json!({
        "name": "outside",
        "description": "A mock outside agent.",
        "supportedInterfaces": [{
            "url": format!("http://127.0.0.1:{port}/agent/a2a"),
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.0.0",
        "capabilities": { "streaming": streaming },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{ "id": "work", "name": "Work", "description": "Works.", "tags": [] }]
    })
}

fn serve(
    mut stream: TcpStream,
    port: u16,
    streaming: bool,
    answers: &Mutex<VecDeque<Answer>>,
    methods: &Mutex<Vec<String>>,
) {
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
    if start.starts_with("GET ") {
        let body = card(port, streaming).to_string();
        let answer = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(answer.as_bytes()).ok();
        return;
    }
    let call: Value = serde_json::from_slice(&buffer[head_end..]).unwrap_or(Value::Null);
    let id = call["id"].clone();
    methods
        .lock()
        .unwrap()
        .push(call["method"].as_str().unwrap_or("?").to_owned());
    let next = answers.lock().unwrap().pop_front();
    match next {
        Some(Answer::Stream { frames, cut }) => {
            let mut body = String::new();
            for frame in frames {
                let line = json!({ "jsonrpc": "2.0", "id": id, "result": frame });
                body.push_str(&format!("data: {line}\n\n"));
            }
            if cut {
                body.push_str("data: {\"jsonrpc\": \"2.0\", \"id\"");
            }
            // No length: the body ends where the connection closes.
            let answer = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\n\r\n{body}"
            );
            stream.write_all(answer.as_bytes()).ok();
        }
        Some(Answer::Status(status, body)) => {
            let body = body.to_string();
            let answer = format!(
                "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).ok();
        }
        None => {
            stream
                .write_all(b"HTTP/1.1 503 X\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                .ok();
        }
    }
}

fn add_outside(mock: &MockAgent) -> String {
    let added = http(
        "POST",
        "/v1/agents",
        true,
        None,
        Some(&json!({
            "kind": "byo",
            "name": unique("agent", "ingest").to_ascii_lowercase(),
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
        Some(&json!({ "name": unique("mch", "ingest") })),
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
        Some(&unique("idk", "ingest")),
        Some(&json!({
            "machine_id": machine_id,
            "agent": "claude",
            "workspace": { "path": "/tmp/work" },
            "permission_mode": "default",
            "title": "Outside agent",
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

fn ask(agent: &str, body: &Value) -> common::Reply {
    http(
        "POST",
        &format!("/v1/agents/{agent}/messages"),
        true,
        None,
        Some(body),
    )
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

fn golden(name: &str, file: &str) -> Value {
    let path = format!(
        "{}/../protocol/tests/golden/a2a_turn/{name}/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).expect("golden file")).expect("json")
}

#[test]
fn a_dropped_stream_is_resubscribed_and_the_thread_gets_each_event_once() {
    let _serial = serial();
    let items = golden("byo_resubscribe", "input.json")["items"]
        .as_array()
        .expect("items")
        .clone();
    let expected = golden("byo_resubscribe", "expected.json");
    // The first stream drops after the first task and its first artifact chunk; the agent's
    // resubscribed stream starts again from the task.
    let mock = MockAgent::start(true);
    mock.then(Answer::Stream {
        frames: items[..2].to_vec(),
        cut: true,
    });
    mock.then(Answer::Stream {
        frames: items[2..].to_vec(),
        cut: false,
    });
    let agent = add_outside(&mock);
    let thread = thread();
    let body = json!({ "thread_id": thread, "text": "go", "message_id": unique("msg", "ingest") });

    let answered = ask(&agent, &body);
    assert_eq!(answered.status, 200, "ask: {}", answered.body);
    let answer = answered.json();
    let task = answer["task_id"].as_str().expect("task id").to_owned();
    assert_eq!(answer["remote_task_id"], "rt_9", "{answer}");
    assert_eq!(answer["resubscribes"], 1, "{answer}");
    assert_eq!(
        mock.methods(),
        ["SendStreamingMessage", "SubscribeToTask"],
        "one send, one resubscribe"
    );

    let events = task_events(&thread, &task);
    let mut want = vec!["UserMessage".to_owned()];
    want.extend(
        expected["events"]
            .as_array()
            .expect("events")
            .iter()
            .map(|e| e["event"]["type"].as_str().unwrap().to_owned()),
    );
    assert_eq!(types(&events), want, "each event once, in order");
    let text: String = events
        .iter()
        .filter(|e| e["event"]["type"] == "TextMessageContent")
        .filter_map(|e| e["event"]["delta"].as_str())
        .collect();
    let want_text: String = expected["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"]["type"] == "TextMessageContent")
        .filter_map(|e| e["event"]["delta"].as_str())
        .collect();
    assert_eq!(text, want_text);

    // The same ask again: nothing new, and the agent is not called.
    let again = ask(&agent, &body);
    assert_eq!(again.status, 200, "again: {}", again.body);
    assert_eq!(again.json()["state"], "already_asked");
    assert_eq!(mock.methods().len(), 2);
    assert_eq!(task_events(&thread, &task).len(), events.len());
}

#[test]
fn a_failing_agent_ends_its_task_and_the_thread_is_free_again() {
    let _serial = serial();
    let mock = MockAgent::start(false);
    mock.then(Answer::Status(
        200,
        json!({ "jsonrpc": "2.0", "id": 1,
                "error": { "code": -32603, "message": "down for maintenance" } }),
    ));
    let direct = golden("byo_direct_message", "input.json")["items"]
        .as_array()
        .expect("items")[0]
        .clone();
    mock.then(Answer::Status(
        200,
        json!({ "jsonrpc": "2.0", "id": 1, "result": direct }),
    ));
    let agent = add_outside(&mock);
    let thread = thread();

    let failed = ask(&agent, &json!({ "thread_id": thread, "text": "first" }));
    assert_eq!(failed.status, 502, "fail: {}", failed.body);
    let answer = failed.json();
    assert_eq!(answer["error"], "agent_error", "{answer}");
    let task = answer["task_id"].as_str().expect("task id").to_owned();
    let ended = types(&task_events(&thread, &task));
    assert_eq!(ended.first().map(String::as_str), Some("UserMessage"));
    assert_eq!(
        ended.last().map(String::as_str),
        Some("RunError"),
        "{ended:?}"
    );

    // Not streaming: one SendMessage, read as one answer, in a new task of the same thread.
    let next = ask(&agent, &json!({ "thread_id": thread, "text": "second" }));
    assert_eq!(next.status, 200, "next: {}", next.body);
    let task = next.json()["task_id"].as_str().expect("task id").to_owned();
    assert!(
        types(&task_events(&thread, &task)).contains(&"TextMessageContent".to_owned()),
        "the agent's answer is in the thread"
    );
    assert_eq!(mock.methods(), ["SendMessage", "SendMessage"]);
}

#[test]
fn only_an_outside_agent_is_asked_and_only_into_a_thread_of_the_org() {
    let _serial = serial();
    let local = http(
        "POST",
        "/v1/agents",
        true,
        None,
        Some(&json!({ "kind": "local", "name": unique("agent", "local").to_ascii_lowercase() })),
    );
    assert_eq!(local.status, 201, "{}", local.body);
    let local = local.json()["agent"]["id"].as_str().unwrap().to_owned();
    let thread = thread();
    let refused = ask(&local, &json!({ "thread_id": thread, "text": "hi" }));
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(refused.json()["error"], "not_outside");

    let mock = MockAgent::start(true);
    let agent = add_outside(&mock);
    let elsewhere = ask(&agent, &json!({ "thread_id": "th_nowhere", "text": "hi" }));
    assert_eq!(elsewhere.status, 404, "{}", elsewhere.body);
    let bad = ask(&agent, &json!({ "thread_id": thread }));
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(mock.methods().is_empty(), "the agent was never called");
    assert_eq!(
        http(
            "POST",
            &format!("/v1/agents/{agent}/messages"),
            false,
            None,
            Some(&json!({ "thread_id": thread, "text": "hi" }))
        )
        .status,
        401
    );
}
