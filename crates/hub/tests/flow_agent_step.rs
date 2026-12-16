//! M5C-003b live: an agent step of a flow run in the Flow Durable Object, under `wrangler dev`.
//! The agent is an outside agent on a loopback port (allowed only with dev fixtures). Its first
//! reply misses the step's schema, so the run sends it back once; the second fits, and the step
//! ends with the reply's JSON (`steps.choose.output.output`) and the child task. A saved schema of the org is found by name.
//!
//! Run with `bash scripts/hub-test.sh flow_agent_step`.

mod common;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{READ_TIMEOUT, find, http, serial, unique};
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

fn flow(agent: &str, schema: &str) -> String {
    format!(
        r#"
flow: live-agent-step
steps:
  - id: choose
    agent: 'id:{agent}'
    prompt: 'Pick a color'
    output: {{ schema: '{schema}' }}
  - id: after
    action: flow.noop
"#
    )
}

fn start(run: &str, flow: &str) -> common::Reply {
    http(
        "POST",
        &format!("/v1/dev/flows/{run}/start"),
        true,
        None,
        Some(&json!({ "flow": flow, "inputs": {}, "org_id": "org_dev" })),
    )
}

fn state(run: &str) -> Value {
    let reply = http("GET", &format!("/v1/dev/flows/{run}"), true, None, None);
    assert_eq!(reply.status, 200, "state {run}: {}", reply.body);
    reply.json()
}

fn row<'a>(state: &'a Value, step: &str) -> &'a Value {
    state["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|row| row["step_id"] == step)
        .unwrap_or_else(|| panic!("no row for {step}: {state}"))
}

fn finished(run: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let current = state(run);
        let status = current["status"].as_str().unwrap_or_default();
        if !matches!(status, "running" | "pending" | "") {
            return current;
        }
        assert!(Instant::now() < deadline, "{run}: still running: {current}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The run's agent step, run to the end against a mock that misses once, then fits.
fn run_with(schema: &str) -> (Value, MockAgent, String) {
    let mock = MockAgent::start(false);
    mock.then(says("blue, I think"));
    mock.then(says(r#"Here: {"color": "blue"}"#));
    let agent = add_outside(&mock);
    let run = unique("flow", "agentstep");
    let started = start(&run, &flow(&agent, schema));
    assert_eq!(started.status, 201, "start: {}", started.body);
    let first = started.json();
    let choose = row(&first, "choose");
    assert_eq!(choose["status"], "running", "{first}");
    assert_eq!(choose["child"]["agent_id"], agent.as_str(), "{first}");
    assert!(
        choose["child"]["thread_id"]
            .as_str()
            .is_some_and(|t| t.starts_with("th_")),
        "{first}"
    );
    (finished(&run), mock, agent)
}

#[test]
fn an_agent_step_corrects_once_and_ends_with_the_child_task() {
    let _serial = serial();
    let (done, mock, agent) = run_with(r#"{"type":"object","required":["color"]}"#);
    assert_eq!(done["status"], "succeeded", "{done}");
    let choose = row(&done, "choose");
    assert_eq!(choose["status"], "succeeded", "{done}");
    assert_eq!(choose["output"]["output"]["color"], "blue", "{done}");
    assert_eq!(choose["child"]["agent_id"], agent.as_str(), "{done}");
    let task = choose["child"]["task_id"].as_str().expect("child task");
    assert!(task.starts_with("tk_"), "{done}");
    // The row keeps the link that the run's SubagentFinished carries.
    assert_eq!(choose["output"]["task"]["task_id"], task, "{done}");
    assert_eq!(row(&done, "after")["status"], "succeeded");
    assert_eq!(
        mock.methods(),
        ["SendMessage", "SendMessage"],
        "one ask and one correction"
    );
}

#[test]
fn a_named_schema_is_the_orgs_saved_one() {
    let _serial = serial();
    let name = unique("color", "schema")
        .to_ascii_lowercase()
        .replace('_', "-");
    let saved = http(
        "PUT",
        &format!("/v1/a2a/schemas/{name}"),
        true,
        None,
        Some(&json!({ "schema": { "type": "object", "required": ["color"] } })),
    );
    assert!(
        matches!(saved.status, 200 | 201),
        "save: {} {}",
        saved.status,
        saved.body
    );
    let listed = http("GET", "/v1/a2a/schemas", true, None, None);
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert!(listed.body.contains(&name), "{}", listed.body);

    let (done, mock, _) = run_with(&name);
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(
        row(&done, "choose")["output"]["output"]["color"],
        "blue",
        "{done}"
    );
    assert_eq!(mock.methods().len(), 2);
    let deleted = http(
        "DELETE",
        &format!("/v1/a2a/schemas/{name}"),
        true,
        None,
        None,
    );
    assert!(
        matches!(deleted.status, 200 | 204),
        "delete: {} {}",
        deleted.status,
        deleted.body
    );

    // An unknown name fails the step without asking anyone.
    let mock = MockAgent::start(false);
    let agent = add_outside(&mock);
    let run = unique("flow", "noschema");
    let started = start(&run, &flow(&agent, "no-such-schema"));
    assert_eq!(started.status, 201, "start: {}", started.body);
    let done = finished(&run);
    assert_eq!(done["status"], "failed", "{done}");
    assert!(mock.methods().is_empty());
}

#[test]
fn a_judge_step_ends_with_its_verdict() {
    // M5C-006: a judge runs as an agent step; its verdict drives the next step's `when`.
    let _serial = serial();
    let mock = MockAgent::start(false);
    mock.then(says(r#"{"verdict": "approve", "notes": "ship it"}"#));
    let agent = add_outside(&mock);
    let run = unique("flow", "judge");
    let file = format!(
        r#"
flow: live-judge
steps:
  - id: review
    agent: 'id:{agent}'
    prompt: 'Review the change'
    judge: {{ schema: '{{"type":"object"}}', verdicts: [approve, changes] }}
  - id: ship
    when: "steps.review.verdict == 'approve'"
    action: flow.noop
"#
    );
    let started = start(&run, &file);
    assert_eq!(started.status, 201, "start: {}", started.body);
    let done = finished(&run);
    assert_eq!(done["status"], "succeeded", "{done}");
    let review = row(&done, "review");
    assert_eq!(review["output"]["verdict"], "approve", "{done}");
    assert_eq!(review["output"]["notes"], "ship it", "{done}");
    assert_eq!(row(&done, "ship")["status"], "succeeded", "{done}");
    assert_eq!(mock.methods(), ["SendMessage"]);
}
