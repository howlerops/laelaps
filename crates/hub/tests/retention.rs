//! M2-012 live tests of the thread export and the delete cascade (client-api.md §5.2b, §5.2c)
//! against a running hub (`wrangler dev --local`): a member exports the transcript as JSONL, a
//! viewer cannot, and an admin's delete removes the content, the attachment's bytes and row,
//! and leaves every route 404. M2-012c: the hourly cron prunes events older than the org's
//! event period at a task boundary and clears terminal output older than its terminal period,
//! and `PUT /v1/retention` (admin) changes the periods.
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh retention` starts the hub and sets it. Without
//! `HUB_URL` every test fails with a message saying so; nothing passes vacuously.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use protocol::turn_event::format_timestamp;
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

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// A runner-side event with timestamp `ts_ms`, through the dev route.
fn event_at(thread: &str, ts_ms: u64, task: &str, run: Option<&str>, event: Value) {
    let envelope = json!({
        "v": 1,
        "seq": 0,
        "thread_id": thread,
        "task_id": task,
        "run_id": run,
        "ts": format_timestamp(ts_ms),
        "event": event,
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

/// One finished task of four events, all at `ts_ms`, with terminal output.
fn task_at(thread: &str, ts_ms: u64, task: &str, output: &str) {
    let run = format!("run_{task}");
    event_at(
        thread,
        ts_ms,
        task,
        None,
        json!({
            "type": "UserMessage",
            "message_id": format!("msg_{task}"),
            "parts": [{ "type": "text", "text": "go" }],
            "author": { "kind": "user", "id": "usr_dev" },
        }),
    );
    event_at(
        thread,
        ts_ms,
        task,
        Some(&run),
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    event_at(
        thread,
        ts_ms,
        task,
        Some(&run),
        json!({
            "type": "Activity",
            "activity_id": format!("term_{task}"),
            "activity_type": "terminal",
            "mode": "snapshot",
            "content": { "terminal_id": format!("term_{task}"), "output": output },
        }),
    );
    event_at(
        thread,
        ts_ms,
        task,
        Some(&run),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    );
}

fn floor_of(thread: &str) -> u64 {
    let info = http("GET", &format!("/v1/threads/{thread}"), true, None, None);
    assert_eq!(info.status, 200, "{}", info.body);
    let out = info.json();
    out["event_floor"]
        .as_u64()
        .or_else(|| out["thread"]["event_floor"].as_u64())
        .unwrap_or_else(|| panic!("event_floor in {out}"))
}

/// Runs the cron until the thread's floor reaches `want` (the sweep pages through every
/// hosted thread, fifty a run).
fn sweep_until(thread: &str, want: u64) {
    for _ in 0..60 {
        let ran = http("GET", "/__scheduled?cron=17+*+*+*+*", false, None, None);
        assert_eq!(ran.status, 200, "scheduled run: {}", ran.body);
        if floor_of(thread) >= want {
            return;
        }
    }
    panic!(
        "the floor of {thread} never reached {want}: {}",
        floor_of(thread)
    );
}

fn exported(thread: &str) -> Vec<Value> {
    let export = http(
        "GET",
        &format!("/v1/threads/{thread}/export"),
        true,
        None,
        None,
    );
    assert_eq!(export.status, 200, "{}", export.body);
    export
        .body
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

#[test]
fn the_hourly_job_prunes_old_events_at_a_task_boundary_and_clears_old_terminal_output() {
    let thread = unique("th", "prune");
    let hosted = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/host"),
        true,
        None,
        Some(&json!({ "machine_id": "mch_retention" })),
    );
    assert_eq!(hosted.status, 200, "host thread: {}", hosted.body);
    let now = now_ms();
    task_at(&thread, now - 100 * DAY_MS, "tk_old", "old output"); // 1 to 4
    task_at(&thread, now - 40 * DAY_MS, "tk_mid", "mid output"); // 5 to 8
    task_at(&thread, now, "tk_new", "new output"); // 9 to 12
    assert_eq!(floor_of(&thread), 0);

    // The org's defaults: events 90 days, terminal output 30 days.
    sweep_until(&thread, 4);
    assert_eq!(
        floor_of(&thread),
        4,
        "cut after the 100-day task, not past it"
    );
    let events = exported(&thread);
    assert_eq!(events[0]["seq"], 5, "the export starts after the floor");
    assert_eq!(events.len(), 8);
    let output = |seq: u64| {
        events
            .iter()
            .find(|e| e["seq"] == seq)
            .map(|e| e["event"]["content"].clone())
            .expect("event")
    };
    assert_eq!(output(7)["output"], "", "40-day terminal output is cleared");
    assert_eq!(output(7)["pruned"], true);
    assert_eq!(output(11)["output"], "new output", "today's is kept");

    // A member may read the periods but not change them; an admin can.
    let member = session("member");
    let read = http_as("GET", "/v1/retention", Some(&member), None, None);
    assert_eq!(read.status, 200, "{}", read.body);
    let before = read.json();
    let refused = http_as(
        "PUT",
        "/v1/retention",
        Some(&member),
        None,
        Some(&json!({ "event_retention_days": 30 })),
    );
    assert_eq!(refused.status, 403, "{}", refused.body);
    let set = http(
        "PUT",
        "/v1/retention",
        true,
        None,
        Some(&json!({ "event_retention_days": 30 })),
    );
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json()["event_retention_days"], 30);

    sweep_until(&thread, 8);
    let restore = http(
        "PUT",
        "/v1/retention",
        true,
        None,
        Some(&json!({ "event_retention_days": before["event_retention_days"] })),
    );
    assert_eq!(restore.status, 200, "{}", restore.body);
    assert_eq!(
        floor_of(&thread),
        8,
        "the org's shorter period moved the cut"
    );
    let events = exported(&thread);
    assert_eq!(events[0]["seq"], 9);
    assert_eq!(events.len(), 4, "today's task is never pruned");
}
