//! M1A-008 live: push notifications to A2A clients, against `wrangler dev --local`. The client's
//! webhook is a mock on a loopback port (allowed only because the hub runs with dev fixtures).
//! A client names it on `SendMessage`; as the runner's events land, the Thread DO queues the
//! task and the A2A Worker's consumer POSTs each new status (`application/a2a+json`, the
//! client's token in `X-A2A-Notification-Token`): a `statusUpdate` while the task works, the
//! whole task once it is done. The push config methods make, read, list and delete configs. A
//! webhook that keeps failing is disabled after 5 tries, and the task's metadata says so.
//!
//! Run with `bash scripts/hub-test.sh a2a_push_out`.

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{READ_TIMEOUT, Reply, connect, find, http, parse_reply, serial, unique};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

/// How long a notification may take to arrive.
const PUSH_TIMEOUT: Duration = Duration::from_secs(60);

/// One POST the webhook got: its headers (names in lower case) and its body.
#[derive(Debug, Clone)]
struct Hit {
    headers: Vec<(String, String)>,
    body: Value,
}

impl Hit {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A client's webhook on a loopback port that answers every POST with `status`.
struct Hook {
    port: u16,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Hook {
    fn start(status: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the webhook");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, status, &log);
            }
        });
        Self { port, hits }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/hook", self.port)
    }

    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    /// Waits for a hit that `wanted` accepts.
    fn wait_for(&self, what: &str, wanted: impl Fn(&Hit) -> bool) -> Hit {
        let deadline = Instant::now() + PUSH_TIMEOUT;
        loop {
            if let Some(hit) = self.hits().into_iter().find(|hit| wanted(hit)) {
                return hit;
            }
            assert!(
                Instant::now() < deadline,
                "no {what} at the webhook; it got {:?}",
                self.hits()
            );
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

fn serve(mut stream: TcpStream, status: u16, hits: &Mutex<Vec<Hit>>) {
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
    let headers: Vec<(String, String)> = head
        .split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    while buffer.len() < head_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
    let body: Value = serde_json::from_slice(&buffer[head_end..]).unwrap_or(Value::Null);
    hits.lock().unwrap().push(Hit { headers, body });
    let answer = format!("HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    stream.write_all(answer.as_bytes()).ok();
}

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

fn call(agent: &str, secret: &str, method: &str, params: Value) -> Value {
    let auth = format!("Bearer {secret}");
    let body = json!({ "jsonrpc": "2.0", "id": 3, "method": method, "params": params });
    let reply = send(
        "POST",
        &format!("/a2a/agents/{agent}"),
        &[("Authorization", auth.as_str()), ("A2A-Version", "1.0")],
        Some(&body),
    );
    assert_eq!(reply.status, 200, "{method}: {}", reply.body);
    reply.json()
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

/// A published agent on a new machine of the dev org, and a key: (agent id, secret).
fn agent_and_key() -> (String, String) {
    let machine = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({ "name": unique("mch", "pushout") })),
    );
    assert_eq!(machine.status, 201, "machine: {}", machine.body);
    let machine_id = machine.json()["machine"]["id"]
        .as_str()
        .expect("machine id")
        .to_owned();
    let key = http(
        "POST",
        "/v1/a2a/keys",
        true,
        None,
        Some(&json!({ "name": unique("k", "pushout").to_ascii_lowercase() })),
    );
    assert_eq!(key.status, 201, "key: {}", key.body);
    let secret = key.json()["secret"].as_str().expect("secret").to_owned();
    let name = unique("agent", "pushout").to_ascii_lowercase();
    let published = http(
        "PUT",
        &format!("/v1/a2a/agents/{name}"),
        true,
        None,
        Some(&json!({
            "machine_id": machine_id,
            "harness": "omp",
            "workspace": { "path": "/tmp/work" },
            "description": "A live test agent.",
        })),
    );
    assert_eq!(published.status, 201, "publish: {}", published.body);
    let agent = published.json()["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_owned();
    (agent, secret)
}

/// Sends a message, with `push` as its push config if given: (task id, context id).
fn new_task(agent: &str, secret: &str, push: Option<Value>) -> (String, String) {
    let mut params = json!({ "message": {
        "messageId": unique("msg", "pushout"),
        "role": "ROLE_USER",
        "parts": [{ "text": "Fix the build" }],
    } });
    if let Some(push) = push {
        params["configuration"] = json!({ "taskPushNotificationConfig": push });
    }
    let answer = call(agent, secret, "SendMessage", params);
    let task = &answer["result"]["task"];
    (
        task["id"]
            .as_str()
            .unwrap_or_else(|| panic!("task: {answer}"))
            .to_owned(),
        task["contextId"].as_str().expect("context").to_owned(),
    )
}

fn started() -> Value {
    json!({ "type": "RunStarted", "reason": "prompt" })
}

#[test]
fn a_client_hears_each_status_change_on_its_webhook() {
    let _serial = serial();
    let hook = Hook::start(200);
    let (agent, secret) = agent_and_key();
    let (task, context) = new_task(
        &agent,
        &secret,
        Some(json!({ "url": hook.url(), "token": "tok-live" })),
    );
    let run = unique("run", "pushout");
    runner_event(&context, &task, &run, started());
    let working = hook.wait_for("working update", |hit| {
        hit.body["statusUpdate"]["status"]["state"] == "TASK_STATE_WORKING"
    });
    assert_eq!(working.body["statusUpdate"]["taskId"], json!(task));
    assert_eq!(working.body["statusUpdate"]["contextId"], json!(context));
    assert_eq!(working.header("x-a2a-notification-token"), Some("tok-live"));
    assert_eq!(working.header("content-type"), Some("application/a2a+json"));

    for event in [
        json!({ "type": "TextMessageStart", "message_id": "am_1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "Fixed." }),
        json!({ "type": "TextMessageEnd", "message_id": "am_1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    ] {
        runner_event(&context, &task, &run, event);
    }
    let done = hook.wait_for("finished task", |hit| {
        hit.body["task"]["status"]["state"] == "TASK_STATE_COMPLETED"
    });
    assert_eq!(done.body["task"]["id"], json!(task));
    assert_eq!(done.header("x-a2a-notification-token"), Some("tok-live"));
    // Each status once.
    std::thread::sleep(Duration::from_secs(2));
    let working_hits = hook
        .hits()
        .iter()
        .filter(|hit| hit.body["statusUpdate"]["status"]["state"] == "TASK_STATE_WORKING")
        .count();
    assert_eq!(working_hits, 1, "{:?}", hook.hits());

    // The config methods.
    let listed = call(
        &agent,
        &secret,
        "ListTaskPushNotificationConfigs",
        json!({ "taskId": task }),
    );
    let configs = listed["result"]["configs"].as_array().expect("configs");
    assert_eq!(configs.len(), 1, "{listed}");
    assert_eq!(configs[0]["url"], json!(hook.url()));
    let made = call(
        &agent,
        &secret,
        "CreateTaskPushNotificationConfig",
        json!({ "taskId": task, "id": "second", "url": hook.url(), "token": "tok-2" }),
    );
    assert_eq!(made["result"]["id"], "second", "{made}");
    let got = call(
        &agent,
        &secret,
        "GetTaskPushNotificationConfig",
        json!({ "taskId": task, "id": "second" }),
    );
    assert_eq!(got["result"]["token"], "tok-2", "{got}");
    let deleted = call(
        &agent,
        &secret,
        "DeleteTaskPushNotificationConfig",
        json!({ "taskId": task, "id": "second" }),
    );
    assert_eq!(deleted["result"], Value::Null, "{deleted}");
    let after = call(
        &agent,
        &secret,
        "ListTaskPushNotificationConfigs",
        json!({ "taskId": task }),
    );
    assert_eq!(after["result"]["configs"].as_array().map(Vec::len), Some(1));
    let read = call(&agent, &secret, "GetTask", json!({ "id": task }));
    assert_eq!(
        read["result"]["metadata"]["pushNotificationConfigs"][0]["state"], "active",
        "{read}"
    );
}

#[test]
fn a_webhook_that_keeps_failing_is_disabled() {
    let _serial = serial();
    let hook = Hook::start(500);
    let (agent, secret) = agent_and_key();
    let (task, context) = new_task(&agent, &secret, None);
    let made = call(
        &agent,
        &secret,
        "CreateTaskPushNotificationConfig",
        json!({ "taskId": task, "id": "flaky", "url": hook.url() }),
    );
    assert_eq!(made["result"]["id"], "flaky", "{made}");
    runner_event(&context, &task, &unique("run", "pushout"), started());

    let deadline = Instant::now() + PUSH_TIMEOUT;
    let metadata = loop {
        let read = call(&agent, &secret, "GetTask", json!({ "id": task }));
        let state = read["result"]["metadata"]["pushNotificationConfigs"][0].clone();
        if state["state"] == "disabled" {
            break state;
        }
        assert!(
            Instant::now() < deadline,
            "not disabled: {state}; the webhook got {} tries",
            hook.hits().len()
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(metadata["failures"], 5, "{metadata}");
    assert_eq!(metadata["lastError"], "status 500", "{metadata}");
    assert_eq!(hook.hits().len(), 5);
    // Disabled: nothing more is sent.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(hook.hits().len(), 5);
}
