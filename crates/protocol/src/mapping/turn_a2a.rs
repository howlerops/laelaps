//! TurnEvent → A2A stream events (M1A-005b; plan §1.1 "A2A adapter" column, out direction).
//!
//! [`TurnA2a`] follows one task's envelopes in log order and answers the A2A
//! [`StreamResponse`] items that `SendStreamingMessage` and `SubscribeToTask` send after their
//! leading `Task`. It is pure: no I/O, no clock.
//!
//! The conventions (also in `docs/specs/a2a-ext.md`):
//!
//! - Every item carries `metadata["ext/seq"]`: the envelope's thread `seq`, so a client that
//!   reconnects can drop what it already has (and M2-005 dedups on `(taskId, ext/seq)`).
//! - Details A2A has no field for travel as a `DataPart` whose `metadata["ext/kind"]` names
//!   them (`reasoning`, `tool`, `plan`, `policy`, `approval`, `form`, `auth`,
//!   `interrupt.resolved`, `session-config`, `subagent`, `flow`). Its `data` is the TurnEvent
//!   `event` object verbatim (snake_case, with `type`), except `reasoning`, which is
//!   `{message_id, text}`. Such messages list [`EXT_TURN_EVENT`] in `extensions`.
//!
//! | TurnEvent                              | A2A                                                                    |
//! | -------------------------------------- | ---------------------------------------------------------------------- |
//! | `UserMessage`                          | nothing (it is in the leading `Task`'s history)                        |
//! | `RunStarted`                           | status `WORKING`                                                       |
//! | `TextMessage{Start,Content,End}`       | at `End`, a status `WORKING` message of one `TextPart` (its message id) |
//! | `Reasoning*`                           | at `End`, a status `DataPart` `reasoning`                              |
//! | `ToolCall{Start,Args,Result,End}`      | a status `DataPart` `tool` each                                        |
//! | `Activity{diff}`                       | artifact `<toolCallId>:<path>` (`<activityId>` without a tool call): a unified diff (`text/x-diff`, `ext/kind` `tool.diff`) in parts of at most [`DIFF_CHUNK_LINES`] lines, with `append`/`lastChunk` |
//! | `Activity{plan}` / `{policy}`          | a status `DataPart` `plan` / `policy`                                  |
//! | `Activity{terminal}`                   | artifact `<activityId>` (`text/plain`, `ext/kind` `terminal`): snapshot replaces, append appends, `lastChunk` once it has `exit` |
//! | `Interrupt{approval\|form}`            | status `INPUT_REQUIRED`: the title (`TextPart`) + `DataPart` `approval` / `form` |
//! | `Interrupt{auth}`                      | status `AUTH_REQUIRED` + `DataPart` `auth`                             |
//! | `InterruptResolved`                    | a status `DataPart` `interrupt.resolved` (`WORKING` once none is open) |
//! | `StateSnapshot/Delta{session}`         | a status `DataPart` `session-config` (thread-scoped ones too, while the task runs) |
//! | `StateSnapshot/Delta{usage}`           | a status update with `metadata["ext/usage"]` = the event               |
//! | `Subagent{Started,Finished,Error}`     | a status `DataPart` `subagent`; the child task in `referenceTaskIds`   |
//! | `Step{Started,Finished}`               | a status `DataPart` `flow`                                             |
//! | `Checkpoint`                           | artifact `<checkpointId>`: one `DataPart` `checkpoint`, `lastChunk`    |
//! | `RunFinished{success}`                 | status `COMPLETED` (message: the last assistant message)               |
//! | `RunFinished{interrupt}`               | status `INPUT_REQUIRED` / `AUTH_REQUIRED` again; the stream ends       |
//! | `RunError{cancelled\|error}`           | status `CANCELED` / `FAILED` (message: the error)                      |
//! | `Presence`, `Raw`, other scopes        | nothing                                                                |
//!
//! A stream ends ([`TurnA2a::ended`]) at a final state or when a run pauses on interrupts; an
//! answer to an interrupt or a resumed run opens it again.

mod diff;

pub use diff::unified_diff;

use serde_json::{Map, Value, json};

use crate::a2a::{
    Artifact, Message, Metadata, Part, Role, StreamResponse, TaskArtifactUpdateEvent, TaskState,
    TaskStatus, TaskStatusUpdateEvent,
};
use crate::turn_event::{
    Activity, ActivityMode, ActivityType, DiffContent, Envelope, Event, InterruptKind,
    RunErrorReason, RunOutcome, StateScope, TerminalContent,
};

/// The extension every `ext/kind` part belongs to (`docs/specs/a2a-ext.md`).
pub const EXT_TURN_EVENT: &str =
    "https://github.com/howlerops/sprite-machine/a2a/ext/turn-event/v1";
/// Metadata key: the envelope's thread `seq`.
pub const SEQ_KEY: &str = "ext/seq";
/// Part / artifact metadata key: what an extension part holds.
pub const KIND_KEY: &str = "ext/kind";
/// Status metadata key of a usage event.
pub const USAGE_KEY: &str = "ext/usage";
/// The most diff lines in one artifact part.
pub const DIFF_CHUNK_LINES: usize = 2000;
/// Media type of a diff part.
pub const DIFF_MEDIA_TYPE: &str = "text/x-diff";

/// One task's TurnEvents as A2A stream items.
#[derive(Debug, Clone)]
pub struct TurnA2a {
    task_id: String,
    context_id: String,
    state: TaskState,
    /// Assistant and reasoning messages being written: (message_id, reasoning, text).
    open_text: Vec<(String, bool, String)>,
    /// The last finished assistant message (the `COMPLETED` status message).
    last_agent: Option<Message>,
    /// Open interrupts, oldest first.
    interrupts: Vec<(String, InterruptKind)>,
    /// Chunked diffs being gathered: (activity_id, old_text, new_text, new file).
    diffs: Vec<(String, String, String, bool)>,
    ended: bool,
}

impl TurnA2a {
    pub fn new(task_id: impl Into<String>, context_id: impl Into<String>) -> Self {
        Self {
            task_id: task_id.into(),
            context_id: context_id.into(),
            state: TaskState::Submitted,
            open_text: Vec::new(),
            last_agent: None,
            interrupts: Vec::new(),
            diffs: Vec::new(),
            ended: false,
        }
    }

    /// The task's state after the envelopes so far.
    pub fn state(&self) -> TaskState {
        self.state
    }

    /// `true` once the task reached a final state or its run paused on interrupts.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Maps one envelope; another task's envelope maps to nothing.
    pub fn push(&mut self, envelope: &Envelope) -> Vec<StreamResponse> {
        let ours = envelope.task_id.as_deref() == Some(self.task_id.as_str());
        // Session and usage state are thread-scoped; while this task runs they are its own.
        let thread_state = envelope.task_id.is_none()
            && self.state != TaskState::Submitted
            && !self.ended
            && matches!(
                &envelope.event,
                Event::StateSnapshot(crate::turn_event::StateSnapshot {
                    scope: StateScope::Session | StateScope::Usage,
                    ..
                }) | Event::StateDelta(crate::turn_event::StateDelta {
                    scope: StateScope::Session | StateScope::Usage,
                    ..
                })
            );
        if !ours && !thread_state {
            return Vec::new();
        }
        let seq = envelope.seq;
        let ts = envelope.ts.as_str();
        // A resumed run reopens a paused stream; a final task stays final.
        if self.state.is_terminal() {
            return Vec::new();
        }
        let event_json = || serde_json::to_value(&envelope.event).unwrap_or(Value::Null);
        match &envelope.event {
            Event::RunStarted(_) => {
                self.ended = false;
                self.state = TaskState::Working;
                vec![self.status(seq, ts, None, None)]
            }
            Event::TextMessageStart(start) => {
                self.open_text
                    .push((start.message_id.clone(), false, String::new()));
                Vec::new()
            }
            Event::ReasoningMessageStart(start) => {
                self.open_text
                    .push((start.message_id.clone(), true, String::new()));
                Vec::new()
            }
            Event::TextMessageContent(chunk) => {
                self.append_text(&chunk.message_id, &chunk.delta);
                Vec::new()
            }
            Event::ReasoningMessageContent(chunk) => {
                self.append_text(&chunk.message_id, &chunk.delta);
                Vec::new()
            }
            Event::TextMessageEnd(end) => match self.take_text(&end.message_id) {
                Some(text) if !text.is_empty() => {
                    let message = self.message(&end.message_id, vec![Part::text(text)], false);
                    self.last_agent = Some(message.clone());
                    vec![self.status(seq, ts, Some(message), None)]
                }
                _ => Vec::new(),
            },
            Event::ReasoningMessageEnd(end) => match self.take_text(&end.message_id) {
                Some(text) if !text.is_empty() => {
                    let data = json!({ "message_id": end.message_id, "text": text });
                    vec![self.ext_status(seq, ts, "reasoning", data, Vec::new())]
                }
                _ => Vec::new(),
            },
            Event::ToolCallStart(_)
            | Event::ToolCallArgs(_)
            | Event::ToolCallResult(_)
            | Event::ToolCallEnd(_) => {
                vec![self.ext_status(seq, ts, "tool", event_json(), Vec::new())]
            }
            Event::Activity(activity) => self.activity(seq, ts, activity, event_json()),
            Event::Interrupt(interrupt) => {
                let kind = match interrupt.kind {
                    InterruptKind::Approval => "approval",
                    InterruptKind::Form => "form",
                    InterruptKind::Auth => "auth",
                };
                self.interrupts
                    .push((interrupt.interrupt_id.clone(), interrupt.kind));
                self.state = interrupted(interrupt.kind);
                let mut title = interrupt.title.clone();
                if let Some(message) = interrupt.message.as_deref().filter(|m| !m.is_empty()) {
                    title.push_str(": ");
                    title.push_str(message);
                }
                let parts = vec![Part::text(title), ext_part(kind, event_json())];
                let message = self.message(&format!("{}:{seq}", self.task_id), parts, true);
                vec![self.status(seq, ts, Some(message), None)]
            }
            Event::InterruptResolved(resolved) => {
                // An answered interrupt reopens a paused stream.
                self.ended = false;
                self.interrupts
                    .retain(|(id, _)| *id != resolved.interrupt_id);
                self.state = match self.interrupts.last() {
                    Some((_, kind)) => interrupted(*kind),
                    None => TaskState::Working,
                };
                vec![self.ext_status(seq, ts, "interrupt.resolved", event_json(), Vec::new())]
            }
            Event::StateSnapshot(snapshot) => {
                self.state_event(seq, ts, snapshot.scope, event_json())
            }
            Event::StateDelta(delta) => self.state_event(seq, ts, delta.scope, event_json()),
            Event::SubagentStarted(started) => {
                let refs = started.child_task_id.iter().cloned().collect();
                vec![self.ext_status(seq, ts, "subagent", event_json(), refs)]
            }
            Event::SubagentFinished(_) | Event::SubagentError(_) => {
                vec![self.ext_status(seq, ts, "subagent", event_json(), Vec::new())]
            }
            Event::StepStarted(_) | Event::StepFinished(_) => {
                vec![self.ext_status(seq, ts, "flow", event_json(), Vec::new())]
            }
            Event::Checkpoint(checkpoint) => {
                let mut metadata = Metadata::new();
                metadata.insert(KIND_KEY.to_owned(), json!("checkpoint"));
                let artifact = Artifact {
                    artifact_id: checkpoint.checkpoint_id.clone(),
                    name: checkpoint.label.clone(),
                    description: None,
                    parts: vec![ext_part("checkpoint", event_json())],
                    metadata: Some(metadata),
                    extensions: vec![EXT_TURN_EVENT.to_owned()],
                };
                vec![self.artifact(seq, artifact, false, true)]
            }
            Event::RunFinished(finished) => match &finished.outcome {
                RunOutcome::Success { .. } => {
                    self.state = TaskState::Completed;
                    self.ended = true;
                    let message = self.last_agent.clone();
                    vec![self.status(seq, ts, message, None)]
                }
                RunOutcome::Interrupt { .. } => {
                    if let Some((_, kind)) = self.interrupts.last() {
                        self.state = interrupted(*kind);
                    }
                    self.ended = true;
                    vec![self.status(seq, ts, None, None)]
                }
            },
            Event::RunError(error) => {
                self.state = match error.reason {
                    RunErrorReason::Cancelled => TaskState::Canceled,
                    RunErrorReason::Error => TaskState::Failed,
                };
                self.ended = true;
                let message = (!error.message.is_empty()).then(|| {
                    self.message(
                        &format!("{}:status", self.task_id),
                        vec![Part::text(error.message.clone())],
                        false,
                    )
                });
                vec![self.status(seq, ts, message, None)]
            }
            Event::UserMessage(_)
            | Event::Presence(_)
            | Event::Raw(_)
            | Event::Custom(_)
            | Event::Unknown => Vec::new(),
        }
    }

    fn append_text(&mut self, message_id: &str, delta: &str) {
        if let Some((_, _, text)) = self
            .open_text
            .iter_mut()
            .find(|(id, _, _)| id == message_id)
        {
            text.push_str(delta);
        }
    }

    fn take_text(&mut self, message_id: &str) -> Option<String> {
        let at = self
            .open_text
            .iter()
            .position(|(id, _, _)| id == message_id)?;
        Some(self.open_text.remove(at).2)
    }

    fn activity(
        &mut self,
        seq: u64,
        ts: &str,
        activity: &Activity,
        event: Value,
    ) -> Vec<StreamResponse> {
        match activity.activity_type {
            ActivityType::Plan => vec![self.ext_status(seq, ts, "plan", event, Vec::new())],
            ActivityType::Policy => vec![self.ext_status(seq, ts, "policy", event, Vec::new())],
            ActivityType::Diff => match activity.content_as::<DiffContent>() {
                Some(Ok(diff)) if activity.mode != ActivityMode::Patch => {
                    self.diff(seq, &activity.activity_id, activity.mode, diff)
                }
                // A patch or a diff we cannot read: the event as data.
                _ => vec![self.ext_status(seq, ts, "tool.diff", event, Vec::new())],
            },
            ActivityType::Terminal => match activity.content_as::<TerminalContent>() {
                Some(Ok(terminal)) if activity.mode != ActivityMode::Patch => {
                    vec![self.terminal(seq, &activity.activity_id, activity.mode, terminal)]
                }
                _ => vec![self.ext_status(seq, ts, "terminal", event, Vec::new())],
            },
        }
    }

    fn diff(
        &mut self,
        seq: u64,
        activity_id: &str,
        mode: ActivityMode,
        diff: DiffContent,
    ) -> Vec<StreamResponse> {
        let at = self.diffs.iter().position(|(id, ..)| id == activity_id);
        let first_chunk = diff.chunk.is_none_or(|chunk| chunk.index == 0);
        let (old, new, new_file) = match at {
            Some(at) if mode == ActivityMode::Append && !first_chunk => {
                let (_, mut old, mut new, new_file) = self.diffs.remove(at);
                old.push_str(diff.old_text.as_deref().unwrap_or_default());
                new.push_str(&diff.new_text);
                (old, new, new_file)
            }
            _ => {
                if let Some(at) = at {
                    self.diffs.remove(at);
                }
                let new_file = diff.old_text.is_none();
                (diff.old_text.unwrap_or_default(), diff.new_text, new_file)
            }
        };
        if diff.chunk.is_some_and(|chunk| !chunk.last) {
            self.diffs
                .push((activity_id.to_owned(), old, new, new_file));
            return Vec::new();
        }
        let text = unified_diff(&diff.path, (!new_file).then_some(old.as_str()), &new);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let chunks: Vec<String> = lines
            .chunks(DIFF_CHUNK_LINES)
            .map(|chunk| chunk.concat())
            .collect();
        let count = chunks.len().max(1);
        let chunks = if chunks.is_empty() {
            vec![String::new()]
        } else {
            chunks
        };
        chunks
            .into_iter()
            .enumerate()
            .map(|(index, chunk)| {
                let mut part = Part::text(chunk);
                part.media_type = Some(DIFF_MEDIA_TYPE.to_owned());
                let metadata = (index == 0).then(|| {
                    let mut metadata = Metadata::new();
                    metadata.insert(KIND_KEY.to_owned(), json!("tool.diff"));
                    metadata.insert("path".to_owned(), json!(diff.path));
                    if let Some(id) = &diff.tool_call_id {
                        metadata.insert("tool_call_id".to_owned(), json!(id));
                    }
                    metadata.insert("new_file".to_owned(), json!(new_file));
                    metadata
                });
                let artifact = Artifact {
                    artifact_id: diff.tool_call_id.as_ref().map_or_else(
                        || activity_id.to_owned(),
                        |id| format!("{id}:{}", diff.path),
                    ),
                    name: Some(diff.path.clone()),
                    description: None,
                    parts: vec![part],
                    metadata,
                    extensions: vec![EXT_TURN_EVENT.to_owned()],
                };
                self.artifact(seq, artifact, index > 0, index + 1 == count)
            })
            .collect()
    }

    fn terminal(
        &self,
        seq: u64,
        activity_id: &str,
        mode: ActivityMode,
        terminal: TerminalContent,
    ) -> StreamResponse {
        let mut part = Part::text(terminal.output.clone().unwrap_or_default());
        part.media_type = Some("text/plain".to_owned());
        let append = mode == ActivityMode::Append;
        let metadata = (!append).then(|| {
            let mut metadata = Metadata::new();
            metadata.insert(KIND_KEY.to_owned(), json!("terminal"));
            let mut content = serde_json::to_value(&terminal)
                .ok()
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default();
            content.remove("output");
            for (key, value) in content {
                metadata.insert(key, value);
            }
            metadata
        });
        let last = !append && terminal.exit.is_some();
        let artifact = Artifact {
            artifact_id: activity_id.to_owned(),
            name: terminal.command.clone().filter(|_| !append),
            description: None,
            parts: vec![part],
            metadata,
            extensions: vec![EXT_TURN_EVENT.to_owned()],
        };
        self.artifact(seq, artifact, append, last)
    }

    fn state_event(
        &self,
        seq: u64,
        ts: &str,
        scope: StateScope,
        event: Value,
    ) -> Vec<StreamResponse> {
        match scope {
            StateScope::Session => {
                vec![self.ext_status(seq, ts, "session-config", event, Vec::new())]
            }
            StateScope::Usage => {
                let mut extra = Metadata::new();
                extra.insert(USAGE_KEY.to_owned(), event);
                vec![self.status(seq, ts, None, Some(extra))]
            }
            StateScope::Thread | StateScope::Flow => Vec::new(),
        }
    }

    fn message(&self, message_id: &str, parts: Vec<Part>, ext: bool) -> Message {
        Message {
            message_id: message_id.to_owned(),
            context_id: Some(self.context_id.clone()),
            task_id: Some(self.task_id.clone()),
            role: Role::Agent,
            parts,
            metadata: None,
            extensions: if ext {
                vec![EXT_TURN_EVENT.to_owned()]
            } else {
                Vec::new()
            },
            reference_task_ids: Vec::new(),
        }
    }

    fn ext_status(
        &self,
        seq: u64,
        ts: &str,
        kind: &str,
        data: Value,
        reference_task_ids: Vec<String>,
    ) -> StreamResponse {
        let mut message = self.message(
            &format!("{}:{seq}", self.task_id),
            vec![ext_part(kind, data)],
            true,
        );
        message.reference_task_ids = reference_task_ids;
        self.status(seq, ts, Some(message), None)
    }

    fn status(
        &self,
        seq: u64,
        ts: &str,
        message: Option<Message>,
        extra: Option<Metadata>,
    ) -> StreamResponse {
        let mut metadata = extra.unwrap_or_default();
        metadata.insert(SEQ_KEY.to_owned(), json!(seq));
        StreamResponse::StatusUpdate(TaskStatusUpdateEvent {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
            status: TaskStatus {
                state: self.state,
                message,
                timestamp: Some(ts.to_owned()),
            },
            metadata: Some(metadata),
        })
    }

    fn artifact(&self, seq: u64, artifact: Artifact, append: bool, last: bool) -> StreamResponse {
        let mut metadata = Map::new();
        metadata.insert(SEQ_KEY.to_owned(), json!(seq));
        StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent {
            task_id: self.task_id.clone(),
            context_id: self.context_id.clone(),
            artifact,
            append: Some(append),
            last_chunk: Some(last),
            metadata: Some(metadata),
        })
    }
}

fn interrupted(kind: InterruptKind) -> TaskState {
    match kind {
        InterruptKind::Auth => TaskState::AuthRequired,
        InterruptKind::Approval | InterruptKind::Form => TaskState::InputRequired,
    }
}

fn ext_part(kind: &str, data: Value) -> Part {
    let mut part = Part::data(data);
    let mut metadata = Metadata::new();
    metadata.insert(KIND_KEY.to_owned(), json!(kind));
    part.metadata = Some(metadata);
    part
}
