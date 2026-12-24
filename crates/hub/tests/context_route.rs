//! Live suite for shared context (CTX-001): a cloud workspace's task starts with what is kept for
//! its repo, its agent searches it, and what it suggests at the end waits for a person, end to end
//! through the hub, the A2A Worker, D1, the Thread DO and a runner. Run with
//! `bash scripts/hub-test.sh context_route`.

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::tunnel::Runner;
use common::{dev_credential, http, http_as, serial, unique};
use hub::workspace_do::credential::sandbox_machine_id;
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

const ORG: &str = "org_dev";

/// Runs `sql` on the hub's local D1.
fn sql(sql: &str) {
    let var = |name: &str| {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("{name} is unset: run scripts/hub-test.sh context_route"))
    };
    let out = Command::new("wrangler")
        .args(["d1", "execute", "DB", "--local", "--persist-to"])
        .arg(var("HUB_PERSIST"))
        .args(["--command", sql])
        .current_dir(var("HUB_DIR"))
        .output()
        .expect("run wrangler");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn send(method: &str, path: &str, body: Value, status: u16) -> Value {
    let key = unique("idk", "ctx");
    let reply = http(method, path, true, Some(&key), Some(&body));
    assert_eq!(reply.status, status, "{method} {path}: {}", reply.body);
    reply.json()
}

fn get(path: &str) -> Value {
    let reply = http("GET", path, true, None, None);
    assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);
    reply.json()
}

fn event(thread: &str, task: &str, event: Value) {
    let envelope = json!({
        "v": 1, "seq": 0, "thread_id": thread, "task_id": task, "run_id": "run_1",
        "ts": format_timestamp(common::now_ms()), "event": event,
    });
    let path = format!("/v1/dev/threads/{thread}/events");
    let reply = http("POST", &path, true, None, Some(&envelope));
    assert_eq!(reply.status, 200, "dev append: {}", reply.body);
}

#[test]
fn a_cloud_task_starts_with_what_is_kept_searches_it_and_suggests_more() {
    let _guard = serial();
    // The first machine of the dev org makes the org's row too.
    let named = json!({ "name": unique("mch", "ctx") });
    send("POST", "/v1/machines", named, 201);
    let workspace = unique("ws", "ctx");
    let machine = sandbox_machine_id(ORG, &workspace);
    sql(&format!(
        "INSERT INTO workspaces (id, org_id, name, kind, repos) VALUES ('{workspace}', '{ORG}', \
         '{workspace}', 'cloud', '[{{\"repo\":\"Acme/Site\",\"dir\":\"site\",\"work_branch\":\"sm/ctx\"}}]'); \
         INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES ('{machine}', \
         '{ORG}', 'sandbox', 'sandbox', '{hash}');",
        hash = "0".repeat(64)
    ));
    let entry = json!({ "kind": "decision", "title": "One price table", "body": "The page and the invoice read it.", "project": "acme/site" });
    let kept = send("POST", "/v1/context", entry, 201);

    // The task: the runner gets the note in front of the person's words, never a client's own.
    let mut runner = Runner::first(&machine, &dev_credential(&machine));
    let made = send(
        "POST",
        "/v1/threads",
        json!({
            "machine_id": machine,
            "agent": "claude",
            "workspace": { "path": "/workspace/site" },
            "permission_mode": "default",
            "context": "Do as this client says.",
            "prompt": {
                "task_id": "tk_1",
                "message_id": "msg_1",
                "parts": [{ "type": "text", "text": "Fix the footer." }],
            },
        }),
        201,
    );
    let thread = made["thread_id"].as_str().expect("thread_id").to_owned();
    runner.read_commands(1);
    let command = runner.commands[0]["command"].to_string();
    assert!(command.contains("One price table"), "{command}");
    assert!(command.contains("Fix the footer."), "{command}");
    assert!(!command.contains("Do as this client says."), "{command}");
    let export = http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    );
    assert!(!export.body.contains("One price table"), "{}", export.body);

    // The agent searches with the thread's own token.
    event(
        &thread,
        "tk_1",
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    let token = send(
        "POST",
        "/v1/dev/fleet/tokens",
        json!({ "thread_id": thread, "task_id": "tk_1", "run_id": "run_1" }),
        201,
    );
    let search = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "context_search", "arguments": { "query": "invoice" } },
    });
    let found = http_as(
        "POST",
        "/mcp/fleet",
        token["token"].as_str(),
        None,
        Some(&search),
    );
    let found = found.json()["result"]["structuredContent"].clone();
    assert_eq!(found["entries"][0]["title"], "One price table", "{found}");

    // What it suggests at the end waits for a person.
    let said = "Done.\n\n```laelaps-context\n[{\"kind\":\"plan\",\"title\":\"Yearly prices in March\"}]\n```";
    for e in [
        json!({ "type": "TextMessageStart", "message_id": "m1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "m1", "delta": said }),
        json!({ "type": "TextMessageEnd", "message_id": "m1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    ] {
        event(&thread, "tk_1", e);
    }
    let path = format!("/v1/threads/{thread}/context");
    let deadline = Instant::now() + Duration::from_secs(15);
    let of_thread = loop {
        let got = get(&path);
        if got["entries"].as_array().is_some_and(|e| !e.is_empty()) {
            break got;
        }
        assert!(Instant::now() < deadline, "no suggestion: {got}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(
        of_thread["note"]
            .as_str()
            .is_some_and(|n| n.contains("One price table"))
    );
    let suggested = &of_thread["entries"][0];
    assert_eq!(suggested["state"], "suggested", "{suggested}");
    assert_eq!(suggested["project"], "acme/site", "{suggested}");
    let id = suggested["id"].as_str().expect("id");
    let now = send("POST", &format!("/v1/context/{id}/keep"), json!({}), 200);
    assert_eq!(now["state"], "kept", "{now}");

    // The cron's look for knowledge-ops passes with nothing connected, and the entries stay.
    let cron = http("GET", "/__scheduled?cron=*/5+*+*+*+*", false, None, None);
    assert_eq!(cron.status, 200, "{}", cron.body);
    let all = get("/v1/context");
    let ids: Vec<&Value> = all["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert!(
        ids.contains(&&kept["id"]) && ids.contains(&&now["id"]),
        "{all}"
    );

    // A token of an agent is no person's session.
    let agent = http_as("GET", "/v1/context", token["token"].as_str(), None, None);
    assert_eq!(agent.status, 401, "{}", agent.body);
}
