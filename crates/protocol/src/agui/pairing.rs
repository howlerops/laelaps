//! The AG-UI pairing rules, checked one event at a time.
//!
//! - A run opens with `RUN_STARTED` and ends with exactly one `RUN_FINISHED` or
//!   `RUN_ERROR`; a new run may start after `RUN_FINISHED`, nothing follows `RUN_ERROR`.
//! - `TEXT_MESSAGE_*`, `TOOL_CALL_*`, `REASONING_*` and `STEP_*` open and close by id
//!   (or step name); content and end need an open start, and a start may not reopen an id.
//! - The `*_CHUNK` forms need an id on the first chunk; they close themselves when the
//!   id changes or the run ends.
//! - `SUBAGENT_STARTED` opens a subagent run that `SUBAGENT_FINISHED` / `SUBAGENT_ERROR`
//!   closes; events attributed to a subagent need it open.
//! - `RUN_FINISHED` with anything still open (text, tool call, step, reasoning,
//!   subagent) is rejected, and an interrupt outcome needs at least one interrupt.
//!   `RUN_ERROR` closes everything.

use std::collections::HashSet;
use std::fmt;

use super::{Event, EventKind, RunOutcome};

/// A rule broken at event `index` (0-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingError {
    pub index: usize,
    pub reason: String,
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {}: {}", self.index, self.reason)
    }
}

impl std::error::Error for PairingError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    NotStarted,
    Active,
    Finished,
    Errored,
}

/// Feeds events in arrival order and reports the first broken rule.
#[derive(Debug, Clone)]
pub struct Validator {
    index: usize,
    run: Run,
    texts: HashSet<String>,
    tools: HashSet<String>,
    steps: HashSet<String>,
    reasoning: HashSet<String>,
    reasoning_messages: HashSet<String>,
    subagents: HashSet<String>,
    text_chunk: Option<String>,
    tool_chunk: Option<String>,
    reasoning_chunk: Option<String>,
}

impl Default for Validator {
    fn default() -> Self {
        Self::new()
    }
}

impl Validator {
    pub fn new() -> Self {
        Self {
            index: 0,
            run: Run::NotStarted,
            texts: HashSet::new(),
            tools: HashSet::new(),
            steps: HashSet::new(),
            reasoning: HashSet::new(),
            reasoning_messages: HashSet::new(),
            subagents: HashSet::new(),
            text_chunk: None,
            tool_chunk: None,
            reasoning_chunk: None,
        }
    }

    /// Check a whole stream, including that it ends with the run closed.
    pub fn check_all<'a>(events: impl IntoIterator<Item = &'a Event>) -> Result<(), PairingError> {
        let mut v = Self::new();
        for e in events {
            v.feed(e)?;
        }
        v.finish()
    }

    /// Check one event.
    pub fn feed(&mut self, event: &Event) -> Result<(), PairingError> {
        let r = self.step(event);
        self.index += 1;
        r.map_err(|reason| PairingError {
            index: self.index - 1,
            reason,
        })
    }

    /// The stream ended: a run still open is an error.
    pub fn finish(&self) -> Result<(), PairingError> {
        if self.run == Run::Active {
            return Err(PairingError {
                index: self.index,
                reason: "the stream ended before RUN_FINISHED or RUN_ERROR".into(),
            });
        }
        Ok(())
    }

    fn close_all(&mut self) {
        self.texts.clear();
        self.tools.clear();
        self.steps.clear();
        self.reasoning.clear();
        self.reasoning_messages.clear();
        self.subagents.clear();
        self.text_chunk = None;
        self.tool_chunk = None;
        self.reasoning_chunk = None;
    }

    fn step(&mut self, event: &Event) -> Result<(), String> {
        match (&event.kind, self.run) {
            (EventKind::RunStarted { .. }, Run::NotStarted | Run::Finished) => {
                self.run = Run::Active;
                self.close_all();
                return Ok(());
            }
            (EventKind::RunStarted { .. }, Run::Active) => {
                return Err("RUN_STARTED while a run is active".into());
            }
            (_, Run::Errored) => return Err("nothing may follow RUN_ERROR".into()),
            (_, Run::NotStarted) => {
                return Err(format!("{} before RUN_STARTED", event.type_name()));
            }
            (_, Run::Finished) => return Err(format!("{} after RUN_FINISHED", event.type_name())),
            (_, Run::Active) => {}
        }

        // Events attributed to a subagent need it open (its own start opens it).
        if let Some(sub) = &event.base.subagent_run_id
            && !matches!(event.kind, EventKind::SubagentStarted { .. })
            && !self.subagents.contains(sub)
        {
            return Err(format!(
                "{} for subagent {sub}, which is not open",
                event.type_name()
            ));
        }

        // A non-chunk event of the same family closes an open chunk stream.
        match &event.kind {
            EventKind::TextMessageChunk { .. } => {}
            EventKind::TextMessageStart { .. }
            | EventKind::TextMessageContent { .. }
            | EventKind::TextMessageEnd { .. } => self.text_chunk = None,
            _ => {}
        }

        match &event.kind {
            EventKind::RunStarted { .. } => unreachable!(),
            EventKind::RunFinished { outcome, .. } => {
                if let Some(RunOutcome::Interrupt { interrupts }) = outcome
                    && interrupts.is_empty()
                {
                    return Err("an interrupt outcome needs at least one interrupt".into());
                }
                let open = [
                    ("text message", first(&self.texts)),
                    ("tool call", first(&self.tools)),
                    ("step", first(&self.steps)),
                    ("reasoning message", first(&self.reasoning_messages)),
                    ("reasoning", first(&self.reasoning)),
                    ("subagent", first(&self.subagents)),
                ];
                if let Some((what, Some(id))) = open.into_iter().find(|(_, id)| id.is_some()) {
                    return Err(format!("RUN_FINISHED with {what} {id} still open"));
                }
                self.close_all();
                self.run = Run::Finished;
            }
            EventKind::RunError { .. } => {
                self.close_all();
                self.run = Run::Errored;
            }
            EventKind::StepStarted { step_name } => open(&mut self.steps, step_name, "step")?,
            EventKind::StepFinished { step_name } => {
                close(&mut self.steps, step_name, "STEP_FINISHED")?
            }

            EventKind::TextMessageStart { message_id, .. } => {
                open(&mut self.texts, message_id, "text message")?
            }
            EventKind::TextMessageContent { message_id, delta } => {
                need(&self.texts, message_id, "TEXT_MESSAGE_CONTENT")?;
                nonempty(delta, "TEXT_MESSAGE_CONTENT")?;
            }
            EventKind::TextMessageEnd { message_id } => {
                close(&mut self.texts, message_id, "TEXT_MESSAGE_END")?
            }
            EventKind::TextMessageChunk { message_id, .. } => chunk(
                &mut self.text_chunk,
                message_id.as_deref(),
                &self.texts,
                "TEXT_MESSAGE_CHUNK",
            )?,

            EventKind::ToolCallStart { tool_call_id, .. } => {
                self.tool_chunk = None;
                open(&mut self.tools, tool_call_id, "tool call")?
            }
            EventKind::ToolCallArgs { tool_call_id, .. } => {
                need(&self.tools, tool_call_id, "TOOL_CALL_ARGS")?
            }
            EventKind::ToolCallEnd { tool_call_id } => {
                close(&mut self.tools, tool_call_id, "TOOL_CALL_END")?
            }
            EventKind::ToolCallChunk {
                tool_call_id,
                tool_call_name,
                ..
            } => {
                let new_stream = tool_call_id.is_some() && tool_call_id != &self.tool_chunk;
                if new_stream && tool_call_name.is_none() {
                    return Err("the first TOOL_CALL_CHUNK of a call needs toolCallName".into());
                }
                chunk(
                    &mut self.tool_chunk,
                    tool_call_id.as_deref(),
                    &self.tools,
                    "TOOL_CALL_CHUNK",
                )?
            }
            EventKind::ToolCallResult { tool_call_id, .. } => {
                // A result may answer a call from an earlier (interrupted) run, but not one
                // still streaming its arguments.
                if self.tools.contains(tool_call_id) {
                    return Err(format!(
                        "TOOL_CALL_RESULT for {tool_call_id} before TOOL_CALL_END"
                    ));
                }
            }

            EventKind::ReasoningStart { message_id } => {
                open(&mut self.reasoning, message_id, "reasoning")?
            }
            EventKind::ReasoningMessageStart { message_id, .. } => {
                self.reasoning_chunk = None;
                open(
                    &mut self.reasoning_messages,
                    message_id,
                    "reasoning message",
                )?
            }
            EventKind::ReasoningMessageContent { message_id, delta } => {
                need(
                    &self.reasoning_messages,
                    message_id,
                    "REASONING_MESSAGE_CONTENT",
                )?;
                nonempty(delta, "REASONING_MESSAGE_CONTENT")?;
            }
            EventKind::ReasoningMessageEnd { message_id } => close(
                &mut self.reasoning_messages,
                message_id,
                "REASONING_MESSAGE_END",
            )?,
            EventKind::ReasoningMessageChunk { message_id, delta } => {
                chunk(
                    &mut self.reasoning_chunk,
                    message_id.as_deref(),
                    &self.reasoning_messages,
                    "REASONING_MESSAGE_CHUNK",
                )?;
                if delta.as_deref() == Some("") {
                    self.reasoning_chunk = None;
                }
            }
            EventKind::ReasoningEnd { message_id } => {
                if let Some(m) = first(&self.reasoning_messages) {
                    return Err(format!(
                        "REASONING_END with reasoning message {m} still open"
                    ));
                }
                self.reasoning_chunk = None;
                close(&mut self.reasoning, message_id, "REASONING_END")?
            }

            EventKind::SubagentStarted { .. } => {
                let id = event.base.subagent_run_id.as_deref().unwrap_or_default();
                open(&mut self.subagents, id, "subagent")?
            }
            EventKind::SubagentFinished { .. } | EventKind::SubagentError { .. } => {
                let id = event.base.subagent_run_id.as_deref().unwrap_or_default();
                close(&mut self.subagents, id, &event.type_name())?
            }

            EventKind::StateSnapshot { .. }
            | EventKind::StateDelta { .. }
            | EventKind::MessagesSnapshot { .. }
            | EventKind::ActivitySnapshot { .. }
            | EventKind::ActivityDelta { .. }
            | EventKind::ReasoningEncryptedValue { .. }
            | EventKind::Raw { .. }
            | EventKind::Custom { .. } => {}
        }
        Ok(())
    }
}

fn first(set: &HashSet<String>) -> Option<String> {
    let mut v: Vec<&String> = set.iter().collect();
    v.sort();
    v.first().map(|s| (*s).clone())
}

fn open(set: &mut HashSet<String>, id: &str, what: &str) -> Result<(), String> {
    if !set.insert(id.to_owned()) {
        return Err(format!("{what} {id} is already open"));
    }
    Ok(())
}

fn need(set: &HashSet<String>, id: &str, event: &str) -> Result<(), String> {
    if !set.contains(id) {
        return Err(format!("{event} for {id} without a start"));
    }
    Ok(())
}

fn close(set: &mut HashSet<String>, id: &str, event: &str) -> Result<(), String> {
    if !set.remove(id) {
        return Err(format!("{event} for {id} without a start"));
    }
    Ok(())
}

fn nonempty(delta: &str, event: &str) -> Result<(), String> {
    if delta.is_empty() {
        return Err(format!("{event} with an empty delta"));
    }
    Ok(())
}

/// A chunk continues the current chunk stream, or starts a new one when it names an id.
/// It may not reuse an id that is open in the start/end form.
fn chunk(
    current: &mut Option<String>,
    id: Option<&str>,
    open_ids: &HashSet<String>,
    event: &str,
) -> Result<(), String> {
    match id {
        Some(id) => {
            if open_ids.contains(id) {
                return Err(format!(
                    "{event} for {id}, which is open as a start/end stream"
                ));
            }
            *current = Some(id.to_owned());
        }
        None if current.is_none() => {
            return Err(format!("the first {event} needs an id"));
        }
        None => {}
    }
    Ok(())
}
