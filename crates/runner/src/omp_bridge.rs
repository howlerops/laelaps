//! The omp bridge (ledger M7-006; plan rev 7 §4 "two ways to run omp, one event stream").
//!
//! When omp runs interactively (its own TUI in a Herdr pane), `sm` does not drive it over ACP.
//! Instead the `@sprite-machine/omp-bridge` extension (`packages/omp-bridge`) writes one JSON
//! line per session event to a unix socket `sm` listens on (docs/specs/omp-bridge.md).
//! [`OmpBridge`] turns those lines into TurnEvents for the hub.
//!
//! It does that by restating each line as the ACP message an ACP harness would have sent and
//! feeding it to the same [`AcpTurnMapper`] that maps `omp acp` (and every other harness). So
//! runs, messages, tool calls, approvals and the pause/resume rules of turn-event.md §5 are the
//! same whether omp runs headless or in a pane, and the hub cannot tell them apart.
//!
//! Approvals: an answerable `approval_requested` becomes `Interrupt{approval}` with three
//! options (`allow_once`, `allow_always` for omp's "this session", `reject_once`). When the hub
//! answers, [`OmpBridge::answer`] gives the line to write back to the extension, which calls
//! omp's `ctx.resolveToolApproval`. When the person answers in omp's own dialog first, the
//! extension reports `approval_resolved{by: "local"}` and the bridge resolves the interrupt
//! itself. An approval the extension cannot answer (omp's provider safety checks, restricted
//! folders) is not offered to the hub at all.

use std::collections::BTreeMap;
use std::sync::Arc;

use protocol::acp;
use protocol::mapping::acp_turn::{AcpTurnMapper, IdSource, LocalPrompt, StartTask};
use protocol::turn_event::{
    Actor, ActorKind, ContentPart, Envelope, ResolvedOutcome, format_timestamp,
};
use serde_json::{Value, json};
use sidecar::bridge::{IdGenerator, UlidIds};

/// The bridge line protocol version this build speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// How long the hub may take to answer an approval before the runner expires it.
pub const APPROVAL_TTL_MS: u64 = 15 * 60 * 1000;

/// Option ids offered for an omp approval, and the omp answer each one stands for.
pub const OPTIONS: [(&str, &str, &str, &str); 3] = [
    ("allow_once", "Allow once", "allow_once", "once"),
    (
        "allow_always",
        "Allow for this session",
        "allow_always",
        "session",
    ),
    ("reject_once", "Deny", "reject_once", "deny"),
];

/// One line from the omp extension.
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeMessage {
    Session {
        session_id: String,
        cwd: Option<String>,
    },
    RunStarted {
        prompt: String,
    },
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    MessageEnd,
    ToolStart {
        tool_call_id: String,
        tool_name: String,
        args: Value,
    },
    ToolEnd {
        tool_call_id: String,
        is_error: bool,
        result: Value,
    },
    ApprovalRequested {
        approval_id: String,
        tool_call_id: String,
        tool_name: String,
        prompt: Option<String>,
        answerable: bool,
    },
    ApprovalResolved {
        approval_id: String,
        approved: bool,
        by_extension: bool,
    },
    RunFinished {
        stop_reason: String,
    },
    RunError {
        message: String,
    },
    Shutdown,
}

/// Why a line could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineError {
    NotJson,
    /// `v` is missing or not [`PROTOCOL_VERSION`].
    Version,
    /// A kind this build does not know; callers skip it (a newer extension).
    UnknownKind(String),
    /// A known kind without a field it needs.
    Missing(&'static str),
}

fn text(v: &Value, key: &'static str) -> Result<String, LineError> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(LineError::Missing(key))
}

fn opt_text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Parses one line from the extension.
pub fn parse_line(line: &str) -> Result<BridgeMessage, LineError> {
    let v: Value = serde_json::from_str(line).map_err(|_| LineError::NotJson)?;
    if v.get("v").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
        return Err(LineError::Version);
    }
    let kind = text(&v, "kind")?;
    Ok(match kind.as_str() {
        "session" => BridgeMessage::Session {
            session_id: text(&v, "session_id")?,
            cwd: opt_text(&v, "cwd"),
        },
        "run_started" => BridgeMessage::RunStarted {
            prompt: text(&v, "prompt")?,
        },
        "text_delta" => BridgeMessage::TextDelta {
            delta: text(&v, "delta")?,
        },
        "thinking_delta" => BridgeMessage::ThinkingDelta {
            delta: text(&v, "delta")?,
        },
        "message_end" => BridgeMessage::MessageEnd,
        "tool_start" => BridgeMessage::ToolStart {
            tool_call_id: text(&v, "tool_call_id")?,
            tool_name: text(&v, "tool_name")?,
            args: v.get("args").cloned().unwrap_or(Value::Null),
        },
        "tool_end" => BridgeMessage::ToolEnd {
            tool_call_id: text(&v, "tool_call_id")?,
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            result: v.get("result").cloned().unwrap_or(Value::Null),
        },
        "approval_requested" => BridgeMessage::ApprovalRequested {
            approval_id: text(&v, "approval_id")?,
            tool_call_id: text(&v, "tool_call_id")?,
            tool_name: text(&v, "tool_name")?,
            prompt: opt_text(&v, "prompt"),
            answerable: v
                .get("answerable")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        "approval_resolved" => BridgeMessage::ApprovalResolved {
            approval_id: text(&v, "approval_id")?,
            approved: v.get("approved").and_then(Value::as_bool).unwrap_or(false),
            by_extension: v.get("by").and_then(Value::as_str) == Some("extension"),
        },
        "run_finished" => BridgeMessage::RunFinished {
            stop_reason: opt_text(&v, "stop_reason").unwrap_or_else(|| "stop".to_owned()),
        },
        "run_error" => BridgeMessage::RunError {
            message: text(&v, "message")?,
        },
        "shutdown" => BridgeMessage::Shutdown,
        _ => return Err(LineError::UnknownKind(kind)),
    })
}

/// The ACP `ToolKind` for an omp tool name, so clients show the right icon.
pub fn tool_kind(tool_name: &str) -> &'static str {
    match tool_name {
        "read" | "ls" | "find" => "read",
        "edit" | "write" | "notebook" | "apply_patch" => "edit",
        "grep" | "search" | "ast_grep" | "lsp" => "search",
        "bash" | "python" | "ssh" | "exec" => "execute",
        "fetch" | "web_search" | "browser" => "fetch",
        "todo_write" | "think" => "think",
        _ => "other",
    }
}

/// The text parts of an omp tool result (`{content: [{type: "text", text}]}`).
fn result_text(result: &Value) -> Vec<Value> {
    result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .map(|text| json!({"type": "content", "content": {"type": "text", "text": text}}))
        .collect()
}

/// The person at the keyboard, recorded on prompts typed into omp and on approvals answered in
/// omp's own dialog.
pub fn local_user() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "local".to_owned(),
        name: None,
        device_id: None,
    }
}

/// The mapper's ids from the shared generator: ULIDs in use, so ids never repeat when `sm`
/// restarts on the same thread.
struct Ids(Arc<dyn IdGenerator>);

impl IdSource for Ids {
    fn next_id(&mut self, prefix: &str) -> String {
        self.0.next_id(prefix)
    }
}

impl std::fmt::Debug for Ids {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ids")
    }
}

/// One omp session's bridge state (one hub thread).
#[derive(Debug)]
pub struct OmpBridge {
    mapper: AcpTurnMapper<Ids>,
    ids: Ids,
    session_id: String,
    machine_id: Option<String>,
    /// Open interrupt id → omp approval id.
    open: BTreeMap<String, String>,
}

impl OmpBridge {
    /// A bridge with ULID ids (`task_…`, `run_…`, `int_…`).
    pub fn new(thread_id: impl Into<String>, machine_id: Option<String>) -> Self {
        Self::with_ids(thread_id, machine_id, Arc::new(UlidIds::new()))
    }

    /// A bridge with ids from `ids` (tests use `SequentialGenerator`).
    pub fn with_ids(
        thread_id: impl Into<String>,
        machine_id: Option<String>,
        ids: Arc<dyn IdGenerator>,
    ) -> Self {
        Self {
            mapper: AcpTurnMapper::new(thread_id, Ids(ids.clone())),
            ids: Ids(ids),
            session_id: "omp".to_owned(),
            machine_id,
            open: BTreeMap::new(),
        }
    }

    /// The omp session id from the extension's first line, once seen.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Interrupts the hub may still answer.
    pub fn open_interrupts(&self) -> impl Iterator<Item = &str> {
        self.open.keys().map(String::as_str)
    }

    fn update(&mut self, update: Value, ts: &str) -> Vec<Envelope> {
        let notification = json!({"sessionId": self.session_id, "update": update});
        self.mapper
            .on_session_update_json(&notification, ts)
            .unwrap_or_default()
    }

    /// Maps one line from the extension, received at `now_ms` (Unix milliseconds), to
    /// TurnEvents.
    pub fn on_message(&mut self, msg: BridgeMessage, now_ms: u64) -> Vec<Envelope> {
        let ts = &format_timestamp(now_ms);
        match msg {
            BridgeMessage::Session { session_id, .. } => {
                self.session_id = session_id;
                Vec::new()
            }
            BridgeMessage::RunStarted { prompt } => {
                let mut start = StartTask::new(self.ids.next_id("task_"));
                start.agent_id = Some("omp".to_owned());
                start.machine_id = self.machine_id.clone();
                // omp's own TUI takes the prompt, so the hub has not seen it: the runner
                // records it (client-api.md §6, like a prompt typed into `sm`).
                start.user_message = Some(LocalPrompt {
                    parts: vec![ContentPart::Text { text: prompt }],
                    author: local_user(),
                });
                self.mapper.start_task(start, ts)
            }
            BridgeMessage::TextDelta { delta } => self.update(
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": delta}}),
                ts,
            ),
            BridgeMessage::ThinkingDelta { delta } => self.update(
                json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": delta}}),
                ts,
            ),
            // The mapper closes an open message when the next one or a tool call starts.
            BridgeMessage::MessageEnd => Vec::new(),
            BridgeMessage::ToolStart {
                tool_call_id,
                tool_name,
                args,
            } => self.update(
                json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": tool_call_id,
                    "title": tool_name,
                    "kind": tool_kind(&tool_name),
                    "status": "in_progress",
                    "rawInput": args,
                }),
                ts,
            ),
            BridgeMessage::ToolEnd {
                tool_call_id,
                is_error,
                result,
            } => self.update(
                json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": tool_call_id,
                    "status": if is_error { "failed" } else { "completed" },
                    "content": result_text(&result),
                }),
                ts,
            ),
            BridgeMessage::ApprovalRequested {
                approval_id,
                tool_call_id,
                tool_name,
                prompt,
                answerable,
            } => {
                if !answerable {
                    // Only omp's own dialog can answer it; the hub would show a dead button.
                    return Vec::new();
                }
                let interrupt_id = self.ids.next_id("int_");
                let request = json!({
                    "sessionId": self.session_id,
                    "toolCall": {
                        "toolCallId": tool_call_id,
                        "title": prompt.unwrap_or_else(|| tool_name.clone()),
                        "kind": tool_kind(&tool_name),
                        "status": "pending",
                    },
                    "options": OPTIONS
                        .iter()
                        .map(|(id, name, kind, _)| json!({"optionId": id, "name": name, "kind": kind}))
                        .collect::<Vec<_>>(),
                });
                let Ok(request) = serde_json::from_value::<acp::RequestPermissionRequest>(request)
                else {
                    return Vec::new();
                };
                let expires_at = format_timestamp(now_ms + APPROVAL_TTL_MS);
                self.open.insert(interrupt_id.clone(), approval_id);
                self.mapper
                    .on_request_permission(&request, &interrupt_id, &expires_at, ts)
            }
            BridgeMessage::ApprovalResolved {
                approval_id,
                approved,
                by_extension,
            } => {
                let Some(interrupt_id) = self
                    .open
                    .iter()
                    .find(|(_, a)| **a == approval_id)
                    .map(|(i, _)| i.clone())
                else {
                    return Vec::new();
                };
                self.open.remove(&interrupt_id);
                let mut out = if by_extension {
                    // The hub's answer: it has already emitted InterruptResolved.
                    self.mapper.note_interrupt_resolved(&interrupt_id);
                    Vec::new()
                } else {
                    let option = if approved { "allow_once" } else { "reject_once" };
                    self.mapper.on_interrupt_resolved(
                        &interrupt_id,
                        ResolvedOutcome::Selected {
                            option_id: option.to_owned(),
                        },
                        local_user(),
                        ts,
                    )
                };
                out.extend(self.mapper.resume(ts));
                out
            }
            BridgeMessage::RunFinished { stop_reason } => {
                let reason = match stop_reason.as_str() {
                    "length" => acp::StopReason::MaxTokens,
                    "aborted" => acp::StopReason::Cancelled,
                    _ => acp::StopReason::EndTurn,
                };
                self.mapper.on_prompt_response(reason, ts)
            }
            BridgeMessage::RunError { message } => self.mapper.on_error("harness", &message, ts),
            BridgeMessage::Shutdown => {
                self.open.clear();
                if self.mapper.task_id().is_some() {
                    self.mapper
                        .on_error("harness_exited", "omp exited during the run", ts)
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// The hub answered `interrupt_id` with `option_id`: the line to write to the extension, or
    /// `None` when the interrupt is not open here or the option is not one of [`OPTIONS`]. The
    /// interrupt stays open until the extension reports `approval_resolved`.
    pub fn answer(&self, interrupt_id: &str, option_id: &str) -> Option<String> {
        let approval_id = self.open.get(interrupt_id)?;
        let answer = OPTIONS
            .iter()
            .find(|(id, ..)| *id == option_id)
            .map(|(.., answer)| *answer)?;
        Some(format!(
            "{}\n",
            json!({"kind": "resolve_approval", "approval_id": approval_id, "answer": answer})
        ))
    }
}

/// `sm omp-bridge --listen <socket>`: takes one omp session at a time on `socket` and writes each
/// TurnEvent it maps to `out` as a JSON line, stamped with `seq` from 1. The hub connection
/// (forwarding these and the hub's answers) is the next step of M7-006; this is the local half,
/// used by `packages/omp-bridge/e2e/run.sh` to check real omp end to end.
pub async fn listen_and_print(
    socket: &std::path::Path,
    thread_id: &str,
    mut out: impl std::io::Write,
) -> anyhow::Result<()> {
    use protocol::turn_event::ThreadSeq;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let _ = std::fs::remove_file(socket);
    let listener = tokio::net::UnixListener::bind(socket)?;
    let (stream, _) = listener.accept().await?;
    let mut lines = BufReader::new(stream).lines();
    let mut bridge = OmpBridge::new(thread_id, None);
    let mut seq = ThreadSeq::new();
    while let Some(line) = lines.next_line().await? {
        let msg = match parse_line(&line) {
            Ok(msg) => msg,
            Err(err) => {
                tracing::debug!(?err, "skipping omp bridge line");
                continue;
            }
        };
        let done = msg == BridgeMessage::Shutdown;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        for envelope in bridge.on_message(msg, now_ms) {
            let envelope = seq.stamp(envelope)?;
            writeln!(out, "{}", serde_json::to_string(&envelope)?)?;
        }
        out.flush()?;
        if done {
            break;
        }
    }
    let _ = std::fs::remove_file(socket);
    Ok(())
}

// ---- the hub side (M7-006 part 2) ---------------------------------------------------------

/// The socket file `sm rc` listens on: `<state dir>/omp.sock`. omp sessions find it through
/// `SM_OMP_BRIDGE`.
pub fn socket_path(state_dir: &std::path::Path) -> std::path::PathBuf {
    state_dir.join("omp.sock")
}

/// Registers a runner-started thread with the hub (`TunnelSink` in use, a fake in tests).
pub trait ThreadOpener: Send + Sync + 'static {
    fn open_thread(
        &self,
        thread_id: &str,
        title: &str,
        workspace: &str,
    ) -> Result<(), sidecar::bridge::SinkError>;
}

impl ThreadOpener for crate::tunnel::TunnelSink {
    fn open_thread(
        &self,
        thread_id: &str,
        title: &str,
        workspace: &str,
    ) -> Result<(), sidecar::bridge::SinkError> {
        self.mark_local_thread(thread_id);
        self.thread_open(
            thread_id,
            title,
            "omp",
            &protocol::tunnel::Workspace {
                path: workspace.to_owned(),
                branch: None,
                spawn: None,
            },
        )
        .map(|_| ())
    }
}

/// The hub thread for an omp session: stable, so a resumed omp session lands in the same thread.
pub fn thread_id_for(session_id: &str) -> String {
    let clean: String = session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(64)
        .collect();
    if clean.is_empty() {
        UlidIds::new().next_id("th_omp_")
    } else {
        format!("th_omp_{}", clean.to_ascii_lowercase())
    }
}

/// What the router needs to send a thread's hub commands to its omp session.
#[derive(Debug)]
pub struct Attached {
    pub thread_id: String,
    pub commands: tokio::sync::mpsc::UnboundedSender<sidecar::bridge::IncomingCommand>,
}

/// Runs one omp connection: waits for the `session` line, opens the hub thread, then sends
/// each line's TurnEvents to `sink` and applies the hub's commands for that thread
/// (`approval` → `resolve_approval`, `cancel` → `cancel`; others are refused). Each command is
/// acked on `processed` once applied or refused. Returns the thread id (if one was opened)
/// when omp disconnects.
pub async fn serve<S, O>(
    stream: tokio::net::UnixStream,
    sink: S,
    opener: &O,
    machine_id: Option<String>,
    attach: tokio::sync::mpsc::UnboundedSender<Attached>,
    processed: tokio::sync::mpsc::UnboundedSender<(u64, String)>,
) -> anyhow::Result<Option<String>>
where
    S: sidecar::bridge::EventSink,
    O: ThreadOpener,
{
    use protocol::tunnel::{Command, CommandErrorCode, Outcome};
    use sidecar::bridge::CommandFailure;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or_default()
    };
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();

    // The session line comes first; nothing is sent before the thread is open.
    let (session_id, cwd) = loop {
        let Some(line) = lines.next_line().await? else {
            return Ok(None);
        };
        if let Ok(BridgeMessage::Session { session_id, cwd }) = parse_line(&line) {
            break (session_id, cwd);
        }
    };
    let thread_id = thread_id_for(&session_id);
    let workspace = cwd.unwrap_or_default();
    let title = std::path::Path::new(&workspace)
        .file_name()
        .map(|name| format!("omp · {}", name.to_string_lossy()))
        .unwrap_or_else(|| "omp".to_owned());
    opener.open_thread(&thread_id, &title, &workspace)?;
    let mut bridge = OmpBridge::new(&thread_id, machine_id);
    bridge.on_message(
        BridgeMessage::Session {
            session_id,
            cwd: None,
        },
        now(),
    );
    let (tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let _ = attach.send(Attached {
        thread_id: thread_id.clone(),
        commands: tx,
    });

    let mut shut_down = false;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                let msg = match parse_line(&line) {
                    Ok(msg) => msg,
                    Err(err) => {
                        tracing::debug!(?err, "skipping omp bridge line");
                        continue;
                    }
                };
                shut_down |= msg == BridgeMessage::Shutdown;
                let envelopes = bridge.on_message(msg, now());
                if !envelopes.is_empty() {
                    sink.send(envelopes).await.map_err(|e| anyhow::anyhow!(e.0))?;
                }
                if shut_down {
                    break;
                }
            }
            Some(incoming) = commands.recv() => {
                let reply = match &incoming.command {
                    Command::Approval { interrupt_id, outcome, .. } => {
                        let option = match outcome {
                            Outcome::Selected { option_id } => option_id.as_str(),
                            // A cancelled approval is a no.
                            _ => "reject_once",
                        };
                        bridge.answer(interrupt_id, option).ok_or((
                            CommandErrorCode::UnknownInterrupt,
                            format!("no open omp approval {interrupt_id}"),
                        ))
                    }
                    Command::Cancel { .. } => Ok("{\"kind\":\"cancel\"}\n".to_owned()),
                    _ => Err((
                        CommandErrorCode::Unsupported,
                        "this omp session runs in its own terminal; prompt it there".to_owned(),
                    )),
                };
                match reply {
                    Ok(line) => write.write_all(line.as_bytes()).await?,
                    Err((code, message)) => {
                        sink.command_result(CommandFailure {
                            idempotency_key: incoming.idempotency_key.clone(),
                            code,
                            message,
                        })
                        .await
                        .map_err(|e| anyhow::anyhow!(e.0))?;
                    }
                }
                let _ = processed.send((incoming.seq, incoming.idempotency_key));
            }
        }
    }
    if !shut_down {
        let envelopes = bridge.on_message(BridgeMessage::Shutdown, now());
        if !envelopes.is_empty() {
            sink.send(envelopes)
                .await
                .map_err(|e| anyhow::anyhow!(e.0))?;
        }
    }
    Ok(Some(thread_id))
}

/// Listens on `socket` (mode 0600) and runs [`serve`] for each omp session that connects.
/// Connections end on their own; the listener runs until the task is dropped.
pub async fn listen<S, O>(
    socket: std::path::PathBuf,
    sink: S,
    opener: Arc<O>,
    machine_id: Option<String>,
    attach: tokio::sync::mpsc::UnboundedSender<Attached>,
    processed: tokio::sync::mpsc::UnboundedSender<(u64, String)>,
) -> anyhow::Result<()>
where
    S: sidecar::bridge::EventSink + Clone,
    O: ThreadOpener,
{
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (stream, _) = listener.accept().await?;
        let (sink, opener, machine_id, attach, processed) = (
            sink.clone(),
            opener.clone(),
            machine_id.clone(),
            attach.clone(),
            processed.clone(),
        );
        tokio::spawn(async move {
            if let Err(err) = serve(stream, sink, &*opener, machine_id, attach, processed).await {
                tracing::warn!("omp bridge session ended: {err:#}");
            }
        });
    }
}
