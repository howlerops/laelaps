//! The router: reads the tunnel's commands and hands each to the session of its thread, starting
//! sessions for `dispatch`, and answers the commands no session can take.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use protocol::tunnel::{Command, CommandErrorCode, Workspace};
use serde_json::json;
use sidecar::bridge::files::FilePolicy;
use sidecar::bridge::{
    Bridge, CommandFailure, CommandSource, Config, EventSink, IncomingCommand, McpProvider, UlidIds,
};
use sidecar::store::Store;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::launch::Launch;
use super::local;
use super::project::{LastSession, Projects};
use super::session::{SessionCommands, SessionSink, SessionState};
use super::signin;
use super::worktree::Worktree;
use super::{PICKS_RECORD, PermissionMode, Sink, SpawnMode, names, session_dir};
use crate::harness::{self, Found};
use crate::omp_bridge;
use crate::qr;
use crate::trust::{self, Asker, Audit, TrustStore, Verdict};
use crate::tunnel::{Exit, TunnelCommands, TunnelSink};

/// How long a session gets to wind down at shutdown.
const WIND_DOWN: Duration = Duration::from_secs(10);

pub(super) struct Context {
    pub machine_id: String,
    /// The hub as the tunnel names it (`ws(s)://`): the session links are built from it.
    pub hub: String,
    pub state_dir: PathBuf,
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub found: Vec<Found>,
    pub spawn: SpawnMode,
    pub capacity: usize,
    pub permission_mode: PermissionMode,
    pub name_prefix: String,
    pub idle_timeout: Duration,
    pub trust: TrustStore,
    pub audit: Audit,
    pub asker: Option<Asker>,
    /// How each session's bridge fetches user file parts.
    pub file_policy: FilePolicy,
    /// Where each started session's link (`<hub>/t/<thread id>`) goes. `None`: nowhere.
    pub session_started: Option<Sink>,
    /// A sandbox made from repos (M4-007b): prompts wait for the clones, and the launch
    /// thread's first prompt gets the issue seed. `None`: nothing is held.
    pub launch: Option<Launch>,
}

struct Session {
    tx: mpsc::UnboundedSender<IncomingCommand>,
    state: Arc<SessionState>,
    task: JoinHandle<()>,
    worktree: Option<Worktree>,
    /// Where the session runs.
    cwd: PathBuf,
    /// The agent's last stderr line, masked (Dec 30).
    stderr: sidecar::acp::stderr::StderrTail,
}

type Reject = (CommandErrorCode, String);

/// A thread's newest fleet token, shared with its session's MCP provider.
type FleetToken = Arc<std::sync::Mutex<Option<String>>>;

pub(super) struct Router {
    ctx: Context,
    sink: TunnelSink,
    commands: TunnelCommands,
    projects: Projects,
    sessions: HashMap<String, Session>,
    processed_tx: mpsc::UnboundedSender<(u64, String)>,
    processed_rx: mpsc::UnboundedReceiver<(u64, String)>,
    ended_tx: mpsc::UnboundedSender<(String, Option<String>)>,
    ended_rx: mpsc::UnboundedReceiver<(String, Option<String>)>,
    /// `sm rc close` requests from the control socket.
    local: mpsc::UnboundedReceiver<local::Request>,
    /// omp sessions that tee themselves through the omp bridge (M7-006), by thread id.
    omp: HashMap<String, mpsc::UnboundedSender<IncomingCommand>>,
    omp_tx: mpsc::UnboundedSender<omp_bridge::Attached>,
    omp_rx: mpsc::UnboundedReceiver<omp_bridge::Attached>,
    omp_listener: Option<JoinHandle<()>>,
    /// The newest fleet token the hub sent for each thread (M5-014c). A session's MCP provider
    /// reads it whenever the session opens, so a reopened session gets a live one.
    fleet_tokens: HashMap<String, FleetToken>,
}

/// A thread id is a directory name: nothing that could leave the sessions directory.
fn valid_thread_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn thread_of(command: &Command) -> &str {
    match command {
        Command::Prompt { thread_id, .. }
        | Command::Approval { thread_id, .. }
        | Command::Dispatch { thread_id, .. }
        | Command::Cancel { thread_id, .. }
        | Command::SessionConfig { thread_id, .. }
        | Command::Steer { thread_id, .. } => thread_id,
    }
}

impl Router {
    pub fn new(
        ctx: Context,
        sink: TunnelSink,
        commands: TunnelCommands,
        projects: Projects,
        local: mpsc::UnboundedReceiver<local::Request>,
    ) -> Self {
        let (processed_tx, processed_rx) = mpsc::unbounded_channel();
        let (ended_tx, ended_rx) = mpsc::unbounded_channel();
        let (omp_tx, omp_rx) = mpsc::unbounded_channel();
        Self {
            ctx,
            sink,
            commands,
            projects,
            sessions: HashMap::new(),
            processed_tx,
            processed_rx,
            ended_tx,
            ended_rx,
            local,
            omp: HashMap::new(),
            omp_tx,
            omp_rx,
            omp_listener: None,
            fleet_tokens: HashMap::new(),
        }
    }

    /// Listens for omp sessions on `<state dir>/omp.sock` (`SM_OMP_BRIDGE` for the
    /// `@sprite-machine/omp-bridge` extension). Each one becomes a hub thread on this machine.
    pub fn start_omp_bridge(&mut self) {
        let socket = omp_bridge::socket_path(&self.ctx.state_dir);
        let sink = self.sink.clone();
        let opener = Arc::new(self.sink.clone());
        let machine_id = Some(self.ctx.machine_id.clone());
        let (attach, processed) = (self.omp_tx.clone(), self.processed_tx.clone());
        tracing::info!("omp bridge: SM_OMP_BRIDGE={}", socket.display());
        self.omp_listener = Some(tokio::spawn(async move {
            if let Err(err) =
                omp_bridge::listen(socket, sink, opener, machine_id, attach, processed).await
            {
                tracing::warn!("omp bridge stopped: {err:#}");
            }
        }));
    }

    pub async fn run(
        mut self,
        continue_last: bool,
        shutdown: impl Future<Output = ()>,
        mut client_task: JoinHandle<Result<Exit>>,
        stop_tx: oneshot::Sender<()>,
    ) -> Result<()> {
        let mut client_result = None;
        let result = async {
            if continue_last {
                self.continue_last().await;
            }
            tokio::pin!(shutdown);
            let period = (self.ctx.idle_timeout / 4)
                .clamp(Duration::from_millis(10), Duration::from_secs(30));
            let mut idle_check = tokio::time::interval(period);
            idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let holding = self.ctx.launch.as_ref().is_some_and(Launch::is_holding);
                tokio::select! {
                    () = &mut shutdown => return Ok(()),
                    incoming = self.commands.next() => match incoming {
                        Some(incoming) => {
                            if let Some(incoming) = self.hold_for_repos(incoming) {
                                self.handle(incoming).await?;
                            }
                        }
                        None => return Ok(()),
                    },
                    held = released(&mut self.ctx.launch), if holding => {
                        self.ctx.audit.record("command_released", json!({ "count": held.len() }));
                        for incoming in held {
                            self.handle(incoming).await?;
                        }
                    }
                    Some((seq, key)) = self.processed_rx.recv() => {
                        self.commands.processed(seq, &key).await;
                    }
                    Some((thread_id, error)) = self.ended_rx.recv() => {
                        self.ended(&thread_id, error).await;
                    }
                    Some(request) = self.local.recv() => self.local_close(request).await,
                    Some(attached) = self.omp_rx.recv() => {
                        self.omp.insert(attached.thread_id, attached.commands);
                    }
                    _ = idle_check.tick() => self.end_idle_sessions().await,
                    joined = &mut client_task => {
                        client_result = Some(joined);
                        return Ok(());
                    }
                }
            }
        }
        .await;
        self.wind_down().await;
        match client_result {
            Some(joined) => {
                let exit = joined.map_err(|e| anyhow::anyhow!("tunnel task failed: {e}"))?;
                result?;
                exit.map(|_| ())
            }
            None => {
                let _ = stop_tx.send(());
                let _ = tokio::time::timeout(WIND_DOWN, client_task).await;
                result
            }
        }
    }

    /// The thread's fleet token slot, made on first use.
    fn fleet_token(&mut self, thread_id: &str) -> FleetToken {
        Arc::clone(self.fleet_tokens.entry(thread_id.to_owned()).or_default())
    }

    // ---- commands ---------------------------------------------------------------------------

    /// The command to handle now, or `None` when the sandbox holds it for its repos (M4-007b).
    fn hold_for_repos(&mut self, incoming: IncomingCommand) -> Option<IncomingCommand> {
        let thread_id = thread_of(&incoming.command).to_owned();
        let task_id = match &incoming.command {
            Command::Prompt { task_id, .. } | Command::Dispatch { task_id, .. } => {
                Some(task_id.clone())
            }
            _ => None,
        };
        let admitted = match &mut self.ctx.launch {
            Some(launch) => launch.admit(incoming),
            None => Some(incoming),
        };
        if admitted.is_none() {
            // Shipped to the hub's trace: a held message shows why it has not started.
            self.ctx.audit.record(
                "command_held",
                json!({ "thread_id": thread_id, "task_id": task_id, "reason": "repos" }),
            );
        }
        admitted
    }

    async fn handle(&mut self, incoming: IncomingCommand) -> Result<()> {
        let thread_id = thread_of(&incoming.command).to_owned();
        if let Command::Prompt {
            fleet_token: Some(token),
            ..
        }
        | Command::Dispatch {
            fleet_token: Some(token),
            ..
        } = &incoming.command
        {
            let slot = self.fleet_token(&thread_id);
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(token.clone());
        }
        if !valid_thread_id(&thread_id) {
            return self
                .reject(
                    &incoming,
                    CommandErrorCode::Invalid,
                    format!("invalid thread id {thread_id:?}"),
                )
                .await;
        }
        if let Some(omp) = self.omp.get(&thread_id) {
            if let Err(mpsc::error::SendError(incoming)) = omp.send(incoming) {
                // The omp session has disconnected; the thread is no longer live here.
                self.omp.remove(&thread_id);
                return self
                    .reject(
                        &incoming,
                        CommandErrorCode::UnknownThread,
                        format!("omp session for {thread_id} has ended"),
                    )
                    .await;
            }
            return Ok(());
        }
        let outcome = match &incoming.command {
            Command::Dispatch { .. } => self.dispatch(&incoming, &thread_id).await,
            Command::Cancel { .. } if self.is_idle(&thread_id) => {
                // Nothing runs: the cancel is the hub closing the session.
                self.close(&thread_id).await;
                self.commands
                    .processed(incoming.seq, &incoming.idempotency_key)
                    .await;
                Ok(())
            }
            // A steer is for a task that runs now: it never opens a session again.
            Command::Steer { .. } if !self.sessions.contains_key(&thread_id) => Err((
                CommandErrorCode::UnknownThread,
                format!("nothing is running in thread {thread_id}"),
            )),
            _ => self.forward_existing(&incoming, &thread_id).await,
        };
        match outcome {
            Ok(()) => Ok(()),
            Err((code, message)) => self.reject(&incoming, code, message).await,
        }
    }

    /// Answers a command the router refuses: `command_result`, then the ack.
    async fn reject(
        &mut self,
        incoming: &IncomingCommand,
        code: CommandErrorCode,
        message: String,
    ) -> Result<()> {
        tracing::warn!(key = %incoming.idempotency_key, ?code, %message, "command rejected");
        if code == CommandErrorCode::WorkspaceUntrusted {
            self.ctx.audit.record(
                "dispatch_refused",
                json!({ "thread_id": thread_of(&incoming.command), "code": "workspace_untrusted", "message": message }),
            );
        }
        self.sink
            .command_result(CommandFailure {
                idempotency_key: incoming.idempotency_key.clone(),
                code,
                message,
            })
            .await?;
        self.commands
            .processed(incoming.seq, &incoming.idempotency_key)
            .await;
        Ok(())
    }

    fn running(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.state.active())
            .count()
    }

    fn check_capacity(&self, thread_id: &str) -> Result<(), Reject> {
        let idle = self
            .sessions
            .get(thread_id)
            .is_none_or(|session| !session.state.active());
        if idle && self.running() >= self.ctx.capacity {
            return Err((
                CommandErrorCode::Capacity,
                format!("{} sessions already running", self.running()),
            ));
        }
        Ok(())
    }

    fn find(&self, harness: &str) -> Result<Found, Reject> {
        self.ctx
            .found
            .iter()
            .find(|found| found.harness == harness)
            .cloned()
            .ok_or_else(|| {
                (
                    CommandErrorCode::HarnessMissing,
                    format!("harness {harness:?} is not installed on this machine"),
                )
            })
    }

    async fn dispatch(
        &mut self,
        incoming: &IncomingCommand,
        thread_id: &str,
    ) -> Result<(), Reject> {
        let Command::Dispatch {
            agent,
            workspace,
            permission_mode,
            parent_thread_id,
            again,
            ..
        } = &incoming.command
        else {
            return Ok(());
        };
        // Dec 29: the hub sends a thread's message again after this process started. With no
        // record of the thread (a computer brought back with only its files), a new session would
        // start without the conversation; refused, the hub sends it once more with the earlier
        // turns as a note.
        if *again
            && !self.sessions.contains_key(thread_id)
            && !super::session_dir(&self.ctx.state_dir, thread_id).is_dir()
        {
            return Err((
                CommandErrorCode::UnknownThread,
                format!("no record of thread {thread_id} on this machine"),
            ));
        }
        // Dec 29: a delegated child shares its parent's workspace; its run must not push the
        // parent's unfinished work (the pull request flow skips it).
        if parent_thread_id.is_some() {
            crate::pulls::mark_child(&self.ctx.state_dir.join("repos"), thread_id);
        }
        let found = self.find(agent)?;
        self.check_capacity(thread_id)?;
        let mut command = incoming.command.clone();
        if !self.sessions.contains_key(thread_id) {
            // A task about an idea asks for ".", the folder `laelaps rc` works in (IDEA-005). Under the
            // Mac app that is not the one this process was started in.
            let requested = self.ctx.cwd.join(&workspace.path);
            if !requested.is_dir() {
                // Dec 30: its repo could not be cloned. The person is told which and why, and the
                // task ends with that, not with a missing folder.
                if let (Some(launch), Command::Dispatch { task_id, .. }) =
                    (&self.ctx.launch, &incoming.command)
                    && let Some((message, event)) =
                        launch.missing_clone(thread_id, task_id, &requested)
                {
                    if let Err(error) = self.sink.send_events(&[event]) {
                        tracing::warn!(%error, "could not report the repo that was not cloned");
                    }
                    return Err((CommandErrorCode::Invalid, message));
                }
                return Err((
                    CommandErrorCode::Invalid,
                    format!("workspace {} is not a directory", requested.display()),
                ));
            }
            // Agents take only absolute paths.
            let requested = if Path::new(&workspace.path).is_absolute() {
                requested
            } else {
                requested.canonicalize().map_err(|error| {
                    (
                        CommandErrorCode::Invalid,
                        format!("workspace {}: {error}", requested.display()),
                    )
                })?
            };
            self.admit(&requested).await?;
            let mode = workspace
                .spawn
                .as_deref()
                .and_then(SpawnMode::parse)
                .unwrap_or(self.ctx.spawn);
            let name = names::session_name(&self.ctx.name_prefix);
            // The store first: a store that cannot be opened leaves no worktree behind.
            let store = open_store(&self.ctx.state_dir, thread_id)?;
            let (worktree, cwd) = match mode {
                SpawnMode::SameDir => (None, requested.clone()),
                SpawnMode::Worktree => {
                    let root = self.ctx.state_dir.join("worktrees");
                    match Worktree::add(&requested, &root, &name).await {
                        Ok((worktree, cwd)) => (Some(worktree), cwd),
                        Err(error) => {
                            return Err((
                                CommandErrorCode::Invalid,
                                format!("worktree for {}: {error:#}", requested.display()),
                            ));
                        }
                    }
                }
            };
            // A remote request is never looser than the machine's own mode.
            let mode = self.ctx.permission_mode.capped(permission_mode);
            self.start_session(thread_id, &found, cwd.clone(), worktree, store, mode)
                .await?;
            let last = LastSession {
                thread_id: thread_id.to_owned(),
                name,
                harness: found.harness.to_owned(),
                workspace: requested.clone(),
                cwd,
            };
            if let Err(error) = self.projects.set_last_session(&requested, &last) {
                tracing::warn!("could not save the last session: {error:#}");
            }
        }
        // The session may run in a worktree: it is the session's directory that counts.
        if let (Command::Dispatch { workspace, .. }, Some(session)) =
            (&mut command, self.sessions.get(thread_id))
        {
            *workspace = Workspace {
                path: session.cwd.to_string_lossy().into_owned(),
                ..workspace.clone()
            };
        }
        // M4-007b: the launch thread's first prompt starts with the repos' issues.
        if let Some(launch) = &self.ctx.launch {
            let (seeded, failures) = launch.seeded_with_failures(command);
            command = seeded;
            // Dec 29: the person is told which repos could not be cloned, not only the agent.
            if !failures.is_empty()
                && let Err(error) = self.sink.send_events(&failures)
            {
                tracing::warn!(%error, "could not report the repos that were not cloned");
            }
        }
        self.send(thread_id, incoming, command)
    }

    /// The trust check before a session starts in `dir`: asks at a terminal, and refuses an
    /// untrusted directory without one. The question may wait for the answer, so it runs off the
    /// async runtime.
    async fn admit(&self, dir: &Path) -> Result<(), Reject> {
        let store = self.ctx.trust.clone();
        let audit = self.ctx.audit.clone();
        let asker: Option<Asker> = self.ctx.asker.clone();
        let asked = dir.to_owned();
        let verdict = tokio::task::spawn_blocking(move || {
            trust::decide(&store, &audit, &asked, asker.as_ref())
        })
        .await
        .map_err(|e| (CommandErrorCode::Invalid, format!("trust check: {e}")))?
        .map_err(|e| (CommandErrorCode::Invalid, format!("trust store: {e}")))?;
        match verdict {
            Verdict::Refused => Err((
                CommandErrorCode::WorkspaceUntrusted,
                format!(
                    "workspace {} is not trusted: run `sm trust {}` on this machine",
                    dir.display(),
                    dir.display()
                ),
            )),
            Verdict::Trusted | Verdict::Granted | Verdict::Once => Ok(()),
        }
    }

    async fn forward_existing(
        &mut self,
        incoming: &IncomingCommand,
        thread_id: &str,
    ) -> Result<(), Reject> {
        if !self.sessions.contains_key(thread_id) {
            self.reopen(thread_id).await?;
        }
        if matches!(incoming.command, Command::Prompt { .. }) {
            self.check_capacity(thread_id)?;
        }
        self.send(thread_id, incoming, incoming.command.clone())
    }

    /// Hands `command` to the session. A command that starts a task counts against capacity
    /// from now on.
    fn send(
        &mut self,
        thread_id: &str,
        incoming: &IncomingCommand,
        command: Command,
    ) -> Result<(), Reject> {
        let Some(session) = self.sessions.get(thread_id) else {
            return Err((
                CommandErrorCode::UnknownThread,
                format!("unknown thread {thread_id}"),
            ));
        };
        let task = match &command {
            Command::Prompt { task_id, .. } | Command::Dispatch { task_id, .. } => {
                session.state.begin(&incoming.idempotency_key, task_id);
                Some(task_id.as_str())
            }
            _ => None,
        };
        session
            .state
            .queued(incoming.seq, &incoming.idempotency_key, task);
        let forwarded = IncomingCommand {
            seq: incoming.seq,
            idempotency_key: incoming.idempotency_key.clone(),
            command,
            origin: incoming.origin,
        };
        session.tx.send(forwarded).map_err(|_| {
            (
                CommandErrorCode::Invalid,
                format!("session {thread_id} has stopped"),
            )
        })
    }

    // ---- sessions ---------------------------------------------------------------------------

    /// Starts the session of a thread this runner has stored (after the session ended, or the
    /// runner restarted). A worktree session whose worktree was removed with it gets the worktree
    /// back on its branch; the bridge then resumes the agent's session.
    async fn reopen(&mut self, thread_id: &str) -> Result<(), Reject> {
        let unknown = || {
            (
                CommandErrorCode::UnknownThread,
                format!("unknown thread {thread_id}"),
            )
        };
        let dir = session_dir(&self.ctx.state_dir, thread_id);
        if !dir.is_dir() {
            return Err(unknown());
        }
        let store = open_store(&self.ctx.state_dir, thread_id)?;
        let row = store
            .thread(thread_id)
            .map_err(|e| (CommandErrorCode::Invalid, format!("session store: {e}")))?
            .ok_or_else(unknown)?;
        let found = self.find(&row.harness)?;
        let cwd = PathBuf::from(&row.cwd);
        // The directory the hub asked for: a worktree session's repository, else its own
        // directory. A missing directory is reported below.
        let requested = Worktree::load(&dir).map_or_else(|| cwd.clone(), |worktree| worktree.repo);
        if requested.is_dir() {
            self.admit(&requested).await?;
        }
        let gone = || {
            (
                CommandErrorCode::Invalid,
                format!("workspace {} is gone", cwd.display()),
            )
        };
        let worktree = if cwd.is_dir() {
            None
        } else {
            let worktree = Worktree::load(&dir).ok_or_else(gone)?;
            worktree.restore().await.map_err(|error| {
                (
                    CommandErrorCode::Invalid,
                    format!(
                        "workspace {} is gone and its worktree could not be added back: {error:#}",
                        cwd.display()
                    ),
                )
            })?;
            if !cwd.is_dir() {
                worktree.remove().await;
                return Err(gone());
            }
            Some(worktree)
        };
        let mode = self.recorded_mode(thread_id);
        self.start_session(thread_id, &found, cwd, worktree, store, mode)
            .await
    }

    /// The mode a stored thread ran in when it was started, capped by the machine's mode now. A
    /// thread with no record (stored before the record existed) gets the local mode.
    fn recorded_mode(&self, thread_id: &str) -> PermissionMode {
        PermissionMode::load(&session_dir(&self.ctx.state_dir, thread_id))
            .map_or(self.ctx.permission_mode, |saved| {
                self.ctx.permission_mode.capped(saved.as_str())
            })
    }

    /// `-c`: the last session of the current directory is started again and registered with the
    /// hub as a session started on this runner.
    async fn continue_last(&mut self) {
        let Some(last) = self.projects.last_session(&self.ctx.cwd) else {
            tracing::warn!("no earlier session for {}", self.ctx.cwd.display());
            return;
        };
        match trust::decide(
            &self.ctx.trust,
            &self.ctx.audit,
            &last.workspace,
            self.ctx.asker.as_ref(),
        ) {
            Ok(Verdict::Refused) => {
                tracing::warn!(
                    "not continuing: {} is not trusted (run `sm trust {}`)",
                    last.workspace.display(),
                    last.workspace.display()
                );
                self.ctx.audit.record(
                    "dispatch_refused",
                    json!({ "thread_id": last.thread_id, "code": "workspace_untrusted", "by": "continue", "dir": last.workspace }),
                );
                return;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!("could not continue the last session: {error:#}");
                return;
            }
        }
        // A worktree that was removed with its session is added back, as a prompt does
        // (M2B-007c); without a record, or when that fails, carry on in the project itself.
        let mut worktree = None;
        let cwd = if last.cwd.is_dir() {
            last.cwd.clone()
        } else {
            match Worktree::load(&session_dir(&self.ctx.state_dir, &last.thread_id)) {
                Some(found) => match found.restore().await {
                    Ok(()) => {
                        let cwd = if last.cwd.is_dir() {
                            last.cwd.clone()
                        } else {
                            found.path.clone()
                        };
                        worktree = Some(found);
                        cwd
                    }
                    Err(error) => {
                        tracing::warn!(
                            "the last session's worktree could not be added back: {error:#}"
                        );
                        last.workspace.clone()
                    }
                },
                None => last.workspace.clone(),
            }
        };
        let started = (|| -> Result<(), String> {
            let found = self.find(&last.harness).map_err(|(_, m)| m)?;
            let store = open_store(&self.ctx.state_dir, &last.thread_id).map_err(|(_, m)| m)?;
            store
                .upsert_thread(&last.thread_id, &last.harness, &cwd.to_string_lossy())
                .map_err(|e| e.to_string())?;
            // The hub learns of the thread before its first event (tunnel.md §3.4).
            self.sink.mark_local_thread(&last.thread_id);
            self.sink
                .thread_open(
                    &last.thread_id,
                    &last.name,
                    &last.harness,
                    &Workspace {
                        path: last.workspace.to_string_lossy().into_owned(),
                        branch: None,
                        spawn: None,
                    },
                )
                .map_err(|e| e.to_string())?;
            let mode = self.recorded_mode(&last.thread_id);
            self.spawn_session(&last.thread_id, &found, cwd, worktree.clone(), store, mode)
                .map_err(|(_, m)| m)
        })();
        if let Err(message) = started {
            tracing::warn!("could not continue the last session: {message}");
            if let Some(worktree) = worktree {
                worktree.remove().await;
            }
        }
    }

    async fn start_session(
        &mut self,
        thread_id: &str,
        found: &Found,
        cwd: PathBuf,
        worktree: Option<Worktree>,
        store: Arc<Store>,
        mode: PermissionMode,
    ) -> Result<(), Reject> {
        // The record lets a prompt after the session ends add the worktree back.
        let dir = session_dir(&self.ctx.state_dir, thread_id);
        let started = match &worktree {
            Some(worktree) => worktree.save(&dir).map_err(|e| {
                (
                    CommandErrorCode::Invalid,
                    format!("save the worktree: {e:#}"),
                )
            }),
            None => Ok(()),
        }
        // The effective mode is recorded so a reopen after an idle close keeps it.
        .and_then(|()| {
            mode.save(&dir).map_err(|e| {
                (
                    CommandErrorCode::Invalid,
                    format!("save the permission mode: {e:#}"),
                )
            })
        })
        .and_then(|()| self.spawn_session(thread_id, found, cwd, worktree.clone(), store, mode));
        match started {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(worktree) = worktree {
                    worktree.remove().await;
                }
                Err(error)
            }
        }
    }

    fn spawn_session(
        &mut self,
        thread_id: &str,
        found: &Found,
        cwd: PathBuf,
        worktree: Option<Worktree>,
        store: Arc<Store>,
        mode: PermissionMode,
    ) -> Result<(), Reject> {
        let mut config = Config::new(self.ctx.machine_id.clone(), found.harness, cwd.clone());
        // The effective mode is in force before the first prompt (the bridge fails the task if
        // the agent does not take it). `default` is what an agent starts in.
        // M4-014e: bypassPermissions stays the bridge's own: the agent stays in its default, so
        // it asks, and the bridge answers every request but a write to an instruction file
        // (AGENTS.md, CLAUDE.md), which the person allows. An agent told to bypass would ask
        // nothing, that write included.
        if mode != PermissionMode::Default && mode != PermissionMode::BypassPermissions {
            config.initial_mode = Some(mode.as_str().to_owned());
        }
        // M4-014a: bypassPermissions asks no one, whichever agent runs: the bridge answers its
        // permission requests with their allow option.
        config.auto_approve = mode == PermissionMode::BypassPermissions;
        // Step 3, piece 32: what a person changes while the session runs stays within the
        // machine's own mode, and holds after a restart.
        config.allowed_modes = self.ctx.permission_mode.allows();
        config.picks_file = Some(session_dir(&self.ctx.state_dir, thread_id).join(PICKS_RECORD));
        config.file_policy = self.ctx.file_policy.clone();
        // M4-014e: in a cloud workspace a yes to an AGENTS.md or CLAUDE.md write is recorded,
        // for the task's commit and the image's commit hook.
        if crate::host::mode() == crate::host::HostMode::Sandbox {
            config.instruction_approvals = Some(sidecar::repo::instructions::APPROVALS_FILE.into());
        }
        // http / sse servers need the agent's `mcp_capabilities`, known after `initialize`.
        let home = self.ctx.home.clone();
        let mcp_cwd = cwd.clone();
        // The hub's fleet MCP server, with the thread's newest token (M5-014c).
        let fleet = self.fleet_token(thread_id);
        let hub = match signin::tools_base(crate::host::mode(), &self.ctx.hub) {
            Ok(hub) => Some(hub),
            // Not quietly: a session without them can do nothing on the hub, and its agent does not
            // know why.
            Err(error) => {
                tracing::error!(%thread_id, "the session gets no tools of the hub: {error:#}");
                self.ctx.audit.record(
                    "session_without_tools",
                    json!({ "thread_id": thread_id, "reason": "hub_address" }),
                );
                None
            }
        };
        config.mcp_provider = Some(McpProvider::new(move |_thread, caps| {
            let local = match harness::local_mcp_servers(
                &home,
                &mcp_cwd,
                caps,
                &harness::mcp::process_env(),
            ) {
                Ok(servers) => servers,
                Err(error) => {
                    tracing::warn!("no local MCP servers for the session: {error:#}");
                    Vec::new()
                }
            };
            let token = fleet
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            match &hub {
                Some(hub) => harness::mcp::with_fleet_server(local, hub, token.as_deref(), caps),
                None => local,
            }
        }));
        let state = Arc::new(SessionState::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let sink = SessionSink {
            inner: self.sink.clone(),
            state: Arc::clone(&state),
        };
        let commands = SessionCommands {
            rx,
            processed: self.processed_tx.clone(),
            state: Arc::clone(&state),
        };
        let spawn_found = found.clone();
        let spawn_cwd = cwd.clone();
        // Dec 30: the agent's last stderr line, for the reason a task ends with if it dies.
        let stderr = sidecar::acp::stderr::StderrTail::default();
        let spawn_tail = stderr.clone();
        let bridge = Bridge::connect_with(
            config,
            Box::new(move || {
                sidecar::acp::client::Transport::spawn_tailed(
                    tokio::process::Command::from(harness::spawn_command(&spawn_found, &spawn_cwd)),
                    &spawn_tail,
                )
            }),
            store,
            Arc::new(UlidIds::new()),
            sink,
            commands,
        )
        .map_err(|error| {
            (
                CommandErrorCode::HarnessMissing,
                format!("could not start {}: {error}", found.harness),
            )
        })?;
        let ended = self.ended_tx.clone();
        let id = thread_id.to_owned();
        let task = tokio::spawn(async move {
            let error = bridge.run().await.err().map(|e| e.to_string());
            let _ = ended.send((id, error));
        });
        self.sessions.insert(
            thread_id.to_owned(),
            Session {
                tx,
                state,
                task,
                worktree,
                cwd,
                stderr,
            },
        );
        self.announce(thread_id);
        Ok(())
    }

    /// Hands the session's link to the sink. The hub is the tunnel's `ws(s)` form, mapped to http
    /// the way the phone's address (`signin`) maps it.
    fn announce(&self, thread_id: &str) {
        let Some(sink) = &self.ctx.session_started else {
            return;
        };
        match signin::http_base(&self.ctx.hub).and_then(|hub| qr::session_url(&hub, thread_id)) {
            Ok(url) => sink(&url),
            Err(error) => tracing::warn!("no session link: {error:#}"),
        }
    }

    /// A bridge stopped by itself: its session is over.
    async fn ended(&mut self, thread_id: &str, error: Option<String>) {
        if let Some(error) = &error {
            tracing::warn!(%thread_id, "session stopped: {error}");
        }
        // The bridge said it ended as its last act, so its task is about to finish. Waiting for
        // that keeps the checks below from missing it (Dec 29: sorting-visualizer's task waited
        // for ever because its session's task had not finished yet when this ran). A session
        // started again under the same id does not finish: the wait gives up on it.
        if let Some(session) = self.sessions.get_mut(thread_id)
            && !session.task.is_finished()
        {
            let _ = tokio::time::timeout(ENDED_GRACE, &mut session.task).await;
        }
        // Dec 30: what the agent last said on stderr, masked, once its stderr has ended.
        let said = match self.sessions.get(thread_id) {
            Some(session) if error.is_some() => {
                session.stderr.settled(STDERR_GRACE).await;
                session.stderr.last()
            }
            _ => None,
        };
        // Commands handed to the bridge that it never read (its agent did not start, Dec 27):
        // answer each, so the hub ends its task with the reason instead of waiting for ever.
        let unread = self
            .sessions
            .get(thread_id)
            .filter(|session| session.task.is_finished())
            .map(|session| session.state.take_unread())
            .unwrap_or_default();
        if error.is_some() || !unread.is_empty() {
            // A code for the hub's trace, never the error's text (it can quote the agent).
            self.ctx.audit.record(
                "session_ended",
                json!({
                    "thread_id": thread_id,
                    "unread": unread.len(),
                    "code": session_end_code(error.as_deref()),
                }),
            );
        }
        // What the person reads: a plain reason, never the error's text, which can quote the agent.
        // The page knows the start of these texts (Dec 29); the rest is ours, never the error's.
        let refused = error
            .as_deref()
            .into_iter()
            .chain(said.as_deref())
            .any(sidecar::bridge::signin::looks_like_sign_in);
        let ours = session_ended_reason(
            session_end_code(error.as_deref()),
            super::login_missing(&self.ctx.state_dir),
            refused,
        );
        // Our words first; then, where it said something, the agent's own last line, masked.
        let reason = match &said {
            Some(said) => format!("{ours} The agent said: {said}"),
            None => ours.to_owned(),
        };
        for (seq, key) in unread {
            let message = format!("the agent's session ended before it read this: {reason}");
            tracing::warn!(%thread_id, %key, "{message}");
            if let Err(error) = self
                .sink
                .command_result(CommandFailure {
                    idempotency_key: key.clone(),
                    code: CommandErrorCode::HarnessMissing,
                    message,
                })
                .await
            {
                tracing::warn!(%error, "could not answer a command the session never read");
            }
            if seq != 0 {
                self.commands.processed(seq, &key).await;
            }
        }
        // Dec 29: commands the bridge read and whose run never ended (its agent failed or went
        // away): each task ends with a plain reason, so the person can send it again. Nothing of
        // the error itself goes in it, since it can quote the agent.
        let open = match &error {
            Some(_) => self
                .sessions
                .get(thread_id)
                .filter(|session| session.task.is_finished())
                .map(|session| session.state.take_open())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        for (key, task) in open {
            let message = format!("the agent's session ended before it answered this: {reason}");
            tracing::warn!(%thread_id, %task, %key, "{message}");
            if let Err(error) = self
                .sink
                .command_result(CommandFailure {
                    idempotency_key: key,
                    code: CommandErrorCode::HarnessMissing,
                    message,
                })
                .await
            {
                tracing::warn!(%error, "could not end a task whose session ended");
            }
        }
        // A session started again under the same id is not the one that ended.
        if self
            .sessions
            .get(thread_id)
            .is_some_and(|session| session.task.is_finished())
            && let Some(session) = self.sessions.remove(thread_id)
            && let Some(worktree) = session.worktree
        {
            worktree.remove().await;
        }
    }

    /// The thread has a session and no task.
    fn is_idle(&self, thread_id: &str) -> bool {
        self.sessions
            .get(thread_id)
            .is_some_and(|session| !session.state.active())
    }

    /// Ends the session of `thread_id`: the bridge stops (and its agent with it), the clean
    /// worktree goes, and the slot is free. The thread stays stored: a later prompt reopens it.
    async fn close(&mut self, thread_id: &str) {
        let Some(Session {
            tx, task, worktree, ..
        }) = self.sessions.remove(thread_id)
        else {
            return;
        };
        drop(tx);
        let mut task = task;
        if tokio::time::timeout(WIND_DOWN, &mut task).await.is_err() {
            tracing::warn!(%thread_id, "session did not stop in time");
            task.abort();
            let _ = task.await;
        }
        if let Some(worktree) = worktree {
            worktree.remove().await;
        }
    }

    /// `sm rc close`: ends the idle session of the thread, as an idle close does. A session with
    /// a task running is left alone.
    async fn local_close(&mut self, request: local::Request) {
        let thread_id = request.thread_id;
        let outcome = if !valid_thread_id(&thread_id) {
            Err(format!("invalid thread id {thread_id:?}"))
        } else if !self.sessions.contains_key(&thread_id) {
            Err(format!("no open session for {thread_id}"))
        } else if !self.is_idle(&thread_id) {
            Err(format!("{thread_id} has a task running"))
        } else {
            tracing::info!(%thread_id, "session closed by `sm rc close`");
            self.close(&thread_id).await;
            Ok(())
        };
        let _ = request.reply.send(outcome);
    }

    /// Ends the sessions that have had no task for `--idle-timeout`.
    async fn end_idle_sessions(&mut self) {
        let timeout = self.ctx.idle_timeout;
        let idle: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.state.idle_for(timeout))
            .map(|(id, _)| id.clone())
            .collect();
        for thread_id in idle {
            tracing::info!(%thread_id, "session ended after the idle timeout");
            self.close(&thread_id).await;
        }
    }

    /// Ends every session: the bridges stop (and their agents with them), then the worktrees go.
    async fn wind_down(&mut self) {
        if let Some(listener) = self.omp_listener.take() {
            listener.abort();
        }
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for thread_id in ids {
            self.close(&thread_id).await;
        }
    }
}

/// The commands a sandbox held for its repos, once they may go (pends without a [`Launch`]).
/// What ended a session, as a code for the trace: the agent never answered its start, the agent
/// went away or failed it, the session's store failed, or it stopped with no error.
fn session_end_code(error: Option<&str>) -> &'static str {
    match error {
        None => "stopped",
        Some(text) if text.contains("did not answer initialize") => "start_timeout",
        Some(text) if text.starts_with("ACP:") => "agent_failed",
        Some(text) if text.starts_with("store:") => "store_failed",
        Some(_) => "other",
    }
}

/// What the person reads when the session of their message ended before its answer: no text of
/// the error, which can quote the agent. `login_missing`: the workspace lost the sign-in it was
/// given and could not copy it again ([`super::login_missing`]), or the agent refused it.
fn session_ended_reason(code: &str, missing: bool, refused: bool) -> &'static str {
    use sidecar::bridge::signin::{SIGN_IN_MISSING, SIGN_IN_REFUSED};
    if missing {
        SIGN_IN_MISSING
    } else if refused {
        SIGN_IN_REFUSED
    } else if code == "start_timeout" {
        "the agent did not start in time. Send it again to try once more."
    } else {
        "the agent stopped. Send it again to try once more."
    }
}

/// How long [`Router::ended`] waits for a dead agent's stderr to end, for its last line.
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// How long [`Router::ended`] waits for a session's task to finish after its bridge said so.
const ENDED_GRACE: Duration = Duration::from_secs(2);

async fn released(launch: &mut Option<Launch>) -> Vec<IncomingCommand> {
    match launch {
        Some(launch) => launch.released().await,
        None => std::future::pending().await,
    }
}

fn open_store(state_dir: &std::path::Path, thread_id: &str) -> Result<Arc<Store>, Reject> {
    Store::open(&session_dir(state_dir, thread_id))
        .map(Arc::new)
        .map_err(|e| (CommandErrorCode::Invalid, format!("session store: {e}")))
}
