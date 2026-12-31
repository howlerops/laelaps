//! Every TurnEvent variant (§4), one struct each, wrapped by [`Event`] (tagged by `type`).
//!
//! Optional fields are omitted when `None`. Fields whose JSON `null` is meaningful
//! (`raw_output`, `result`, patch `value`) keep a present `null` as `Some(Value::Null)`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Actor, ContentPart, present};

/// One variant from §4, discriminated by `type`.
///
/// Consumers must ignore unknown types (§2): they parse as [`Event::Unknown`], which carries
/// nothing and is not meant to be serialized back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Event {
    UserMessage(UserMessage),
    RunStarted(RunStarted),
    RunFinished(RunFinished),
    RunError(RunError),
    TextMessageStart(TextMessageStart),
    TextMessageContent(TextMessageContent),
    TextMessageEnd(TextMessageEnd),
    ReasoningMessageStart(ReasoningMessageStart),
    ReasoningMessageContent(ReasoningMessageContent),
    ReasoningMessageEnd(ReasoningMessageEnd),
    ToolCallStart(ToolCallStart),
    ToolCallArgs(ToolCallArgs),
    ToolCallResult(ToolCallResult),
    ToolCallEnd(ToolCallEnd),
    Activity(Activity),
    Interrupt(Box<Interrupt>),
    InterruptResolved(InterruptResolved),
    StateSnapshot(StateSnapshot),
    StateDelta(StateDelta),
    SubagentStarted(Box<SubagentStarted>),
    SubagentFinished(SubagentFinished),
    SubagentError(SubagentError),
    StepStarted(StepStarted),
    StepFinished(StepFinished),
    Checkpoint(Checkpoint),
    Presence(Presence),
    Raw(Raw),
    Custom(Custom),
    /// A `type` this build does not know. Ignore it.
    #[serde(other)]
    Unknown,
}

impl Event {
    /// The `type` string of this variant (`"Unknown"` for [`Event::Unknown`]).
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::UserMessage(_) => "UserMessage",
            Self::RunStarted(_) => "RunStarted",
            Self::RunFinished(_) => "RunFinished",
            Self::RunError(_) => "RunError",
            Self::TextMessageStart(_) => "TextMessageStart",
            Self::TextMessageContent(_) => "TextMessageContent",
            Self::TextMessageEnd(_) => "TextMessageEnd",
            Self::ReasoningMessageStart(_) => "ReasoningMessageStart",
            Self::ReasoningMessageContent(_) => "ReasoningMessageContent",
            Self::ReasoningMessageEnd(_) => "ReasoningMessageEnd",
            Self::ToolCallStart(_) => "ToolCallStart",
            Self::ToolCallArgs(_) => "ToolCallArgs",
            Self::ToolCallResult(_) => "ToolCallResult",
            Self::ToolCallEnd(_) => "ToolCallEnd",
            Self::Activity(_) => "Activity",
            Self::Interrupt(_) => "Interrupt",
            Self::InterruptResolved(_) => "InterruptResolved",
            Self::StateSnapshot(_) => "StateSnapshot",
            Self::StateDelta(_) => "StateDelta",
            Self::SubagentStarted(_) => "SubagentStarted",
            Self::SubagentFinished(_) => "SubagentFinished",
            Self::SubagentError(_) => "SubagentError",
            Self::StepStarted(_) => "StepStarted",
            Self::StepFinished(_) => "StepFinished",
            Self::Checkpoint(_) => "Checkpoint",
            Self::Presence(_) => "Presence",
            Self::Raw(_) => "Raw",
            Self::Custom(_) => "Custom",
            Self::Unknown => "Unknown",
        }
    }

    /// Every known `type` string, in §4 order (28 variants, one schema each).
    pub const TYPE_NAMES: [&'static str; 28] = [
        "UserMessage",
        "RunStarted",
        "RunFinished",
        "RunError",
        "TextMessageStart",
        "TextMessageContent",
        "TextMessageEnd",
        "ReasoningMessageStart",
        "ReasoningMessageContent",
        "ReasoningMessageEnd",
        "ToolCallStart",
        "ToolCallArgs",
        "ToolCallResult",
        "ToolCallEnd",
        "Activity",
        "Interrupt",
        "InterruptResolved",
        "StateSnapshot",
        "StateDelta",
        "SubagentStarted",
        "SubagentFinished",
        "SubagentError",
        "StepStarted",
        "StepFinished",
        "Checkpoint",
        "Presence",
        "Raw",
        "Custom",
    ];
}

macro_rules! into_event {
    ($($variant:ident),* $(,)?) => {
        $(impl From<$variant> for Event {
            fn from(value: $variant) -> Self {
                Event::$variant(value)
            }
        })*
    };
    (boxed: $($variant:ident),* $(,)?) => {
        $(impl From<$variant> for Event {
            fn from(value: $variant) -> Self {
                Event::$variant(Box::new(value))
            }
        })*
    };
}

into_event!(
    UserMessage,
    RunStarted,
    RunFinished,
    RunError,
    TextMessageStart,
    TextMessageContent,
    TextMessageEnd,
    ReasoningMessageStart,
    ReasoningMessageContent,
    ReasoningMessageEnd,
    ToolCallStart,
    ToolCallArgs,
    ToolCallResult,
    ToolCallEnd,
    Activity,
    InterruptResolved,
    StateSnapshot,
    StateDelta,
    SubagentFinished,
    SubagentError,
    StepStarted,
    StepFinished,
    Checkpoint,
    Presence,
    Raw,
    Custom,
);
into_event!(boxed: Interrupt, SubagentStarted);

// ---- 4.1 Lifecycle ------------------------------------------------------------------------

/// The prompt that opens a task (scope: task).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    pub message_id: String,
    /// At least one part.
    pub parts: Vec<ContentPart>,
    pub author: Actor,
}

/// A run begins (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStarted {
    pub reason: RunReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
}

/// Why a run started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunReason {
    Prompt,
    Resume,
    Retry,
}

/// A run ended normally or paused on interrupts (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFinished {
    pub outcome: RunOutcome,
}

/// How a run finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunOutcome {
    Success {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<StopReason>,
    },
    /// Every interrupt raised in this run that is still open (≥ 1).
    Interrupt { interrupt_ids: Vec<String> },
}

/// ACP stop reasons that end a run successfully.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    /// Not ACP's: the agent stopped itself and waits for the person's word. The run is over, and
    /// the next message goes on; until then the task counts as waiting, not as done.
    NeedsPerson,
}

/// A run ended with an error or was cancelled (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunError {
    pub reason: RunErrorReason,
    /// `expired`, `harness_exited`, `protocol`, `timeout`, `budget`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

/// Why a run errored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunErrorReason {
    Cancelled,
    Error,
}

// ---- 4.2 Text and reasoning ---------------------------------------------------------------

/// `role` of a text message: always `"assistant"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AssistantRole {
    #[default]
    #[serde(rename = "assistant")]
    Assistant,
}

/// `role` of a reasoning message: always `"reasoning"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReasoningRole {
    #[default]
    #[serde(rename = "reasoning")]
    Reasoning,
}

/// Opens an assistant message (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMessageStart {
    pub message_id: String,
    pub role: AssistantRole,
}

/// A non-empty text chunk of an open assistant message (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMessageContent {
    pub message_id: String,
    pub delta: String,
}

/// Closes an assistant message (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMessageEnd {
    pub message_id: String,
}

/// Opens a reasoning block (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningMessageStart {
    pub message_id: String,
    pub role: ReasoningRole,
}

/// A non-empty text chunk of an open reasoning block (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningMessageContent {
    pub message_id: String,
    pub delta: String,
}

/// Closes a reasoning block (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningMessageEnd {
    pub message_id: String,
}

// ---- 4.3 Tool calls -----------------------------------------------------------------------

/// Creates a tool call or merges changed fields into it (upsert, scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallStart {
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolCallOpenStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<Location>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_message_id: Option<String>,
}

/// ACP `ToolKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

/// Status of a tool call that is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOpenStatus {
    Pending,
    InProgress,
}

/// A file location a tool call touches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
}

/// The full tool input (ACP `rawInput`; replaces earlier args, scope: run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallArgs {
    pub tool_call_id: String,
    pub raw_input: Value,
}

/// Tool output (replaces the stored result, scope: run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub tool_call_id: String,
    pub content: Vec<ContentPart>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_output: Option<Value>,
}

/// The tool call reached a final status (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallEnd {
    pub tool_call_id: String,
    pub status: ToolCallEndStatus,
    /// Dec 31: every file the call changed, where its diffs tell only some (Teumi from 0.1.22,
    /// `com.howlerops.teumi/files` in the `_meta` of the step's end). Absent: its diffs are all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<ChangedFiles>,
}

/// The names of the files a tool call changed: at most [`ChangedFiles::MOST`], then how many more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFiles {
    pub files: Vec<ChangedFile>,
    #[serde(default)]
    pub more: u64,
}

impl ChangedFiles {
    /// The most names one end carries (Teumi names 2,000, about 100 KB).
    pub const MOST: usize = 2000;
    /// The most bytes of names one end carries, so that it stays well inside an envelope
    /// (`MAX_ENVELOPE_BYTES`, 256 KiB) however long the paths are; the rest is counted.
    pub const BYTES: usize = 128 * 1024;
}

/// One changed file: its path from the session's folder, and whether the call made it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new: bool,
}

/// Final tool call status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallEndStatus {
    Completed,
    Failed,
}

// ---- 4.4 Activity -------------------------------------------------------------------------

/// A structured activity keyed by `activity_id` (scope: run).
///
/// `content` is typed by `activity_type`; use [`Activity::content_as`] with [`DiffContent`],
/// [`PlanContent`], [`TerminalContent`] or [`PolicyContent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub activity_id: String,
    pub activity_type: ActivityType,
    pub mode: ActivityMode,
    /// Required for `snapshot` and `append`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Map<String, Value>>,
    /// Required for `patch` (RFC 6902).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<Vec<PatchOp>>,
}

impl Activity {
    /// Parses `content` as the typed content for this activity type.
    pub fn content_as<T: serde::de::DeserializeOwned>(&self) -> Option<serde_json::Result<T>> {
        self.content
            .as_ref()
            .map(|content| serde_json::from_value(Value::Object(content.clone())))
    }
}

/// Kind of activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityType {
    Diff,
    Plan,
    Terminal,
    Policy,
}

/// How an activity event applies to the stored activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityMode {
    Snapshot,
    Append,
    Patch,
}

/// `content` of a `diff` activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub path: String,
    /// `None` (JSON `null` or absent) for a new file.
    #[serde(default)]
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk: Option<Chunk>,
}

/// Position of a chunk in a split diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub index: u64,
    pub last: bool,
}

/// `content` of a `plan` activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanContent {
    pub entries: Vec<PlanEntry>,
}

/// One plan entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanPriority,
    pub status: PlanStatus,
}

/// Plan entry priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPriority {
    High,
    Medium,
    Low,
}

/// Plan entry status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// `content` of a `terminal` activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalContent {
    pub terminal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<TerminalExit>,
}

/// How a terminal command ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExit {
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub signal: Option<String>,
}

/// `content` of a `policy` activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyContent {
    pub tool_call_id: String,
    pub decision: PolicyDecision,
    pub rule: String,
}

/// An auto-allow decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    Deny,
}

/// One RFC 6902 operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchOp {
    pub op: PatchOpKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

/// RFC 6902 operation names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchOpKind {
    Add,
    Remove,
    Replace,
    Move,
    Copy,
    Test,
}

// ---- 4.5 Interrupts -----------------------------------------------------------------------

/// The run needs a human (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interrupt {
    pub interrupt_id: String,
    pub kind: InterruptKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<InterruptOption>>,
    /// form: JSON Schema of the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_schema: Option<Map<String, Value>>,
    /// auth: URL to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// What kind of human input an interrupt needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptKind {
    Approval,
    Form,
    Auth,
}

/// An ACP `PermissionOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
}

/// ACP `PermissionOptionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

/// The first accepted answer to an interrupt, or its cancellation / expiry (scope: task).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterruptResolved {
    pub interrupt_id: String,
    pub outcome: ResolvedOutcome,
    pub resolved_by: Actor,
}

/// How an interrupt was resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResolvedOutcome {
    Selected { option_id: String },
    Submitted { data: Value },
    Cancelled,
    Expired,
    Declined,
}

// ---- 4.6 State ----------------------------------------------------------------------------

/// Full state for one scope (scope: thread).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub scope: StateScope,
    pub snapshot: Map<String, Value>,
}

/// An RFC 6902 patch against the last snapshot of one scope (scope: thread).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateDelta {
    pub scope: StateScope,
    pub patch: Vec<PatchOp>,
}

/// Which state a snapshot or delta is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateScope {
    Session,
    Usage,
    Thread,
    Flow,
}

// ---- 4.7 Subagents and steps --------------------------------------------------------------

/// A child task on another agent started (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentStarted {
    pub subagent_run_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_subagent_run_id: Option<String>,
}

/// The child task completed (scope: run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentFinished {
    pub subagent_run_id: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<Value>,
}

/// The child task failed or was cancelled (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentError {
    pub subagent_run_id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// A flow step began (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepStarted {
    /// Dotted path, e.g. `implement.verify`.
    pub step_id: String,
    pub step_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<u64>,
}

/// A flow step ended (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepFinished {
    pub step_id: String,
    pub step_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<u64>,
    pub outcome: StepOutcome,
}

/// How a flow step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    Success,
    Failed,
    Skipped,
    Cancelled,
}

/// A child thread's event nested in its parent, or an unmapped source event (scope: run).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Raw {
    pub source: RawEventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_thread_id: Option<String>,
    /// A full child envelope for `child`; the source event otherwise.
    pub event: Map<String, Value>,
}

/// Where a `Raw` event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawEventSource {
    Child,
    Acp,
    A2a,
    Flow,
}

// ---- 4.8 Checkpoints and presence ---------------------------------------------------------

/// A per-turn checkpoint was taken (scope: run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub checkpoint_id: String,
    pub kind: CheckpointKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_changed: Option<u64>,
}

/// Kind of checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    ShadowGit,
    Backup,
    Snapshot,
}

/// The machine hosting this thread changed presence (scope: thread).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub machine_id: String,
    pub state: MachinePresence,
    pub since: String,
}

/// A named event a producer adds about its thread (scope: thread, like AG-UI's `CUSTOM`). The
/// hub acts on the names it knows and stores the rest like any event. Known names:
///
/// - [`Custom::PR_OPENED`]: a sandbox runner opened a pull request for a task (M6-001), with
///   `value` `{task_id?, repo, number, url, draft}` (turn-event.md §4.8).
/// - [`Custom::PR_FAILED`]: a sandbox runner could not push or open a task's pull request for a
///   repo (M1A-017a), with `value` `{task_id?, repo, reason}`, the reason one short scrubbed line.
/// - [`Custom::REPO_CLONE_FAILED`]: a sandbox runner could not clone one of the workspace's repos,
///   with `value` `{task_id?, repo, reason}`, sent with the launch thread's first prompt.
/// - [`Custom::RUN_LOST`]: a runner that restarted found this task's run open in its store, with
///   `value` `{task_id}`; the hub closes what is open and ends the run with `runner_restarted`.
/// - [`Custom::PR_UNCHANGED`]: a run finished with nothing to review in a repo, so no pull request
///   (M7-012e), with `value` `{task_id?, repo}`.
/// - [`Custom::CHECKPOINT_FAILED`]: a sandbox runner could not checkpoint a turn (M1A-012), with
///   `value` `{task_id, turn, label, message}`.
/// - [`Custom::STEER_DELIVERED`]: the agent took a message in the middle of a task, with `value`
///   `{task_id, message_id, parts, author}`.
/// - [`Custom::STEER_REFUSED`]: it did not take one, with `value` `{task_id, command, code}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Custom {
    pub name: String,
    #[serde(default)]
    pub value: Map<String, Value>,
}

impl Custom {
    /// A pull request was opened (M6-001).
    pub const PR_OPENED: &'static str = "pr_opened";
    /// A repo's pull request flow failed: nothing was opened for it (M1A-017a).
    pub const PR_FAILED: &'static str = "pr_failed";
    /// A repo of the workspace could not be cloned, so it is not there (Dec 29).
    pub const REPO_CLONE_FAILED: &'static str = "repo_clone_failed";
    /// The runner restarted while this task's run was open, so the run is lost (Dec 29): the hub
    /// ends it.
    pub const RUN_LOST: &'static str = "run_lost";
    /// The hub saw the thread's machine start a new runner process (another `boot:` feature in
    /// its hello), so whatever that machine had taken and not finished is lost (Dec 29). Written
    /// by the hub with `value` `{machine_id}`.
    pub const RUNNER_RESTARTED: &'static str = "runner_restarted";
    /// The runner refused a message for this thread as unknown (`unknown_thread`): it came back
    /// from an older backup, or none (Dec 29). Written by the hub with `value` `{task_id}`; the
    /// thread sends that message again once, with the conversation as a note.
    pub const SESSION_LOST: &'static str = "session_lost";
    /// The hub sent a message again to a fresh session, with the earlier turns as a note for the
    /// agent (Dec 29). `value`: `{task_id, turns, left_out}`: the turns the note holds, and how
    /// many older ones it left out.
    pub const MESSAGE_RESENT: &'static str = "message_resent";
    /// The agent asked the person something the runner could not read; the agent got an error,
    /// which it takes as a no (M1A-018c).
    pub const AGENT_REQUEST_UNREADABLE: &'static str = "agent_request_unreadable";
    /// The agent withdrew a question nobody answered in time (`$/cancel_request`); it took that
    /// as a no and goes on (M4-014e). `value`: `{interrupt_id}`.
    pub const QUESTION_WITHDRAWN: &'static str = "question_withdrawn";
    /// AGENTS.md or CLAUDE.md changed in a repo with no yes from the person (M4-014e). `value`:
    /// `{task_id, repo, left_out: [path], committed: [path]}`: `left_out` stayed out of the
    /// task's commit; `committed` the agent committed itself, flagged in the pull request.
    pub const INSTRUCTION_CHANGE_HELD: &'static str = "instruction_change_held";
    /// A run finished with no change to review in a repo: no pull request (M7-012e).
    pub const PR_UNCHANGED: &'static str = "pr_unchanged";
    /// A turn's checkpoint (shadow commit or backup) failed; the turn itself did not (M1A-012).
    pub const CHECKPOINT_FAILED: &'static str = "checkpoint_failed";
    /// The agent has a message that a `steer` command carried to it while it worked (tunnel.md
    /// §3.5). Said once, before the end of the task, and never with a `command_result`.
    pub const STEER_DELIVERED: &'static str = "steer_delivered";
    /// A `steer` command was refused or never reached its machine: the message waits for its turn.
    /// The hub says it, never a runner.
    pub const STEER_REFUSED: &'static str = "steer_refused";
}

/// Machine presence as clients see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MachinePresence {
    Online,
    Asleep,
    Offline,
}
