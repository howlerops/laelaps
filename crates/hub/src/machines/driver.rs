//! The Machine DO's frame handling (M2B-002): the async part around [`MachineCore`].
//!
//! `handle_text` takes one text message of the tunnel and runs tunnel.md §6 on it: the frame
//! parses ([`parse_frame`], strict); the machine is the one the socket authenticated as; the
//! thread is hosted by this machine; the envelope fits the schema and 256 KiB; the thread host
//! (Thread DO) accepts it under turn-event.md §5. Only then is the frame counted as processed
//! (`last`, `event_id`), which is what the cumulative `ack` reports. A refusal at steps 2 to 4
//! is a `nack`, and a nack counts as an ack (§3.7).
//!
//! The cross-object calls go through [`ThreadHost`]; the core is borrowed only between `await`
//! points, never across one, so other entry points (a command push, a close, a revoke) can run
//! while an append is in flight. The Durable Object serialises `handle_text` calls itself.

use std::cell::RefCell;
use std::future::Future;

use protocol::tunnel::{
    AUDIT_ACTIONS, Actor, ActorKind, AnswerStatus, CloseCode, Command, ContentPart, Frame,
    MAX_AUDIT_DETAIL_BYTES, MAX_FRAME_BYTES, NackCode, Outcome, PresenceState, parse_frame,
};
use protocol::turn_event::{
    Custom, Envelope, MAX_ENVELOPE_BYTES, Presence, RunError, RunErrorReason, RunReason,
    RunStarted, format_timestamp,
};
use serde_json::{Value, json};

use super::core::{
    Effects, HelloInfo, MachineCore, Out, PresenceChange, PushBody, PushCommand, PushError,
    ThreadAcks, UpCheck,
};
use super::store::{ForwardedRecord, HostKind, MachineStore, OutboxRow, StoreResult};

/// A call to a thread host failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The host refused the request on its merits: this becomes a `nack`.
    Rejected { code: NackCode, message: String },
    /// The host could not be reached or failed: not the frame's fault, so no `nack`.
    Unavailable(String),
}

/// The Thread DO's verdict on an interrupt answer from the machine's terminal (tunnel.md §3.6a).
#[derive(Debug, Clone, PartialEq)]
pub struct AnswerVerdict {
    pub status: AnswerStatus,
    pub resolved_by: Option<Actor>,
    pub message: String,
}

/// The machine's local user: the actor of a prompt or an answer typed on its terminal
/// (tunnel.md §3.6a). That is the user who paired or registered the machine (M2B-010e), named
/// "terminal" with the machine as the device; `local:<machine_id>` only for a machine
/// provisioned before the pairing user was recorded.
pub fn local_user(machine_id: &str, paired_user_id: Option<&str>) -> Actor {
    Actor {
        kind: ActorKind::User,
        id: paired_user_id.map_or_else(|| format!("local:{machine_id}"), str::to_owned),
        name: Some("terminal".to_owned()),
        device_id: Some(machine_id.to_owned()),
    }
}

/// The id a runner gives the person at its own terminal in the events it produces (a prompt
/// typed there, an approval answered there before the session was shared).
pub const RUNNER_LOCAL_ID: &str = "local";

/// The envelope with each actor the runner named as its terminal's person (`kind: user`,
/// `id: "local"`) replaced by [`local_user`], so the hub shows who that is. Other actors stay.
fn with_terminal_user<S: MachineStore>(core: &Core<S>, envelope: &Value) -> Value {
    let mut envelope = envelope.clone();
    let Some(event) = envelope.get_mut("event").and_then(Value::as_object_mut) else {
        return envelope;
    };
    for key in ["author", "resolved_by"] {
        let local = event.get(key).is_some_and(|actor| {
            actor.get("kind").and_then(Value::as_str) == Some("user")
                && actor.get("id").and_then(Value::as_str) == Some(RUNNER_LOCAL_ID)
        });
        if local && let Ok(actor) = serde_json::to_value(terminal_user(core)) {
            event.insert(key.to_owned(), actor);
        }
    }
    envelope
}

fn terminal_user<S: MachineStore>(core: &Core<S>) -> Actor {
    let core = core.borrow();
    let state = core.state();
    local_user(&state.machine_id, state.paired_user_id.as_deref())
}

/// The objects a machine talks to: the thread hosts and the D1 mirror of its presence.
pub trait ThreadHost {
    /// Appends one envelope (`seq: 0`) to a thread (Thread DO `POST /internal/threads/{id}/events`).
    /// `event_id` is the runner frame's id when there is one: the Thread DO dedupes it for 24 h
    /// (tunnel.md §4.2), so a retransmit after a lost Machine DO record is not appended twice.
    fn append(
        &self,
        host: HostKind,
        thread_id: &str,
        event_id: Option<&str>,
        envelope: &Value,
    ) -> impl Future<Output = Result<(), HostError>>;

    /// Resolves an answer typed on the machine's terminal, exactly as the phone's
    /// `POST /v1/threads/{id}/interrupts/{interrupt_id}` would (Thread DO
    /// `POST /internal/threads/{id}/interrupt-answers`). The winning answer's `approval` command
    /// is queued by the Thread DO and reaches the machine like a phone's.
    fn answer_interrupt(
        &self,
        thread_id: &str,
        answer: &MachineAnswer<'_>,
    ) -> impl Future<Output = Result<AnswerVerdict, HostError>>;

    /// Queues a prompt typed on the machine's terminal, exactly as the phone's
    /// `POST /v1/threads/{id}/prompts` would (Thread DO
    /// `POST /internal/threads/{id}/local-prompts`). The Thread DO starts it or queues it behind
    /// the pending tasks, and sends it back as a `prompt` command in queue order.
    fn submit_prompt(
        &self,
        thread_id: &str,
        prompt: &MachinePrompt<'_>,
    ) -> impl Future<Output = Result<(), HostError>>;

    /// The machine a Thread DO records as the thread's host, if the thread exists.
    fn thread_machine(
        &self,
        thread_id: &str,
    ) -> impl Future<Output = Result<Option<String>, HostError>>;

    /// Thread DO `POST /internal/threads/{id}/init`.
    fn init_thread(
        &self,
        thread_id: &str,
        info: &Value,
    ) -> impl Future<Output = Result<(), HostError>>;

    /// The thread's unacked commands (Thread DO `GET /internal/threads/{id}/commands`).
    fn list_commands(
        &self,
        host: HostKind,
        thread_id: &str,
    ) -> impl Future<Output = Result<Vec<PushCommand>, HostError>>;

    /// Thread DO `POST /internal/threads/{id}/commands/ack`.
    fn ack_commands(
        &self,
        host: HostKind,
        thread_id: &str,
        source_ids: &[String],
    ) -> impl Future<Output = Result<(), HostError>>;

    /// Appends one runner audit entry to D1's `audit_log` (tunnel.md §3.6c, best effort: a
    /// missing binding or a refused row is logged; the runner keeps its own file).
    fn record_audit(&self, entry: &MachineAudit<'_>) -> impl Future<Output = ()>;

    /// Mirrors presence into D1 (`machines.presence`, best effort).
    fn record_presence(
        &self,
        machine_id: &str,
        change: &PresenceChange,
        now_ms: u64,
    ) -> impl Future<Output = ()>;

    /// Mirrors the runner's capabilities from its `hello` into D1 (`machines.capabilities`, best
    /// effort). Called for every accepted hello, whether or not presence changed.
    fn record_capabilities(
        &self,
        machine_id: &str,
        capabilities: &Value,
    ) -> impl Future<Output = ()>;
}

/// One `audit` frame as it goes to D1's audit log.
#[derive(Debug, Clone)]
pub struct MachineAudit<'a> {
    pub org_id: &'a str,
    /// The user who paired the machine, if one was recorded.
    pub actor_user_id: Option<&'a str>,
    pub machine_id: &'a str,
    /// `runner.<action>` for a runner's own entry; `machine.*` and `task.*` for the wake trace.
    pub action: String,
    pub thread_id: Option<&'a str>,
    /// The frame's `event_id`.
    pub request_id: &'a str,
    /// The runner's detail with `machine_id` and `at` added.
    pub detail: Value,
}

/// One `interrupt_answer` as it goes to the Thread DO.
#[derive(Debug, Clone, Copy)]
pub struct MachineAnswer<'a> {
    pub interrupt_id: &'a str,
    pub answer_id: &'a str,
    pub outcome: &'a Outcome,
    pub actor: &'a Actor,
}

/// One `prompt_submit` as it goes to the Thread DO.
#[derive(Debug, Clone, Copy)]
pub struct MachinePrompt<'a> {
    pub task_id: &'a str,
    pub message_id: &'a str,
    pub parts: &'a [ContentPart],
    pub actor: &'a Actor,
}

/// The core behind a `RefCell`, shared by every entry point of the DO.
pub type Core<S> = RefCell<MachineCore<S>>;

fn storage_failure(error: &impl std::fmt::Display) -> Out {
    Out::close(CloseCode::ServerRestart, format!("storage error: {error}"))
}

/// Handles one text message from connection `conn`. Frames to send go through `emit` as soon
/// as they are decided, so `welcome` is not held up by the presence fan-out after it.
pub async fn handle_text<S, H>(
    core: &Core<S>,
    host: &H,
    conn: u64,
    text: &str,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) where
    S: MachineStore,
    H: ThreadHost,
{
    if let Err(error) = handle_inner(core, host, conn, text, now_ms, emit).await {
        emit(storage_failure(&error));
    }
}

async fn handle_inner<S, H>(
    core: &Core<S>,
    host: &H,
    conn: u64,
    text: &str,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    // A superseded or closed socket may still deliver a message; it is not ours any more.
    if !core.borrow().is_current(conn) {
        return Ok(());
    }
    // 1. The frame parses and matches the spec (tunnel.md §2 size, §6 step 1).
    if text.len() > MAX_FRAME_BYTES {
        emit(Out::close(
            CloseCode::ProtocolError,
            "frame larger than 1 MiB",
        ));
        return Ok(());
    }
    let frame = match parse_frame(text) {
        Ok(frame) => frame,
        Err(error) => {
            emit(Out::close(
                CloseCode::ProtocolError,
                format!("invalid frame: {error}"),
            ));
            return Ok(());
        }
    };
    core.borrow_mut().touch(now_ms)?;

    match frame {
        Frame::Ping => emit(Out::send(Frame::Pong)),
        // The Machine DO touches the workspace before the frame gets here (`keepalive`).
        Frame::Pong | Frame::KeepAlive => {}
        Frame::Hello {
            proto,
            machine_id,
            runner_version,
            resume_token,
            last_down_seq,
            capabilities,
        } => {
            let info = HelloInfo {
                proto,
                machine_id,
                runner_version,
                resume_token,
                last_down_seq,
                capabilities: serde_json::to_value(&capabilities).unwrap_or(Value::Null),
            };
            let accepted = !core.borrow().hello_done();
            let capabilities = info.capabilities.clone();
            let cursor = info.last_down_seq;
            let fx = core.borrow_mut().on_hello(info, now_ms)?;
            if let Some(resumed) = fx.out.iter().find_map(|out| match out {
                Out::Send(frame) => match frame.as_ref() {
                    Frame::Welcome { resumed, .. } => Some(*resumed),
                    _ => None,
                },
                _ => None,
            }) {
                trace(
                    core,
                    host,
                    "machine.hello",
                    None,
                    json!({ "resumed": resumed, "last_down_seq": cursor }),
                )
                .await;
            }
            // Dec 29: before any command goes down, so a message the new runner takes is never
            // counted as lost.
            if fx.restarted {
                tell_restarted(core, host, now_ms).await?;
            }
            apply(core, host, fx, now_ms, emit).await?;
            if core.borrow().hello_done() {
                if accepted {
                    let machine_id = core.borrow().machine_id().to_owned();
                    host.record_capabilities(&machine_id, &capabilities).await;
                }
                reconcile_all(core, host, now_ms, emit).await?;
            }
        }
        _ if !core.borrow().hello_done() => {
            emit(Out::close(CloseCode::ProtocolError, "frame before hello"));
        }
        Frame::Ack { seq } => {
            let fx = core.borrow_mut().on_ack(seq, now_ms)?;
            apply(core, host, fx, now_ms, emit).await?;
        }
        Frame::Presence { state, .. } => {
            // A hint only (tunnel.md §3.7); `busy` changes nothing the hub publishes.
            if state == PresenceState::Asleep {
                core.borrow_mut().note_asleep_hint()?;
            }
        }
        Frame::Close { code, .. } => match code {
            CloseCode::GoingToSleep => core.borrow_mut().note_asleep_hint()?,
            CloseCode::Normal => core.borrow_mut().note_normal_close()?,
            _ => {}
        },
        Frame::Event {
            seq,
            event_id,
            envelope,
        } => event(core, host, seq, &event_id, &envelope, now_ms, emit).await?,
        Frame::ThreadOpen {
            seq,
            event_id,
            thread_id,
            title,
            agent,
            workspace,
            running_task,
        } => {
            let mut info = json!({
                "agent": agent,
                "title": title,
                "workspace": workspace,
            });
            if let (Some(task), Some(map)) = (running_task, info.as_object_mut()) {
                map.insert("running_task".to_owned(), json!(task));
            }
            thread_open(core, host, (seq, &event_id, &thread_id), info, now_ms, emit).await?;
        }
        Frame::ThreadClose {
            seq,
            event_id,
            thread_id,
        } => thread_close(core, host, (seq, &event_id, &thread_id), now_ms, emit).await?,
        Frame::Audit {
            seq,
            event_id,
            action,
            at,
            thread_id,
            detail,
        } => {
            let frame = UpAudit {
                seq,
                event_id: &event_id,
                action: &action,
                at: &at,
                thread_id: thread_id.as_deref(),
                detail: &detail,
            };
            audit(core, host, &frame, now_ms, emit).await?;
        }
        Frame::InterruptAnswer {
            seq,
            event_id,
            thread_id,
            interrupt_id,
            answer_id,
            outcome,
        } => {
            let answer = UpAnswer {
                seq,
                event_id: &event_id,
                thread_id: &thread_id,
                interrupt_id: &interrupt_id,
                answer_id: &answer_id,
                outcome: &outcome,
            };
            interrupt_answer(core, host, &answer, now_ms, emit).await?;
        }
        Frame::PromptSubmit {
            seq,
            event_id,
            thread_id,
            task_id,
            message_id,
            parts,
        } => {
            let prompt = UpPrompt {
                seq,
                event_id: &event_id,
                thread_id: &thread_id,
                task_id: &task_id,
                message_id: &message_id,
                parts: &parts,
            };
            prompt_submit(core, host, &prompt, now_ms, emit).await?;
        }
        Frame::CommandResult {
            seq,
            event_id,
            idempotency_key,
            ok,
            code,
            message,
        } => {
            let code = serde_json::to_value(code)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            let result = CommandResult {
                seq,
                event_id: &event_id,
                idempotency_key: &idempotency_key,
                ok,
                code: &code,
                message: &message,
            };
            command_result(core, host, &result, now_ms, emit).await?;
        }
        Frame::ExecOpened { .. }
        | Frame::ExecOut { .. }
        | Frame::ExecAck { .. }
        | Frame::ExecExit { .. }
        | Frame::ExecError { .. } => {
            // A pipe of `sm connect` (connect.md §4): passed to its client as is.
            let stream_id = frame.exec_stream().unwrap_or_default().to_owned();
            if let Some(relayed) = protocol::connect::up(frame) {
                emit(Out::Relay(stream_id, relayed));
            }
        }
        Frame::RelayHead { .. }
        | Frame::RelayBody { .. }
        | Frame::RelayEnd { .. }
        | Frame::RelayError { .. } => {
            // The answer of a relayed request (M2B-018): passed to its caller as is.
            emit(Out::Relayed(Box::new(frame)));
        }
        Frame::Welcome { .. }
        | Frame::Command { .. }
        | Frame::Nack { .. }
        | Frame::InterruptAnswerResult { .. }
        | Frame::ExecOpen { .. }
        | Frame::ExecIn { .. }
        | Frame::ExecEof { .. }
        | Frame::ExecKill { .. }
        | Frame::RelayRequest { .. }
        | Frame::RelayCancel { .. } => {
            emit(Out::close(
                CloseCode::ProtocolError,
                "down-stream frame sent by the runner",
            ));
        }
    }
    Ok(())
}

/// The ack to send once the frames queued behind the current one are handled.
pub fn flush_ack<S: MachineStore>(core: &Core<S>) -> Option<Out> {
    match core.borrow_mut().take_ack() {
        Ok(Some(seq)) => Some(Out::send(Frame::Ack { seq })),
        Ok(None) => None,
        Err(error) => Some(storage_failure(&error)),
    }
}

/// The receiver rules for a sequenced frame; `Some(epoch)` means "process it".
fn up_preface<S: MachineStore>(
    core: &Core<S>,
    seq: u64,
    emit: &mut impl FnMut(Out),
) -> Option<u64> {
    let core = core.borrow();
    match core.check_up(seq) {
        UpCheck::Process => Some(core.stream_epoch()),
        UpCheck::Duplicate { ack } => {
            emit(Out::send(Frame::Ack { seq: ack }));
            None
        }
        UpCheck::Violation(message) => {
            emit(Out::close(CloseCode::ProtocolError, message));
            None
        }
    }
}

fn nack(seq: u64, code: NackCode, message: impl Into<String>) -> Out {
    Out::send(Frame::Nack {
        seq,
        code,
        message: message.into(),
    })
}

/// `event` (tunnel.md §3.3): dedupe by `event_id`, validate (§6 steps 2 to 4), append, count.
async fn event<S, H>(
    core: &Core<S>,
    host: &H,
    seq: u64,
    event_id: &str,
    envelope: &Value,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, seq, emit) else {
        return Ok(());
    };
    let mut refusal: Option<Out> = None;
    // A fresh stream resends what the old one delivered: the `event_id` says so (§4.4).
    if !core.borrow().event_seen(event_id, now_ms)? {
        let envelope = with_terminal_user(core, envelope);
        match validate_envelope(core, &envelope)? {
            Err((code, message)) => refusal = Some(nack(seq, code, message)),
            Ok((host_kind, thread_id)) => {
                match host
                    .append(host_kind, &thread_id, Some(event_id), &envelope)
                    .await
                {
                    Ok(()) => trace_run(core, host, &thread_id, &envelope).await,
                    Err(HostError::Rejected { code, message }) => {
                        refusal = Some(nack(seq, code, message));
                    }
                    Err(HostError::Unavailable(message)) => {
                        // Not processed, so not counted: the runner resends after reconnecting.
                        emit(Out::close(
                            CloseCode::ServerRestart,
                            format!("thread host unavailable: {message}"),
                        ));
                        return Ok(());
                    }
                }
            }
        }
    }
    core.borrow_mut()
        .complete_up(epoch, seq, Some(event_id), now_ms)?;
    if let Some(refusal) = refusal {
        emit(refusal);
    }
    Ok(())
}

/// The wake trace (Dec 27 live run: a message to a woken workspace left no sign of where it
/// stopped): a sandbox machine's task path in the org's audit log, so a later look shows how far a
/// message got even after its task is deleted. Ids, counts and codes only, never what a message
/// or a reply says. Other machines are not traced: a laptop reconnects too often. Best effort.
async fn trace<S, H>(
    core: &Core<S>,
    host: &H,
    action: &str,
    thread_id: Option<&str>,
    mut detail: Value,
) where
    S: MachineStore,
    H: ThreadHost,
{
    let (org_id, machine_id, paired, sandbox) = {
        let core = core.borrow();
        let state = core.state();
        (
            state.org_id.clone(),
            state.machine_id.clone(),
            state.paired_user_id.clone(),
            state.workspace_id.is_some(),
        )
    };
    if !sandbox {
        return;
    }
    if let Some(map) = detail.as_object_mut() {
        map.insert("machine_id".to_owned(), json!(machine_id));
    }
    host.record_audit(&MachineAudit {
        org_id: &org_id,
        actor_user_id: paired.as_deref(),
        machine_id: &machine_id,
        action: action.to_owned(),
        thread_id,
        request_id: "",
        detail,
    })
    .await;
}

/// [`trace`] of a run's start and end as the runner sends them: `task.run_started`, and
/// `task.run_ended` with its outcome (and the error's code, never its message).
async fn trace_run<S, H>(core: &Core<S>, host: &H, thread_id: &str, envelope: &Value)
where
    S: MachineStore,
    H: ThreadHost,
{
    let event = &envelope["event"];
    let task_id = envelope["task_id"].as_str().unwrap_or_default();
    let (action, detail) = match event["type"].as_str() {
        Some("RunStarted") => ("task.run_started", json!({ "task_id": task_id })),
        Some("RunFinished") => (
            "task.run_ended",
            json!({ "task_id": task_id, "outcome": event["outcome"]["type"].clone() }),
        ),
        Some("RunError") => (
            "task.run_ended",
            json!({ "task_id": task_id, "outcome": "error", "code": event["code"].clone() }),
        ),
        _ => return,
    };
    trace(core, host, action, Some(thread_id), detail).await;
}

/// The fields of an `audit` frame.
#[derive(Clone, Copy)]
struct UpAudit<'a> {
    seq: u64,
    event_id: &'a str,
    action: &'a str,
    at: &'a str,
    thread_id: Option<&'a str>,
    detail: &'a Value,
}

/// `audit` (tunnel.md §3.6c): one runner audit entry, appended to the org's audit log once (a
/// retransmit on a fresh stream is acked again without a second row). An unknown action or a
/// detail that is not an object is `nack{invalid_envelope}`; a detail over the limit is
/// `nack{too_large}`. The thread, if named, need not be hosted here.
async fn audit<S, H>(
    core: &Core<S>,
    host: &H,
    frame: &UpAudit<'_>,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, frame.seq, emit) else {
        return Ok(());
    };
    let mut refusal = None;
    if !core.borrow().event_seen(frame.event_id, now_ms)? {
        let size = serde_json::to_vec(frame.detail).map_or(usize::MAX, |bytes| bytes.len());
        if !AUDIT_ACTIONS.contains(&frame.action) {
            refusal = Some(nack(
                frame.seq,
                NackCode::InvalidEnvelope,
                format!("unknown audit action {:?}", frame.action),
            ));
        } else if !frame.detail.is_object() {
            refusal = Some(nack(
                frame.seq,
                NackCode::InvalidEnvelope,
                "audit detail must be an object".to_owned(),
            ));
        } else if size > MAX_AUDIT_DETAIL_BYTES {
            refusal = Some(nack(
                frame.seq,
                NackCode::TooLarge,
                format!("audit detail is {size} bytes, the limit is {MAX_AUDIT_DETAIL_BYTES}"),
            ));
        } else {
            let (org_id, machine_id, paired) = {
                let core = core.borrow();
                let state = core.state();
                (
                    state.org_id.clone(),
                    state.machine_id.clone(),
                    state.paired_user_id.clone(),
                )
            };
            let mut detail = frame.detail.clone();
            if let Some(map) = detail.as_object_mut() {
                map.insert("machine_id".to_owned(), json!(machine_id));
                map.insert("at".to_owned(), json!(frame.at));
            }
            host.record_audit(&MachineAudit {
                org_id: &org_id,
                actor_user_id: paired.as_deref(),
                machine_id: &machine_id,
                action: format!("runner.{}", frame.action),
                thread_id: frame.thread_id,
                request_id: frame.event_id,
                detail,
            })
            .await;
        }
    }
    core.borrow_mut()
        .complete_up(epoch, frame.seq, Some(frame.event_id), now_ms)?;
    if let Some(refusal) = refusal {
        emit(refusal);
    }
    Ok(())
}

/// The fields of an `interrupt_answer` frame.
#[derive(Clone, Copy)]
struct UpAnswer<'a> {
    seq: u64,
    event_id: &'a str,
    thread_id: &'a str,
    interrupt_id: &'a str,
    answer_id: &'a str,
    outcome: &'a Outcome,
}

/// `interrupt_answer` (tunnel.md §3.6a): the thread must be hosted by this machine; the Thread
/// DO resolves the answer like a phone's, and the verdict goes back as `interrupt_answer_result`.
/// A retransmit (an `event_id` recorded already, or the same `answer_id` in a new frame after a
/// reconnect) goes to the Thread DO again: its idempotency record for the `answer_id` replays
/// the first verdict, so nothing is resolved twice and the runner still gets its result.
async fn interrupt_answer<S, H>(
    core: &Core<S>,
    host: &H,
    answer: &UpAnswer<'_>,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, answer.seq, emit) else {
        return Ok(());
    };
    let reply = if core.borrow().hosted(answer.thread_id)?.is_none() {
        nack(
            answer.seq,
            NackCode::Forbidden,
            format!("thread {} is not hosted by this machine", answer.thread_id),
        )
    } else {
        let actor = terminal_user(core);
        let request = MachineAnswer {
            interrupt_id: answer.interrupt_id,
            answer_id: answer.answer_id,
            outcome: answer.outcome,
            actor: &actor,
        };
        match host.answer_interrupt(answer.thread_id, &request).await {
            Ok(verdict) => Out::send(Frame::InterruptAnswerResult {
                answer_id: answer.answer_id.to_owned(),
                status: verdict.status,
                resolved_by: verdict.resolved_by,
                message: verdict.message,
            }),
            Err(HostError::Rejected { code, message }) => nack(answer.seq, code, message),
            Err(HostError::Unavailable(message)) => {
                emit(Out::close(
                    CloseCode::ServerRestart,
                    format!("thread host unavailable: {message}"),
                ));
                return Ok(());
            }
        }
    };
    core.borrow_mut()
        .complete_up(epoch, answer.seq, Some(answer.event_id), now_ms)?;
    emit(reply);
    Ok(())
}

/// The fields of a `prompt_submit` frame.
#[derive(Clone, Copy)]
struct UpPrompt<'a> {
    seq: u64,
    event_id: &'a str,
    thread_id: &'a str,
    task_id: &'a str,
    message_id: &'a str,
    parts: &'a [ContentPart],
}

/// `prompt_submit` (tunnel.md §3.6b): the thread must be hosted by this machine; the Thread DO
/// queues the prompt like a phone's, and the `prompt` command comes back in queue order. There
/// is no reply frame: a refusal is a `nack`. A frame whose `event_id` was recorded already (a
/// retransmit on a fresh stream) is acked without a second queueing.
async fn prompt_submit<S, H>(
    core: &Core<S>,
    host: &H,
    prompt: &UpPrompt<'_>,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, prompt.seq, emit) else {
        return Ok(());
    };
    let mut reply: Option<Out> = None;
    if !core.borrow().event_seen(prompt.event_id, now_ms)? {
        if core.borrow().hosted(prompt.thread_id)?.is_none() {
            reply = Some(nack(
                prompt.seq,
                NackCode::Forbidden,
                format!("thread {} is not hosted by this machine", prompt.thread_id),
            ));
        } else {
            let actor = terminal_user(core);
            let request = MachinePrompt {
                task_id: prompt.task_id,
                message_id: prompt.message_id,
                parts: prompt.parts,
                actor: &actor,
            };
            match host.submit_prompt(prompt.thread_id, &request).await {
                Ok(()) => {}
                Err(HostError::Rejected { code, message }) => {
                    reply = Some(nack(prompt.seq, code, message));
                }
                Err(HostError::Unavailable(message)) => {
                    emit(Out::close(
                        CloseCode::ServerRestart,
                        format!("thread host unavailable: {message}"),
                    ));
                    return Ok(());
                }
            }
        }
    }
    core.borrow_mut()
        .complete_up(epoch, prompt.seq, Some(prompt.event_id), now_ms)?;
    if let Some(reply) = reply {
        emit(reply);
    }
    Ok(())
}

/// §6 steps 2 and 3 for an envelope: hosted by this machine, at most 256 KiB, valid.
/// Returns the host kind and thread id, or the `nack` to send.
fn validate_envelope<S: MachineStore>(
    core: &Core<S>,
    envelope: &Value,
) -> StoreResult<Result<(HostKind, String), (NackCode, String)>> {
    let Some(thread_id) = envelope.get("thread_id").and_then(Value::as_str) else {
        return Ok(Err((
            NackCode::InvalidEnvelope,
            "envelope has no thread_id".to_owned(),
        )));
    };
    let Some(host_kind) = core.borrow().hosted(thread_id)? else {
        return Ok(Err((
            NackCode::Forbidden,
            format!("thread {thread_id} is not hosted by this machine"),
        )));
    };
    let size = serde_json::to_vec(envelope).map_or(usize::MAX, |bytes| bytes.len());
    if size > MAX_ENVELOPE_BYTES {
        return Ok(Err((
            NackCode::TooLarge,
            format!("envelope is {size} bytes, the limit is {MAX_ENVELOPE_BYTES}"),
        )));
    }
    if let Err(error) = serde_json::from_value::<Envelope>(envelope.clone()) {
        return Ok(Err((NackCode::InvalidEnvelope, error.to_string())));
    }
    Ok(Ok((host_kind, thread_id.to_owned())))
}

/// `thread_open` (tunnel.md §3.4): registers a thread the runner started. `info` carries the
/// frame's `agent`, `title` and `workspace`.
async fn thread_open<S, H>(
    core: &Core<S>,
    host: &H,
    (seq, event_id, thread_id): (u64, &str, &str),
    mut info: Value,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, seq, emit) else {
        return Ok(());
    };
    let mut refusal: Option<Out> = None;
    if !core.borrow().event_seen(event_id, now_ms)? {
        let machine_id = core.borrow().machine_id().to_owned();
        if protocol::turn_event::is_valid_id(thread_id) {
            if core.borrow().hosted(thread_id)?.is_some() {
                // Already hosted here: a reopen after `thread_close` (§3.4a) lists it again,
                // and a task already running by then counts as busy.
                let running = info.get("running_task").cloned();
                match set_detached(core, host, thread_id, false, running).await {
                    Ok(()) => {}
                    Err(HostError::Rejected { code, message }) => {
                        refusal = Some(nack(seq, code, message));
                    }
                    Err(HostError::Unavailable(message)) => {
                        emit(Out::close(
                            CloseCode::ServerRestart,
                            format!("thread host unavailable: {message}"),
                        ));
                        return Ok(());
                    }
                }
            } else {
                match host.thread_machine(thread_id).await {
                    Ok(Some(owner)) if owner != machine_id => {
                        refusal = Some(nack(
                            seq,
                            NackCode::Forbidden,
                            format!("thread {thread_id} is hosted by another machine"),
                        ));
                    }
                    Ok(_) => {
                        if let Some(map) = info.as_object_mut() {
                            map.insert("machine_id".to_owned(), json!(machine_id));
                            map.insert("org_id".to_owned(), json!(core.borrow().state().org_id));
                        }
                        match host.init_thread(thread_id, &info).await {
                            Ok(()) => {
                                core.borrow_mut().host_thread(
                                    thread_id,
                                    HostKind::Thread,
                                    now_ms,
                                )?;
                            }
                            Err(HostError::Rejected { code, message }) => {
                                refusal = Some(nack(seq, code, message));
                            }
                            Err(HostError::Unavailable(message)) => {
                                emit(Out::close(
                                    CloseCode::ServerRestart,
                                    format!("thread host unavailable: {message}"),
                                ));
                                return Ok(());
                            }
                        }
                    }
                    Err(HostError::Rejected { code, message }) => {
                        refusal = Some(nack(seq, code, message));
                    }
                    Err(HostError::Unavailable(message)) => {
                        emit(Out::close(
                            CloseCode::ServerRestart,
                            format!("thread host unavailable: {message}"),
                        ));
                        return Ok(());
                    }
                }
            }
        } else {
            refusal = Some(nack(
                seq,
                NackCode::InvalidEnvelope,
                "thread_id must be 1-128 characters of [A-Za-z0-9_:.-]",
            ));
        }
    }
    core.borrow_mut()
        .complete_up(epoch, seq, Some(event_id), now_ms)?;
    if let Some(refusal) = refusal {
        emit(refusal);
    }
    Ok(())
}

/// Marks a thread this machine hosts as detached (its runner session closed it) or attached
/// again, through the Thread DO's init hook (`{"detached": bool}`), which refreshes its index row.
/// A reopen may name the task the runner is running (`running_task`, §3.4).
async fn set_detached<S, H>(
    core: &Core<S>,
    host: &H,
    thread_id: &str,
    detached: bool,
    running_task: Option<Value>,
) -> Result<(), HostError>
where
    S: MachineStore,
    H: ThreadHost,
{
    let mut info = {
        let core = core.borrow();
        json!({
            "machine_id": core.machine_id(),
            "org_id": core.state().org_id,
            "detached": detached,
        })
    };
    if let (Some(task), Some(map)) = (running_task, info.as_object_mut()) {
        map.insert("running_task".to_owned(), task);
    }
    host.init_thread(thread_id, &info).await
}

/// `thread_close` (tunnel.md §3.4a): the local session that opened a thread has ended. The thread
/// keeps its history and its host; it leaves `GET /v1/threads` until a later `thread_open`. A
/// thread this machine does not host is refused with `nack{forbidden}`.
async fn thread_close<S, H>(
    core: &Core<S>,
    host: &H,
    (seq, event_id, thread_id): (u64, &str, &str),
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let Some(epoch) = up_preface(core, seq, emit) else {
        return Ok(());
    };
    let mut refusal: Option<Out> = None;
    if !core.borrow().event_seen(event_id, now_ms)? {
        let hosted = protocol::turn_event::is_valid_id(thread_id)
            && core.borrow().hosted(thread_id)?.is_some();
        if hosted {
            match set_detached(core, host, thread_id, true, None).await {
                Ok(()) => {}
                Err(HostError::Rejected { code, message }) => {
                    refusal = Some(nack(seq, code, message));
                }
                Err(HostError::Unavailable(message)) => {
                    emit(Out::close(
                        CloseCode::ServerRestart,
                        format!("thread host unavailable: {message}"),
                    ));
                    return Ok(());
                }
            }
        } else {
            refusal = Some(nack(
                seq,
                NackCode::Forbidden,
                format!("thread {thread_id} is not hosted by this machine"),
            ));
        }
    }
    core.borrow_mut()
        .complete_up(epoch, seq, Some(event_id), now_ms)?;
    if let Some(refusal) = refusal {
        emit(refusal);
    }
    Ok(())
}

/// The fields of a `command_result` frame.
#[derive(Clone, Copy)]
struct CommandResult<'a> {
    seq: u64,
    event_id: &'a str,
    idempotency_key: &'a str,
    ok: bool,
    code: &'a str,
    message: &'a str,
}

/// `command_result` (tunnel.md §3.6): a command the runner could not apply. A failed `prompt`
/// or `dispatch` fails its task: `RunStarted` + `RunError{error, code}` through the thread host
/// (the same shape the Thread DO uses for a task cancelled before it started).
async fn command_result<S, H>(
    core: &Core<S>,
    host: &H,
    result: &CommandResult<'_>,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let CommandResult {
        seq,
        event_id,
        idempotency_key,
        ok,
        code,
        message,
    } = *result;
    let Some(epoch) = up_preface(core, seq, emit) else {
        return Ok(());
    };
    if !ok && !core.borrow().event_seen(event_id, now_ms)? {
        let record = core.borrow().sent_command(idempotency_key)?;
        if let Some(record) = record {
            // The code only: the message can name paths on the machine.
            trace(
                core,
                host,
                "machine.command_refused",
                Some(&record.thread_id),
                json!({ "task_id": record.task_id, "kind": record.kind, "code": code }),
            )
            .await;
            // Dec 29: a runner that came back from older backups, or none, has no record of the
            // thread. The thread sends the message again, once, to a fresh session.
            if code == "unknown_thread"
                && matches!(record.kind.as_str(), "prompt" | "dispatch")
                && !record.task_id.is_empty()
            {
                match tell_session_lost(core, host, &record, now_ms).await {
                    Ok(true) => {
                        core.borrow_mut()
                            .complete_up(epoch, seq, Some(event_id), now_ms)?;
                        return Ok(());
                    }
                    Ok(false) => {}
                    Err(HostError::Unavailable(message)) => {
                        emit(Out::close(
                            CloseCode::ServerRestart,
                            format!("thread host unavailable: {message}"),
                        ));
                        return Ok(());
                    }
                    Err(_) => {}
                }
            }
            let reason = if code == "unknown_thread" {
                "The workspace lost its record of this task, so this message didn't run. Send it again to go on.".to_owned()
            } else {
                format!("{code}: {message}")
            };
            if let Err(HostError::Unavailable(message)) =
                fail_task(core, host, &record, code, &reason, now_ms).await
            {
                emit(Out::close(
                    CloseCode::ServerRestart,
                    format!("thread host unavailable: {message}"),
                ));
                return Ok(());
            }
        }
    }
    core.borrow_mut()
        .complete_up(epoch, seq, Some(event_id), now_ms)?;
    Ok(())
}

/// Tells the thread that its runner has no session for it (`session_lost`), so the thread sends
/// the refused message again itself. `false` when the thread would not take it.
async fn tell_session_lost<S, H>(
    core: &Core<S>,
    host: &H,
    record: &ForwardedRecord,
    now_ms: u64,
) -> Result<bool, HostError>
where
    S: MachineStore,
    H: ThreadHost,
{
    let _ = core;
    let mut value = serde_json::Map::new();
    value.insert("task_id".to_owned(), json!(record.task_id));
    let envelope = Envelope::new(
        record.thread_id.clone(),
        None,
        None,
        format_timestamp(now_ms),
        protocol::turn_event::Custom {
            name: protocol::turn_event::Custom::SESSION_LOST.to_owned(),
            value,
        },
    );
    let value = serde_json::to_value(&envelope).unwrap_or(Value::Null);
    match host
        .append(record.host, &record.thread_id, None, &value)
        .await
    {
        Ok(()) => Ok(true),
        Err(HostError::Rejected { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Ends the task of a `prompt` / `dispatch` command that never ran. A `RunError` is only valid
/// inside a run (turn-event.md §5), so the task gets a run that starts and errors at once.
/// `approval` and `cancel` have no task to fail; a `steer` says that the message still waits.
async fn fail_task<S, H>(
    core: &Core<S>,
    host: &H,
    record: &ForwardedRecord,
    code: &str,
    message: &str,
    now_ms: u64,
) -> Result<(), HostError>
where
    S: MachineStore,
    H: ThreadHost,
{
    let ts = format_timestamp(now_ms);
    if record.kind == "steer" {
        // The task goes on; the message it did not take waits for its turn (threads::steer).
        let value = json!({
            "task_id": record.task_id,
            "command": record.idempotency_key,
            "code": code,
        });
        let refused = Envelope::new(
            record.thread_id.clone(),
            None,
            None,
            ts,
            Custom {
                name: Custom::STEER_REFUSED.to_owned(),
                value: value.as_object().cloned().unwrap_or_default(),
            },
        );
        let value = serde_json::to_value(&refused).unwrap_or(Value::Null);
        let said = host
            .append(record.host, &record.thread_id, None, &value)
            .await;
        return match said {
            Err(error @ HostError::Unavailable(_)) => Err(error),
            Ok(()) | Err(HostError::Rejected { .. }) => Ok(()),
        };
    }
    if !matches!(record.kind.as_str(), "prompt" | "dispatch") || record.task_id.is_empty() {
        return Ok(());
    }
    let machine_id = core.borrow().machine_id().to_owned();
    let run_id = format!("run_failed_{}", record.task_id);
    let started = Envelope::new(
        record.thread_id.clone(),
        Some(record.task_id.clone()),
        Some(run_id.clone()),
        ts.clone(),
        RunStarted {
            reason: RunReason::Prompt,
            parent_run_id: None,
            agent_id: None,
            machine_id: Some(machine_id),
        },
    );
    let errored = Envelope::new(
        record.thread_id.clone(),
        Some(record.task_id.clone()),
        Some(run_id),
        ts,
        RunError {
            reason: RunErrorReason::Error,
            code: Some(code.to_owned()),
            message: message.to_owned(),
        },
    );
    for envelope in [started, errored] {
        let value = serde_json::to_value(&envelope).unwrap_or(Value::Null);
        match host
            .append(record.host, &record.thread_id, None, &value)
            .await
        {
            Ok(()) => {}
            // The thread cannot take it (task already ended, no such run state): nothing to do.
            Err(HostError::Rejected { .. }) => return Ok(()),
            Err(error @ HostError::Unavailable(_)) => return Err(error),
        }
    }
    Ok(())
}

/// Emits the frames of an [`Effects`], then does its cross-object work.
async fn apply<S, H>(
    core: &Core<S>,
    host: &H,
    fx: Effects,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let sent: Vec<(u64, String, String, &'static str)> = fx
        .out
        .iter()
        .filter_map(|out| match out {
            Out::Send(frame) => match frame.as_ref() {
                Frame::Command { seq, command, .. } => {
                    let kind = super::core::command_kind(command);
                    matches!(kind, "prompt" | "dispatch").then(|| {
                        (
                            *seq,
                            super::core::command_thread(command).to_owned(),
                            super::core::command_task(command),
                            kind,
                        )
                    })
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    for out in fx.out {
        emit(out);
    }
    for (seq, thread_id, task_id, kind) in sent {
        trace(
            core,
            host,
            "machine.command_sent",
            Some(&thread_id),
            json!({ "task_id": task_id, "kind": kind, "seq": seq }),
        )
        .await;
    }
    if let Some(change) = fx.presence {
        publish_presence(core, host, &change, now_ms).await?;
    }
    for acks in fx.acks {
        trace(
            core,
            host,
            "machine.commands_acked",
            Some(&acks.thread_id),
            json!({ "count": acks.source_ids.len() }),
        )
        .await;
        ack_at_host(host, &acks).await;
    }
    for row in fx.expired {
        fail_row(
            core,
            host,
            &row,
            "expired",
            "the command waited 7 days for its machine and expired",
            now_ms,
        )
        .await;
    }
    if let Some((reason, rows)) = fx.unwoken {
        for row in rows {
            fail_row(core, host, &row, "wake_failed", &reason, now_ms).await;
        }
    }
    Ok(())
}

/// The workspace of this sandbox machine could not be woken (Dec 30): the tasks that wait for
/// its runner end with `reason` (`MachineCore::fail_unwoken`). A runner that came back in the
/// meantime changes nothing.
pub async fn wake_failed<S, H>(
    core: &Core<S>,
    host: &H,
    reason: &str,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let fx = core.borrow_mut().fail_unwoken(reason, now_ms)?;
    apply(core, host, fx, now_ms, emit).await
}

/// Fails the task of a command that left the queue undelivered.
async fn fail_row<S, H>(
    core: &Core<S>,
    host: &H,
    row: &OutboxRow,
    code: &str,
    message: &str,
    now_ms: u64,
) where
    S: MachineStore,
    H: ThreadHost,
{
    let record = ForwardedRecord {
        thread_id: row.thread_id.clone(),
        source_id: row.source_id.clone(),
        host: row.host,
        idempotency_key: row.idempotency_key.clone(),
        kind: super::core::command_kind(&row.command).to_owned(),
        task_id: super::core::command_task(&row.command),
        state: super::store::ForwardState::Expired,
        updated_ms: now_ms,
    };
    let _ = fail_task(core, host, &record, code, message, now_ms).await;
}

async fn ack_at_host<H: ThreadHost>(host: &H, acks: &ThreadAcks) {
    // A failed ack leaves the command listed at the Thread DO; the next push or reconnect
    // reports it again (`push` re-acks what the runner already holds).
    let _ = host
        .ack_commands(acks.host, &acks.thread_id, &acks.source_ids)
        .await;
}

/// Publishes a presence change: D1 first, then a thread-scoped `Presence` TurnEvent into every
/// thread this machine hosts.
/// Tells each hosted thread that its machine started a new runner process
/// (`Custom{runner_restarted}`), so each ends what the old process lost
/// (`ThreadCore::end_lost_on_restart`). Best effort, like presence.
async fn tell_restarted<S, H>(core: &Core<S>, host: &H, now_ms: u64) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let (machine_id, threads) = {
        let core = core.borrow();
        (core.machine_id().to_owned(), core.hosted_threads()?)
    };
    for (thread_id, kind) in threads {
        let envelope = Envelope::new(
            thread_id.clone(),
            None,
            None,
            format_timestamp(now_ms),
            protocol::turn_event::Custom {
                name: protocol::turn_event::Custom::RUNNER_RESTARTED.to_owned(),
                value: json!({ "machine_id": machine_id })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            },
        );
        if let Ok(value) = serde_json::to_value(&envelope) {
            let _ = host.append(kind, &thread_id, None, &value).await;
        }
    }
    trace(core, host, "machine.runner_restarted", None, json!({})).await;
    Ok(())
}

pub async fn publish_presence<S, H>(
    core: &Core<S>,
    host: &H,
    change: &PresenceChange,
    now_ms: u64,
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let (machine_id, threads) = {
        let core = core.borrow();
        (core.machine_id().to_owned(), core.hosted_threads()?)
    };
    host.record_presence(&machine_id, change, now_ms).await;
    for (thread_id, kind) in threads {
        let envelope = Envelope::new(
            thread_id.clone(),
            None,
            None,
            format_timestamp(now_ms),
            Presence {
                machine_id: machine_id.clone(),
                state: change.state,
                since: change.since.clone(),
            },
        );
        if let Ok(value) = serde_json::to_value(&envelope) {
            // Best effort: one unreachable thread must not hold up the others.
            let _ = host.append(kind, &thread_id, None, &value).await;
        }
    }
    Ok(())
}

/// After `welcome`: pulls the unacked commands of every hosted Thread DO, so a push that was
/// lost while this object was away is not (§5 "delivered in order after welcome").
async fn reconcile_all<S, H>(
    core: &Core<S>,
    host: &H,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let threads = core.borrow().hosted_threads()?;
    for (thread_id, kind) in threads {
        let Ok(commands) = host.list_commands(kind, &thread_id).await else {
            continue;
        };
        if commands.is_empty() {
            continue;
        }
        // Additive only: a command pushed while the list was in flight must not be withdrawn.
        let result = core.borrow_mut().push(
            PushBody {
                thread_id: thread_id.clone(),
                host: kind,
                snapshot: false,
                commands,
            },
            now_ms,
        )?;
        if let Ok(fx) = result {
            apply(core, host, fx, now_ms, emit).await?;
        }
    }
    Ok(())
}

/// A thread host pushed commands (Thread DO after it queued one).
pub async fn push_commands<S, H>(
    core: &Core<S>,
    host: &H,
    body: PushBody,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<Result<(), PushError>>
where
    S: MachineStore,
    H: ThreadHost,
{
    let result = core.borrow_mut().push(body, now_ms)?;
    match result {
        Ok(fx) => {
            apply(core, host, fx, now_ms, emit).await?;
            Ok(Ok(()))
        }
        Err(error) => Ok(Err(error)),
    }
}

/// A socket closed. Publishes the presence change if this was the current connection.
pub async fn connection_closed<S, H>(
    core: &Core<S>,
    host: &H,
    conn: u64,
    heartbeat_timeout: bool,
    now_ms: u64,
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let change = core
        .borrow_mut()
        .connection_closed(conn, heartbeat_timeout, now_ms)?;
    if let Some(change) = change {
        publish_presence(core, host, &change, now_ms).await?;
    }
    Ok(())
}

/// The scheduled sweep (M2B-002a, the Machine DO's alarm): fails and drops 7-day-old queued
/// commands and prunes old dedupe records, then does the cross-object work (acks, the
/// `RunError{expired}` of a prompt or dispatch).
pub async fn sweep<S, H>(
    core: &Core<S>,
    host: &H,
    now_ms: u64,
    emit: &mut impl FnMut(Out),
) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let fx = core.borrow_mut().sweep(now_ms)?;
    apply(core, host, fx, now_ms, emit).await
}

/// The machine was revoked: persist it and publish `offline`. The caller closes the socket.
pub async fn revoke<S, H>(core: &Core<S>, host: &H, now_ms: u64) -> StoreResult<()>
where
    S: MachineStore,
    H: ThreadHost,
{
    let change = core.borrow_mut().revoke(now_ms)?;
    if let Some(change) = change {
        publish_presence(core, host, &change, now_ms).await?;
    }
    Ok(())
}

/// A command the Thread DO listed, as the core takes it.
pub fn push_command_from_json(value: &Value) -> Option<PushCommand> {
    let source_id = match value.get("id")? {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    Some(PushCommand {
        source_id,
        idempotency_key: value.get("idempotency_key")?.as_str()?.to_owned(),
        issued_at: value.get("issued_at")?.as_str()?.to_owned(),
        command: serde_json::from_value::<Command>(value.get("command")?.clone()).ok()?,
    })
}
