//! Status reports for Herdr (plan rev 7, D2; ledger M7-005).
//!
//! Herdr's core (`hc`) shows what a terminal's program is doing only when the program says so,
//! through OSC 7501, the Program Status Protocol: `ESC ] 7501 ; key=value:key=value ESC \`.
//! `state` is one of idle, working, done, blocked or error; `kind` (blocked only) is permission,
//! question or auth; `title` and `msg` are base64. This module writes those reports for `sm`'s
//! own sessions, so a Herdr pane running `sm` shows the agent's state like any other agent.
//! The encoding follows herdr-core's `Status::encode` (crates/herdr-core/src/status.rs).

use protocol::turn_event::{Envelope, Event, InterruptKind, RunOutcome};

/// What the agent in this terminal is doing, in OSC 7501's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked(BlockedOn),
    Error,
}

/// Why a blocked agent waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedOn {
    /// A tool call waits for approval.
    Permission,
    /// The agent asked the user something.
    Question,
    /// A provider sign-in is needed.
    Auth,
}

/// One OSC 7501 report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report<'a> {
    pub state: State,
    /// 0..=100, for working or blocked.
    pub progress: Option<u8>,
    pub title: &'a str,
    pub msg: &'a str,
}

impl Report<'_> {
    /// The escape sequence to write to the terminal. `app` is always `sm`.
    pub fn encode(&self) -> String {
        let (state, kind) = match self.state {
            State::Idle => ("idle", None),
            State::Working => ("working", None),
            State::Done => ("done", None),
            State::Error => ("error", None),
            State::Blocked(on) => (
                "blocked",
                Some(match on {
                    BlockedOn::Permission => "permission",
                    BlockedOn::Question => "question",
                    BlockedOn::Auth => "auth",
                }),
            ),
        };
        let mut fields = vec![format!("state={state}")];
        if let Some(kind) = kind {
            fields.push(format!("kind={kind}"));
        }
        if let Some(p) = self
            .progress
            .filter(|_| matches!(self.state, State::Working | State::Blocked(_)))
        {
            fields.push(format!("progress={}", p.min(100)));
        }
        fields.push("app=sm".to_owned());
        if !self.title.is_empty() {
            fields.push(format!("title={}", base64(self.title.as_bytes())));
        }
        if !self.msg.is_empty() {
            fields.push(format!("msg={}", base64(self.msg.as_bytes())));
        }
        format!("\x1b]7501;{}\x1b\\", fields.join(":"))
    }
}

/// The OSC 7501 state for a TurnEvent type, when that event changes it: a run starting is
/// working, finishing is done, failing is error, an interrupt (an approval or a question) is
/// blocked. Other events leave the state as it was.
pub fn state_for_event(event_type: &str, interrupt_kind: Option<&str>) -> Option<State> {
    match event_type {
        "RunStarted" | "InterruptResolved" => Some(State::Working),
        "RunFinished" => Some(State::Done),
        "RunError" => Some(State::Error),
        "Interrupt" => Some(State::Blocked(match interrupt_kind {
            Some("question" | "form") => BlockedOn::Question,
            Some("auth") => BlockedOn::Auth,
            _ => BlockedOn::Permission,
        })),
        _ => None,
    }
}

/// Standard base64 with padding, as herdr-core decodes `title` and `msg`.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether this terminal is one of Herdr's: hc sets `HC_TERMINAL_ID` in the terminals it runs.
/// `SM_HERDR_STATUS=1` forces the reports on (to try them elsewhere), `0` turns them off.
pub fn in_herdr() -> bool {
    match std::env::var("SM_HERDR_STATUS").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => std::env::var_os("HC_TERMINAL_ID").is_some_and(|id| !id.is_empty()),
    }
}

/// Follows a session's TurnEvents and gives the OSC 7501 report to write each time the state
/// changes. A run that pauses on an interrupt stays blocked (its `RunFinished{interrupt}` is not
/// done), and replaying a thread from `seq` 1 ends on the state of its last event.
#[derive(Debug, Default)]
pub struct Tracker {
    title: String,
    last: Option<State>,
}

impl Tracker {
    /// `title` names the session in Herdr (for example the thread title or its folder).
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            last: None,
        }
    }

    /// The first report: idle until a run starts.
    pub fn start(&mut self) -> String {
        self.last = Some(State::Idle);
        self.report(State::Idle, "")
    }

    /// The report to write for `envelope`, if it changes the state.
    pub fn on_envelope(&mut self, envelope: &Envelope) -> Option<String> {
        let (kind, msg) = match &envelope.event {
            Event::Interrupt(i) => (
                Some(match i.kind {
                    InterruptKind::Approval => "permission",
                    InterruptKind::Form => "question",
                    InterruptKind::Auth => "auth",
                }),
                i.title.clone(),
            ),
            Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Interrupt { .. }) => {
                return None;
            }
            Event::RunError(e) => (None, e.message.clone()),
            _ => (None, String::new()),
        };
        let state = state_for_event(envelope.event.type_name(), kind)?;
        if self.last == Some(state) {
            return None;
        }
        self.last = Some(state);
        Some(self.report(state, &msg))
    }

    fn report(&self, state: State, msg: &str) -> String {
        Report {
            state,
            progress: None,
            title: &self.title,
            msg,
        }
        .encode()
    }
}
