//! The ACP client: JSON-RPC 2.0 over newline-delimited JSON to one agent connection.
//!
//! [`AcpClient`] talks to one agent, either a child process it spawns
//! ([`AcpClient::spawn`], killed on drop) or any reader and writer pair
//! ([`AcpClient::connect`]). It advertises the client capabilities the runner supports
//! ([`client_capabilities`]) and keeps the session table ([`super::sessions`]). Each
//! `session/update` goes to the channel the caller passes in. Requests the agent sends
//! (permissions, elicitation, `fs/*`, `terminal/*`) go to the caller's [`ClientHandler`].
//!
//! One prompt runs at a time per session. A prompt sent while one is in flight waits as a
//! pending task and runs after it. `session/cancel` ends the running prompt with
//! `cancelled`, and any permission or elicitation request the agent is waiting on is
//! answered with a cancel.
//!
//! The client also remembers what each session advertises (its modes and config options, from
//! the `session/new`, `session/load` or `session/resume` response and the later
//! `current_mode_update` / `config_option_update`), so the bridge can check a `session_config`
//! command before it reaches the agent ([`AcpClient::advertised`]).

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use protocol::acp::{
    CancelNotification, ClientCapabilities, ContentBlock, CreateElicitationRequest,
    CreateElicitationResponse, CreateTerminalRequest, CreateTerminalResponse, ElicitationAction,
    ElicitationCapabilities, ElicitationFormCapabilities, ElicitationMode, ElicitationScope,
    ElicitationUrlCapabilities, FileSystemCapabilities, Implementation, InitializeRequest,
    InitializeResponse, KillTerminalRequest, KillTerminalResponse, LoadSessionResponse, McpServer,
    NewSessionRequest, NewSessionResponse, PromptRequest, PromptResponse, ReadTextFileRequest,
    ReadTextFileResponse, ReleaseTerminalRequest, ReleaseTerminalResponse,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionResponse, SessionConfigId, SessionConfigOption, SessionConfigOptionValue,
    SessionId, SessionModeId, SessionModeState, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, SetSessionModeRequest,
    StopReason, TerminalOutputRequest, TerminalOutputResponse, WaitForTerminalExitRequest,
    WaitForTerminalExitResponse, WriteTextFileRequest, WriteTextFileResponse,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::sessions::{PendingTask, PromptResult, SessionTable, TaskId, lock};

const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

/// Errors from the ACP client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// Reading from or writing to the agent failed, or the child could not be spawned.
    #[error("I/O error talking to the agent: {0}")]
    Io(#[from] std::io::Error),
    /// A message could not be encoded or decoded.
    #[error("malformed ACP message: {0}")]
    Json(#[from] serde_json::Error),
    /// The agent answered a request with a JSON-RPC error.
    #[error("agent error {code}: {message}")]
    Rpc {
        /// The JSON-RPC error code.
        code: i64,
        /// The JSON-RPC error message.
        message: String,
    },
    /// The connection closed before the request was answered.
    #[error("the agent connection is closed")]
    Closed,
    /// No session has this id.
    #[error("unknown session {0}")]
    UnknownSession(String),
    /// The pending task was removed before it ran.
    #[error("the pending task was removed before it ran")]
    Removed,
}

/// The client-side handler for requests the agent sends.
///
/// The client answers each request with what the handler returns. An `Err` becomes a
/// JSON-RPC internal error for the agent. A permission or elicitation request is answered
/// with a cancel, without asking the handler further, when the session is cancelled while
/// the handler is still working on it.
pub trait ClientHandler: Send + Sync + 'static {
    /// Answers `session/request_permission`.
    fn request_permission(
        &self,
        request: RequestPermissionRequest,
    ) -> impl Future<Output = anyhow::Result<RequestPermissionResponse>> + Send;

    /// The agent sent `method` (a question for the person) that does not parse, so it is
    /// answered with an error, which the agent takes as a no (M1A-018c). The bridge says so on
    /// the task. `session` is the request's `sessionId` when it has one.
    fn unreadable_request(&self, _method: &str, _session: Option<String>, _error: String) {}

    /// The agent withdrew a question it asked (`$/cancel_request`, M4-014e); it was answered
    /// `cancelled` and its handler future dropped. The bridge closes it on the task.
    fn question_withdrawn(&self) {}

    /// Answers `elicitation/create`, in form or URL mode.
    fn create_elicitation(
        &self,
        request: CreateElicitationRequest,
    ) -> impl Future<Output = anyhow::Result<CreateElicitationResponse>> + Send;

    /// Answers `fs/read_text_file`.
    fn read_text_file(
        &self,
        request: ReadTextFileRequest,
    ) -> impl Future<Output = anyhow::Result<ReadTextFileResponse>> + Send;

    /// Answers `fs/write_text_file`.
    fn write_text_file(
        &self,
        request: WriteTextFileRequest,
    ) -> impl Future<Output = anyhow::Result<WriteTextFileResponse>> + Send;

    /// Answers `terminal/create`.
    fn create_terminal(
        &self,
        request: CreateTerminalRequest,
    ) -> impl Future<Output = anyhow::Result<CreateTerminalResponse>> + Send;

    /// Answers `terminal/output`.
    fn terminal_output(
        &self,
        request: TerminalOutputRequest,
    ) -> impl Future<Output = anyhow::Result<TerminalOutputResponse>> + Send;

    /// Answers `terminal/wait_for_exit`.
    fn wait_for_terminal_exit(
        &self,
        request: WaitForTerminalExitRequest,
    ) -> impl Future<Output = anyhow::Result<WaitForTerminalExitResponse>> + Send;

    /// Answers `terminal/kill`.
    fn kill_terminal(
        &self,
        request: KillTerminalRequest,
    ) -> impl Future<Output = anyhow::Result<KillTerminalResponse>> + Send;

    /// Answers `terminal/release`.
    fn release_terminal(
        &self,
        request: ReleaseTerminalRequest,
    ) -> impl Future<Output = anyhow::Result<ReleaseTerminalResponse>> + Send;
}

/// The client capabilities the runner advertises in `initialize`: text file read and
/// write, terminals, and elicitation in form and URL modes.
pub fn client_capabilities() -> ClientCapabilities {
    let mut meta = serde_json::Map::new();
    // Teumi 0.1.19+: AGENTS.md and CLAUDE.md writes come as questions that a person answers
    // (M4-014e). The bridge never answers one by itself, in no-questions mode too.
    meta.insert(INSTRUCTION_WRITE_KEY.to_owned(), Value::Bool(true));
    ClientCapabilities::new()
        .fs(FileSystemCapabilities::new()
            .read_text_file(true)
            .write_text_file(true))
        .terminal(true)
        .elicitation(
            ElicitationCapabilities::new()
                .form(ElicitationFormCapabilities::new())
                .url(ElicitationUrlCapabilities::new()),
        )
        .meta(meta)
}

/// Teumi's `_meta` key: in `clientCapabilities`, the promise that a person answers instruction
/// file writes; in a `session/request_permission`'s params, that this question is one.
pub const INSTRUCTION_WRITE_KEY: &str = "com.howlerops.teumi/instructionWrite";

/// The modes and config options a session advertises. `None` means the agent did not advertise
/// that part of the session state.
#[derive(Debug, Clone, Default)]
pub struct Advertised {
    /// The current mode and the modes the session can switch to.
    pub modes: Option<SessionModeState>,
    /// The session's config options, with their current values.
    pub config_options: Option<Vec<SessionConfigOption>>,
}

impl Advertised {
    fn new(
        modes: Option<SessionModeState>,
        config_options: Option<Vec<SessionConfigOption>>,
    ) -> Self {
        Self {
            modes,
            config_options,
        }
    }
}

/// The receiving end of `session/update` notifications is the caller's own channel.
pub type UpdateSender = mpsc::UnboundedSender<SessionNotification>;

/// What the agent said, in the order it said it, for a caller that must keep that order.
#[derive(Debug)]
pub enum Said {
    /// The `params` of a `session/update` exactly as the agent sent them, parsed or not.
    Update(Value),
    /// The answer to the steer with this [`super::steer::SteerAnswer::id`] is ready. Also when
    /// the connection ended before the agent gave one.
    Answered(u64),
}

/// Where `session/update` goes as raw JSON. A bridge that must keep unknown fields (and updates
/// this build cannot parse) uses this instead of [`UpdateSender`].
pub type RawUpdateSender = mpsc::UnboundedSender<Said>;

/// Where the client sends `session/update`.
pub enum Updates {
    /// Parsed [`SessionNotification`]s; an update that does not parse is logged and dropped.
    Typed(UpdateSender),
    /// The raw `params`, whether or not they parse, and the answers to steers in their place.
    Raw(RawUpdateSender),
}

impl From<UpdateSender> for Updates {
    fn from(sender: UpdateSender) -> Self {
        Self::Typed(sender)
    }
}

impl From<RawUpdateSender> for Updates {
    fn from(sender: RawUpdateSender) -> Self {
        Self::Raw(sender)
    }
}

/// The two ends of one agent connection, and the process behind it when there is one.
pub struct Transport {
    reader: Box<dyn AsyncRead + Send + Unpin>,
    writer: Box<dyn AsyncWrite + Send + Unpin>,
    child: Option<Child>,
}

impl Transport {
    /// Messages from the agent are read from `reader`; requests to it are written to `writer`.
    pub fn new<R, W>(reader: R, writer: W) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        Self {
            reader: Box::new(reader),
            writer: Box::new(writer),
            child: None,
        }
    }

    /// [`Self::spawn`], with the agent's stderr read by `tail` (Dec 30): passed on to this
    /// process's stderr, and its last line kept, masked, for the reason a task ends with.
    pub fn spawn_tailed(
        mut command: Command,
        tail: &super::stderr::StderrTail,
    ) -> Result<Self, ClientError> {
        command.stderr(std::process::Stdio::piped());
        let mut transport = Self::spawn(command)?;
        if let Some(stderr) = transport
            .child
            .as_mut()
            .and_then(|child| child.stderr.take())
        {
            tail.follow(stderr);
        }
        Ok(transport)
    }

    /// Spawns an agent process and talks to it over its stdin and stdout. The process is killed
    /// when the client made from this transport is dropped. The agent's stderr is left as the
    /// command sets it.
    pub fn spawn(mut command: Command) -> Result<Self, ClientError> {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("agent stdin is not piped"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("agent stdout is not piped"))?;
        Ok(Self {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            child: Some(child),
        })
    }
}

/// A prompt submitted with [`AcpClient::submit`].
pub struct Submitted {
    /// The task id, for [`AcpClient::remove_pending`].
    pub task: TaskId,
    /// `true` when the session was busy and the task waits as a pending task.
    pub queued: bool,
    /// Resolves with the stop reason, or an error if the task is removed or the
    /// connection closes first.
    pub done: oneshot::Receiver<PromptResult>,
}

/// One connection to an ACP agent.
///
/// Dropping the client closes the connection, fails the waiting prompts, and kills the
/// agent process when the client spawned it.
pub struct AcpClient<H: ClientHandler> {
    pub(super) inner: Arc<Inner<H>>,
    reader: JoinHandle<()>,
    child: Option<Child>,
}

impl<H: ClientHandler> AcpClient<H> {
    /// Connects to an agent over any reader and writer. Messages from the agent are read
    /// from `reader` and requests to it are written to `writer`.
    pub fn connect<R, W>(reader: R, writer: W, handler: H, updates: UpdateSender) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        Self::from_transport(Transport::new(reader, writer), handler, updates)
    }

    /// Spawns an agent process and talks to it over its stdin and stdout. The process is
    /// killed when the client is dropped. The agent's stderr is left as the command sets it.
    pub fn spawn(command: Command, handler: H, updates: UpdateSender) -> Result<Self, ClientError> {
        Ok(Self::from_transport(
            Transport::spawn(command)?,
            handler,
            updates,
        ))
    }

    /// A client over `transport`, sending `session/update` to `updates` (typed or raw).
    pub fn from_transport(transport: Transport, handler: H, updates: impl Into<Updates>) -> Self {
        let Transport {
            reader,
            writer,
            child,
        } = transport;
        let inner = Arc::new(Inner {
            handler,
            writer: tokio::sync::Mutex::new(writer),
            calls: Mutex::new(Calls::default()),
            sessions: SessionTable::default(),
            advertised: Mutex::new(HashMap::new()),
            loading: Mutex::new(HashSet::new()),
            updates: updates.into(),
            closed: watch::channel(false).0,
            withdrawn: Mutex::new(HashMap::new()),
        });
        let reader = tokio::spawn(read_loop(Arc::clone(&inner), reader));
        Self {
            inner,
            reader,
            child,
        }
    }

    /// `true` once the connection has ended (the agent exited or closed its output).
    pub fn is_closed(&self) -> bool {
        *self.inner.closed.borrow()
    }

    /// Resolves when the connection ends; at once if it already has.
    pub async fn closed(&self) {
        let mut signal = self.inner.closed.subscribe();
        // The sender lives in `inner`, so `wait_for` only ends with the value.
        let _ = signal.wait_for(|closed| *closed).await;
    }

    /// The process id of the spawned agent, or `None` for a connection made with
    /// [`AcpClient::connect`].
    pub fn child_id(&self) -> Option<u32> {
        self.child.as_ref().and_then(Child::id)
    }

    /// Sends `initialize` with the capabilities from [`client_capabilities`].
    pub async fn initialize(&self) -> Result<InitializeResponse, ClientError> {
        // ACP v1. The version type is not re-exported by `protocol::acp`, so it is built
        // from its JSON form (`1`).
        let version = serde_json::from_value(json!(1))?;
        let request = InitializeRequest::new(version)
            .client_capabilities(client_capabilities())
            .client_info(Implementation::new("sidecar", env!("CARGO_PKG_VERSION")));
        let value = self
            .inner
            .call("initialize", serde_json::to_value(request)?)
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    /// Sends `session/new` and adds the session to the table.
    pub async fn new_session(
        &self,
        cwd: impl Into<PathBuf>,
        mcp_servers: Vec<McpServer>,
    ) -> Result<SessionId, ClientError> {
        Ok(self
            .new_session_response(cwd, mcp_servers)
            .await?
            .session_id)
    }

    /// [`AcpClient::new_session`], returning the whole response (modes and config options).
    pub async fn new_session_response(
        &self,
        cwd: impl Into<PathBuf>,
        mcp_servers: Vec<McpServer>,
    ) -> Result<NewSessionResponse, ClientError> {
        let request = NewSessionRequest::new(cwd).mcp_servers(mcp_servers);
        let value = self
            .inner
            .call("session/new", serde_json::to_value(request)?)
            .await?;
        let response: NewSessionResponse = serde_json::from_value(value)?;
        self.inner.sessions.insert(&response.session_id);
        self.inner.remember(
            &response.session_id,
            Advertised::new(response.modes.clone(), response.config_options.clone()),
        );
        Ok(response)
    }

    /// Sends `session/resume` for a session this agent process does not know yet (after a
    /// restart) and adds it to the table. Used by `acp::reattach`.
    pub async fn resume_session(
        &self,
        session: &SessionId,
        cwd: impl Into<PathBuf>,
    ) -> Result<(), ClientError> {
        self.resume_session_with(session, cwd, Vec::new())
            .await
            .map(|_| ())
    }

    /// [`AcpClient::resume_session`] with the thread's MCP servers, returning the response. A
    /// response that does not parse only means nothing is advertised until the agent says so in
    /// an update.
    pub async fn resume_session_with(
        &self,
        session: &SessionId,
        cwd: impl Into<PathBuf>,
        mcp_servers: Vec<McpServer>,
    ) -> Result<ResumeSessionResponse, ClientError> {
        let request =
            protocol::acp::ResumeSessionRequest::new(session.clone(), cwd).mcp_servers(mcp_servers);
        let value = self
            .inner
            .call("session/resume", serde_json::to_value(request)?)
            .await?;
        let response = serde_json::from_value::<ResumeSessionResponse>(value)
            .unwrap_or_else(|_| ResumeSessionResponse::new());
        self.inner.sessions.insert(session);
        self.inner.remember(
            session,
            Advertised::new(response.modes.clone(), response.config_options.clone()),
        );
        Ok(response)
    }

    /// Sends `session/load` (the fallback when `session/resume` is unsupported or fails) and
    /// adds the session to the table. Used by `acp::reattach`.
    pub async fn load_session(
        &self,
        session: &SessionId,
        cwd: impl Into<PathBuf>,
    ) -> Result<(), ClientError> {
        self.load_session_with(session, cwd, Vec::new())
            .await
            .map(|_| ())
    }

    /// [`AcpClient::load_session`] with the thread's MCP servers, returning the response.
    pub async fn load_session_with(
        &self,
        session: &SessionId,
        cwd: impl Into<PathBuf>,
        mcp_servers: Vec<McpServer>,
    ) -> Result<LoadSessionResponse, ClientError> {
        let request =
            protocol::acp::LoadSessionRequest::new(session.clone(), cwd).mcp_servers(mcp_servers);
        let key = session.0.to_string();
        lock(&self.inner.loading).insert(key.clone());
        let value = self
            .inner
            .call("session/load", serde_json::to_value(request)?)
            .await;
        lock(&self.inner.loading).remove(&key);
        let value = value?;
        let response = serde_json::from_value::<LoadSessionResponse>(value)
            .unwrap_or_else(|_| LoadSessionResponse::new());
        self.inner.sessions.insert(session);
        self.inner.remember(
            session,
            Advertised::new(response.modes.clone(), response.config_options.clone()),
        );
        Ok(response)
    }

    /// What `session` advertises: its modes and config options as the agent last reported
    /// them. `None` for a session this client does not know.
    pub fn advertised(&self, session: &SessionId) -> Option<Advertised> {
        lock(&self.inner.advertised)
            .get(&session.0.to_string())
            .cloned()
    }

    /// Sends `session/set_mode`. The agent reports the change as a `current_mode_update`.
    pub async fn set_mode(
        &self,
        session: &SessionId,
        mode: SessionModeId,
    ) -> Result<(), ClientError> {
        let request = SetSessionModeRequest::new(session.clone(), mode);
        self.inner
            .call("session/set_mode", serde_json::to_value(request)?)
            .await?;
        Ok(())
    }

    /// Sends `session/set_config_option`. The agent answers with the session's full config
    /// options and reports the change as a `config_option_update`.
    pub async fn set_config_option(
        &self,
        session: &SessionId,
        config: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<(), ClientError> {
        let request = SetSessionConfigOptionRequest::new(session.clone(), config, value);
        let answer = self
            .inner
            .call("session/set_config_option", serde_json::to_value(request)?)
            .await?;
        if let Ok(SetSessionConfigOptionResponse { config_options, .. }) =
            serde_json::from_value(answer)
        {
            self.inner.update_config_options(session, config_options);
        }
        Ok(())
    }

    /// Queues a prompt for `session`. It runs at once when the session is idle, and after
    /// the prompt in flight otherwise.
    pub fn submit(
        &self,
        session: &SessionId,
        prompt: Vec<ContentBlock>,
    ) -> Result<Submitted, ClientError> {
        let enqueued = self.inner.sessions.enqueue(session, prompt)?;
        if enqueued.start_driver {
            tokio::spawn(drive(Arc::clone(&self.inner), session.clone()));
        }
        Ok(Submitted {
            task: enqueued.task,
            queued: enqueued.queued,
            done: enqueued.done,
        })
    }

    /// Sends a prompt and waits for its stop reason. Updates arrive on the update channel
    /// as they stream.
    pub async fn prompt(
        &self,
        session: &SessionId,
        prompt: Vec<ContentBlock>,
    ) -> Result<StopReason, ClientError> {
        let submitted = self.submit(session, prompt)?;
        match submitted.done.await {
            Ok(result) => result,
            Err(_) => Err(ClientError::Closed),
        }
    }

    /// The pending tasks of `session` in the order they will run.
    pub fn pending_tasks(&self, session: &SessionId) -> Result<Vec<PendingTask>, ClientError> {
        self.inner.sessions.pending(session)
    }

    /// Removes a pending task. Its `done` resolves with `ClientError::Removed`. Returns the
    /// removed task, or `None` when no pending task has that id.
    pub fn remove_pending(
        &self,
        session: &SessionId,
        task: TaskId,
    ) -> Result<Option<PendingTask>, ClientError> {
        self.inner.sessions.remove_pending(session, task)
    }

    /// The task whose prompt is in flight in `session`, if any.
    pub fn running_task(&self, session: &SessionId) -> Result<Option<TaskId>, ClientError> {
        self.inner.sessions.running(session)
    }

    /// Cancels `session`. Sends `session/cancel` when a prompt is in flight, and answers
    /// the agent's waiting permission and elicitation requests with a cancel. Pending
    /// tasks are not removed, so they run after the cancelled prompt.
    pub async fn cancel(&self, session: &SessionId) -> Result<(), ClientError> {
        let running = self.inner.sessions.request_cancel(session)?;
        if !running {
            return Ok(());
        }
        let notification = serde_json::to_value(CancelNotification::new(session.clone()))?;
        self.inner.notify("session/cancel", notification).await
    }
}

impl<H: ClientHandler> Drop for AcpClient<H> {
    fn drop(&mut self) {
        self.inner.close();
        self.reader.abort();
        // `child` is dropped after this, and `kill_on_drop` kills and reaps the process.
    }
}

/// State shared by the client, its reader task and its driver tasks.
pub(super) struct Inner<H> {
    handler: H,
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    calls: Mutex<Calls>,
    pub(super) sessions: SessionTable,
    /// What each session advertises, by session id (see [`AcpClient::advertised`]).
    advertised: Mutex<HashMap<String, Advertised>>,
    /// Sessions whose `session/load` is in flight. The agent tells the conversation so far as
    /// `session/update`s before it answers (ACP "Loading Sessions"); those are history the
    /// thread already shows, so they are not forwarded.
    loading: Mutex<HashSet<String>>,
    updates: Updates,
    /// `true` once the connection has ended.
    closed: watch::Sender<bool>,
    /// The agent's open questions by JSON-RPC id: set when the agent withdraws one with
    /// `$/cancel_request` (Teumi does after its own wait for an answer runs out).
    withdrawn: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl<H> Inner<H> {
    /// Records what a session advertised in its session/new, load or resume response.
    fn remember(&self, session: &SessionId, advertised: Advertised) {
        lock(&self.advertised).insert(session.0.to_string(), advertised);
    }

    /// Replaces the config options a session advertises.
    fn update_config_options(&self, session: &SessionId, options: Vec<SessionConfigOption>) {
        let mut table = lock(&self.advertised);
        table
            .entry(session.0.to_string())
            .or_default()
            .config_options = Some(options);
    }

    /// Keeps what a session advertises current with the agent's own updates. Runs before the
    /// update is forwarded, so the bridge sees the state the update left.
    fn observe(&self, update: &SessionNotification) {
        let mut table = lock(&self.advertised);
        let Some(advertised) = table.get_mut(&update.session_id.0.to_string()) else {
            return;
        };
        match &update.update {
            SessionUpdate::CurrentModeUpdate(mode) => {
                if let Some(modes) = advertised.modes.as_mut() {
                    modes.current_mode_id = mode.current_mode_id.clone();
                }
            }
            SessionUpdate::ConfigOptionUpdate(options) => {
                advertised.config_options = Some(options.config_options.clone());
            }
            _ => {}
        }
    }
}

/// Requests we sent that are waiting for an answer.
#[derive(Default)]
struct Calls {
    next_id: u64,
    waiting: HashMap<u64, oneshot::Sender<Result<Value, ClientError>>>,
    /// The requests in `waiting` whose answer is told of as [`Said::Answered`].
    in_place: HashSet<u64>,
    closed: bool,
}

/// A request whose response has yet to come.
pub(super) struct Asked(pub(super) oneshot::Receiver<Result<Value, ClientError>>);

impl Asked {
    async fn answer(self) -> Result<Value, ClientError> {
        self.0.await.unwrap_or(Err(ClientError::Closed))
    }
}

/// A JSON-RPC error to send back to the agent.
struct Failure {
    code: i64,
    message: String,
}

impl Failure {
    fn new(code: i64, message: impl Display) -> Self {
        Self {
            code,
            message: message.to_string(),
        }
    }
}

impl<H: ClientHandler> Inner<H> {
    async fn send(&self, message: &Value) -> Result<(), ClientError> {
        let mut bytes = serde_json::to_vec(message)?;
        bytes.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), ClientError> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
            .await
    }

    /// Sends a request and waits for its response.
    async fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        self.request(method, params).await?.answer().await
    }

    /// Sends a request. Its response is waited for apart, so that the caller can go on in between.
    async fn request(&self, method: &str, params: Value) -> Result<Asked, ClientError> {
        let (id, asked) = self.expect()?;
        self.write(id, method, params).await?;
        Ok(asked)
    }

    /// The id of the next request, and where its response will come.
    pub(super) fn expect(&self) -> Result<(u64, Asked), ClientError> {
        let mut calls = lock(&self.calls);
        if calls.closed {
            return Err(ClientError::Closed);
        }
        calls.next_id += 1;
        let id = calls.next_id;
        let (reply, waiter) = oneshot::channel();
        calls.waiting.insert(id, reply);
        Ok((id, Asked(waiter)))
    }

    /// Writes the request that [`Inner::expect`] gave `id`. When that fails, its response ends
    /// with [`ClientError::Closed`].
    pub(super) async fn write(
        &self,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<(), ClientError> {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let written = self.send(&request).await;
        if written.is_err() {
            lock(&self.calls).waiting.remove(&id);
            self.answered(id);
        }
        written
    }

    /// As [`Inner::expect`], for a request whose answer has its place among the updates.
    pub(super) fn expect_in_place(&self) -> Result<(u64, Asked), ClientError> {
        let (id, asked) = self.expect()?;
        lock(&self.calls).in_place.insert(id);
        Ok((id, asked))
    }

    /// Says among the updates that `id` has its answer, if it was asked for in place.
    fn answered(&self, id: u64) {
        let in_place = lock(&self.calls).in_place.remove(&id);
        if in_place && let Updates::Raw(sender) = &self.updates {
            // Nobody listens any more only when the bridge is gone.
            let _ = sender.send(Said::Answered(id));
        }
    }

    /// Stops accepting calls, fails the waiting ones and the queued prompts.
    fn close(&self) {
        let (waiting, in_place) = {
            let mut calls = lock(&self.calls);
            calls.closed = true;
            (std::mem::take(&mut calls.waiting), calls.in_place.clone())
        };
        // Dropping each sender wakes its caller with `ClientError::Closed`.
        drop(waiting);
        for id in in_place {
            self.answered(id);
        }
        self.sessions.fail_queued();
        self.closed.send_replace(true);
    }

    /// Runs one prompt on the wire and returns its stop reason.
    async fn run_prompt(
        &self,
        session: &SessionId,
        prompt: Vec<ContentBlock>,
        sent: watch::Sender<bool>,
    ) -> Result<StopReason, ClientError> {
        let request = serde_json::to_value(PromptRequest::new(session.clone(), prompt))?;
        let asked = self.request("session/prompt", request).await?;
        sent.send_replace(true);
        let value = asked.answer().await?;
        let response: PromptResponse = serde_json::from_value(value)?;
        Ok(response.stop_reason)
    }

    /// Answers a request the agent sent us.
    async fn route(
        &self,
        method: &str,
        params: Value,
        withdrawn: watch::Receiver<bool>,
    ) -> Result<Value, Failure> {
        match method {
            "session/request_permission" => {
                let request: RequestPermissionRequest = self.parse_question(method, params)?;
                let cancel = self.session_cancel(&request.session_id)?;
                let (answer, gone) = tokio::select! {
                    answer = self.handler.request_permission(request) => (answer, false),
                    () = cancelled(cancel) => (Ok(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    )), false),
                    () = cancelled(withdrawn) => (Ok(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    )), true),
                };
                // After the select, the handler's future is dropped: its reply reads as closed.
                if gone {
                    self.handler.question_withdrawn();
                }
                reply(answer)
            }
            "elicitation/create" => {
                let request: CreateElicitationRequest = self.parse_question(method, params)?;
                let cancel = self.elicitation_cancel(&request)?;
                let answer = tokio::select! {
                    answer = self.handler.create_elicitation(request) => answer,
                    () = cancelled(cancel) => Ok(CreateElicitationResponse::new(
                        ElicitationAction::Cancel,
                    )),
                    () = cancelled(withdrawn) => Ok(CreateElicitationResponse::new(
                        ElicitationAction::Cancel,
                    )),
                };
                reply(answer)
            }
            "fs/read_text_file" => {
                let request = parse(params)?;
                reply(self.handler.read_text_file(request).await)
            }
            "fs/write_text_file" => {
                let request = parse(params)?;
                reply(self.handler.write_text_file(request).await)
            }
            "terminal/create" => {
                let request = parse(params)?;
                reply(self.handler.create_terminal(request).await)
            }
            "terminal/output" => {
                let request = parse(params)?;
                reply(self.handler.terminal_output(request).await)
            }
            "terminal/wait_for_exit" => {
                let request = parse(params)?;
                reply(self.handler.wait_for_terminal_exit(request).await)
            }
            "terminal/kill" => {
                let request = parse(params)?;
                reply(self.handler.kill_terminal(request).await)
            }
            "terminal/release" => {
                let request = parse(params)?;
                reply(self.handler.release_terminal(request).await)
            }
            other => Err(Failure::new(
                METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            )),
        }
    }

    /// Parses a question for the person; one that does not parse is told to the handler, so the
    /// task shows it rather than a silent no (M1A-018c).
    fn parse_question<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, Failure> {
        let session = params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        serde_json::from_value(params).map_err(|error| {
            let error = error.to_string();
            self.handler
                .unreadable_request(method, session, error.clone());
            Failure::new(INVALID_PARAMS, error)
        })
    }

    fn session_cancel(&self, session: &SessionId) -> Result<watch::Receiver<bool>, Failure> {
        self.sessions
            .cancel_signal(session)
            .ok_or_else(|| Failure::new(INVALID_PARAMS, format!("unknown session {}", session.0)))
    }

    /// The cancel signal for an elicitation. A session-scoped one follows its session. A
    /// request-scoped one belongs to no session, so `session/cancel` never answers it.
    fn elicitation_cancel(
        &self,
        request: &CreateElicitationRequest,
    ) -> Result<watch::Receiver<bool>, Failure> {
        let scope = match &request.mode {
            ElicitationMode::Form(form) => Some(&form.scope),
            ElicitationMode::Url(url) => Some(&url.scope),
            _ => None,
        };
        match scope {
            Some(ElicitationScope::Session(scope)) => self.session_cancel(&scope.session_id),
            _ => Ok(watch::channel(false).1),
        }
    }
}

/// Runs the queued prompts of one session, one at a time, until its queue is empty.
async fn drive<H: ClientHandler>(inner: Arc<Inner<H>>, session: SessionId) {
    while let Some(started) = inner.sessions.take_next(&session) {
        let result = inner
            .run_prompt(&session, started.prompt, started.sent)
            .await;
        inner.sessions.finish(&session);
        // The caller may have stopped waiting for this prompt. Then nobody reads the result.
        let _ = started.done.send(result);
    }
}

/// Reads the agent's messages until the connection ends, then closes the client.
async fn read_loop<H: ClientHandler>(
    inner: Arc<Inner<H>>,
    reader: Box<dyn AsyncRead + Send + Unpin>,
) {
    let mut lines = BufReader::new(reader).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(message) => dispatch(&inner, message),
                    // An agent that writes logs to stdout is not fatal; the line is skipped.
                    Err(error) => tracing::warn!(%error, "skipping an agent line that is not JSON"),
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "reading from the agent failed");
                break;
            }
        }
    }
    inner.close();
}

/// Routes one message from the agent: a request to answer, a notification, or a response
/// to one of our calls.
fn dispatch<H: ClientHandler>(inner: &Arc<Inner<H>>, message: Value) {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match (method, message.get("id").cloned()) {
        (Some(method), Some(id)) => {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let inner = Arc::clone(inner);
            tokio::spawn(async move { answer(&inner, id, &method, params).await });
        }
        (Some(method), None) => notification(inner, &method, message.get("params")),
        (None, Some(id)) => response(inner, &id, &message),
        (None, None) => tracing::warn!("ignoring an agent message with neither method nor id"),
    }
}

/// A JSON-RPC id as a map key: `7` and `"7"` are one request.
fn request_key(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn notification<H: ClientHandler>(inner: &Arc<Inner<H>>, method: &str, params: Option<&Value>) {
    if method == "$/cancel_request" {
        // Teumi sends `requestId`; LSP's form is `id`.
        let id = params.and_then(|p| p.get("requestId").or_else(|| p.get("id")));
        match id.and_then(|id| lock(&inner.withdrawn).get(&request_key(id)).cloned()) {
            Some(signal) => {
                let _ = signal.send(true);
            }
            None => tracing::debug!("$/cancel_request for a request that is not open"),
        }
        return;
    }
    if method != "session/update" {
        tracing::debug!(method, "ignoring an agent notification");
        return;
    }
    let Some(params) = params else {
        tracing::warn!("session/update without params");
        return;
    };
    let parsed = serde_json::from_value::<SessionNotification>(params.clone());
    if let Ok(update) = &parsed {
        inner.observe(update);
    }
    let session = params.get("sessionId").and_then(Value::as_str);
    if session.is_some_and(|id| lock(&inner.loading).contains(id)) {
        tracing::debug!("dropping a session/update replayed by session/load");
        return;
    }
    match (&inner.updates, parsed) {
        (Updates::Typed(sender), Ok(update)) => {
            if sender.send(update).is_err() {
                tracing::warn!("no receiver for session updates; dropping one");
            }
        }
        (Updates::Typed(_), Err(error)) => tracing::warn!(%error, "session/update does not parse"),
        (Updates::Raw(sender), _) => {
            if sender.send(Said::Update(params.clone())).is_err() {
                tracing::warn!("no receiver for session updates; dropping one");
            }
        }
    }
}

fn response<H: ClientHandler>(inner: &Arc<Inner<H>>, id: &Value, message: &Value) {
    let Some(id) = id.as_u64() else {
        tracing::warn!("response with an unknown id {id}");
        return;
    };
    let result = match message.get("error") {
        Some(error) => Err(ClientError::Rpc {
            code: error
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(INTERNAL_ERROR),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        }),
        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    };
    let waiter = lock(&inner.calls).waiting.remove(&id);
    match waiter {
        // The caller may have stopped waiting. Then nobody reads the result.
        Some(waiter) => {
            let _ = waiter.send(result);
            inner.answered(id);
        }
        None => tracing::warn!(id, "response to a request that is not waiting"),
    }
}

/// Answers one request from the agent and writes the response.
async fn answer<H: ClientHandler>(inner: &Inner<H>, id: Value, method: &str, params: Value) {
    let key = request_key(&id);
    let (signal, withdrawn) = watch::channel(false);
    lock(&inner.withdrawn).insert(key.clone(), signal);
    let routed = inner.route(method, params, withdrawn).await;
    lock(&inner.withdrawn).remove(&key);
    let message = match routed {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(failure) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": failure.code, "message": failure.message },
        }),
    };
    if let Err(error) = inner.send(&message).await {
        tracing::warn!(%error, method, "could not answer a request from the agent");
    }
}

/// Waits until the session is cancelled. A closed signal never fires, so the request
/// keeps waiting on its handler.
async fn cancelled(mut signal: watch::Receiver<bool>) {
    let closed = signal.wait_for(|cancelled| *cancelled).await.is_err();
    if closed {
        std::future::pending::<()>().await;
    }
}

/// Serializes a handler's answer, mapping a handler error to an internal error.
fn reply<R: Serialize>(answer: anyhow::Result<R>) -> Result<Value, Failure> {
    let value = answer.map_err(|error| Failure::new(INTERNAL_ERROR, format!("{error:#}")))?;
    serde_json::to_value(value).map_err(|error| Failure::new(INTERNAL_ERROR, error))
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, Failure> {
    serde_json::from_value(params).map_err(|error| Failure::new(INVALID_PARAMS, error))
}
