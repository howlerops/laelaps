//! The bridge loop: commands in, ACP traffic in, TurnEvents out.

use std::time::Duration;

use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use protocol::acp::{AgentCapabilities, ContentBlock, SessionId};
use protocol::mapping::acp_turn::{AcpTurnMapper, StartTask, runner_actor};
use protocol::tunnel::{Command, CommandErrorCode};
use protocol::turn_event::{Envelope, Event, RunErrorReason, RunOutcome, UserMessage};
use serde_json::Value;

use super::files;
use super::handler::{Internal, Resources};
use super::ids::SharedIds;
use super::io::{CommandFailure, CommandSource, EventSink, IncomingCommand, Origin};
use super::stale::{end_interrupts_of_earlier_process, stale_mapper};
use super::{ActiveTask, Bridge, BridgeError, Start, ThreadState};
use crate::acp::client::{AcpClient, ClientError, Said};
use crate::acp::fs::Workspace;
use crate::acp::reattach::{
    Attach, Attached, ReattachError, agent_has_no_history, expire_overdue_interrupts,
    fresh_session_note, harness_display_name, rfc3339,
};
use crate::acp::sessions::PromptResult;
use crate::acp::steer::can_steer;
use crate::acp::terminal::{ActivitySink, TerminalScope, Terminals};

impl<S: EventSink, C: CommandSource> Bridge<S, C> {
    /// Runs until the command source ends. Fails when the store, the agent connection's
    /// `initialize` or the sink fails.
    pub async fn run(mut self) -> Result<(), BridgeError> {
        // A start that never answers ends the bridge like a failed one (Dec 27): the router then
        // answers the commands it handed over, so nothing waits on a session that will not come.
        let limit = self.config.start_timeout;
        let agent = match tokio::time::timeout(limit, self.client.initialize()).await {
            Ok(answer) => answer?.agent_capabilities,
            Err(_) => {
                return Err(ClientError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "the agent did not answer initialize within {}s",
                        limit.as_secs()
                    ),
                ))
                .into());
            }
        };
        self.know_agent(agent);
        // The agent process is new: no session survives a restart of the bridge, and the
        // interrupts an earlier process left open wait on requests that died with its agent.
        self.reattacher.connection_lost()?;
        self.fail_stale().await?;

        let period = self.config.expiry_check_interval;
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            tokio::select! {
                incoming = self.commands.next() => match incoming {
                    Some(incoming) => self.on_incoming(incoming).await?,
                    None => return Ok(()),
                },
                Some(said) = self.updates.recv() => self.on_said(said).await?,
                Some(message) = self.internal.recv() => {
                    self.drain_updates().await?;
                    self.on_internal(message).await?;
                }
                () = self.client.closed(), if !self.harness_down => {
                    self.on_harness_exit().await?;
                }
                _ = ticker.tick() => self.on_tick().await?,
            }
        }
    }

    /// Keeps what the bridge needs of an agent's `initialize` response.
    fn know_agent(&mut self, capabilities: AgentCapabilities) {
        self.agent_steers = can_steer(&capabilities);
        self.agent_mcp = capabilities.mcp_capabilities;
    }

    /// The MCP servers a session of `thread_id` is given, for what the agent advertised.
    pub(super) fn mcp_servers_for(&self, thread_id: &str) -> Vec<protocol::acp::McpServer> {
        match &self.config.mcp_provider {
            Some(provider) => (provider.0)(thread_id, &self.agent_mcp),
            None => self.config.mcp_servers_for(thread_id),
        }
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.store.now_ms()
    }

    pub(super) fn ts(&self) -> String {
        rfc3339(self.now_ms())
    }

    // ---- commands ---------------------------------------------------------------------------

    pub(super) async fn on_incoming(
        &mut self,
        incoming: IncomingCommand,
    ) -> Result<(), BridgeError> {
        let IncomingCommand {
            seq,
            idempotency_key,
            command,
            origin,
        } = incoming;
        // The command source owns the down-stream commit (`last_down_seq` + key): it commits
        // when told `processed` below. The bridge only reads, so a crash before then leaves the
        // command uncommitted and the hub redelivers it. `applied` covers a repeat that arrives
        // before the commit.
        if self.store.seen_key(&idempotency_key)? || !self.applied.insert(&idempotency_key) {
            tracing::debug!(%idempotency_key, "duplicate command ignored");
        } else {
            self.apply(&idempotency_key, origin, command).await?;
        }
        self.commands.processed(seq, &idempotency_key).await;
        // The source has committed the key by now: the store answers for it from here on.
        self.applied.prune(&self.store)?;
        Ok(())
    }

    pub(super) async fn reject(
        &self,
        key: &str,
        code: CommandErrorCode,
        message: impl Into<String>,
    ) -> Result<(), BridgeError> {
        let message = message.into();
        tracing::warn!(%key, ?code, %message, "command rejected");
        self.sink
            .command_result(CommandFailure {
                idempotency_key: key.to_owned(),
                code,
                message,
            })
            .await?;
        Ok(())
    }

    async fn apply(
        &mut self,
        key: &str,
        origin: Origin,
        command: Command,
    ) -> Result<(), BridgeError> {
        match command {
            Command::Prompt {
                thread_id,
                task_id,
                message_id,
                parts,
                author,
                ..
            } => {
                let start = Start {
                    thread_id,
                    task_id,
                    message_id,
                    parts,
                    author,
                    local: origin == Origin::Local,
                    harness: None,
                    cwd: None,
                };
                self.start_task(key, start).await
            }
            Command::Dispatch {
                thread_id,
                task_id,
                agent,
                workspace,
                message_id,
                parts,
                author,
                ..
            } => {
                let start = Start {
                    thread_id,
                    task_id,
                    message_id,
                    parts,
                    author,
                    local: false,
                    harness: Some(agent),
                    cwd: Some(PathBuf::from(workspace.path)),
                };
                self.start_task(key, start).await
            }
            Command::Approval {
                thread_id,
                task_id,
                interrupt_id,
                outcome,
                ..
            } => {
                self.approve(key, &thread_id, &task_id, &interrupt_id, outcome)
                    .await
            }
            Command::Cancel { thread_id, task_id } => self.cancel(key, &thread_id, &task_id).await,
            Command::SessionConfig {
                thread_id,
                mode_id,
                config,
            } => {
                let config = config.map(|change| (change.id, change.value));
                self.session_config(key, &thread_id, mode_id, config).await
            }
            Command::Steer {
                thread_id,
                task_id,
                message_id,
                parts,
                author,
            } => {
                self.steer(key, &thread_id, &task_id, &message_id, &parts, &author)
                    .await
            }
        }
    }

    async fn start_task(&mut self, key: &str, start: Start) -> Result<(), BridgeError> {
        // An agent that exited since the last look fails its tasks before this one is counted.
        if self.client.is_closed() && !self.harness_down {
            self.on_harness_exit().await?;
        }
        let Start {
            thread_id,
            task_id,
            message_id,
            parts,
            author,
            local,
            harness,
            cwd,
        } = start;
        if self
            .threads
            .get(&thread_id)
            .is_some_and(|thread| thread.task.is_some())
        {
            return self
                .reject(
                    key,
                    CommandErrorCode::Invalid,
                    format!("thread {thread_id} already has a running task"),
                )
                .await;
        }
        let running = self
            .threads
            .values()
            .filter(|thread| thread.task.is_some())
            .count();
        if running >= self.config.max_running_tasks {
            return self
                .reject(
                    key,
                    CommandErrorCode::Capacity,
                    format!("{running} sessions already running"),
                )
                .await;
        }
        let (harness, cwd) = self.thread_defaults(&thread_id, harness, cwd)?;
        let workspace = match Workspace::new(&cwd) {
            Ok(workspace) => workspace,
            Err(error) => {
                return self
                    .reject(
                        key,
                        CommandErrorCode::Invalid,
                        format!("workspace {}: {error}", cwd.display()),
                    )
                    .await;
            }
        };

        // The task is announced before the session is attached, so a failure to attach ends it
        // with a RunError and the log stays valid.
        let ts = self.ts();
        let mut events = Vec::new();
        if local {
            events.push(Envelope::new(
                thread_id.clone(),
                Some(task_id.clone()),
                None,
                ts.clone(),
                UserMessage {
                    message_id,
                    parts: parts.clone(),
                    author,
                },
            ));
        }
        let ids = Arc::clone(&self.ids);
        let thread = self
            .threads
            .entry(thread_id.clone())
            .or_insert_with(|| ThreadState {
                harness: harness.clone(),
                cwd: cwd.clone(),
                mapper: AcpTurnMapper::new(thread_id.clone(), SharedIds(ids)),
                session: None,
                task: None,
            });
        thread.harness.clone_from(&harness);
        thread.cwd.clone_from(&cwd);
        let mut start = StartTask::new(task_id.clone());
        start.agent_id = Some(self.config.agent_id.clone());
        start.machine_id = Some(self.config.machine_id.clone());
        events.extend(thread.mapper.start_task(start, &ts));
        let run_id = thread.mapper.run_id().map(str::to_owned);
        thread.task = Some(ActiveTask {
            task_id: task_id.clone(),
            held: Vec::new(),
            fresh_retry: None,
        });
        self.store
            .upsert_thread(&thread_id, &harness, &cwd.to_string_lossy())?;
        self.store.upsert_task(&task_id, &thread_id, "running")?;
        self.emit(&thread_id, events).await?;

        let limit = self.config.start_timeout;
        let deadline = tokio::time::Instant::now() + limit;
        let started = match tokio::time::timeout_at(deadline, self.ensure_agent()).await {
            Ok(started) => started?,
            Err(_) => return self.start_timed_out(&thread_id, limit).await,
        };
        if let Some(error) = started {
            return self
                .fail_task(
                    &thread_id,
                    "harness_exited",
                    &format!("could not start the agent: {error}"),
                )
                .await;
        }
        let mcp_servers = self.mcp_servers_for(&thread_id);
        let attaching = tokio::time::timeout_at(
            deadline,
            self.reattacher
                .attach(&self.client, &thread_id, &harness, &cwd, &mcp_servers),
        )
        .await;
        let Ok(attaching) = attaching else {
            return self.start_timed_out(&thread_id, limit).await;
        };
        let attached = match attaching {
            Ok(attached) => attached,
            Err(error) => {
                let code = match &error {
                    ReattachError::Client(ClientError::Closed | ClientError::Io(_)) => {
                        "harness_exited"
                    }
                    _ => "protocol",
                };
                return self
                    .fail_task(
                        &thread_id,
                        code,
                        &super::signin::prompt_failure("could not attach: ", &error.to_string()),
                    )
                    .await;
            }
        };
        let reattached = matches!(attached.how, Attach::Resumed | Attach::Loaded);
        let fresh = attached.how == Attach::Fresh;
        let Some(session) = self
            .use_session(&thread_id, &task_id, run_id, &workspace, attached)
            .await?
        else {
            return Ok(());
        };
        if fresh {
            // The agent had no saved session to load (M1A-018b): the thread is told once.
            self.fresh_note(&thread_id, &harness).await?;
        }

        // Files are fetched and stored before the prompt is sent; a failure ends the task
        // without the agent seeing the prompt.
        let blocks = match files::prompt_blocks(&parts, &workspace, &self.config.file_policy).await
        {
            Ok(blocks) => blocks,
            Err(error) => {
                return self
                    .fail_task(&thread_id, error.code(), &error.to_string())
                    .await;
            }
        };
        if reattached
            && let Some(task) = self
                .threads
                .get_mut(&thread_id)
                .and_then(|thread| thread.task.as_mut())
        {
            task.fresh_retry = Some(blocks.clone());
        }
        self.submit_prompt(thread_id, task_id, &session, blocks)
            .await
    }

    /// Makes `attached` the session of `thread_id`'s task: routes its updates to the thread,
    /// sends the snapshot of its modes and config options, puts it in the initial mode and gives
    /// it the workspace and terminals. `None` when the task was failed instead (the mode could
    /// not be set).
    async fn use_session(
        &mut self,
        thread_id: &str,
        task_id: &str,
        run_id: Option<String>,
        workspace: &Workspace,
        attached: Attached,
    ) -> Result<Option<SessionId>, BridgeError> {
        let session = attached.session;
        let session_key = session.0.to_string();
        self.by_session
            .insert(session_key.clone(), thread_id.to_owned());
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.session = Some(session.clone());
        }
        if let Some(response) = attached.response {
            // The session's modes and config options, before any update of them (§4.6).
            let snapshot = self.session_snapshot(thread_id, response);
            self.emit(thread_id, snapshot).await?;
        }
        // The permission mode is in force before the agent sees the prompt.
        if let Err(message) = self.apply_initial_mode(thread_id, &session).await {
            self.fail_task(thread_id, "protocol", &message).await?;
            return Ok(None);
        }
        let scope = TerminalScope {
            thread_id: thread_id.to_owned(),
            task_id: Some(task_id.to_owned()),
            run_id,
        };
        let terminals = Terminals::new(workspace.clone(), scope, self.activity_sink(thread_id));
        self.handler.register(
            &session_key,
            Resources {
                workspace: workspace.clone(),
                terminals,
            },
        );
        Ok(Some(session))
    }

    /// Sends the prompt; its end comes back as [`Internal::PromptDone`].
    async fn submit_prompt(
        &mut self,
        thread_id: String,
        task_id: String,
        session: &SessionId,
        blocks: Vec<ContentBlock>,
    ) -> Result<(), BridgeError> {
        match self.client.submit(session, blocks) {
            Ok(submitted) => {
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let result: PromptResult = match submitted.done.await {
                        Ok(result) => result,
                        Err(_) => Err(ClientError::Closed),
                    };
                    // The bridge may have stopped; then nobody needs the result.
                    let _ = tx.send(Internal::PromptDone {
                        thread_id,
                        task_id,
                        result,
                    });
                });
                Ok(())
            }
            Err(error) => {
                let code = prompt_error_code(&error);
                let message = super::signin::prompt_failure("", &error.to_string());
                self.fail_task(&thread_id, code, &message).await
            }
        }
    }

    /// The prompt of a re-attached session failed because the agent holds no history for that
    /// session ([`agent_has_no_history`]; Teumi accepts any id at `session/load` and only says
    /// so at the prompt). Opens a fresh `session/new` for the thread, stored in place of the
    /// stale one, adds a note to the run and sends the same prompt there, once: the retry has no
    /// `fresh_retry`, so its own failure ends the task as usual.
    async fn retry_fresh(
        &mut self,
        thread_id: &str,
        task_id: &str,
        blocks: Vec<ContentBlock>,
    ) -> Result<(), BridgeError> {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return Ok(());
        };
        let harness = thread.harness.clone();
        let cwd = thread.cwd.clone();
        let run_id = thread.mapper.run_id().map(str::to_owned);
        if let Some(stale) = thread.session.take() {
            self.by_session.remove(&*stale.0);
            self.handler.release(&stale.0);
        }
        let workspace = match Workspace::new(&cwd) {
            Ok(workspace) => workspace,
            Err(error) => {
                let message = format!("workspace {}: {error}", cwd.display());
                return self.fail_task(thread_id, "protocol", &message).await;
            }
        };
        let mcp_servers = self.mcp_servers_for(thread_id);
        let attached = match self
            .reattacher
            .start_fresh(&self.client, thread_id, &harness, &cwd, &mcp_servers)
            .await
        {
            Ok(attached) => attached,
            Err(error) => {
                let code = match &error {
                    ReattachError::Client(ClientError::Closed | ClientError::Io(_)) => {
                        "harness_exited"
                    }
                    _ => "protocol",
                };
                let message = format!("could not start a new session: {error}");
                return self.fail_task(thread_id, code, &message).await;
            }
        };
        tracing::warn!(
            %thread_id,
            session = %attached.session.0,
            "the agent has no history for the re-attached session; prompt sent to a new session"
        );
        let Some(session) = self
            .use_session(thread_id, task_id, run_id, &workspace, attached)
            .await?
        else {
            return Ok(());
        };
        self.fresh_note(thread_id, &harness).await?;
        self.submit_prompt(thread_id.to_owned(), task_id.to_owned(), &session, blocks)
            .await
    }

    /// Tells the thread that its message went to a new session of the agent, which does not
    /// have the conversation so far ([`fresh_session_note`]).
    async fn fresh_note(&mut self, thread_id: &str, harness: &str) -> Result<(), BridgeError> {
        let ts = self.ts();
        let note = fresh_session_note(harness_display_name(harness));
        let events = match self.threads.get_mut(thread_id) {
            Some(thread) => thread.mapper.on_runner_note(&note, &ts),
            None => Vec::new(),
        };
        self.emit(thread_id, events).await
    }

    /// The harness and directory of a thread: the command's, else the stored thread's, else the
    /// bridge's own.
    pub(super) fn thread_defaults(
        &self,
        thread_id: &str,
        harness: Option<String>,
        cwd: Option<PathBuf>,
    ) -> Result<(String, PathBuf), BridgeError> {
        let known = match self.threads.get(thread_id) {
            Some(thread) => Some((thread.harness.clone(), thread.cwd.clone())),
            None => self
                .store
                .thread(thread_id)?
                .map(|row| (row.harness, PathBuf::from(row.cwd))),
        };
        let (known_harness, known_cwd) = known.unzip();
        Ok((
            harness
                .or(known_harness)
                .unwrap_or_else(|| self.config.agent_id.clone()),
            cwd.or(known_cwd).unwrap_or_else(|| self.config.cwd.clone()),
        ))
    }

    fn activity_sink(&self, thread_id: &str) -> ActivitySink {
        let tx = self.internal_tx.clone();
        let thread_id = thread_id.to_owned();
        Arc::new(move |envelope| {
            // A closed channel means the bridge stopped; the output has nowhere to go.
            let _ = tx.send(Internal::Activity {
                thread_id: thread_id.clone(),
                envelope,
            });
        })
    }

    async fn cancel(
        &mut self,
        key: &str,
        thread_id: &str,
        task_id: &str,
    ) -> Result<(), BridgeError> {
        let Some(thread) = self.threads.get(thread_id) else {
            return self
                .reject(
                    key,
                    CommandErrorCode::UnknownThread,
                    format!("unknown thread {thread_id}"),
                )
                .await;
        };
        if thread.mapper.task_id() != Some(task_id) {
            tracing::debug!(%thread_id, %task_id, "cancel for a task that is not running");
            return Ok(());
        }
        let session = thread.session.clone();
        self.drain_updates().await?;
        // The ACP cancel goes first: the client answers any waiting permission `cancelled`.
        if let Some(session) = session
            && let Err(error) = self.client.cancel(&session).await
        {
            tracing::warn!(%error, "session/cancel could not be sent");
        }
        let ts = self.ts();
        let events = match self.threads.get_mut(thread_id) {
            Some(thread) => thread.mapper.on_cancel(&runner_actor(), &ts),
            None => Vec::new(),
        };
        self.emit(thread_id, events).await
    }

    // ---- traffic from the agent -------------------------------------------------------------

    pub(super) async fn drain_updates(&mut self) -> Result<(), BridgeError> {
        while let Ok(said) = self.updates.try_recv() {
            self.on_said(said).await?;
        }
        Ok(())
    }

    /// The next thing the agent said.
    async fn on_said(&mut self, said: Said) -> Result<(), BridgeError> {
        match said {
            Said::Update(params) => self.on_update(params).await,
            Said::Answered(steer) => self.steer_answered(steer).await,
        }
    }

    /// One `session/update`, as the JSON the agent sent. The mapper keeps its `update` object as
    /// the `raw.payload` and turns one it cannot parse into a `Raw` event.
    pub(super) async fn on_update(&mut self, mut params: Value) -> Result<(), BridgeError> {
        let Some(session) = params.get("sessionId").and_then(Value::as_str) else {
            tracing::warn!("session/update without a sessionId dropped");
            return Ok(());
        };
        let Some(thread_id) = self.by_session.get(session).cloned() else {
            tracing::warn!(%session, "update for an unknown session dropped");
            return Ok(());
        };
        // M4-014e: an allowed instruction-file write is recorded once its tool call is done.
        if let Some(update) = params.get("update")
            && update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call_update")
            && matches!(
                update.get("status").and_then(Value::as_str),
                Some("completed" | "failed")
            )
            && let Some(call) = update.get("toolCallId").and_then(Value::as_str)
        {
            self.record_allowed_writes(&thread_id, Some(call));
        }
        self.show_settings(&thread_id, &mut params);
        let ts = self.ts();
        let events = match self.threads.get_mut(&thread_id) {
            Some(thread) => match thread.mapper.on_session_update_json(&params, &ts) {
                Ok(events) => events,
                Err(error) => {
                    tracing::warn!(%error, "update could not be mapped; dropped");
                    return Ok(());
                }
            },
            None => return Ok(()),
        };
        self.emit(&thread_id, events).await
    }

    async fn on_internal(&mut self, message: Internal) -> Result<(), BridgeError> {
        match message {
            Internal::Permission { request, reply } => self.on_permission(request, reply).await,
            Internal::Elicitation { request, reply } => self.on_elicitation(request, reply).await,
            Internal::Activity {
                thread_id,
                envelope,
            } => self.on_activity(&thread_id, envelope).await,
            Internal::PromptDone {
                thread_id,
                task_id,
                result,
            } => self.on_prompt_done(&thread_id, &task_id, result).await,
            Internal::Unreadable {
                session,
                method,
                error,
            } => self.on_unreadable(session, &method, &error).await,
            Internal::Withdrawn => self.close_withdrawn().await,
        }
    }

    /// A question the agent sent that does not parse (M1A-018c): its step was answered with an
    /// error, which the agent takes as a no. A thread-scoped `Custom{agent_request_unreadable}`
    /// says so on the task, with the method and the parse error, so it is never a silent no.
    async fn on_unreadable(
        &mut self,
        session: Option<String>,
        method: &str,
        error: &str,
    ) -> Result<(), BridgeError> {
        let thread_id = session
            .and_then(|session| self.by_session.get(&session).cloned())
            .or_else(|| {
                (self.threads.len() == 1)
                    .then(|| self.threads.keys().next().cloned())
                    .flatten()
            });
        let Some(thread_id) = thread_id else {
            tracing::warn!(%method, %error, "the agent sent a question that does not parse");
            return Ok(());
        };
        let clipped: String = error.chars().take(300).collect();
        let value = serde_json::json!({ "method": method, "error": clipped });
        let envelope = Envelope::new(
            thread_id.clone(),
            None,
            None,
            self.ts(),
            protocol::turn_event::Custom {
                name: protocol::turn_event::Custom::AGENT_REQUEST_UNREADABLE.to_owned(),
                value: value.as_object().cloned().unwrap_or_default(),
            },
        );
        self.emit(&thread_id, vec![envelope]).await
    }

    async fn on_activity(
        &mut self,
        thread_id: &str,
        mut envelope: Envelope,
    ) -> Result<(), BridgeError> {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return Ok(());
        };
        let Some(task) = thread.task.as_mut() else {
            tracing::debug!(%thread_id, "terminal output after the task ended dropped");
            return Ok(());
        };
        // The terminal was created in an earlier run when the task was resumed since.
        envelope.task_id = Some(task.task_id.clone());
        if thread.mapper.is_paused() {
            task.held.push(envelope);
            return Ok(());
        }
        envelope.run_id = thread.mapper.run_id().map(str::to_owned);
        self.sink.send(vec![envelope]).await?;
        Ok(())
    }

    async fn on_prompt_done(
        &mut self,
        thread_id: &str,
        task_id: &str,
        result: PromptResult,
    ) -> Result<(), BridgeError> {
        // M4-014e: before the run's end (and its pull request step), any allowed write left.
        self.record_allowed_writes(thread_id, None);
        let ts = self.ts();
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return Ok(());
        };
        if thread.mapper.task_id() != Some(task_id) {
            // The task already ended (cancel, expiry); this is its late stop reason.
            return Ok(());
        }
        let retry = thread
            .task
            .as_mut()
            .and_then(|task| task.fresh_retry.take());
        if let (Err(error), Some(blocks)) = (&result, retry)
            && agent_has_no_history(error)
            && !thread.mapper.is_paused()
        {
            return self.retry_fresh(thread_id, task_id, blocks).await;
        }
        let events = match result {
            Ok(stop) => thread.mapper.on_prompt_response(stop, &ts),
            Err(error) => {
                let code = prompt_error_code(&error);
                let message = super::signin::prompt_failure("", &error.to_string());
                thread.mapper.on_error(code, &message, &ts)
            }
        };
        self.emit(thread_id, events).await
    }

    /// The agent did not start or give the task a session within `limit` (M4-014b).
    async fn start_timed_out(
        &mut self,
        thread_id: &str,
        limit: Duration,
    ) -> Result<(), BridgeError> {
        tracing::warn!(%thread_id, "the agent did not start in time");
        self.fail_task(
            thread_id,
            "start_timeout",
            &format!(
                "the agent did not start within {} seconds; check its sign-in and network, then try again",
                limit.as_secs()
            ),
        )
        .await
    }

    async fn fail_task(
        &mut self,
        thread_id: &str,
        code: &str,
        message: &str,
    ) -> Result<(), BridgeError> {
        let ts = self.ts();
        let events = match self.threads.get_mut(thread_id) {
            Some(thread) => thread.mapper.on_error(code, message, &ts),
            None => Vec::new(),
        };
        self.emit(thread_id, events).await
    }

    // ---- harness ----------------------------------------------------------------------------

    /// The agent connection ended: running tasks fail with `harness_exited`, the stored sessions
    /// are marked detached, and the next prompt starts the agent again.
    async fn on_harness_exit(&mut self) -> Result<(), BridgeError> {
        self.harness_down = true;
        // Updates the agent sent before it died still belong to their tasks.
        self.drain_updates().await?;
        tracing::warn!("the agent exited");
        let mut running: Vec<String> = self
            .threads
            .iter()
            .filter(|(_, thread)| thread.task.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        running.sort();
        for thread_id in running {
            self.fail_task(&thread_id, "harness_exited", "the agent process exited")
                .await?;
        }
        for thread in self.threads.values_mut() {
            thread.session = None;
        }
        self.by_session.clear();
        self.moded.clear();
        self.reattacher.connection_lost()?;
        Ok(())
    }

    /// Starts the agent again when it has exited. `Some` is why it could not be started.
    pub(super) async fn ensure_agent(&mut self) -> Result<Option<ClientError>, BridgeError> {
        if self.client.is_closed() && !self.harness_down {
            self.on_harness_exit().await?;
        }
        if !self.harness_down {
            return Ok(None);
        }
        let Some(connector) = self.connector.as_ref() else {
            return Ok(Some(ClientError::Closed));
        };
        let transport = (connector.lock().unwrap_or_else(PoisonError::into_inner))();
        let client = match transport {
            Ok(transport) => {
                AcpClient::from_transport(transport, self.handler.clone(), self.updates_tx.clone())
            }
            Err(error) => return Ok(Some(error)),
        };
        match client.initialize().await {
            Ok(response) => self.know_agent(response.agent_capabilities),
            Err(error) => return Ok(Some(error)),
        }
        // The old client is dropped here, which reaps its process.
        self.client = client;
        self.harness_down = false;
        Ok(None)
    }

    // ---- expiry -----------------------------------------------------------------------------

    async fn on_tick(&mut self) -> Result<(), BridgeError> {
        let now = self.now_ms();
        let mut overdue: Vec<(u64, String)> = self
            .approvals
            .iter()
            .filter(|(_, pending)| pending.expires_at_ms <= now)
            .map(|(id, pending)| (pending.expires_at_ms, id.clone()))
            .collect();
        overdue.sort();
        for (_, interrupt_id) in overdue {
            self.expire_live(&interrupt_id).await?;
        }
        self.close_withdrawn().await?;
        self.expire_stale().await
    }

    /// Ends the task of an interrupt this process is still holding the agent's request for.
    async fn expire_live(&mut self, interrupt_id: &str) -> Result<(), BridgeError> {
        let Some(pending) = self.approvals.remove(interrupt_id) else {
            return Ok(());
        };
        self.store.resolve_interrupt(interrupt_id)?;
        // The agent's request is answered `cancelled` when its reply is dropped.
        drop(self.handler.take_parked(interrupt_id));
        let ts = self.ts();
        let events = match self.threads.get_mut(&pending.thread_id) {
            Some(thread) => thread.mapper.on_interrupt_expired(interrupt_id, &ts),
            None => Vec::new(),
        };
        let session = self
            .threads
            .get(&pending.thread_id)
            .and_then(|thread| thread.session.clone());
        // Dropping the reply answers the agent's request `cancelled`; the cancel ends its prompt.
        drop(pending.reply);
        if let Some(session) = session
            && let Err(error) = self.client.cancel(&session).await
        {
            tracing::warn!(%error, "session/cancel after an expiry could not be sent");
        }
        self.emit(&pending.thread_id, events).await
    }

    /// Ends the tasks of stored interrupts nobody holds a request for (left by an earlier
    /// process).
    async fn expire_stale(&mut self) -> Result<(), BridgeError> {
        let now = self.now_ms();
        let runs = expire_overdue_interrupts(&self.store, |interrupt| stale_mapper(interrupt, now));
        self.end_stale(runs).await
    }

    /// At startup: ends the task of every stored interrupt, whatever its deadline, with
    /// `cancelled` + `harness_exited` (SPEC-004). The ACP request it waited on died with the
    /// previous agent process, so nobody can answer it.
    async fn fail_stale(&mut self) -> Result<(), BridgeError> {
        let now = self.now_ms();
        for ended in end_interrupts_of_earlier_process(&self.store, now)? {
            self.emit(&ended.thread_id, ended.events).await?;
        }
        Ok(())
    }

    async fn end_stale(
        &mut self,
        runs: Result<Vec<crate::acp::reattach::ExpiredRun>, ReattachError>,
    ) -> Result<(), BridgeError> {
        let runs = match runs {
            Ok(runs) => runs,
            Err(ReattachError::Store(error)) => return Err(error.into()),
            Err(error) => {
                tracing::warn!(%error, "stored interrupts could not be expired");
                return Ok(());
            }
        };
        for run in runs {
            self.emit(&run.interrupt.thread_id, run.events).await?;
        }
        Ok(())
    }

    // ---- output -----------------------------------------------------------------------------

    /// Sends the events of one step, keeps the stored task states current and notices when the
    /// task ended.
    pub(super) async fn emit(
        &mut self,
        thread_id: &str,
        events: Vec<Envelope>,
    ) -> Result<(), BridgeError> {
        if events.is_empty() {
            return Ok(());
        }
        for envelope in &events {
            if let (Some(task_id), Some(state)) =
                (envelope.task_id.as_deref(), task_state(&envelope.event))
            {
                self.store
                    .upsert_task(task_id, &envelope.thread_id, state)?;
            }
        }
        // The end of a task comes after what became of the messages it was given meanwhile.
        let ended = self
            .threads
            .get(thread_id)
            .is_some_and(|thread| thread.mapper.task_id().is_none());
        if ended {
            self.settle_steers(thread_id).await?;
        }
        self.sink.send(events).await?;
        self.reconcile(thread_id)
    }

    /// Terminal output teed during the pause, now belonging to the resumed run.
    pub(super) fn release_held(&mut self, thread_id: &str) -> Vec<Envelope> {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return Vec::new();
        };
        let run_id = thread.mapper.run_id().map(str::to_owned);
        let Some(task) = thread.task.as_mut() else {
            return Vec::new();
        };
        let mut held = std::mem::take(&mut task.held);
        for envelope in &mut held {
            envelope.run_id.clone_from(&run_id);
        }
        held
    }

    /// When the mapper has no task any more: forgets the active task, drops its approvals and
    /// releases the session's workspace and terminals.
    fn reconcile(&mut self, thread_id: &str) -> Result<(), BridgeError> {
        let Some(thread) = self.threads.get_mut(thread_id) else {
            return Ok(());
        };
        if thread.task.is_none() || thread.mapper.task_id().is_some() {
            return Ok(());
        }
        thread.task = None;
        if let Some(session) = &thread.session {
            self.handler.release(&session.0);
        }
        let ended: Vec<String> = self
            .approvals
            .iter()
            .filter(|(_, pending)| pending.thread_id == thread_id)
            .map(|(id, _)| id.clone())
            .collect();
        for interrupt_id in ended {
            self.approvals.remove(&interrupt_id);
            drop(self.handler.take_parked(&interrupt_id));
            self.store.resolve_interrupt(&interrupt_id)?;
        }
        Ok(())
    }
}

/// The stored task state an event implies, if it changes it.
fn task_state(event: &Event) -> Option<&'static str> {
    match event {
        Event::RunStarted(_) => Some("running"),
        Event::RunFinished(finished) => Some(match finished.outcome {
            RunOutcome::Success { .. } => "completed",
            RunOutcome::Interrupt { .. } => "paused",
        }),
        Event::RunError(error) => Some(match error.reason {
            RunErrorReason::Cancelled => "cancelled",
            _ => "failed",
        }),
        _ => None,
    }
}

/// The `RunError` code for a failed prompt (turn-event.md §4.1).
fn prompt_error_code(error: &ClientError) -> &'static str {
    match error {
        ClientError::Closed | ClientError::Io(_) => "harness_exited",
        _ => "protocol",
    }
}
