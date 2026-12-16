//! M5C-009b live: a flow run's budget in dollars, under `wrangler dev`. The run's first step
//! asks an outside agent (a loopback mock, allowed with dev fixtures); its child thread is then
//! given a usage cost through the dev events route, as a harness's usage update would. Before
//! the next event the Flow DO reads the run's spend from the A2A Worker (`spend`, the child
//! threads' cost) and, past `budget.usd`, stops the run with the reason; under it, the run goes
//! on.
//!
//! Run with `bash scripts/hub-test.sh flow_budget`.

mod common;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{READ_TIMEOUT, find, http, now_ms, serial, unique};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

/// What the mock does with one JSON-RPC call.
#[derive(Clone)]
#[allow(dead_code)]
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
            "name": unique("agent", "flowstep").to_ascii_lowercase(),
            "url": mock.url(),
        })),
    );
    assert_eq!(added.status, 201, "add: {}", added.body);
    added.json()["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned()
}

/// A JSON-RPC answer of one agent message with this text.
fn says(text: &str) -> Answer {
    Answer::Status(
        200,
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "message": {
            "messageId": unique("m", "flowstep"),
            "role": "ROLE_AGENT",
            "parts": [{ "text": text }],
        }}}),
    )
}

fn flow(agent: &str, usd: f64) -> String {
    format!(
        r#"
flow: live-budget
budget: {{ usd: {usd} }}
steps:
  - id: ask
    agent: 'id:{agent}'
    prompt: 'Say hi'
  - id: hold
    run: 'echo hold'
  - id: more
    agent: 'id:{agent}'
    prompt: 'Say hi again'
"#
    )
}

fn state(run: &str) -> Value {
    let reply = http("GET", &format!("/v1/dev/flows/{run}"), true, None, None);
    assert_eq!(reply.status, 200, "state {run}: {}", reply.body);
    reply.json()
}

fn row<'a>(state: &'a Value, step: &str) -> Option<&'a Value> {
    state["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|row| row["step_id"] == step)
}

fn wait_for(run: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let current = state(run);
        if done(&current) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "{run}: waiting for {what}: {current}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Gives `thread` a session cost of `usd`, as the harness's usage update would.
fn cost(thread: &str, usd: f64) {
    let usage = json!({
        "v": 1,
        "seq": 0,
        "thread_id": thread,
        "task_id": null,
        "run_id": null,
        "ts": format_timestamp(now_ms()),
        "event": {
            "type": "StateSnapshot",
            "scope": "usage",
            "snapshot": {
                "context_used": 10,
                "context_size": 1000,
                "cost": { "amount": usd, "currency": "USD" },
            },
        },
    });
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        true,
        None,
        Some(&usage),
    );
    assert_eq!(reply.status, 200, "usage: {}", reply.body);
}

/// Starts the run, lets `ask` finish, and gives its child thread a cost of `usd`.
fn run_until_hold(budget: f64, usd: f64) -> (String, MockAgent) {
    let mock = MockAgent::start(false);
    mock.then(says("hi"));
    mock.then(says("hi again"));
    let agent = add_outside(&mock);
    let run = unique("flow", "budget");
    let started = http(
        "POST",
        &format!("/v1/dev/flows/{run}/start"),
        true,
        None,
        Some(&json!({ "flow": flow(&agent, budget), "inputs": {}, "org_id": "org_dev" })),
    );
    assert_eq!(started.status, 201, "start: {}", started.body);
    let held = wait_for(&run, "hold to start", |s| {
        row(s, "hold").is_some_and(|r| r["status"] == "running")
    });
    let ask = row(&held, "ask").expect("ask");
    assert_eq!(ask["status"], "succeeded", "{held}");
    let thread = ask["child"]["thread_id"]
        .as_str()
        .expect("the child thread");
    cost(thread, usd);
    (run, mock)
}

fn complete_hold(run: &str) -> common::Reply {
    http(
        "POST",
        &format!("/v1/dev/flows/{run}/steps/hold/complete"),
        true,
        None,
        Some(&json!({ "attempt": 1, "output": { "exit_code": 0 } })),
    )
}

#[test]
fn spending_past_the_budget_stops_the_run_before_its_next_step() {
    let _serial = serial();
    let (run, mock) = run_until_hold(1.0, 2.5);
    // The next event is checked against what the run spent first, so it lands on a run that
    // has already ended: it changes nothing, whatever it answers.
    let late = complete_hold(&run);
    assert!(matches!(late.status, 200 | 409), "{}", late.body);
    let done = state(&run);
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(
        done["error"], "budget: spent $2.50 of the $1.00 limit",
        "{done}"
    );
    assert_eq!(
        row(&done, "hold").expect("hold")["status"],
        "cancelled",
        "{done}"
    );
    assert!(row(&done, "more").is_none(), "{done}");
    assert_eq!(mock.methods(), ["SendMessage"], "the second ask never went");
}

#[test]
fn a_run_under_its_budget_goes_on() {
    let _serial = serial();
    let (run, mock) = run_until_hold(5.0, 0.75);
    let reply = complete_hold(&run);
    assert_eq!(reply.status, 200, "{}", reply.body);
    let done = wait_for(&run, "the run to end", |s| {
        !matches!(s["status"].as_str(), Some("running" | "pending"))
    });
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(row(&done, "more").expect("more")["status"], "succeeded");
    assert_eq!(mock.methods(), ["SendMessage", "SendMessage"]);
}
