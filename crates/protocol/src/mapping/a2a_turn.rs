//! A2A stream events → TurnEvents (M2-005; plan §1.1 "A2A adapter" column, in direction).
//!
//! [`A2aTurn`] reads what an outside A2A agent streams for one task (`SendStreamingMessage`,
//! `SubscribeToTask`) and answers the TurnEvents to append to the hub task that stands for it.
//! It is the inverse of [`super::turn_a2a`] for our own conventions (`docs/specs/a2a-ext.md`)
//! and a best-effort reading of any other agent. It is pure: no I/O, no clock.
//!
//! - **Dedup.** An update with `metadata["ext/seq"]` is taken once per `(taskId, ext/seq)`; one
//!   without is taken once per its exact JSON (structural, best effort). A message is taken once
//!   per `messageId`, an artifact chunk once.
//! - **Reconcile.** A leading `Task` (the first item of every stream, also after a resubscribe)
//!   is compared with what was already taken: only what is new (the run starting or ending,
//!   agent messages and artifacts not seen) becomes events. It is never appended as it is.
//! - **Shape.** The output keeps the §5 ordering rules (`validate_sequence`): a run is started
//!   before anything in it, open tool calls, steps and subagents are closed before the run ends,
//!   and a pause for input resolves its interrupts before the run resumes.
//! - **Keys.** Every event has a key, `a2a.<task hash>.<item>.<n>`, for the Thread DO's
//!   exact-once append (`event_id`), so a retried append or a replayed item adds nothing.
//!
//! | A2A                                                    | TurnEvents                                                   |
//! | ------------------------------------------------------ | ------------------------------------------------------------ |
//! | status `WORKING` (or anything in a run)                | `RunStarted{prompt}` once; after a pause, the open interrupts resolved and `RunStarted{resume}` |
//! | agent message of text parts (status, `Message`, history) | `TextMessageStart/Content/End`, once per message id        |
//! | `DataPart` `ext/kind` `reasoning`                      | `ReasoningMessageStart/Content/End`                          |
//! | `DataPart` `tool`, `plan`, `policy`, `subagent`, `flow`, `interrupt.resolved`, `checkpoint` | the event in `data`, as it is |
//! | `DataPart` `session-config`, `metadata["ext/usage"]`   | nothing (the agent's own session and usage stay its own)     |
//! | status `INPUT_REQUIRED` / `AUTH_REQUIRED`              | the `approval`/`form`/`auth` interrupt in `data`, or one made from the message text; then `RunFinished{interrupt}` |
//! | status `COMPLETED`                                     | `RunFinished{success}`                                       |
//! | status `FAILED` / `REJECTED` / `CANCELED`              | `RunError{error}` / `RunError{cancelled}` with the message text |
//! | artifact `ext/kind` `terminal`                         | `Activity{terminal}` snapshot / append                       |
//! | artifact `ext/kind` `checkpoint`                       | the `Checkpoint` in `data`                                   |
//! | any other artifact (diffs too)                         | an assistant text message of its text parts, chunk by chunk  |
//! | a direct `Message` answer                              | its text, then `RunFinished{success}`                        |

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::turn_a2a::{KIND_KEY, SEQ_KEY};
use crate::a2a::{
    Artifact, Message, Metadata, PartContent, Role, StreamResponse, Task, TaskArtifactUpdateEvent,
    TaskState, TaskStatus,
};
use crate::tunnel::Actor;
use crate::turn_event::{
    Activity, ActivityMode, ActivityType, AssistantRole, Event, Interrupt, InterruptKind,
    InterruptResolved, ReasoningMessageContent, ReasoningMessageEnd, ReasoningMessageStart,
    ReasoningRole, ResolvedOutcome, RunError, RunErrorReason, RunFinished, RunOutcome, RunReason,
    RunStarted, StepFinished, StepOutcome, StopReason, SubagentError, TextMessageContent,
    TextMessageEnd, TextMessageStart, ToolCallEnd, ToolCallEndStatus, is_valid_id,
};

/// One TurnEvent to append: its exact-once key, its run (`None` outside a run) and the event.
#[derive(Debug, Clone, PartialEq)]
pub struct Ingested {
    pub key: String,
    pub run_id: Option<String>,
    pub event: Event,
}

/// One outside task's stream, read into one hub task. It serializes, so a reader that takes
/// items one at a time across requests (push webhooks, M2-006) keeps its place between them.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct A2aTurn {
    /// The hub task the events belong to.
    task_id: String,
    /// Who resolves an interrupt the agent moved past on its own.
    agent: Actor,
    /// `expires_at` of an interrupt the agent did not give one.
    expires_at: String,
    /// The outside task's id, once an item named it.
    remote: Option<String>,
    run: Option<String>,
    runs: usize,
    paused: bool,
    ended: bool,
    interrupts_made: usize,
    open_interrupts: Vec<String>,
    open_tools: Vec<String>,
    open_steps: Vec<(String, String, Option<u64>)>,
    open_subagents: Vec<String>,
    /// Artifacts being written as text messages (message id).
    open_artifacts: Vec<String>,
    /// Terminal activities with a snapshot.
    terminals: HashSet<String>,
    /// Message ids and artifact ids already taken.
    messages: HashSet<String>,
    artifacts_done: HashSet<String>,
    /// Item keys already taken (`s<seq>`, `h<hash>`).
    seen: HashSet<String>,
    tasks_seen: usize,
    /// The last state taken, so a leading task in the same state adds no run change.
    last_state: Option<TaskState>,
}

impl A2aTurn {
    pub fn new(task_id: impl Into<String>, agent: Actor, expires_at: impl Into<String>) -> Self {
        Self {
            task_id: task_id.into(),
            agent,
            expires_at: expires_at.into(),
            remote: None,
            run: None,
            runs: 0,
            paused: false,
            ended: false,
            interrupts_made: 0,
            open_interrupts: Vec::new(),
            open_tools: Vec::new(),
            open_steps: Vec::new(),
            open_subagents: Vec::new(),
            open_artifacts: Vec::new(),
            terminals: HashSet::new(),
            messages: HashSet::new(),
            artifacts_done: HashSet::new(),
            seen: HashSet::new(),
            tasks_seen: 0,
            last_state: None,
        }
    }

    /// The outside task's id, once known.
    pub fn remote_task_id(&self) -> Option<&str> {
        self.remote.as_deref()
    }

    /// `true` once the task ended (completed, failed, cancelled): nothing more is taken.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// `true` while the run is paused on interrupts.
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Ends the task with a `RunError` (the stream was lost, the agent failed): what a hub
    /// task needs so it never stays running. Empty once the task ended.
    pub fn fail(&mut self, message: &str) -> Vec<Ingested> {
        if self.ended {
            return Vec::new();
        }
        let mut out = Out::default();
        self.end(EndAs::Error(message.to_owned()), &mut out);
        self.keyed("x", out)
    }

    /// The events for one stream item (empty for a repeat, a foreign task, or after the end).
    pub fn push(&mut self, item: &StreamResponse) -> Vec<Ingested> {
        if self.ended {
            return Vec::new();
        }
        let named = match item {
            StreamResponse::Task(task) => Some(task.id.as_str()),
            StreamResponse::StatusUpdate(update) => Some(update.task_id.as_str()),
            StreamResponse::ArtifactUpdate(update) => Some(update.task_id.as_str()),
            StreamResponse::Message(message) => message.task_id.as_deref(),
        };
        if let Some(named) = named {
            match &self.remote {
                Some(remote) if remote != named => return Vec::new(),
                Some(_) => {}
                None => self.remote = Some(named.to_owned()),
            }
        }
        let item_key = match item {
            StreamResponse::Task(_) => {
                self.tasks_seen += 1;
                format!("t{}", self.tasks_seen)
            }
            StreamResponse::Message(message) => format!("m{}", hash(&message.message_id)),
            StreamResponse::StatusUpdate(update) => item_key(update.metadata.as_ref(), item),
            StreamResponse::ArtifactUpdate(update) => item_key(update.metadata.as_ref(), item),
        };
        if !matches!(item, StreamResponse::Task(_)) && !self.seen.insert(item_key.clone()) {
            return Vec::new();
        }
        let mut out = Out::default();
        match item {
            StreamResponse::Task(task) => self.task(task, &mut out),
            StreamResponse::Message(message) => {
                self.agent_message(message, &mut out);
                self.end(EndAs::Success, &mut out);
            }
            StreamResponse::StatusUpdate(update) => self.status(&update.status, &mut out),
            StreamResponse::ArtifactUpdate(update) => self.artifact(update, &mut out),
        }
        self.keyed(&item_key, out)
    }

    fn keyed(&self, item_key: &str, out: Out) -> Vec<Ingested> {
        let prefix = hash(self.remote.as_deref().unwrap_or(&self.task_id));
        out.events
            .into_iter()
            .enumerate()
            .map(|(index, (run_id, event))| Ingested {
                key: format!("a2a.{prefix}.{item_key}.{index}"),
                run_id,
                event,
            })
            .collect()
    }

    fn task(&mut self, task: &Task, out: &mut Out) {
        for message in &task.history {
            if message.role == Role::Agent {
                self.agent_message(message, out);
            }
        }
        for artifact in &task.artifacts {
            if !self.artifacts_done.contains(&artifact.artifact_id) {
                self.whole_artifact(artifact, out);
            }
        }
        if self.last_state != Some(task.status.state) {
            self.status(&task.status, out);
        }
    }

    fn status(&mut self, status: &TaskStatus, out: &mut Out) {
        self.last_state = Some(status.state);
        let mut interrupts: Vec<Interrupt> = Vec::new();
        let mut text = String::new();
        if let Some(message) = &status.message {
            let has_ext = message
                .parts
                .iter()
                .any(|part| ext_kind(part.metadata.as_ref()).is_some());
            if has_ext {
                for part in &message.parts {
                    let (Some(kind), PartContent::Data(data)) =
                        (ext_kind(part.metadata.as_ref()), &part.content)
                    else {
                        continue;
                    };
                    self.ext_part(kind, data, &mut interrupts, out);
                }
            } else {
                text = message_text(message);
                if matches!(
                    status.state,
                    TaskState::Working
                        | TaskState::Submitted
                        | TaskState::Completed
                        | TaskState::Unspecified
                ) && message.role == Role::Agent
                {
                    self.agent_message(message, out);
                }
            }
        }
        match status.state {
            TaskState::Working => self.ensure_run(out),
            TaskState::Completed => self.end(EndAs::Success, out),
            TaskState::Failed | TaskState::Rejected => self.end(EndAs::Error(text), out),
            TaskState::Canceled => self.end(EndAs::Cancelled(text), out),
            TaskState::InputRequired | TaskState::AuthRequired => {
                if !interrupts.is_empty() {
                    // Our own stream: the interrupts open in the run; a bare status pauses it.
                    self.ensure_run(out);
                    self.open(interrupts, out);
                    return;
                }
                if self.paused {
                    return;
                }
                self.ensure_run(out);
                if self.open_interrupts.is_empty() {
                    self.interrupts_made += 1;
                    let kind = if status.state == TaskState::AuthRequired {
                        InterruptKind::Auth
                    } else {
                        InterruptKind::Form
                    };
                    let interrupt = Interrupt {
                        interrupt_id: format!("{}.i{}", self.task_id, self.interrupts_made),
                        kind,
                        title: or(text, "The agent needs input"),
                        message: None,
                        expires_at: self.expires_at.clone(),
                        tool_call_id: None,
                        options: None,
                        response_schema: None,
                        url: None,
                    };
                    self.open(vec![interrupt], out);
                }
                for id in std::mem::take(&mut self.open_artifacts) {
                    out.push(self.run.clone(), TextMessageEnd { message_id: id }.into());
                }
                out.push(
                    self.run.take(),
                    RunFinished {
                        outcome: RunOutcome::Interrupt {
                            interrupt_ids: self.open_interrupts.clone(),
                        },
                    }
                    .into(),
                );
                self.paused = true;
            }
            TaskState::Submitted | TaskState::Unspecified => {}
        }
    }

    /// One extension part of a status message.
    fn ext_part(
        &mut self,
        kind: &str,
        data: &Value,
        interrupts: &mut Vec<Interrupt>,
        out: &mut Out,
    ) {
        match kind {
            "reasoning" => {
                let id = data
                    .get("message_id")
                    .and_then(Value::as_str)
                    .unwrap_or("reasoning");
                let id = local_id("r", id);
                let text = data.get("text").and_then(Value::as_str).unwrap_or_default();
                if text.is_empty() || !self.messages.insert(id.clone()) {
                    return;
                }
                self.ensure_run(out);
                let run = self.run.clone();
                out.push(
                    run.clone(),
                    ReasoningMessageStart {
                        message_id: id.clone(),
                        role: ReasoningRole::Reasoning,
                    }
                    .into(),
                );
                out.push(
                    run.clone(),
                    ReasoningMessageContent {
                        message_id: id.clone(),
                        delta: text.to_owned(),
                    }
                    .into(),
                );
                out.push(run, ReasoningMessageEnd { message_id: id }.into());
            }
            "approval" | "form" | "auth" => {
                if let Ok(Event::Interrupt(interrupt)) = serde_json::from_value(data.clone()) {
                    interrupts.push(*interrupt);
                }
            }
            "interrupt.resolved" => {
                if let Ok(Event::InterruptResolved(resolved)) = serde_json::from_value(data.clone())
                    && self.open_interrupts.contains(&resolved.interrupt_id)
                {
                    self.open_interrupts
                        .retain(|id| *id != resolved.interrupt_id);
                    // Task-scoped: never in a run.
                    out.push(None, resolved.into());
                }
            }
            "tool" | "plan" | "policy" | "subagent" | "flow" | "checkpoint" => {
                let Ok(event) = serde_json::from_value::<Event>(data.clone()) else {
                    return;
                };
                if !self.track(&event) {
                    return;
                }
                self.ensure_run(out);
                out.push(self.run.clone(), event);
            }
            // The agent's own session config and usage are not this thread's.
            _ => {}
        }
    }

    /// Keeps the open tool calls, steps and subagents; `false` for an event that cannot be
    /// taken as it is (an end of something never started, a repeat start).
    fn track(&mut self, event: &Event) -> bool {
        match event {
            Event::ToolCallStart(start) => {
                if self.open_tools.contains(&start.tool_call_id) {
                    return false;
                }
                self.open_tools.push(start.tool_call_id.clone());
            }
            Event::ToolCallArgs(args) => return self.open_tools.contains(&args.tool_call_id),
            Event::ToolCallResult(result) => return self.open_tools.contains(&result.tool_call_id),
            Event::ToolCallEnd(end) => {
                let open = self.open_tools.contains(&end.tool_call_id);
                self.open_tools.retain(|id| *id != end.tool_call_id);
                return open;
            }
            Event::StepStarted(step) => {
                self.open_steps
                    .push((step.step_id.clone(), step.step_name.clone(), step.iteration))
            }
            Event::StepFinished(step) => {
                let open = self.open_steps.iter().any(|(id, ..)| *id == step.step_id);
                self.open_steps.retain(|(id, ..)| *id != step.step_id);
                return open;
            }
            Event::SubagentStarted(started) => {
                self.open_subagents.push(started.subagent_run_id.clone());
            }
            Event::SubagentFinished(finished) => {
                let open = self.open_subagents.contains(&finished.subagent_run_id);
                self.open_subagents
                    .retain(|id| *id != finished.subagent_run_id);
                return open;
            }
            Event::SubagentError(error) => {
                let open = self.open_subagents.contains(&error.subagent_run_id);
                self.open_subagents
                    .retain(|id| *id != error.subagent_run_id);
                return open;
            }
            Event::Activity(_) | Event::Checkpoint(_) => {}
            _ => return false,
        }
        true
    }

    /// The text of an agent message, once per message id.
    fn agent_message(&mut self, message: &Message, out: &mut Out) {
        let text = message_text(message);
        let id = local_id("m", &message.message_id);
        if text.is_empty() || !self.messages.insert(id.clone()) {
            return;
        }
        self.ensure_run(out);
        let run = self.run.clone();
        out.push(
            run.clone(),
            TextMessageStart {
                message_id: id.clone(),
                role: AssistantRole::Assistant,
            }
            .into(),
        );
        out.push(
            run.clone(),
            TextMessageContent {
                message_id: id.clone(),
                delta: text,
            }
            .into(),
        );
        out.push(run, TextMessageEnd { message_id: id }.into());
    }

    fn artifact(&mut self, update: &TaskArtifactUpdateEvent, out: &mut Out) {
        let artifact = &update.artifact;
        if self.artifacts_done.contains(&artifact.artifact_id) {
            return;
        }
        let append = update.append.unwrap_or(false);
        let last = update.last_chunk.unwrap_or(false);
        self.artifact_chunk(artifact, append, last, out);
    }

    fn whole_artifact(&mut self, artifact: &Artifact, out: &mut Out) {
        self.artifact_chunk(artifact, false, true, out);
    }

    fn artifact_chunk(&mut self, artifact: &Artifact, append: bool, last: bool, out: &mut Out) {
        let kind = ext_kind(artifact.metadata.as_ref());
        let terminal = kind == Some("terminal")
            || (kind.is_none()
                && self
                    .terminals
                    .contains(&local_id("t", &artifact.artifact_id)));
        let text: String = artifact
            .parts
            .iter()
            .filter_map(|part| match &part.content {
                PartContent::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        match kind {
            Some("checkpoint") => {
                for part in &artifact.parts {
                    if let PartContent::Data(data) = &part.content
                        && let Ok(event @ Event::Checkpoint(_)) =
                            serde_json::from_value::<Event>(data.clone())
                    {
                        self.ensure_run(out);
                        out.push(self.run.clone(), event);
                    }
                }
                self.artifacts_done.insert(artifact.artifact_id.clone());
            }
            _ if terminal => self.terminal(artifact, append, last, text, out),
            _ => {
                // One message per run: a pause ends the message, the next run starts another.
                let id = match self.runs {
                    0 | 1 => local_id("a", &artifact.artifact_id),
                    runs => format!("{}.{runs}", local_id("a", &artifact.artifact_id)),
                };
                let open = self.open_artifacts.contains(&id);
                if !open && !text.is_empty() {
                    self.ensure_run(out);
                    out.push(
                        self.run.clone(),
                        TextMessageStart {
                            message_id: id.clone(),
                            role: AssistantRole::Assistant,
                        }
                        .into(),
                    );
                    self.open_artifacts.push(id.clone());
                }
                if !text.is_empty() {
                    out.push(
                        self.run.clone(),
                        TextMessageContent {
                            message_id: id.clone(),
                            delta: text,
                        }
                        .into(),
                    );
                }
                if last && self.open_artifacts.contains(&id) {
                    self.open_artifacts.retain(|open| *open != id);
                    out.push(self.run.clone(), TextMessageEnd { message_id: id }.into());
                }
                if last {
                    self.artifacts_done.insert(artifact.artifact_id.clone());
                }
            }
        }
    }

    fn terminal(
        &mut self,
        artifact: &Artifact,
        append: bool,
        last: bool,
        text: String,
        out: &mut Out,
    ) {
        let id = local_id("t", &artifact.artifact_id);
        let started = self.terminals.contains(&id);
        let mut content = Map::new();
        if !append || !started {
            if let Some(metadata) = &artifact.metadata {
                for key in ["tool_call_id", "command", "cwd", "exit"] {
                    if let Some(value) = metadata.get(key) {
                        content.insert(key.to_owned(), value.clone());
                    }
                }
            }
            if artifact.name.is_some() && !content.contains_key("command") {
                content.insert("command".to_owned(), json!(artifact.name));
            }
        }
        content.insert("terminal_id".to_owned(), json!(id));
        if !text.is_empty() {
            content.insert("output".to_owned(), json!(text));
        }
        self.ensure_run(out);
        let mode = if append && started {
            ActivityMode::Append
        } else {
            ActivityMode::Snapshot
        };
        self.terminals.insert(id.clone());
        out.push(
            self.run.clone(),
            Activity {
                activity_id: id,
                activity_type: ActivityType::Terminal,
                mode,
                content: Some(content),
                patch: None,
            }
            .into(),
        );
        if last {
            self.artifacts_done.insert(artifact.artifact_id.clone());
        }
    }

    /// Starts a run unless one is open: the first one for the prompt, later ones as a resume
    /// that first resolves what the pause left open.
    fn ensure_run(&mut self, out: &mut Out) {
        self.ensure_run_resolving(ResolvedOutcome::Submitted { data: json!({}) }, out);
    }

    /// [`Self::ensure_run`], resolving what a pause left open as `outcome`.
    fn ensure_run_resolving(&mut self, outcome: ResolvedOutcome, out: &mut Out) {
        if self.run.is_some() || self.ended {
            return;
        }
        let parent = (self.runs > 0).then(|| self.run_id(self.runs));
        if self.paused {
            self.resolve_open(outcome, out);
            self.paused = false;
        }
        self.runs += 1;
        let run = self.run_id(self.runs);
        self.run = Some(run.clone());
        out.push(
            Some(run),
            RunStarted {
                reason: if parent.is_some() {
                    RunReason::Resume
                } else {
                    RunReason::Prompt
                },
                parent_run_id: parent,
                agent_id: None,
                machine_id: None,
            }
            .into(),
        );
    }

    fn run_id(&self, n: usize) -> String {
        format!("{}.r{n}", self.task_id)
    }

    /// Closes what is open in the run: tool calls, steps, subagents, artifact messages.
    fn close_open(&mut self, failed: bool, out: &mut Out) {
        let run = self.run.clone();
        for id in std::mem::take(&mut self.open_artifacts) {
            out.push(run.clone(), TextMessageEnd { message_id: id }.into());
        }
        for tool_call_id in std::mem::take(&mut self.open_tools) {
            out.push(
                run.clone(),
                ToolCallEnd {
                    tool_call_id,
                    status: if failed {
                        ToolCallEndStatus::Failed
                    } else {
                        ToolCallEndStatus::Completed
                    },
                    files: None,
                }
                .into(),
            );
        }
        for (step_id, step_name, iteration) in std::mem::take(&mut self.open_steps) {
            out.push(
                run.clone(),
                StepFinished {
                    step_id,
                    step_name,
                    iteration,
                    outcome: if failed {
                        StepOutcome::Failed
                    } else {
                        StepOutcome::Success
                    },
                }
                .into(),
            );
        }
        for subagent_run_id in std::mem::take(&mut self.open_subagents) {
            out.push(
                run.clone(),
                SubagentError {
                    subagent_run_id,
                    message: "the outside task moved on".to_owned(),
                    code: None,
                }
                .into(),
            );
        }
    }

    /// Opens interrupts not open yet, in the run.
    fn open(&mut self, interrupts: Vec<Interrupt>, out: &mut Out) {
        for interrupt in interrupts {
            if self.open_interrupts.contains(&interrupt.interrupt_id) {
                continue;
            }
            self.open_interrupts.push(interrupt.interrupt_id.clone());
            out.push(self.run.clone(), Event::Interrupt(Box::new(interrupt)));
        }
    }

    /// Resolves every open interrupt as `outcome`, by the agent (it moved on without saying).
    fn resolve_open(&mut self, outcome: ResolvedOutcome, out: &mut Out) {
        for interrupt_id in std::mem::take(&mut self.open_interrupts) {
            out.push(
                None,
                InterruptResolved {
                    interrupt_id,
                    outcome: outcome.clone(),
                    resolved_by: self.agent.clone(),
                }
                .into(),
            );
        }
    }

    fn end(&mut self, end: EndAs, out: &mut Out) {
        let failed = !matches!(end, EndAs::Success);
        let outcome = if failed {
            ResolvedOutcome::Cancelled
        } else {
            ResolvedOutcome::Submitted { data: json!({}) }
        };
        self.ensure_run_resolving(outcome.clone(), out);
        self.resolve_open(outcome, out);
        self.close_open(failed, out);
        let event: Event = match end {
            EndAs::Success => RunFinished {
                outcome: RunOutcome::Success {
                    stop_reason: Some(StopReason::EndTurn),
                },
            }
            .into(),
            EndAs::Error(message) => RunError {
                reason: RunErrorReason::Error,
                code: None,
                message: or(message, "the agent failed"),
            }
            .into(),
            EndAs::Cancelled(message) => RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: or(message, "the agent cancelled the task"),
            }
            .into(),
        };
        out.push(self.run.take(), event);
        self.ended = true;
    }
}

enum EndAs {
    Success,
    Error(String),
    Cancelled(String),
}

#[derive(Default)]
struct Out {
    events: Vec<(Option<String>, Event)>,
}

impl Out {
    fn push(&mut self, run: Option<String>, event: Event) {
        self.events.push((run, event));
    }
}

fn or(text: String, fallback: &str) -> String {
    if text.is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

fn ext_kind(metadata: Option<&Metadata>) -> Option<&str> {
    metadata?.get(KIND_KEY)?.as_str()
}

/// `s<seq>` for an item with `ext/seq`, else `h<hash of its JSON>`.
fn item_key(metadata: Option<&Metadata>, item: &StreamResponse) -> String {
    match metadata
        .and_then(|metadata| metadata.get(SEQ_KEY))
        .and_then(Value::as_u64)
    {
        Some(seq) => format!("s{seq}"),
        None => format!(
            "h{}",
            hash(&serde_json::to_string(item).unwrap_or_default())
        ),
    }
}

fn message_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|part| match &part.content {
            PartContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// An outside id as one of ours: as it is when it is a valid id, else `<prefix>_<hash>`.
fn local_id(prefix: &str, id: &str) -> String {
    if is_valid_id(id) && id.len() <= 100 {
        if prefix == "m" || prefix == "r" {
            id.to_owned()
        } else {
            format!("{prefix}_{id}")
        }
    } else {
        format!("{prefix}_{}", hash(id))
    }
}

/// FNV-1a 64, as 16 hex digits.
fn hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
