//! M5C-012 live: a flow published as an A2A agent against `wrangler dev --local`. Publishing a
//! flow serves its Agent Card; `SendMessage` starts a run of it, and `GetTask` shows each
//! finished step as an artifact; `SendStreamingMessage` answers the task first, then the step
//! artifacts and status updates until the run ends; `CancelTask` cancels the run.
//!
//! Run with `bash scripts/hub-test.sh flow_agent`.

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::{READ_TIMEOUT, Reply, connect, http, parse_reply, serial, unique};
use serde_json::{Value, json};

/// Finishes inside the hub: `brief` is a built-in action.
const QUICK: &str = r#"
flow: live-a2a-quick
description: Plans a task.
inputs:
  task: string
steps:
  - id: brief
    action: { name: notify, with: { text: 'plan {{inputs.task}}' } }
"#;

/// Waits: `build` is a runner step, finished by the dev route.
const WAITING: &str = r#"
flow: live-a2a-wait
inputs:
  task: string
steps:
  - id: build
    run: 'make {{inputs.task}}'
  - id: tell
    action: { name: notify, with: { text: 'built {{inputs.task}}' } }
"#;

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

fn key() -> String {
    let reply = http(
        "POST",
        "/v1/a2a/keys",
        true,
        None,
        Some(&json!({ "name": unique("k", "afl").to_ascii_lowercase() })),
    );
    assert_eq!(reply.status, 201, "key: {}", reply.body);
    reply.json()["secret"].as_str().expect("secret").to_owned()
}

/// Publishes `flow` and answers its agent id.
fn publish(flow: &str) -> String {
    let name = unique("flow", "afl").to_ascii_lowercase();
    let reply = http(
        "PUT",
        &format!("/v1/a2a/flows/{name}"),
        true,
        None,
        Some(&json!({ "flow": flow, "input": "task" })),
    );
    assert_eq!(reply.status, 201, "publish: {}", reply.body);
    reply.json()["flow"]["id"]
        .as_str()
        .expect("flow id")
        .to_owned()
}

fn rpc(flow: &str, secret: &str, body: &Value) -> Value {
    let auth = format!("Bearer {secret}");
    let reply = send(
        "POST",
        &format!("/a2a/flows/{flow}"),
        &[("Authorization", auth.as_str()), ("A2A-Version", "1.0")],
        Some(body),
    );
    assert_eq!(reply.status, 200, "rpc: {}", reply.body);
    reply.json()
}

fn call(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 3, "method": method, "params": params })
}

fn message(text: &str) -> Value {
    json!({ "message": {
        "messageId": unique("msg", "afl"),
        "role": "ROLE_USER",
        "parts": [{ "text": text }],
    }})
}

fn get_task(flow: &str, secret: &str, id: &str) -> Value {
    let reply = rpc(flow, secret, &call("GetTask", json!({ "id": id })));
    reply["result"].clone()
}

fn state(task: &Value) -> &str {
    task["status"]["state"].as_str().unwrap_or("")
}

/// `GetTask` until the task's state is `want`.
fn until_state(flow: &str, secret: &str, id: &str, want: &str) -> Value {
    let deadline = Instant::now() + READ_TIMEOUT;
    loop {
        let task = get_task(flow, secret, id);
        if state(&task) == want {
            return task;
        }
        assert!(
            Instant::now() < deadline,
            "task {id} never reached {want}: {task}"
        );
        sleep(Duration::from_millis(250));
    }
}

fn artifact<'a>(task: &'a Value, id: &str) -> Option<&'a Value> {
    task["artifacts"]
        .as_array()?
        .iter()
        .find(|artifact| artifact["artifactId"] == id)
}

fn complete(run: &str, step: &str, output: Value) {
    let reply = http(
        "POST",
        &format!("/v1/dev/flows/{run}/steps/{step}/complete"),
        true,
        None,
        Some(&json!({ "attempt": 1, "output": output })),
    );
    assert_eq!(reply.status, 200, "complete {run}/{step}: {}", reply.body);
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
    fn open(flow: &str, secret: &str, body: &Value) -> Self {
        let mut stream = connect();
        let payload = body.to_string();
        let request = format!(
            "POST /a2a/flows/{flow} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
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

    fn rest(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.next()).collect()
    }
}

#[test]
fn a_published_flow_has_a_card_and_a_message_runs_it_to_a_step_artifact() {
    let _guard = serial();
    let secret = key();
    let flow = publish(QUICK);

    let card = send(
        "GET",
        &format!("/a2a/flows/{flow}/.well-known/agent-card.json"),
        &[("Authorization", &format!("Bearer {secret}"))],
        None,
    );
    assert_eq!(card.status, 200, "card: {}", card.body);
    let card = card.json();
    assert_eq!(card["description"], "Plans a task.");
    assert_eq!(card["capabilities"]["streaming"], true, "card: {card}");
    assert!(
        card.to_string().contains(&format!("/a2a/flows/{flow}")),
        "the card names its url: {card}"
    );

    let sent = rpc(&flow, &secret, &call("SendMessage", message("release")));
    let task = &sent["result"]["task"];
    let id = task["id"].as_str().expect("task id").to_owned();
    assert!(
        task["contextId"]
            .as_str()
            .is_some_and(|run| run.starts_with("fr_")),
        "the run is the context: {task}"
    );

    let done = until_state(&flow, &secret, &id, "TASK_STATE_COMPLETED");
    let brief = artifact(&done, "step:brief").unwrap_or_else(|| panic!("artifact: {done}"));
    assert_eq!(
        brief["parts"][0]["data"]["output"]["text"], "plan release",
        "{brief}"
    );

    // A bad flow file is refused when published, not when run.
    let reply = http(
        "PUT",
        &format!(
            "/v1/a2a/flows/{}",
            unique("bad", "afl").to_ascii_lowercase()
        ),
        true,
        None,
        Some(&json!({ "flow": "flow: broken\nsteps: 7\n" })),
    );
    assert_eq!(reply.status, 400, "bad flow: {}", reply.body);
}

#[test]
fn a_stream_sends_the_task_then_the_step_results_until_the_run_ends() {
    let _guard = serial();
    let secret = key();
    let flow = publish(WAITING);

    let mut sse = Sse::open(
        &flow,
        &secret,
        &call("SendStreamingMessage", message("widgets")),
    );
    let first = sse.next().expect("the task frame");
    let task = &first["result"]["task"];
    assert!(task["id"].is_string(), "the task comes first: {first}");
    let run = task["contextId"].as_str().expect("run id").to_owned();

    complete(&run, "build", json!({ "exit_code": 0, "stdout": "built" }));
    let rest = sse.rest();
    let text = Value::Array(rest.clone()).to_string();
    let build = rest
        .iter()
        .position(|frame| {
            frame["result"]["artifactUpdate"]["artifact"]["artifactId"] == "step:build"
        })
        .unwrap_or_else(|| panic!("a step:build artifact: {text}"));
    let tell = rest
        .iter()
        .position(|frame| {
            frame["result"]["artifactUpdate"]["artifact"]["artifactId"] == "step:tell"
        })
        .unwrap_or_else(|| panic!("a step:tell artifact: {text}"));
    assert!(build < tell, "steps stream in order: {text}");
    let last = rest.last().expect("a last frame");
    assert_eq!(
        last["result"]["statusUpdate"]["status"]["state"], "TASK_STATE_COMPLETED",
        "the stream ends at the final state: {text}"
    );
}

#[test]
fn cancel_task_cancels_the_run() {
    let _guard = serial();
    let secret = key();
    let flow = publish(WAITING);

    let sent = rpc(&flow, &secret, &call("SendMessage", message("gears")));
    let id = sent["result"]["task"]["id"]
        .as_str()
        .expect("task id")
        .to_owned();
    until_state(&flow, &secret, &id, "TASK_STATE_WORKING");
    let cancelled = rpc(&flow, &secret, &call("CancelTask", json!({ "id": id })));
    assert_eq!(
        state(&cancelled["result"]),
        "TASK_STATE_CANCELED",
        "{cancelled}"
    );
    let again = get_task(&flow, &secret, &id);
    assert_eq!(state(&again), "TASK_STATE_CANCELED", "{again}");
}
