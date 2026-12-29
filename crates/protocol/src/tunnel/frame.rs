//! Frame types for the tunnel (§3). One enum, tagged by `t`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::command::Command;
use super::types::{Actor, ContentPart, Outcome, Workspace};

/// The `action`s of an `audit` frame (§3.6c). Anything else is refused.
pub const AUDIT_ACTIONS: &[&str] = &[
    "trust_granted",
    "trust_declined",
    "trust_removed",
    "dispatch_refused",
    "connect_open",
    "connect_exit",
    "connect_refused",
    "spawn_failed",
    "relay_approved",
    "relay_removed",
    "relay_refused",
    // A sandbox runner's trace of a message it held or could not hand to an agent (Dec 27).
    "command_held",
    "command_released",
    "session_ended",
    // A session whose agent got none of the hub's tools (Dec 29).
    "session_without_tools",
];

/// The largest `detail` of an `audit` frame, in bytes of serialized JSON (§3.6c).
pub const MAX_AUDIT_DETAIL_BYTES: usize = 4096;

/// Every tunnel frame. Sequenced frames (`event`, `thread_open`, `thread_close`, `command_result`, `interrupt_answer`, `prompt_submit`, `audit` up;
/// `command` down) carry `seq`; the rest do not.
///
/// `ping` and `pong` serialize to exactly `{"t":"ping"}` and `{"t":"pong"}` (§3.7), so the
/// hub can answer them with `setWebSocketAutoResponse` without waking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    /// Runner → hub, first frame after connect (§3.1).
    Hello {
        proto: u32,
        machine_id: String,
        runner_version: String,
        /// Token from the last `welcome`, or `null` on first connect / after state loss.
        resume_token: Option<String>,
        /// Highest command `seq` the runner has durably processed (0 if none).
        last_down_seq: u64,
        capabilities: Capabilities,
    },
    /// Hub → runner, answer to `hello` (§3.2).
    Welcome {
        proto: u32,
        /// `true`: both streams continue. `false`: fresh streams, numbering restarts at 1.
        resumed: bool,
        resume_token: String,
        /// Highest up `seq` the hub has durably processed on this stream.
        last_up_seq: u64,
        heartbeat_ms: u64,
        max_inflight: u32,
    },
    /// Runner → hub: one TurnEvent envelope (§3.3). The envelope is typed by turn-event.md.
    Event {
        seq: u64,
        event_id: String,
        envelope: Value,
    },
    /// Runner → hub: a thread started on the runner (§3.4).
    ThreadOpen {
        seq: u64,
        event_id: String,
        thread_id: String,
        title: String,
        agent: String,
        workspace: Workspace,
        /// The task the runner is running right now, started before this registration (§3.4).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        running_task: Option<String>,
    },
    /// Runner → hub: the local session that opened the thread has ended (§3.4a). The hub keeps
    /// the thread and its history but leaves it out of the thread list until a later
    /// `thread_open` for the same thread.
    ThreadClose {
        seq: u64,
        event_id: String,
        thread_id: String,
    },
    /// Runner → hub: one entry of the runner's own audit log (§3.6c). `action` is one of
    /// [`AUDIT_ACTIONS`]; the hub stores it as `runner.<action>`.
    Audit {
        seq: u64,
        event_id: String,
        action: String,
        /// The runner's clock (informational).
        at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        /// A JSON object of at most [`MAX_AUDIT_DETAIL_BYTES`] serialized.
        detail: Value,
    },
    /// Runner → hub: outcome of a command that could not be applied (§3.6).
    CommandResult {
        seq: u64,
        event_id: String,
        idempotency_key: String,
        ok: bool,
        code: CommandErrorCode,
        message: String,
    },
    /// Runner → hub: an interrupt answer typed on the runner; the Thread DO arbitrates it (§3.6a).
    InterruptAnswer {
        seq: u64,
        event_id: String,
        thread_id: String,
        interrupt_id: String,
        /// Chosen by the runner, unique per attempt: correlates the reply, keys the hub's dedupe.
        answer_id: String,
        outcome: Outcome,
    },
    /// Hub → runner: the verdict on one `interrupt_answer` (§3.6a). Not sequenced.
    InterruptAnswerResult {
        answer_id: String,
        status: AnswerStatus,
        /// Who won (`accepted`: the local user; `already_resolved`: the other answerer).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_by: Option<Actor>,
        message: String,
    },
    /// Runner → hub: a prompt typed on the runner in a shared session; the Thread DO queues it
    /// like a phone's and sends it back as a `prompt` command (§3.6b).
    PromptSubmit {
        seq: u64,
        event_id: String,
        thread_id: String,
        /// Chosen by the runner, unique in the thread; also the hub's idempotency key.
        task_id: String,
        message_id: String,
        parts: Vec<ContentPart>,
    },
    /// Hub → runner: one command (§3.5).
    Command {
        seq: u64,
        idempotency_key: String,
        issued_at: String,
        command: Command,
    },
    /// Cumulative ack of the peer's stream (§3.7).
    Ack { seq: u64 },
    /// Hub → runner: the hub rejected one up frame; counts as an ack for that seq (§3.7).
    Nack {
        seq: u64,
        code: NackCode,
        message: String,
    },
    /// Runner → hub: best-effort presence hint (§3.7).
    Presence {
        state: PresenceState,
        reason: String,
    },
    /// Heartbeat request (§3.7). Serializes to `{"t":"ping"}`.
    Ping,
    /// Heartbeat answer (§3.7). Serializes to `{"t":"pong"}`.
    Pong,
    /// Runner → hub: work is going on though no frame carries it (a long tool call, an approval
    /// waiting on the phone), so a sandbox workspace stays awake (§3.7a, M1A-016's keep-alive).
    /// Serializes to `{"t":"keep_alive"}`. Unlike `ping` it reaches the Machine DO's code (the hub
    /// answers `ping` without waking it). Not sequenced, not acked.
    KeepAlive,
    /// Reason for closing, sent just before the WebSocket close (§3.8).
    Close { code: CloseCode, message: String },
    /// Hub → runner: run `line` for a `sm connect` client (connect.md §4). Not sequenced.
    ExecOpen {
        stream_id: String,
        line: String,
        from: ConnectFrom,
    },
    /// Hub → runner: bytes for the pipe's stdin (base64, at most 32 KiB decoded).
    ExecIn { stream_id: String, data: String },
    /// Hub → runner: the pipe's stdin is closed.
    ExecEof { stream_id: String },
    /// Hub → runner: the client went away; kill the process.
    ExecKill { stream_id: String },
    /// Both ways: cumulative bytes the receiver has taken (connect.md §3 flow control).
    ExecAck { stream_id: String, bytes: u64 },
    /// Runner → hub: the process started.
    ExecOpened { stream_id: String },
    /// Runner → hub: bytes from the process's stdout (`fd` 1) or stderr (`fd` 2).
    ExecOut {
        stream_id: String,
        fd: u8,
        data: String,
    },
    /// Runner → hub: the process ended (`code` as ssh reports it).
    ExecExit { stream_id: String, code: i32 },
    /// Runner → hub: the pipe failed (connect.md §5).
    ExecError {
        stream_id: String,
        code: ExecErrorCode,
        message: String,
    },
    /// Hub → runner: one HTTP request to a relayed agent (§3.9, M2B-018). Not sequenced.
    RelayRequest {
        request_id: String,
        /// `GET` or `POST`.
        method: String,
        /// Must be at or under one of the runner's listed URLs (`relay::allows`).
        url: String,
        /// Lower-case names; the runner passes on only `relay::REQUEST_HEADERS`.
        headers: Vec<(String, String)>,
        /// The body, base64 (at most `relay::MAX_REQUEST_BYTES` decoded).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        /// How long the whole request may run, the body included.
        timeout_ms: u64,
        /// The most response body bytes to send back.
        max_bytes: u64,
    },
    /// Hub → runner: the caller went away; stop the request.
    RelayCancel { request_id: String },
    /// Runner → hub: the answer's status and headers (only `relay::RESPONSE_HEADERS`).
    RelayHead {
        request_id: String,
        status: u16,
        headers: Vec<(String, String)>,
    },
    /// Runner → hub: the next bytes of the answer's body (base64, at most `relay::MAX_CHUNK`).
    RelayBody { request_id: String, data: String },
    /// Runner → hub: the answer's body is complete.
    RelayEnd { request_id: String },
    /// Runner → hub (or the hub to its caller): the request failed, before or after the head.
    RelayError {
        request_id: String,
        code: RelayErrorCode,
        message: String,
    },
}

impl Frame {
    /// The relayed request a `relay_*` frame (§3.9) belongs to; `None` for every other frame.
    pub fn relay_request(&self) -> Option<&str> {
        match self {
            Self::RelayRequest { request_id, .. }
            | Self::RelayCancel { request_id }
            | Self::RelayHead { request_id, .. }
            | Self::RelayBody { request_id, .. }
            | Self::RelayEnd { request_id }
            | Self::RelayError { request_id, .. } => Some(request_id),
            _ => None,
        }
    }

    /// The pipe a connect frame (`exec_*`, connect.md §4) belongs to; `None` for every other
    /// frame.
    pub fn exec_stream(&self) -> Option<&str> {
        match self {
            Self::ExecOpen { stream_id, .. }
            | Self::ExecIn { stream_id, .. }
            | Self::ExecEof { stream_id }
            | Self::ExecKill { stream_id }
            | Self::ExecAck { stream_id, .. }
            | Self::ExecOpened { stream_id }
            | Self::ExecOut { stream_id, .. }
            | Self::ExecExit { stream_id, .. }
            | Self::ExecError { stream_id, .. } => Some(stream_id),
            _ => None,
        }
    }
}

/// Who opened a connect pipe (connect.md §4), as the hub authenticated them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectFrom {
    pub machine_id: String,
    pub machine_name: String,
    pub user_id: String,
}

/// Why a connect pipe failed (connect.md §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecErrorCode {
    MachineOffline,
    TunnelLost,
    ConnectOff,
    TooMany,
    SpawnFailed,
    Protocol,
}

/// Strict parse of one tunnel frame (§6 step 1): unknown `t`, unknown fields and extra fields on
/// `ping` / `pong` / `keep_alive` are errors.
///
/// Use this on the wire. The derived `Deserialize` rejects unknown fields on every struct
/// variant, but serde does not apply `deny_unknown_fields` to the unit variants `ping` and
/// `pong` of an internally tagged enum, so `{"t":"ping","x":1}` would parse through serde alone.
pub fn parse_frame(input: &str) -> Result<Frame, serde_json::Error> {
    let value: Value = serde_json::from_str(input)?;
    if let Some(obj) = value.as_object() {
        let unit_tag = matches!(
            obj.get("t").and_then(Value::as_str),
            Some("ping" | "pong" | "keep_alive")
        );
        if unit_tag && obj.len() != 1 {
            return Err(<serde_json::Error as serde::de::Error>::custom(
                "`ping`, `pong` and `keep_alive` take no fields besides `t`",
            ));
        }
    }
    serde_json::from_value(value)
}

/// Why a relayed request failed (§3.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayErrorCode {
    /// The URL is not at or under one of the runner's listed URLs.
    NotListed,
    /// The runner relays nothing (its list is empty).
    RelayOff,
    /// Too many relayed requests at once.
    TooMany,
    /// The agent could not be reached (connect, DNS, TLS).
    Unreachable,
    /// The request ran past its `timeout_ms`.
    Timeout,
    /// The answer is larger than `max_bytes`.
    TooLarge,
    /// A bad frame (method, header, body).
    Protocol,
    /// The hub: the machine is not connected.
    MachineOffline,
    /// The hub: the tunnel was lost while the request ran.
    TunnelLost,
}

/// Runner capabilities reported in `hello` (§3.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// `local` or `sandbox`.
    pub host_mode: String,
    pub harnesses: Vec<String>,
    pub max_sessions: u32,
    /// Supported spawn modes, e.g. `same_dir`, `worktree`.
    pub spawn: Vec<String>,
    pub features: Vec<String>,
    /// The agent URLs the runner relays (§3.9, normalized by `relay::normalize`). Left out
    /// when empty, so a hub without relays reads the `hello` as before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relays: Vec<String>,
}

/// Reason a hub rejected an up frame (§3.7). The turn-event.md §5 codes are `invalid_sequence`
/// and `invalid_envelope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NackCode {
    InvalidEnvelope,
    InvalidSequence,
    /// The thread is not hosted by this machine.
    Forbidden,
    TooLarge,
}

/// The hub's verdict on an `interrupt_answer` (§3.6a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerStatus {
    /// This answer won; the `approval` command follows.
    Accepted,
    /// Another answer won first (the phone route's `409`).
    AlreadyResolved,
    /// Unknown interrupt, expired, or an outcome the interrupt does not allow.
    Rejected,
}

/// Why a runner could not apply a command (§3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandErrorCode {
    Capacity,
    UnknownThread,
    UnknownInterrupt,
    WorkspaceUntrusted,
    HarnessMissing,
    Unsupported,
    Invalid,
}

/// Runner-reported presence (§3.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    /// The OS is about to sleep.
    Asleep,
    /// The runner is full.
    Busy,
}

/// Close reasons (§3.8). The WebSocket close code is `4000 + n`, where `n` is the position in
/// the table, starting at 0 for `normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseCode {
    Normal,
    Superseded,
    AuthInvalid,
    AuthRevoked,
    VersionUnsupported,
    ProtocolError,
    HeartbeatTimeout,
    ServerRestart,
    GoingToSleep,
    DeviceUntrusted,
}

impl CloseCode {
    /// Every close code, in table order.
    pub const ALL: [CloseCode; 10] = [
        CloseCode::Normal,
        CloseCode::Superseded,
        CloseCode::AuthInvalid,
        CloseCode::AuthRevoked,
        CloseCode::VersionUnsupported,
        CloseCode::ProtocolError,
        CloseCode::HeartbeatTimeout,
        CloseCode::ServerRestart,
        CloseCode::GoingToSleep,
        CloseCode::DeviceUntrusted,
    ];

    /// The WebSocket close code (§3.8).
    pub const fn ws_code(self) -> u16 {
        4000 + match self {
            Self::Normal => 0,
            Self::Superseded => 1,
            Self::AuthInvalid => 2,
            Self::AuthRevoked => 3,
            Self::VersionUnsupported => 4,
            Self::ProtocolError => 5,
            Self::HeartbeatTimeout => 6,
            Self::ServerRestart => 7,
            Self::GoingToSleep => 8,
            Self::DeviceUntrusted => 9,
        }
    }

    /// The close code for a WebSocket close code, if it is one of ours.
    pub fn from_ws_code(code: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.ws_code() == code)
    }

    /// Runner reconnect policy from the §3.8 table: `Some(true)` reconnect with backoff,
    /// `Some(false)` do not reconnect, `None` runner → hub only (no reconnect decision).
    pub const fn reconnects(self) -> Option<bool> {
        match self {
            Self::Normal
            | Self::Superseded
            | Self::AuthInvalid
            | Self::AuthRevoked
            | Self::VersionUnsupported => Some(false),
            Self::ProtocolError
            | Self::HeartbeatTimeout
            | Self::ServerRestart
            | Self::DeviceUntrusted => Some(true),
            Self::GoingToSleep => None,
        }
    }
}
