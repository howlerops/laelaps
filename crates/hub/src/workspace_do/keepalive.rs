//! Keeping a sandbox workspace awake while its runner works (M0-011).
//!
//! The Workspace DO sleeps a workspace after `sleepAfterMs` with no activity it can see. It can
//! see its own RPCs, but not the runner's work, which goes over the tunnel to the Machine DO. So
//! the Machine DO of a sandbox machine touches the workspace when work passes through it: a
//! command pushed down, or a frame from the runner that carries work (an event, a command
//! result, exec output, a relayed answer). Keep-alives and bookkeeping frames (`ping`, `ack`,
//! `presence`, `hello`...) do not count, or an idle runner would never let its workspace sleep.
//! Touches are throttled to one per [`TOUCH_EVERY_MS`].
//!
//! A tool call that runs silently for longer than the sleep time sends nothing, so its
//! workspace can still sleep under it; a long `sleep_after_ms` is the answer for such work.

use std::cell::Cell;

/// At most one touch per 30 seconds per Machine DO.
pub const TOUCH_EVERY_MS: u64 = 30_000;

/// The runner frames that mean work is going on.
const WORK_FRAMES: &[&str] = &[
    "event",
    "thread_open",
    "thread_close",
    "command_result",
    "interrupt_answer",
    "prompt_submit",
    "exec_opened",
    "exec_out",
    "exec_exit",
    "relay_head",
    "relay_body",
    "relay_end",
    // Sent by a sandbox runner while a run is open or an approval waits (M1A-010).
    "keep_alive",
];

/// Whether a runner frame (tunnel JSON text) carries work. Unreadable text does not.
pub fn keeps_awake(text: &str) -> bool {
    // A `Value` parse reuses code the Worker already has; a struct of its own would add more.
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|frame| {
        frame
            .get("t")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|tag| WORK_FRAMES.contains(&tag))
    })
}

/// Throttles touches: [`Throttle::due`] says yes at most once per [`TOUCH_EVERY_MS`].
#[derive(Debug, Default)]
pub struct Throttle {
    last: Cell<Option<u64>>,
}

impl Throttle {
    /// Whether a touch is due at `now_ms`; a yes counts as the touch.
    pub fn due(&self, now_ms: u64) -> bool {
        match self.last.get() {
            Some(last) if now_ms.saturating_sub(last) < TOUCH_EVERY_MS => false,
            _ => {
                self.last.set(Some(now_ms));
                true
            }
        }
    }
}

/// After a wake was asked for, how long before another queued command may ask again: long
/// enough for a wake to finish, short enough that a wake that failed is tried again.
pub const WAKE_RETRY_MS: u64 = 120_000;

/// Asks for a sleeping workspace's wake once per sleep (M1A-010b). A command pushed to a sandbox
/// machine whose runner is away asks the A2A Worker to wake its workspace; the runner coming back
/// opens the gate for the next sleep. In memory only: an evicted object asks once more, and the
/// wake itself leaves an awake or waking workspace alone.
#[derive(Debug, Default)]
pub struct WakeGate {
    asked: Cell<Option<u64>>,
}

impl WakeGate {
    /// Whether to ask for a wake at `now_ms`; a yes counts as the ask. A runner that is online
    /// needs no wake and resets the gate.
    pub fn due(&self, runner_online: bool, now_ms: u64) -> bool {
        if runner_online {
            self.asked.set(None);
            return false;
        }
        match self.asked.get() {
            Some(at) if now_ms.saturating_sub(at) < WAKE_RETRY_MS => false,
            _ => {
                self.asked.set(Some(now_ms));
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_frames_keep_the_workspace_awake() {
        assert!(keeps_awake(r#"{"t":"event","seq":3,"thread_id":"th_1"}"#));
        assert!(keeps_awake(
            r#"{"t":"exec_out","stream_id":"s","data":"aGk="}"#
        ));
        assert!(keeps_awake(r#"{"t":"command_result","seq":9}"#));
        assert!(
            keeps_awake(r#"{"t":"keep_alive"}"#),
            "a runner's open run (M1A-010)"
        );
    }

    #[test]
    fn bookkeeping_frames_do_not() {
        for text in [
            r#"{"t":"ping"}"#,
            r#"{"t":"pong"}"#,
            r#"{"t":"ack","seq":1}"#,
            r#"{"t":"nack","seq":1}"#,
            r#"{"t":"presence","state":"online"}"#,
            r#"{"t":"hello","proto":1}"#,
            r#"{"t":"close"}"#,
            "not json",
            r#"{"seq":1}"#,
        ] {
            assert!(!keeps_awake(text), "{text}");
        }
    }

    #[test]
    fn touches_are_throttled() {
        let throttle = Throttle::default();
        assert!(throttle.due(1_000));
        assert!(!throttle.due(1_000 + TOUCH_EVERY_MS - 1));
        assert!(throttle.due(1_000 + TOUCH_EVERY_MS));
        assert!(!throttle.due(1_000 + TOUCH_EVERY_MS + 5));
    }

    #[test]
    fn a_sleep_asks_for_one_wake() {
        let gate = WakeGate::default();
        assert!(
            gate.due(false, 1_000),
            "the first command for an away runner"
        );
        assert!(!gate.due(false, 2_000), "a second command while it wakes");
        assert!(!gate.due(false, 1_000 + WAKE_RETRY_MS - 1));
    }

    #[test]
    fn a_wake_that_did_not_finish_is_asked_again() {
        let gate = WakeGate::default();
        assert!(gate.due(false, 0));
        assert!(gate.due(false, WAKE_RETRY_MS), "the runner never came back");
    }

    #[test]
    fn the_runner_coming_back_opens_the_gate_for_the_next_sleep() {
        let gate = WakeGate::default();
        assert!(!gate.due(true, 0), "an online runner needs no wake");
        assert!(gate.due(false, 10));
        assert!(!gate.due(true, 20), "back");
        assert!(gate.due(false, 30), "asleep again: one more wake");
    }
}
