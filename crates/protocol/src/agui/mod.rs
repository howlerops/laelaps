//! AG-UI 1.0 wire types (edge only).
//!
//! Hand-written serde types for the AG-UI event stream and the run input, after
//! <https://docs.ag-ui.com/concepts/events> and <https://docs.ag-ui.com/concepts/interrupts>.
//! Events are tagged by `type` in SCREAMING_SNAKE; fields are camelCase. [`pairing`]
//! checks the start/end pairing rules over a stream.
//!
//! Only `crates/agui-edge` (the adapter for third-party UIs) uses this module; our own
//! clients consume `TurnEvent`s.

pub mod pairing;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Free-form metadata object.
pub type Metadata = Map<String, Value>;

/// Fields every event may carry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Base {
    /// Milliseconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    /// The original event, when this one was translated from another protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_event: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
    /// The subagent run this event belongs to; absent for the parent agent. Required on
    /// the `SUBAGENT_*` events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_run_id: Option<String>,
}

/// One AG-UI event: its kind and the common fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "EventWire", into = "EventWire")]
pub struct Event {
    pub kind: EventKind,
    pub base: Base,
}

impl Event {
    pub fn new(kind: EventKind) -> Self {
        Self {
            kind,
            base: Base::default(),
        }
    }
    /// Attribute the event to a subagent run.
    pub fn in_subagent(mut self, subagent_run_id: impl Into<String>) -> Self {
        self.base.subagent_run_id = Some(subagent_run_id.into());
        self
    }
    /// The wire `type`, e.g. `TEXT_MESSAGE_START`.
    pub fn type_name(&self) -> String {
        serde_json::to_value(&self.kind)
            .ok()
            .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize)]
struct EventWire {
    // `kind` first: the tagged enum reads every field without taking any, then `Base`
    // takes its own. `Base` owns `subagentRunId`, so the SUBAGENT_* variants leave it out.
    #[serde(flatten)]
    kind: EventKind,
    #[serde(flatten)]
    base: Base,
}

impl TryFrom<EventWire> for Event {
    type Error = String;
    fn try_from(w: EventWire) -> Result<Self, String> {
        let needs_id = matches!(
            w.kind,
            EventKind::SubagentStarted { .. }
                | EventKind::SubagentFinished { .. }
                | EventKind::SubagentError { .. }
        );
        if needs_id && w.base.subagent_run_id.is_none() {
            return Err("SUBAGENT_* events need subagentRunId".into());
        }
        Ok(Event {
            kind: w.kind,
            base: w.base,
        })
    }
}

impl From<Event> for EventWire {
    fn from(e: Event) -> Self {
        EventWire {
            kind: e.kind,
            base: e.base,
        }
    }
}

/// The role on a text message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextRole {
    Developer,
    System,
    Assistant,
    User,
    Tool,
}

/// The role on a reasoning message (always `reasoning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningRole {
    Reasoning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncryptedSubtype {
    Message,
    ToolCall,
}

/// How a run ended. Omitted on the wire means success (legacy completion).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RunOutcome {
    Success,
    /// The run paused for the client; resume with [`RunAgentInput::resume`].
    Interrupt {
        interrupts: Vec<Interrupt>,
    },
}

/// Why a run paused, and what answer it waits for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Interrupt {
    pub id: String,
    /// `tool_call`, `input_required`, `confirmation`, or a namespaced `<framework>:<name>`.
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// JSON Schema the resume payload should match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<Value>,
    /// ISO 8601; a resume after this is stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_run_id: Option<String>,
}

/// How a subagent run ended. Omitted means success.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SubagentOutcome {
    Success,
    Suspended {
        #[serde(
            default,
            rename = "interruptIds",
            skip_serializing_if = "Vec::is_empty"
        )]
        interrupt_ids: Vec<String>,
    },
}

/// Every AG-UI 1.0 event, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "SCREAMING_SNAKE_CASE",
    rename_all_fields = "camelCase"
)]
pub enum EventKind {
    // ── lifecycle
    RunStarted {
        thread_id: String,
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_run_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Box<RunAgentInput>>,
    },
    RunFinished {
        thread_id: String,
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<RunOutcome>,
    },
    RunError {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    StepStarted {
        step_name: String,
    },
    StepFinished {
        step_name: String,
    },
    // ── text messages
    TextMessageStart {
        message_id: String,
        role: TextRole,
    },
    TextMessageContent {
        message_id: String,
        delta: String,
    },
    TextMessageEnd {
        message_id: String,
    },
    TextMessageChunk {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<TextRole>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delta: Option<String>,
    },
    // ── tool calls
    ToolCallStart {
        tool_call_id: String,
        tool_call_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_message_id: Option<String>,
    },
    ToolCallArgs {
        tool_call_id: String,
        delta: String,
    },
    ToolCallEnd {
        tool_call_id: String,
    },
    ToolCallChunk {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delta: Option<String>,
    },
    ToolCallResult {
        message_id: String,
        tool_call_id: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<TextRole>,
    },
    // ── state
    StateSnapshot {
        snapshot: Value,
    },
    /// RFC 6902 JSON Patch operations.
    StateDelta {
        delta: Vec<Value>,
    },
    MessagesSnapshot {
        messages: Vec<Message>,
    },
    // ── activity
    ActivitySnapshot {
        message_id: String,
        activity_type: String,
        content: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replace: Option<bool>,
    },
    ActivityDelta {
        message_id: String,
        activity_type: String,
        patch: Vec<Value>,
    },
    // ── reasoning
    ReasoningStart {
        message_id: String,
    },
    ReasoningMessageStart {
        message_id: String,
        role: ReasoningRole,
    },
    ReasoningMessageContent {
        message_id: String,
        delta: String,
    },
    ReasoningMessageEnd {
        message_id: String,
    },
    ReasoningMessageChunk {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delta: Option<String>,
    },
    ReasoningEnd {
        message_id: String,
    },
    ReasoningEncryptedValue {
        subtype: EncryptedSubtype,
        entity_id: String,
        encrypted_value: String,
    },
    // ── special
    Raw {
        event: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    Custom {
        name: String,
        value: Value,
    },
    // ── subagents (their `subagentRunId` is in `Base`)
    SubagentStarted {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_subagent_run_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_call_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_message_id: Option<String>,
    },
    SubagentFinished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<SubagentOutcome>,
    },
    SubagentError {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

// ───────────────────────────── Messages and run input ─────────────────────────────

/// A tool call on an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    /// Always `function`.
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// The arguments as a JSON string.
    pub arguments: String,
}

/// A message in a snapshot or a run input, tagged by `role`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "role",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum Message {
    Developer {
        id: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    System {
        id: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    User {
        id: String,
        /// A string, or an array of input parts (text, binary).
        content: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Assistant {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        content: String,
        tool_call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Activity {
        id: String,
        activity_type: String,
        content: Value,
    },
    Reasoning {
        id: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_value: Option<String>,
    },
}

/// A tool the client offers the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub description: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResumeStatus {
    Resolved,
    Cancelled,
}

/// The client's answer to one open interrupt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeItem {
    pub interrupt_id: String,
    pub status: ResumeStatus,
    /// The answer, for `resolved`; omitted for `cancelled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    /// Envelope data; the `ag-ui` key is reserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Metadata>,
}

/// What a client sends to start (or resume) a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunAgentInput {
    pub thread_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<Tool>,
    #[serde(default)]
    pub context: Vec<Context>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_props: Option<Value>,
    /// Answers to every open interrupt of the run being resumed (all or none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resume: Vec<ResumeItem>,
}

impl RunAgentInput {
    /// Check `resume` against the interrupts of the run it resumes: every open interrupt
    /// is answered exactly once, and nothing else is.
    pub fn check_resume(&self, open: &[Interrupt]) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for item in &self.resume {
            if !open.iter().any(|i| i.id == item.interrupt_id) {
                return Err(format!(
                    "resume names unknown interrupt {}",
                    item.interrupt_id
                ));
            }
            if !seen.insert(item.interrupt_id.as_str()) {
                return Err(format!("interrupt {} answered twice", item.interrupt_id));
            }
        }
        if let Some(missing) = open.iter().find(|i| !seen.contains(i.id.as_str())) {
            return Err(format!("interrupt {} is not answered", missing.id));
        }
        Ok(())
    }
}
