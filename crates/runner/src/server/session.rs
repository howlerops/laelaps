//! The seams between one session's bridge and the shared tunnel: a command source fed by the
//! router and an event sink that also tracks which tasks are still running (for `--capacity`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use protocol::turn_event::{Envelope, Event, RunOutcome};
use sidecar::bridge::{CommandFailure, CommandSource, EventSink, IncomingCommand, SinkError};
use tokio::sync::mpsc;

use crate::tunnel::TunnelSink;

/// The tasks of one session that have not ended.
pub(super) struct SessionState {
    inner: Mutex<Inner>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                touched: Instant::now(),
                tasks: HashSet::new(),
                key_task: HashMap::new(),
                unread: Vec::new(),
            }),
        }
    }
}

struct Inner {
    /// When the session last started or ended a task (or was created).
    touched: Instant,
    tasks: HashSet<String>,
    /// Command key → the task it tried to start.
    key_task: HashMap<String, String>,
    /// Commands handed to the session that its bridge has not read yet, as `(seq, key, task)`.
    /// A bridge that stops before it reads them (its agent never started) would drop them with
    /// no answer: the router answers them instead (Dec 27 live run).
    unread: Vec<(u64, String, Option<String>)>,
}

impl SessionState {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A `prompt` or `dispatch` for `task_id` was handed to the bridge.
    pub fn begin(&self, key: &str, task_id: &str) {
        let mut inner = self.lock();
        inner.touched = Instant::now();
        inner.tasks.insert(task_id.to_owned());
        inner.key_task.insert(key.to_owned(), task_id.to_owned());
    }

    /// A task is running or paused.
    pub fn active(&self) -> bool {
        !self.lock().tasks.is_empty()
    }

    /// No task for at least `timeout`.
    pub fn idle_for(&self, timeout: Duration) -> bool {
        let inner = self.lock();
        inner.tasks.is_empty() && inner.touched.elapsed() >= timeout
    }

    fn end_task(&self, task_id: &str) {
        let mut inner = self.lock();
        inner.touched = Instant::now();
        inner.tasks.remove(task_id);
        inner.key_task.retain(|_, task| task != task_id);
    }

    /// A command was handed to the session's bridge, which has not read it yet.
    pub fn queued(&self, seq: u64, key: &str, task_id: Option<&str>) {
        self.lock()
            .unread
            .push((seq, key.to_owned(), task_id.map(str::to_owned)));
    }

    /// The bridge read the command with `key`: from here it answers for it.
    fn taken(&self, key: &str) {
        self.lock().unread.retain(|(_, unread, _)| unread != key);
    }

    /// The commands the bridge never read, oldest first; their tasks end here.
    pub fn take_unread(&self) -> Vec<(u64, String)> {
        let mut inner = self.lock();
        let unread = std::mem::take(&mut inner.unread);
        for (_, _, task) in &unread {
            if let Some(task) = task {
                inner.tasks.remove(task);
                inner.key_task.retain(|_, t| t != task);
            }
        }
        unread.into_iter().map(|(seq, key, _)| (seq, key)).collect()
    }

    /// The commands the bridge read whose task has not ended, as `(key, task)`, oldest key
    /// first; their tasks end here. A bridge that dies holding one would leave its task waiting
    /// for ever: the router answers each instead (Dec 29, sorting-visualizer's wake).
    pub fn take_open(&self) -> Vec<(String, String)> {
        let mut inner = self.lock();
        let mut open: Vec<(String, String)> = inner
            .key_task
            .iter()
            .filter(|(_, task)| inner.tasks.contains(*task))
            .map(|(key, task)| (key.clone(), task.clone()))
            .collect();
        open.sort();
        for (_, task) in &open {
            inner.tasks.remove(task);
        }
        inner
            .key_task
            .retain(|_, task| !open.iter().any(|(_, t)| t == task));
        open
    }

    /// The bridge refused the command with `key`: the task it would have started never runs.
    fn fail_key(&self, key: &str) {
        let task = self.lock().key_task.get(key).cloned();
        if let Some(task) = task {
            self.end_task(&task);
        }
    }
}

/// The tunnel sink of one session.
pub(super) struct SessionSink {
    pub inner: TunnelSink,
    pub state: Arc<SessionState>,
}

impl EventSink for SessionSink {
    async fn send(&self, envelopes: Vec<Envelope>) -> Result<(), SinkError> {
        for envelope in &envelopes {
            let ends = match &envelope.event {
                Event::RunError(_) => true,
                Event::RunFinished(finished) => {
                    !matches!(finished.outcome, RunOutcome::Interrupt { .. })
                }
                _ => false,
            };
            if ends && let Some(task_id) = &envelope.task_id {
                self.state.end_task(task_id);
            }
        }
        self.inner.send(envelopes).await
    }

    async fn command_result(&self, failure: CommandFailure) -> Result<(), SinkError> {
        self.state.fail_key(&failure.idempotency_key);
        self.inner.command_result(failure).await
    }
}

/// The commands the router hands to one session's bridge. A processed command is reported to the
/// router, which owns the tunnel's command source and acks it there.
pub(super) struct SessionCommands {
    pub rx: mpsc::UnboundedReceiver<IncomingCommand>,
    pub processed: mpsc::UnboundedSender<(u64, String)>,
    pub state: Arc<SessionState>,
}

impl CommandSource for SessionCommands {
    async fn next(&mut self) -> Option<IncomingCommand> {
        let mut command = self.rx.recv().await?;
        self.state.taken(&command.idempotency_key);
        // After the hub restored a checkpoint into the sandbox, the harness hears of it with the
        // thread's next prompt (M1A-012; nothing in local mode).
        // What the person asked, before any note goes in: a pull request's words (Dec 29).
        crate::pulls::remember_ask(&command.command);
        crate::checkpoint::sandbox::note_restore(&mut command);
        // After a wake, what the sleep stopped (Dec 29; nothing unless this runner woke).
        crate::wake_note::add_note(&mut command);
        Some(command)
    }

    async fn processed(&mut self, seq: u64, idempotency_key: &str) {
        // Seq 0 is a command the router made up: the hub never sent it, so there is nothing to ack.
        if seq != 0 {
            let _ = self.processed.send((seq, idempotency_key.to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SessionState;

    #[test]
    fn a_command_the_bridge_read_whose_task_never_ended_is_taken_once() {
        let state = SessionState::default();
        state.begin("idk_1", "tk_1");
        state.begin("idk_2", "tk_2");
        state.taken("idk_1");
        state.taken("idk_2");
        state.end_task("tk_1");
        assert_eq!(
            state.take_open(),
            vec![("idk_2".to_owned(), "tk_2".to_owned())]
        );
        assert!(!state.active());
        assert!(state.take_open().is_empty());
    }
}
