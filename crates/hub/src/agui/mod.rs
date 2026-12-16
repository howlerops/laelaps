//! AG-UI over HTTP (M2-007b): the thread's event log as an AG-UI event stream, and AG-UI runs as
//! hub commands. The projection itself is `agui_edge::Projector` (M2-007); this module is the
//! runtime-free part the Thread DO wires to HTTP, so everything here runs natively in tests.
//!
//! | Route                                  | Role   | Same policy as                    |
//! | -------------------------------------- | ------ | --------------------------------- |
//! | `GET  /agui/threads/{id}/events`       | viewer | `GET /v1/threads/{id}/subscribe`  |
//! | `POST /agui/threads/{id}/runs`         | member | `POST /v1/threads/{id}/prompts`   |
//!
//! Both answer `text/event-stream`. Each frame is `id: <seq>` (the seq of the envelope that
//! produced it) and `data: <AG-UI event JSON>`. A client that reconnects with `Last-Event-ID`
//! (or `?after=`) gets every frame after that seq: the projector is primed from the start of
//! the task that holds `after`, so its open messages, tool calls and steps are the same as they
//! were for the first connection (the replay guarantee the agui-edge golden tests check).
//!
//! `POST .../runs` takes a `RunAgentInput`. With `resume` it answers the open interrupts (a
//! `resolved` item whose payload has `optionId` picks that option; any other payload is
//! submitted as form data; `cancelled` cancels). Otherwise the last `user` message becomes a
//! prompt for the task `tk_<runId>`. `runId` is the idempotency key, so a retried POST queues
//! nothing twice. (The `runId` of the streamed `RUN_STARTED` is the runner's, as for every
//! run of the thread.) The answer
//! streams the thread from the moment of the POST until the run of that task finishes, pauses
//! or fails.

use agui_edge::Projector;
use protocol::agui::{self, Message, ResumeStatus, RunAgentInput};
use protocol::tunnel::ContentPart;
use protocol::turn_event::{Envelope, Event, ResolvedOutcome, RunFinished, RunOutcome};
use serde_json::Value;

use crate::threads::{ApiError, PromptBody, ThreadCore, ThreadStore, valid_idempotency_key};

/// The content type of both routes.
pub const EVENT_STREAM: &str = "text/event-stream";

/// What a client waits before reconnecting, sent once at the start of a stream.
pub const RETRY_MS: u32 = 3000;

/// The `retry:` line that opens every stream.
pub fn preamble() -> String {
    format!("retry: {RETRY_MS}\n\n")
}

/// One SSE frame.
pub fn frame(seq: u64, event: &agui::Event) -> String {
    let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    format!("id: {seq}\ndata: {data}\n\n")
}

/// The frames one envelope produces.
pub fn frames(projector: &mut Projector, envelope: &Envelope) -> String {
    projector
        .push(envelope)
        .iter()
        .map(|event| frame(envelope.seq, event))
        .collect()
}

/// `true` when an envelope ends a task: after it a fresh projector equals a primed one.
fn ends_task(envelope: &Envelope) -> bool {
    matches!(
        &envelope.event,
        Event::RunError(_)
            | Event::RunFinished(RunFinished {
                outcome: RunOutcome::Success { .. }
            })
    )
}

/// `true` when an envelope ends the AG-UI run of `task_id`: it finished (also by pausing for an
/// interrupt) or failed. A `POST .../runs` stream closes after it.
pub fn ends_run_of(envelope: &Envelope, task_id: &str) -> bool {
    envelope.task_id.as_deref() == Some(task_id)
        && matches!(envelope.event, Event::RunFinished(_) | Event::RunError(_))
}

/// The cursor of a request: `Last-Event-ID` wins over `?after=`; neither means from the start.
pub fn cursor(last_event_id: Option<&str>, after: Option<&str>) -> Result<u64, ApiError> {
    match last_event_id.or(after) {
        None => Ok(0),
        Some(raw) => raw.trim().parse::<u64>().map_err(|_| {
            ApiError::invalid_request("Last-Event-ID and after must be a non-negative integer")
        }),
    }
}

/// A stream as of now: the projector after the last envelope sent, the text so far, and
/// whether the stream is over.
#[derive(Debug)]
pub struct Replay {
    pub projector: Projector,
    pub text: String,
    /// `true` when `until`'s run already ended: the text stops after its last frame.
    pub ended: bool,
}

/// The frames for everything stored after `after`, from a projector primed as of `after`. With
/// `until`, the frames stop after the envelope that ends the run of that task (a replayed
/// `POST .../runs` whose run is already over).
pub fn replay<S: ThreadStore>(
    core: &ThreadCore<S>,
    after: u64,
    until: Option<&str>,
) -> Result<Replay, ApiError> {
    core.ensure_live()?;
    let head = core.head_seq();
    let floor = core.event_floor()?;
    let after = after.min(head);
    let mut projector = Projector::new();
    if after > floor {
        let before = core.store().read_range(floor + 1, after)?;
        let start = before
            .iter()
            .rposition(ends_task)
            .map(|index| index + 1)
            .unwrap_or(0);
        projector.prime(&before[start..]);
    }
    let mut text = preamble();
    let mut ended = false;
    let from = after.max(floor) + 1;
    if head >= from {
        for envelope in core.store().read_range(from, head)? {
            text.push_str(&frames(&mut projector, &envelope));
            if until.is_some_and(|task| ends_run_of(&envelope, task)) {
                ended = true;
                break;
            }
        }
    }
    Ok(Replay {
        projector,
        text,
        ended,
    })
}

/// What a `POST .../runs` asks the hub to do.
#[derive(Debug, Clone, PartialEq)]
pub enum RunCommand {
    /// A new user message: a prompt.
    Prompt(PromptBody),
    /// Answers to open interrupts, `(interrupt_id, outcome)`.
    Resume(Vec<(String, ResolvedOutcome)>),
}

/// A parsed `RunAgentInput` for the thread `thread_id`, with its idempotency key.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    pub run_id: String,
    pub command: RunCommand,
}

/// Parses the body of `POST /agui/threads/{thread_id}/runs`.
pub fn parse_run(thread_id: &str, body: &Value) -> Result<RunRequest, ApiError> {
    let input: RunAgentInput = serde_json::from_value(body.clone())
        .map_err(|error| ApiError::invalid_request(format!("invalid RunAgentInput: {error}")))?;
    if input.thread_id != thread_id {
        return Err(ApiError::invalid_request(format!(
            "threadId {} does not match the path's thread {thread_id}",
            input.thread_id
        )));
    }
    if !valid_idempotency_key(&input.run_id) || input.run_id.len() > 120 {
        return Err(ApiError::invalid_request(
            "runId must be 1-120 characters of [A-Za-z0-9_:.-], not starting with local:",
        ));
    }
    let command = if input.resume.is_empty() {
        let mut prompt = prompt_of(&input.messages)?;
        prompt.task_id = Some(task_id_of_run(&input.run_id));
        RunCommand::Prompt(prompt)
    } else {
        RunCommand::Resume(
            input
                .resume
                .iter()
                .map(|item| {
                    (
                        item.interrupt_id.clone(),
                        outcome_of(item.status, item.payload.as_ref()),
                    )
                })
                .collect(),
        )
    };
    Ok(RunRequest {
        run_id: input.run_id,
        command,
    })
}

/// The hub task of a client run: `tk_<runId>`, so the client can name it (cancel, pending).
pub fn task_id_of_run(run_id: &str) -> String {
    format!("tk_{run_id}")
}

/// The idempotency key of the `index`-th write of a run (a resume answers one interrupt per
/// write).
pub fn write_key(run_id: &str, index: usize) -> String {
    if index == 0 {
        run_id.to_owned()
    } else {
        format!("{run_id}.{index}")
    }
}

fn outcome_of(status: ResumeStatus, payload: Option<&Value>) -> ResolvedOutcome {
    match status {
        ResumeStatus::Cancelled => ResolvedOutcome::Cancelled,
        ResumeStatus::Resolved => {
            let option = payload
                .and_then(|payload| payload.get("optionId"))
                .and_then(Value::as_str);
            match option {
                Some(option_id) => ResolvedOutcome::Selected {
                    option_id: option_id.to_owned(),
                },
                None => ResolvedOutcome::Submitted {
                    data: payload.cloned().unwrap_or(Value::Null),
                },
            }
        }
    }
}

/// The last message must be the user's; its text (a string, or `text` input parts) is the
/// prompt. Earlier messages are history the hub already has.
fn prompt_of(messages: &[Message]) -> Result<PromptBody, ApiError> {
    let Some(Message::User { id, content, .. }) = messages.last() else {
        return Err(ApiError::invalid_request(
            "a run without resume needs a user message last",
        ));
    };
    let parts: Vec<ContentPart> = match content {
        Value::String(text) => vec![ContentPart::Text { text: text.clone() }],
        Value::Array(items) => items
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .map(|text| ContentPart::Text {
                text: text.to_owned(),
            })
            .collect(),
        _ => Vec::new(),
    };
    if parts
        .iter()
        .all(|part| matches!(part, ContentPart::Text { text } if text.trim().is_empty()))
    {
        return Err(ApiError::invalid_request(
            "the user message has no text (only text parts are taken over AG-UI)",
        ));
    }
    Ok(PromptBody {
        task_id: None,
        message_id: Some(id.clone()),
        parts,
    })
}

/// The task of an interrupt, from the log since the retention floor (newest first).
pub fn task_of_interrupt<S: ThreadStore>(
    core: &ThreadCore<S>,
    interrupt_id: &str,
) -> Result<Option<String>, ApiError> {
    let head = core.head_seq();
    let floor = core.event_floor()?;
    if head <= floor {
        return Ok(None);
    }
    let log = core.store().read_range(floor + 1, head)?;
    Ok(log.iter().rev().find_map(|envelope| match &envelope.event {
        Event::Interrupt(interrupt) if interrupt.interrupt_id == interrupt_id => {
            envelope.task_id.clone()
        }
        _ => None,
    }))
}
