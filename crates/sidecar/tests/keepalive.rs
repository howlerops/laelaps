//! M1A-010: what keeps a sandbox awake, from the TurnEvents the runner sends up. A run is open
//! from `RunStarted` to `RunFinished`/`RunError`; an approval keeps it awake until resolved,
//! its `expires_at`, or the approval TTL, whichever comes first.

use serde_json::{Value, json};
use sidecar::keepalive::{APPROVAL_HOLD_MS, WorkTracker};

const NOW: u64 = 1_800_000_000_000;

fn event(thread: &str, event: Value) -> Value {
    json!({ "t": "event", "envelope": { "thread_id": thread, "event": event } })
}

fn interrupt(id: &str, expires_at: &str) -> Value {
    event(
        "th_1",
        json!({ "type": "Interrupt", "interrupt_id": id, "kind": "approval", "title": "Run it?",
                "expires_at": expires_at }),
    )
}

fn resolved(id: &str) -> Value {
    event(
        "th_1",
        json!({ "type": "InterruptResolved", "interrupt_id": id }),
    )
}

#[test]
fn turn_then_pending_approval_then_idle() {
    let mut work = WorkTracker::new();
    assert!(!work.busy(NOW), "nothing yet");
    work.observe(&event("th_1", json!({ "type": "RunStarted" })), NOW);
    assert!(work.busy(NOW), "a run is open");
    // The run pauses on an approval: the run is over, the approval holds.
    work.observe(&interrupt("int_1", "2027-01-15T08:20:00Z"), NOW);
    work.observe(
        &event(
            "th_1",
            json!({ "type": "RunFinished", "outcome": { "type": "interrupt" } }),
        ),
        NOW,
    );
    assert!(work.busy(NOW + 60_000), "the approval holds");
    work.observe(&resolved("int_1"), NOW + 60_000);
    assert!(!work.busy(NOW + 60_000), "idle once answered");
}

#[test]
fn runs_are_counted_per_thread_and_errors_end_them() {
    let mut work = WorkTracker::new();
    work.observe(&event("th_1", json!({ "type": "RunStarted" })), NOW);
    work.observe(&event("th_2", json!({ "type": "RunStarted" })), NOW);
    work.observe(&event("th_1", json!({ "type": "RunError" })), NOW);
    assert!(work.busy(NOW), "th_2 still runs");
    work.observe(&event("th_2", json!({ "type": "RunFinished" })), NOW);
    assert!(!work.busy(NOW));
}

#[test]
fn an_unanswered_approval_holds_until_the_approval_ttl_at_most() {
    let mut work = WorkTracker::new();
    // Expires far in the future: capped at the TTL.
    work.observe(&interrupt("int_1", "2099-01-01T00:00:00Z"), NOW);
    assert!(work.busy(NOW + APPROVAL_HOLD_MS - 1));
    assert!(!work.busy(NOW + APPROVAL_HOLD_MS), "the TTL lets it sleep");
    // Expires sooner than the TTL: its own time wins. NOW is 2027-01-15T08:00:00Z.
    let mut work = WorkTracker::new();
    work.observe(&interrupt("int_2", "2027-01-15T08:01:00.000Z"), NOW);
    assert!(work.busy(NOW + 59_000));
    assert!(!work.busy(NOW + 60_000));
    // No readable expiry: the TTL.
    let mut work = WorkTracker::new();
    work.observe(&interrupt("int_3", "soon"), NOW);
    assert!(work.busy(NOW + APPROVAL_HOLD_MS - 1));
}

#[test]
fn other_frames_and_events_change_nothing() {
    let mut work = WorkTracker::new();
    for body in [
        json!({ "t": "thread_open", "thread_id": "th_1" }),
        json!({ "t": "command_result", "seq": 1 }),
        event(
            "th_1",
            json!({ "type": "TextMessageContent", "delta": "hi" }),
        ),
        json!({ "t": "event" }),
        json!("garbage"),
    ] {
        work.observe(&body, NOW);
    }
    assert!(!work.busy(NOW));
}

/// Jan 1 live run: two approvals answered on the page (the hub emits their `InterruptResolved`
/// itself) kept the workspace awake ten minutes more. The run that goes on after the answer, or
/// the thread's run ending, settles them.
#[test]
fn an_approval_answered_by_the_hub_stops_holding_when_the_run_goes_on_or_ends() {
    let mut work = WorkTracker::new();
    work.observe(&event("th_1", json!({ "type": "RunStarted" })), NOW);
    work.observe(&interrupt("int_1", "2099-01-01T00:00:00Z"), NOW);
    let paused = event(
        "th_1",
        json!({ "type": "RunFinished", "outcome": { "type": "interrupt" } }),
    );
    work.observe(&paused, NOW);
    assert!(work.busy(NOW + 1_000), "waits for the answer");
    // Answered on the page: the hub resolves it, and the run goes on.
    work.observe(
        &event(
            "th_1",
            json!({ "type": "RunStarted", "reason": "resume", "parent_run_id": "run_1" }),
        ),
        NOW + 2_000,
    );
    work.observe(
        &event(
            "th_1",
            json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
        ),
        NOW + 3_000,
    );
    assert!(!work.busy(NOW + 3_000), "idle once the run is over");
    // Another thread's approval is its own.
    work.observe(
        &event(
            "th_2",
            json!({ "type": "Interrupt", "interrupt_id": "int_2", "kind": "approval",
                    "title": "Run it?", "expires_at": "2099-01-01T00:00:00Z" }),
        ),
        NOW,
    );
    work.observe(&event("th_1", json!({ "type": "RunStarted" })), NOW);
    work.observe(&event("th_1", json!({ "type": "RunError" })), NOW);
    assert!(work.busy(NOW + 1_000), "th_2 still waits");
}
