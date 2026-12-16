//! M2-012 live tests of the thread export and the delete cascade (client-api.md §5.2b, §5.2c)
//! against a running hub (`wrangler dev --local`): a member exports the transcript as JSONL, a
//! viewer cannot, and an admin's delete removes the content, the attachment's bytes and row,
//! and leaves every route 404.
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh retention` starts the hub and sets it. Without
//! `HUB_URL` every test fails with a message saying so; nothing passes vacuously.

mod common;

use serde_json::{Value, json};

use common::*;

fn session(role: &str) -> String {
    let body = json!({ "role": role, "display_name": unique("usr", role) });
    let reply = http("POST", "/v1/auth/sessions", true, None, Some(&body));
    assert_eq!(reply.status, 201, "issue {role}: {}", reply.body);
    reply.json()["session"]["token"]
        .as_str()
        .expect("token")
        .to_owned()
}

/// An uploaded attachment: `(content url, prompt part)`.
fn uploaded(bytes: &[u8]) -> (String, Value) {
    let body = json!({ "name": "note.txt", "mime_type": "text/plain", "size": bytes.len() });
    let reply = http(
        "POST",
        "/v1/attachments",
        true,
        Some(&unique("idk", "att")),
        Some(&body),
    );
    assert_eq!(reply.status, 201, "attachment: {}", reply.body);
    let out = reply.json();
    let upload = out["upload_url"].as_str().expect("upload_url");
    let put = http_bytes("PUT", &target_of(upload), bytes);
    assert_eq!(put.status, 204, "upload: {}", put.body);
    (
        out["url"].as_str().expect("url").to_owned(),
        out["part"].clone(),
    )
}

#[test]
fn export_is_jsonl_for_a_member_and_delete_removes_the_thread_and_its_attachment() {
    let machine = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({ "name": unique("mch", "retention") })),
    );
    assert_eq!(machine.status, 201, "machine: {}", machine.body);
    let machine_id = machine.json()["machine"]["id"]
        .as_str()
        .expect("machine id")
        .to_owned();
    let (url, part) = uploaded(b"hello");
    let attachment_id = url
        .split("/v1/attachments/")
        .nth(1)
        .and_then(|rest| rest.split(['/', '?']).nth(1))
        .expect("attachment id in the url")
        .to_owned();
    assert_eq!(http_bytes("GET", &target_of(&url), &[]).status, 200);

    let create = json!({
        "machine_id": machine_id,
        "agent": "claude",
        "workspace": { "path": "/tmp/work" },
        "permission_mode": "default",
        "title": "Retention check",
        "prompt": {
            "task_id": format!("tk_{}", unique("ret", "a")),
            "parts": [{ "type": "text", "text": "read the note" }, part],
        },
    });
    let created = http(
        "POST",
        "/v1/threads",
        true,
        Some(&unique("idk", "thread")),
        Some(&create),
    );
    assert_eq!(created.status, 201, "create: {}", created.body);
    let out = created.json();
    let thread = out["thread"]["thread_id"]
        .as_str()
        .or_else(|| out["thread_id"].as_str())
        .expect("thread id")
        .to_owned();
    let export_path = format!("/v1/threads/{thread}/export");

    let viewer = session("viewer");
    let refused = http_as("GET", &export_path, Some(&viewer), None, None);
    assert_eq!(refused.status, 403, "{}", refused.body);

    let member = session("member");
    let export = http_as("GET", &export_path, Some(&member), None, None);
    assert_eq!(export.status, 200, "{}", export.body);
    let seqs: Vec<u64> = export
        .body
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line).expect("a JSON line")["seq"]
                .as_u64()
                .expect("seq")
        })
        .collect();
    assert!(!seqs.is_empty(), "the prompt is in the transcript");
    assert!(
        seqs.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{seqs:?}"
    );
    assert!(
        export.body.contains(&attachment_id),
        "the prompt names the attachment"
    );

    let deleted = http(
        "DELETE",
        &format!("/v1/threads/{thread}"),
        true,
        Some(&unique("idk", "delete")),
        None,
    );
    assert_eq!(deleted.status, 204, "{}", deleted.body);

    assert_eq!(
        http_as("GET", &export_path, Some(&member), None, None).status,
        404
    );
    assert_eq!(
        http("GET", &format!("/v1/threads/{thread}"), true, None, None).status,
        404
    );
    let gone = http_bytes("GET", &target_of(&url), &[]);
    assert_eq!(
        gone.status, 404,
        "the attachment's bytes are gone: {}",
        gone.body
    );

    let audit = http("GET", "/v1/dev/audit?limit=1000", true, None, None);
    assert_eq!(audit.status, 200, "{}", audit.body);
    let actions: Vec<String> = audit.json()["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|event| event["target_id"] == thread.as_str())
        .filter_map(|event| event["action"].as_str().map(str::to_owned))
        .collect();
    assert!(actions.iter().any(|a| a == "thread.export"), "{actions:?}");
    assert!(actions.iter().any(|a| a == "thread.delete"), "{actions:?}");
}
