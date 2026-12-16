//! Native tests of retention (M2-012c): `ThreadCore::prune` cuts the log at a task boundary
//! older than the event TTL, keeps the states as of the floor, clears old terminal output in
//! place, and a pruned log reopens, catches up and round-trips through export and import.

use protocol::turn_event::{Envelope, format_timestamp};
use serde_json::{Value, json};

use super::{DAY_MS, ImportFloor, MemoryStore, ThreadCore, ThreadStore};

/// 2026-10-27T22:00:03Z.
const NOW: u64 = 1_793_138_403_000;

fn at(ts_ms: u64, task: Option<&str>, run: Option<&str>, event: Value) -> Envelope {
    serde_json::from_value(json!({
        "v": 1,
        "seq": 0,
        "thread_id": "th_1",
        "task_id": task,
        "run_id": run,
        "ts": format_timestamp(ts_ms),
        "event": event,
    }))
    .expect("envelope")
}

fn user(ts: u64, task: &str) -> Envelope {
    at(
        ts,
        Some(task),
        None,
        json!({
            "type": "UserMessage",
            "message_id": format!("msg_{task}"),
            "parts": [{ "type": "text", "text": "go" }],
            "author": { "kind": "user", "id": "usr_1" },
        }),
    )
}

fn started(ts: u64, task: &str, run: &str) -> Envelope {
    at(
        ts,
        Some(task),
        Some(run),
        json!({ "type": "RunStarted", "reason": "prompt" }),
    )
}

fn finished(ts: u64, task: &str, run: &str) -> Envelope {
    at(
        ts,
        Some(task),
        Some(run),
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    )
}

fn terminal(ts: u64, task: &str, run: &str, mode: &str, output: &str) -> Envelope {
    at(
        ts,
        Some(task),
        Some(run),
        json!({
            "type": "Activity",
            "activity_id": format!("term_{run}"),
            "activity_type": "terminal",
            "mode": mode,
            "content": { "terminal_id": format!("term_{run}"), "output": output },
        }),
    )
}

fn usage(ts: u64, used: u64, snapshot: bool) -> Envelope {
    let event = if snapshot {
        json!({ "type": "StateSnapshot", "scope": "usage",
                "snapshot": { "context_used": used, "context_size": 1000, "cost": null } })
    } else {
        json!({ "type": "StateDelta", "scope": "usage",
                "patch": [{ "op": "replace", "path": "/context_used", "value": used }] })
    };
    at(ts, None, None, event)
}

fn add(core: &mut ThreadCore<MemoryStore>, envelope: Envelope) -> u64 {
    core.append(envelope, NOW).expect("append").seq
}

/// Three tasks: 100 days old (seq 1 to 6), 40 days old (7 to 11), and today (12 to 14).
fn three_ages() -> ThreadCore<MemoryStore> {
    let old = NOW - 100 * DAY_MS;
    let mid = NOW - 40 * DAY_MS;
    let mut core = ThreadCore::open("th_1", MemoryStore::new()).expect("open");
    add(&mut core, usage(old, 10, true)); // 1
    add(&mut core, user(old, "tk_1")); // 2
    add(&mut core, started(old, "tk_1", "run_1")); // 3
    add(
        &mut core,
        terminal(old, "tk_1", "run_1", "snapshot", "old output"),
    ); // 4
    add(&mut core, terminal(old, "tk_1", "run_1", "append", "more")); // 5
    add(&mut core, finished(old, "tk_1", "run_1")); // 6
    add(&mut core, usage(mid, 20, false)); // 7
    add(&mut core, user(mid, "tk_2")); // 8
    add(&mut core, started(mid, "tk_2", "run_2")); // 9
    add(
        &mut core,
        terminal(mid, "tk_2", "run_2", "snapshot", "mid output"),
    ); // 10
    add(&mut core, finished(mid, "tk_2", "run_2")); // 11
    add(&mut core, user(NOW, "tk_3")); // 12
    add(&mut core, started(NOW, "tk_3", "run_3")); // 13
    assert_eq!(add(&mut core, finished(NOW, "tk_3", "run_3")), 14);
    core.take_appended();
    core
}

fn output(core: &ThreadCore<MemoryStore>, seq: u64) -> Value {
    let events = core.store().read_range(seq, seq).expect("read");
    let event = serde_json::to_value(&events[0].event).expect("event");
    event["content"].clone()
}

#[test]
fn prune_cuts_at_the_last_old_task_boundary_and_clears_old_terminal_output() {
    let mut core = three_ages();
    let reply = core.prune(NOW, 90 * DAY_MS, 30 * DAY_MS).expect("prune");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body["event_floor"], 6);
    assert_eq!(reply.body["pruned_events"], 6);
    assert_eq!(reply.body["cleared_terminal"], 1);

    let kept = core.store().read_range(1, 14).expect("read");
    assert_eq!(kept.first().map(|e| e.seq), Some(7));
    assert_eq!(kept.len(), 8);
    assert_eq!(core.head_seq(), 14);
    assert_eq!(core.event_floor().expect("floor"), 6);
    // The 40-day-old terminal output is cleared in place; seq 10 is still there.
    assert_eq!(output(&core, 10)["output"], "");
    assert_eq!(output(&core, 10)["pruned"], true);

    // The info reports the floor; the state as of the floor survives the cut.
    let info = core.thread_info().expect("info");
    assert_eq!(info.body["event_floor"], 6);
    assert_eq!(info.body["head_seq"], 14);
    assert_eq!(info.body["states"]["usage"]["context_used"], 20);
    assert_eq!(
        core.states_at(6).expect("states")["usage"]["context_used"],
        10
    );

    // A catch-up from below the floor starts at the floor with a snapshot as of it.
    let messages: Vec<Value> = core.catch_up(0).expect("catch up").collect();
    assert_eq!(messages[0]["replay_from"], 7);
    assert_eq!(messages[1]["type"], "snapshot");
    assert_eq!(messages[1]["states"]["usage"]["context_used"], 10);
    assert_eq!(messages[2]["envelope"]["seq"], 7);

    // The export starts at the floor too.
    let export = core.export().expect("export");
    let text = export.body.as_str().map(str::to_owned).unwrap_or_default();
    let first: Value = serde_json::from_str(text.lines().next().expect("a line")).expect("json");
    assert_eq!(first["seq"], 7);

    // Pruning again changes nothing; a shorter TTL moves the floor past the second task.
    let again = core.prune(NOW, 90 * DAY_MS, 30 * DAY_MS).expect("prune");
    assert_eq!(again.body["pruned_events"], 0);
    assert_eq!(again.body["cleared_terminal"], 0);
    let shorter = core.prune(NOW, 30 * DAY_MS, 30 * DAY_MS).expect("prune");
    assert_eq!(shorter.body["event_floor"], 11);
    // The head is never pruned, even when everything is old.
    let all = core
        .prune(NOW + 365 * DAY_MS, DAY_MS, DAY_MS)
        .expect("prune");
    assert_eq!(all.body["event_floor"], 11, "{}", all.body);
    assert_eq!(core.head_seq(), 14);
    assert!(output(&core, 14).is_null());
}

#[test]
fn a_pruned_log_reopens_and_keeps_the_rules_it_carried() {
    let mut core = three_ages();
    core.prune(NOW, 90 * DAY_MS, 30 * DAY_MS).expect("prune");
    let store = core.store().clone();
    let mut reopened = ThreadCore::open("th_1", store).expect("reopen");
    assert_eq!(reopened.head_seq(), 14);
    // The usage snapshot was pruned, but the carry knows it: a delta is still valid.
    assert_eq!(add(&mut reopened, usage(NOW, 30, false)), 15);
    // A finished task id from before the floor cannot come back.
    let reused = reopened.append(user(NOW, "tk_1"), NOW).expect_err("reused");
    assert_eq!(reused.status, 422);
    assert_eq!(add(&mut reopened, user(NOW, "tk_4")), 16);
}

#[test]
fn an_open_old_task_is_not_cut() {
    let old = NOW - 100 * DAY_MS;
    let mut core = ThreadCore::open("th_1", MemoryStore::new()).expect("open");
    add(&mut core, user(old, "tk_1"));
    add(&mut core, started(old, "tk_1", "run_1"));
    add(
        &mut core,
        terminal(old, "tk_1", "run_1", "snapshot", "still running"),
    );
    add(&mut core, terminal(NOW, "tk_1", "run_1", "append", "now"));
    let reply = core.prune(NOW, 90 * DAY_MS, 30 * DAY_MS).expect("prune");
    assert_eq!(reply.body["event_floor"], 0);
    // Terminal output is cleared by age alone, even inside an open task.
    assert_eq!(reply.body["cleared_terminal"], 1);
    assert_eq!(output(&core, 3)["output"], "");
    assert_eq!(output(&core, 4)["output"], "now");
    assert_eq!(add(&mut core, finished(NOW, "tk_1", "run_1")), 5);
}

#[test]
fn a_pruned_log_round_trips_through_export_and_import_with_its_floor() {
    let mut core = three_ages();
    core.prune(NOW, 90 * DAY_MS, 30 * DAY_MS).expect("prune");
    let floor_reply = core.floor().expect("floor");
    assert_eq!(floor_reply.body["seq"], 6);
    let floor: ImportFloor = serde_json::from_value(floor_reply.body.clone()).expect("floor");
    let export = core.export().expect("export");
    let events: Vec<Envelope> = export
        .body
        .as_str()
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("envelope"))
        .collect();

    // Without the floor the import refuses a log that does not start at 1.
    let mut bare = ThreadCore::open("th_1", MemoryStore::new()).expect("open");
    let refused = bare
        .import(&serde_json::Map::new(), None, events.clone(), NOW)
        .expect_err("no floor");
    assert_eq!(refused.status, 400);

    let mut restored = ThreadCore::open("th_1", MemoryStore::new()).expect("open");
    let reply = restored
        .import(&serde_json::Map::new(), Some(floor), events, NOW)
        .expect("import");
    assert_eq!(reply.status, 201);
    assert_eq!(reply.body["head_seq"], 14);
    assert_eq!(restored.event_floor().expect("floor"), 6);
    assert_eq!(
        restored.states_at(14).expect("states"),
        core.states_at(14).expect("states")
    );
    assert_eq!(
        restored.states_at(6).expect("states")["usage"]["context_used"],
        10
    );
    assert_eq!(add(&mut restored, usage(NOW, 40, false)), 15);
}
