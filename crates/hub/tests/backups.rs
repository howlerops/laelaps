//! M2-015b live test of org backups and restore (docs/ops/dr.md, client-api.md §5.11) against a
//! running hub (`wrangler dev --local`): the owner backs up the org's threads to R2, a member
//! and a viewer cannot, a deleted thread comes back from the backup line for line, and a live
//! thread is skipped, not overwritten.
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh backups` starts the hub and sets it. Without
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

fn new_thread(machine_id: &str, title: &str) -> String {
    let create = json!({
        "machine_id": machine_id,
        "agent": "claude",
        "workspace": { "path": "/tmp/work" },
        "permission_mode": "default",
        "title": title,
        "prompt": {
            "task_id": format!("tk_{}", unique("bak", "t")),
            "parts": [{ "type": "text", "text": title }],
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
    out["thread"]["thread_id"]
        .as_str()
        .or_else(|| out["thread_id"].as_str())
        .expect("thread id")
        .to_owned()
}

fn export(thread: &str) -> Reply {
    http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    )
}

#[test]
fn the_owner_backs_up_the_org_and_restores_a_deleted_thread() {
    let machine = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({ "name": unique("mch", "backups") })),
    );
    assert_eq!(machine.status, 201, "machine: {}", machine.body);
    let machine_id = machine.json()["machine"]["id"]
        .as_str()
        .expect("machine id")
        .to_owned();
    let lost = new_thread(&machine_id, "Lost and found");
    let kept = new_thread(&machine_id, "Still here");
    let before = export(&lost);
    assert_eq!(before.status, 200, "{}", before.body);

    for role in ["member", "viewer"] {
        let token = session(role);
        let refused = http_as("POST", "/v1/backups", Some(&token), None, None);
        assert_eq!(refused.status, 403, "{role}: {}", refused.body);
    }

    // Start the backup and continue it until it has every thread of the org.
    let started = http("POST", "/v1/backups", true, None, None);
    assert_eq!(started.status, 201, "backup: {}", started.body);
    let mut backup = started.json()["backup"].clone();
    let id = backup["id"].as_str().expect("backup id").to_owned();
    for _ in 0..200 {
        if backup["status"] == "complete" {
            break;
        }
        let next = http(
            "POST",
            &format!("/v1/backups/{id}/continue"),
            true,
            None,
            None,
        );
        assert_eq!(next.status, 200, "continue: {}", next.body);
        backup = next.json()["backup"].clone();
    }
    assert_eq!(backup["status"], "complete", "{backup}");
    assert!(
        backup["thread_count"].as_u64().expect("count") >= 2,
        "{backup}"
    );
    let listed = http("GET", "/v1/backups", true, None, None);
    assert_eq!(listed.status, 200, "{}", listed.body);
    assert!(
        listed.json()["backups"]
            .as_array()
            .expect("backups")
            .iter()
            .any(|row| row["id"] == id.as_str())
    );

    let deleted = http(
        "DELETE",
        &format!("/v1/threads/{lost}"),
        true,
        Some(&unique("idk", "delete")),
        None,
    );
    assert_eq!(deleted.status, 204, "{}", deleted.body);
    assert_eq!(export(&lost).status, 404);

    let restore = |thread: &str| -> Value {
        let reply = http(
            "POST",
            &format!("/v1/backups/{id}/restore"),
            true,
            None,
            Some(&json!({ "thread_id": thread })),
        );
        assert_eq!(reply.status, 200, "restore {thread}: {}", reply.body);
        reply.json()
    };
    let back = restore(&lost);
    assert_eq!(back["restored"], json!([lost]), "{back}");
    let after = export(&lost);
    assert_eq!(after.status, 200, "{}", after.body);
    assert_eq!(after.body, before.body, "the same log, line for line");
    let info = http("GET", &format!("/v1/threads/{lost}"), true, None, None);
    assert_eq!(info.status, 200, "{}", info.body);
    assert_eq!(info.json()["title"], "Lost and found");

    let skipped = restore(&kept);
    assert_eq!(
        skipped["skipped"],
        json!([{ "thread_id": kept, "reason": "exists" }]),
        "{skipped}"
    );

    let audit = http("GET", "/v1/dev/audit?limit=1000", true, None, None);
    assert_eq!(audit.status, 200, "{}", audit.body);
    let actions: Vec<String> = audit.json()["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|event| event["target_id"] == id.as_str())
        .filter_map(|event| event["action"].as_str().map(str::to_owned))
        .collect();
    assert!(actions.iter().any(|a| a == "backup.create"), "{actions:?}");
    assert!(actions.iter().any(|a| a == "backup.restore"), "{actions:?}");
}
