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
}
