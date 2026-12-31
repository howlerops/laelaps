//! Live suite for shared context (CTX-001): a cloud workspace's task starts with what is kept for
//! its repo, its agent searches it, and what it suggests at the end waits for a person, end to end
//! through the hub, the A2A Worker, D1, the Thread DO and a runner. Run with
//! `bash scripts/hub-test.sh context_route`.

mod common;

use std::time::{Duration, Instant};

use common::cloud::{cloud_machine, event, send, task_token};
use common::tunnel::Runner;
use common::{dev_credential, http, http_as, serial};
use serde_json::{Value, json};

fn get(path: &str) -> Value {
    let reply = http("GET", path, true, None, None);
    assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);
    reply.json()
}

#[test]
fn a_cloud_task_starts_with_what_is_kept_searches_it_and_suggests_more() {
    let _guard = serial();
    let machine = cloud_machine("Acme/Site");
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
    let token = task_token(&thread, "tk_1");
    let search = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "context_search", "arguments": { "query": "invoice" } },
    });
    let found = http_as("POST", "/mcp/fleet", Some(&token), None, Some(&search));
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

    // An edit leaves the old words, and a delete takes them all.
    let edited = send(
        "PATCH",
        &format!("/v1/context/{id}"),
        json!({ "title": "Yearly in April" }),
        200,
    );
    assert_eq!(edited["earlier"], 1, "{edited}");
    let had = get(&format!("/v1/context/{id}/earlier"));
    assert_eq!(
        had["wordings"][0]["title"], "Yearly prices in March",
        "{had}"
    );
    let extra = send(
        "POST",
        "/v1/context",
        json!({ "project": "acme/site", "title": "A slip" }),
        201,
    );
    let extra = format!("/v1/context/{}", extra["id"].as_str().expect("id"));
    send("DELETE", &extra, json!({}), 200);
    send("DELETE", &extra, json!({}), 404);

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
    let agent = http_as("GET", "/v1/context", Some(&token), None, None);
    assert_eq!(agent.status, 401, "{}", agent.body);
}
