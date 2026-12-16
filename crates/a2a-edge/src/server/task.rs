//! A Thread DO task as an A2A `Task` (what `GetTask` answers, M1A-005a).
//!
//! The task id is the TurnEvent `task_id`; the context id is the `thread_id` (turn-event.md
//! §1.2). State comes from the task's lifecycle events:
//!
//! | TurnEvents so far                                    | A2A state        |
//! | ---------------------------------------------------- | ---------------- |
//! | none, or only `UserMessage`                          | `SUBMITTED`      |
//! | `RunStarted`, `InterruptResolved`                    | `WORKING`        |
//! | an open `Interrupt{approval\|form}`                  | `INPUT_REQUIRED` |
//! | an open `Interrupt{auth}`                            | `AUTH_REQUIRED`  |
//! | `RunFinished{success}`                               | `COMPLETED`      |
//! | `RunError{cancelled}`                                | `CANCELED`       |
//! | `RunError{error}`                                    | `FAILED`         |
//!
//! History is the prompt (`ROLE_USER`) and each assistant text message (`ROLE_AGENT`), in log
//! order. A finished task's status message is its last assistant message; a failed one's is the
//! error text; an interrupted one's is the interrupt's title and message. Reasoning, tools and
//! activity are left to the streaming mapping (M1A-005b).

use protocol::a2a::{Message, Part, Role, Task, TaskState, TaskStatus};
use protocol::tunnel::ContentPart;
use protocol::turn_event::{Envelope, Event, InterruptKind, RunErrorReason, RunOutcome};

/// The A2A parts of a TurnEvent prompt.
pub fn parts_of(parts: &[ContentPart]) -> Vec<Part> {
    parts
        .iter()
        .map(|part| match part {
            ContentPart::Text { text } => Part::text(text.clone()),
            ContentPart::File {
                name,
                mime_type,
                url,
                ..
            } => Part {
                filename: Some(name.clone()),
                ..Part::url(url.clone(), mime_type.clone())
            },
        })
        .collect()
}

fn agent_message(task_id: &str, context_id: &str, message_id: &str, text: &str) -> Message {
    Message {
        message_id: message_id.to_owned(),
        context_id: Some(context_id.to_owned()),
        task_id: Some(task_id.to_owned()),
        role: Role::Agent,
        parts: vec![Part::text(text.to_owned())],
        metadata: None,
        extensions: Vec::new(),
        reference_task_ids: Vec::new(),
    }
}

/// Projects the task's envelopes (any order of the thread's log; only `task_id`'s count).
///
/// `reference_task_ids` go on the prompt (the earlier tasks of the context the client named);
/// `history_length` keeps the last N messages (`0`: none; absent: all).
pub fn project(
    task_id: &str,
    context_id: &str,
    envelopes: &[Envelope],
    reference_task_ids: &[String],
    history_length: Option<i32>,
) -> Task {
    let mut state = TaskState::Submitted;
    let mut timestamp: Option<String> = None;
    let mut history: Vec<Message> = Vec::new();
    // Assistant messages being written: (message_id, text).
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut open: Vec<(String, InterruptKind, String)> = Vec::new();
    let mut error: Option<String> = None;
    let mut last_agent: Option<usize> = None;

    for envelope in envelopes
        .iter()
        .filter(|e| e.task_id.as_deref() == Some(task_id))
    {
        let mut moved = true;
        match &envelope.event {
            Event::UserMessage(prompt) => {
                history.push(Message {
                    message_id: prompt.message_id.clone(),
                    context_id: Some(context_id.to_owned()),
                    task_id: Some(task_id.to_owned()),
                    role: Role::User,
                    parts: parts_of(&prompt.parts),
                    metadata: None,
                    extensions: Vec::new(),
                    reference_task_ids: reference_task_ids.to_vec(),
                });
            }
            Event::RunStarted(_) => state = TaskState::Working,
            Event::TextMessageStart(start) => {
                texts.push((start.message_id.clone(), String::new()));
                moved = false;
            }
            Event::TextMessageContent(chunk) => {
                if let Some((_, text)) = texts.iter_mut().find(|(id, _)| *id == chunk.message_id) {
                    text.push_str(&chunk.delta);
                }
                moved = false;
            }
            Event::TextMessageEnd(end) => {
                if let Some(at) = texts.iter().position(|(id, _)| *id == end.message_id) {
                    let (id, text) = texts.remove(at);
                    history.push(agent_message(task_id, context_id, &id, &text));
                    last_agent = Some(history.len() - 1);
                }
                moved = false;
            }
            Event::Interrupt(interrupt) => {
                let mut text = interrupt.title.clone();
                if let Some(message) = interrupt.message.as_deref().filter(|m| !m.is_empty()) {
                    text.push_str(": ");
                    text.push_str(message);
                }
                open.push((interrupt.interrupt_id.clone(), interrupt.kind, text));
            }
            Event::InterruptResolved(resolved) => {
                open.retain(|(id, _, _)| *id != resolved.interrupt_id);
                if !state.is_terminal() {
                    state = TaskState::Working;
                }
            }
            Event::RunFinished(finished) => match finished.outcome {
                RunOutcome::Success { .. } => state = TaskState::Completed,
                // The open interrupts decide below.
                RunOutcome::Interrupt { .. } => {}
            },
            Event::RunError(run_error) => {
                state = match run_error.reason {
                    RunErrorReason::Cancelled => TaskState::Canceled,
                    RunErrorReason::Error => TaskState::Failed,
                };
                error = Some(run_error.message.clone());
            }
            _ => moved = false,
        }
        if moved {
            timestamp = Some(envelope.ts.clone());
        }
    }

    // Text still being written counts as history so far.
    for (id, text) in texts.into_iter().filter(|(_, text)| !text.is_empty()) {
        history.push(agent_message(task_id, context_id, &id, &text));
        last_agent = Some(history.len() - 1);
    }

    let interrupt = open.last().cloned();
    if !state.is_terminal()
        && let Some((_, kind, _)) = &interrupt
    {
        state = match kind {
            InterruptKind::Auth => TaskState::AuthRequired,
            InterruptKind::Approval | InterruptKind::Form => TaskState::InputRequired,
        };
    }
    let status_id = format!("{task_id}:status");
    let message = match state {
        TaskState::Completed => last_agent.map(|at| history[at].clone()),
        TaskState::Failed | TaskState::Canceled => error
            .filter(|e| !e.is_empty())
            .map(|e| agent_message(task_id, context_id, &status_id, &e)),
        TaskState::InputRequired | TaskState::AuthRequired => {
            interrupt.map(|(_, _, text)| agent_message(task_id, context_id, &status_id, &text))
        }
        _ => None,
    };

    if let Some(keep) = history_length.and_then(|n| usize::try_from(n).ok()) {
        let drop = history.len().saturating_sub(keep);
        history.drain(..drop);
    }

    Task {
        id: task_id.to_owned(),
        context_id: Some(context_id.to_owned()),
        status: TaskStatus {
            state,
            message,
            timestamp,
        },
        artifacts: Vec::new(),
        history,
        metadata: None,
    }
}
