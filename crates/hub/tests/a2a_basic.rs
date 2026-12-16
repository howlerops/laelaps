//! M1A-005a live: the A2A edge out against `wrangler dev --local`. An admin makes an A2A key
//! and publishes an agent on a machine of the dev org; a client with the key reads the agent's
//! card, sends a message (a thread on the machine, whose first task the answer is), reads the
//! task as the runner's events land (submitted, then completed with the agent's text), sends a
//! follow-up in the same context (the next task names the first), and is refused without the
//! version header, without a key and with a revoked key.
//!
//! Run with `bash scripts/hub-test.sh a2a_basic`.

mod common;

use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use common::{Reply, connect, http, parse_reply, serial, unique};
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

fn get_task(task: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": 8, "method": "GetTask", "params": { "id": task } })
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

#[test]
fn a_client_sends_a_message_and_reads_the_task_as_the_agent_works() {
    let _serial = serial();
    let machine = machine();
    let agent = publish(&machine);
    let (_, secret) = key();

    // The card.
    let card = send(
        "GET",
        &format!("/a2a/agents/{agent}/.well-known/agent-card.json"),
        &[("Authorization", &format!("Bearer {secret}"))],
        None,
    );
    assert_eq!(card.status, 200, "card: {}", card.body);
    let card = card.json();
    assert_eq!(card["supportedInterfaces"][0]["protocolBinding"], "JSONRPC");
    assert!(
        card["supportedInterfaces"][0]["url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/a2a/agents/{agent}"))
    );

    // SendMessage: a thread on the machine, and its first task.
    let id = unique("msg", "first");
    let sent = rpc(
        &agent,
        &secret,
        Some("1.0"),
        &message(&id, "Say hello", None),
    );
    assert_eq!(sent.status, 200, "send: {}", sent.body);
    let sent = sent.json();
    let task = &sent["result"]["task"];
    let task_id = task["id"].as_str().expect("task id").to_owned();
    let context = task["contextId"].as_str().expect("context").to_owned();
    assert_eq!(task["status"]["state"], "TASK_STATE_SUBMITTED", "{sent}");
    assert_eq!(
        task["history"][0]["parts"][0]["text"], "Say hello",
        "{sent}"
    );

    // The thread is the dev org's, on the machine, running omp.
    let thread = http("GET", &format!("/v1/threads/{context}"), true, None, None);
    assert_eq!(thread.status, 200, "thread: {}", thread.body);
    let thread = thread.json();
    assert_eq!(thread["machine_id"], machine, "{thread}");
    assert_eq!(thread["agent"], "omp", "{thread}");

    // A retried message is the same task.
    let again = rpc(
        &agent,
        &secret,
        Some("1.0"),
        &message(&id, "Say hello", None),
    )
    .json();
    assert_eq!(again["result"]["task"]["id"], task_id, "{again}");

    // The runner works and answers.
    let run = unique("run", "a2a");
    runner_event(
        &context,
        &task_id,
        &run,
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    let working = rpc(&agent, &secret, Some("1.0"), &get_task(&task_id)).json();
    assert_eq!(
        working["result"]["status"]["state"], "TASK_STATE_WORKING",
        "{working}"
    );
    for event in [
        json!({ "type": "TextMessageStart", "message_id": "am_1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "Hello " }),
        json!({ "type": "TextMessageContent", "message_id": "am_1", "delta": "there." }),
        json!({ "type": "TextMessageEnd", "message_id": "am_1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    ] {
        runner_event(&context, &task_id, &run, event);
    }
    let done = rpc(&agent, &secret, Some("1.0"), &get_task(&task_id)).json();
    assert_eq!(
        done["result"]["status"]["state"], "TASK_STATE_COMPLETED",
        "{done}"
    );
    assert_eq!(
        done["result"]["status"]["message"]["parts"][0]["text"],
        "Hello there."
    );

    // A follow-up in the same context is the next task, naming the first.
    let next = rpc(
        &agent,
        &secret,
        Some("1.0"),
        &message(&unique("msg", "next"), "Again", Some(&context)),
    )
    .json();
    let next = &next["result"]["task"];
    assert_eq!(next["contextId"], context, "{next}");
    assert_ne!(next["id"], task_id);
    assert_eq!(next["history"][0]["referenceTaskIds"][0], task_id, "{next}");
}

#[test]
fn a_client_is_refused_without_a_version_a_key_or_with_a_revoked_one() {
    let _serial = serial();
    let machine = machine();
    let agent = publish(&machine);
    let (key_id, secret) = key();

    let refused = rpc(&agent, &secret, None, &get_task("tk_x"));
    assert_eq!(refused.status, 200, "{}", refused.body);
    let refused = refused.json();
    assert_eq!(refused["id"], 8);
    assert_eq!(refused["error"]["code"], -32009, "{refused}");

    let old = rpc(&agent, &secret, Some("0.3"), &get_task("tk_x")).json();
    assert_eq!(old["error"]["code"], -32009, "{old}");

    let unknown = rpc(&agent, &secret, Some("1.0"), &get_task("tk_x")).json();
    assert_eq!(unknown["error"]["code"], -32001, "{unknown}");

    let no_key = send(
        "POST",
        &format!("/a2a/agents/{agent}"),
        &[("A2A-Version", "1.0")],
        Some(&get_task("tk_x")),
    );
    assert_eq!(no_key.status, 401, "{}", no_key.body);
    let card = send(
        "GET",
        &format!("/a2a/agents/{agent}/.well-known/agent-card.json"),
        &[],
        None,
    );
    assert_eq!(card.status, 401, "{}", card.body);

    let revoked = http(
        "DELETE",
        &format!("/v1/a2a/keys/{key_id}"),
        true,
        None,
        None,
    );
    assert_eq!(revoked.status, 200, "revoke: {}", revoked.body);
    let after = rpc(&agent, &secret, Some("1.0"), &get_task("tk_x"));
    assert_eq!(after.status, 401, "{}", after.body);

    // The admin routes need a session.
    let listed = send("GET", "/v1/a2a/agents", &[], None);
    assert_eq!(listed.status, 401, "{}", listed.body);
}
