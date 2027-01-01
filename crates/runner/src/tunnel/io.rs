//! The bridge-facing side of the tunnel client: [`TunnelSink`] (`EventSink`) and
//! [`TunnelCommands`] (`CommandSource`), plus the state they share with the connection task.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use std::time::Duration;

use client_core::Connectivity;
use protocol::tunnel::{Actor, AnswerStatus, ContentPart, MAX_FRAME_BYTES, Outcome, Workspace};
use serde_json::{Value, json};
use sidecar::bridge::{CommandFailure, CommandSource, EventSink, IncomingCommand, SinkError};
use sidecar::store::Store;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use protocol::turn_event::Envelope;

/// State shared by the sink and the connection task.
pub(crate) struct Shared {
    pub store: Arc<Store>,
    /// Signalled when a frame was added to the outbox.
    pub wake: Notify,
    /// Highest outbox seq handed out; lets the connection skip a store read when nothing is new.
    pub last_seq: AtomicU64,
    /// Set when the client stopped for good; the sink then refuses output.
    pub closed: AtomicBool,
    /// Threads started on this runner (tunnel.md §3.4). `false`: marked, `thread_open` not yet
    /// queued; `true`: opened. A thread not listed here was dispatched by the hub and needs no
    /// `thread_open`. Held across the check and the enqueue, so `thread_open` is always the
    /// first frame of its thread in the outbox.
    pub local_threads: Mutex<HashMap<String, bool>>,
    /// Open runs and pending approvals, from the event frames sent up (M1A-010): while it says
    /// busy, a sandbox runner sends `keep_alive` on each heartbeat.
    pub work: Mutex<sidecar::keepalive::WorkTracker>,
    /// Interrupt answers waiting for the hub's verdict, by `answer_id` (tunnel.md §3.6a), with
    /// the frame body so a reconnect can send the answer again.
    pub answers: Mutex<HashMap<String, PendingAnswer>>,
    /// Prompts typed here that the hub nacked (tunnel.md §3.6b), for the host to show.
    pub refusals_tx: mpsc::UnboundedSender<PromptRefusal>,
    /// Called with `(thread_id, task_id)` after a `RunFinished{success}` is queued (M6-001: a
    /// sandbox runner opens its pull requests then). Set once by [`TunnelSink::on_run_finished`].
    pub run_finished: Mutex<Option<RunFinishedHook>>,
    /// What each thread's agent said last in the run under way, for the hook (Dec 29: the pull
    /// request's words).
    pub last_text: Mutex<std::collections::HashMap<String, Said>>,
    /// Takes each settling run's checkpoint before its `RunFinished` is queued (M1A-012, sandbox
    /// only). Set once by [`TunnelSink::set_settler`].
    pub settler: Mutex<Option<Arc<sidecar::checkpoint::Settler>>>,
    /// The receiving end of `refusals_tx`; taken once by [`TunnelSink::prompt_refusals`].
    pub refusals_rx: Mutex<Option<mpsc::UnboundedReceiver<PromptRefusal>>>,
    /// Where the connection stands: `Connecting` while it dials and waits for `welcome`,
    /// `Online` after `welcome`, `Offline` between attempts and once the client stopped.
    pub link: watch::Sender<Connectivity>,
}

/// What [`TunnelSink::on_run_finished`] calls: `(thread_id, task_id, answer)`, the answer being
/// the run's last assistant message, when it had one.
pub type RunFinishedHook = Arc<dyn Fn(&str, Option<&str>, Option<&str>) + Send + Sync>;

/// How much of an assistant message the sink keeps for the hook.
const ANSWER_KEPT: usize = 4_000;

/// The latest assistant message of a run, and the one before it.
#[derive(Debug, Default)]
pub struct Said {
    /// At most [`ANSWER_KEPT`] characters.
    last: String,
    before: String,
}

impl Said {
    fn next_message(&mut self) {
        let last = std::mem::take(&mut self.last);
        if !last.trim().is_empty() {
            self.before = last;
        }
    }

    /// The run's answer. Teumi checks its work once more after it has answered, and says so in a line of
    /// its own ("spec checks: 8 rules, all pass"): that line is not the answer, the message before it is.
    fn answer(self) -> String {
        let a_check = self
            .last
            .trim_start()
            .to_lowercase()
            .starts_with("spec check")
            && self.last.trim().lines().count() == 1;
        if a_check && !self.before.is_empty() {
            return self.before;
        }
        self.last
    }
}

/// A `prompt_submit` the hub rejected (tunnel.md §3.6b): the line was not queued and did not
/// run. `task_id` is the one the line was sent with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRefusal {
    pub task_id: String,
    pub message: String,
}

/// One `interrupt_answer` still waiting for its verdict.
pub(crate) struct PendingAnswer {
    tx: oneshot::Sender<Result<AnswerReply, String>>,
    /// The frame body as it was queued (no `seq` or `event_id`).
    body: Value,
}

/// The hub's verdict on one `interrupt_answer` (tunnel.md §3.6a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerReply {
    pub status: AnswerStatus,
    /// Who won: the local user for `accepted`, the other answerer for `already_resolved`.
    pub resolved_by: Option<Actor>,
    pub message: String,
}

impl Shared {
    fn lock_local_threads(&self) -> std::sync::MutexGuard<'_, HashMap<String, bool>> {
        self.local_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn new(store: Arc<Store>) -> Self {
        let (refusals_tx, refusals_rx) = mpsc::unbounded_channel();
        Self {
            store,
            wake: Notify::new(),
            last_seq: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            local_threads: Mutex::new(HashMap::new()),
            work: Mutex::new(sidecar::keepalive::WorkTracker::new()),
            answers: Mutex::new(HashMap::new()),
            run_finished: Mutex::new(None),
            last_text: Mutex::new(std::collections::HashMap::new()),
            settler: Mutex::new(None),
            refusals_tx,
            refusals_rx: Mutex::new(Some(refusals_rx)),
            link: watch::channel(Connectivity::Connecting).0,
        }
    }

    /// Records where the connection stands; watchers hear only changes.
    pub fn set_link(&self, state: Connectivity) {
        self.link.send_if_modified(|current| {
            let changed = *current != state;
            *current = state;
            changed
        });
    }

    fn lock_answers(&self) -> std::sync::MutexGuard<'_, HashMap<String, PendingAnswer>> {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hands the hub's verdict (or its refusal of the frame) to whoever waits for `answer_id`.
    pub fn finish_answer(&self, answer_id: &str, verdict: Result<AnswerReply, String>) {
        if let Some(waiter) = self.lock_answers().remove(answer_id) {
            let _ = waiter.tx.send(verdict);
        }
    }

    /// Queues again every answer still waiting for a verdict whose frame is no longer in the
    /// outbox from `after_seq` on (tunnel.md §3.6a): the hub processed it, but the connection
    /// dropped before `interrupt_answer_result` arrived. The copy has a new seq and `event_id`
    /// and the same `answer_id`, so the hub resolves nothing twice and sends its stored verdict.
    /// Called on a new connection before the outbox is resent. Returns how many were queued.
    pub fn requeue_answers(&self, after_seq: u64) -> Result<usize, SinkError> {
        let state = self
            .store
            .outbox_state()
            .map_err(|e| SinkError(format!("outbox read failed: {e}")))?;
        let in_outbox: std::collections::HashSet<&str> = state
            .unacked
            .iter()
            .filter(|row| row.seq > after_seq)
            .filter_map(|row| row.body.get("answer_id").and_then(Value::as_str))
            .collect();
        let bodies: Vec<Value> = self
            .lock_answers()
            .iter()
            .filter(|(id, _)| !in_outbox.contains(id.as_str()))
            .map(|(_, pending)| pending.body.clone())
            .collect();
        if bodies.is_empty() {
            return Ok(0);
        }
        self.enqueue_all(bodies).map(|seqs| seqs.len())
    }

    /// Writes one up frame body to the durable outbox (before it can be sent) and wakes the
    /// connection. `body` is the frame without `seq` and `event_id`. Returns its seq.
    pub fn enqueue(&self, body: Value) -> Result<u64, SinkError> {
        self.enqueue_all(vec![body]).map(|seqs| seqs[0])
    }

    /// Like [`Shared::enqueue`] for several bodies that must stay contiguous and in order.
    pub fn enqueue_all(&self, bodies: Vec<Value>) -> Result<Vec<u64>, SinkError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(SinkError("the tunnel client stopped".to_owned()));
        }
        let mut prepared = Vec::with_capacity(bodies.len());
        for body in bodies {
            // The frame as it will go on the wire must fit (§2) and parse (§3).
            let event_id = new_event_id();
            let text = frame_text(1, &event_id, &body);
            if text.len() > MAX_FRAME_BYTES {
                return Err(SinkError(format!(
                    "frame of {} bytes is too large",
                    text.len()
                )));
            }
            protocol::tunnel::parse_frame(&text)
                .map_err(|e| SinkError(format!("not a valid up frame: {e}")))?;
            prepared.push((event_id, body));
        }
        let mut seqs = Vec::with_capacity(prepared.len());
        for (event_id, body) in &prepared {
            let seq = self
                .store
                .enqueue_outbound(event_id, body)
                .map_err(|e| SinkError(format!("outbox write failed: {e}")))?;
            self.last_seq.fetch_max(seq, Ordering::AcqRel);
            seqs.push(seq);
        }
        self.wake.notify_one();
        Ok(seqs)
    }
}

/// The wire text of an up frame: `body` plus its `seq` and `event_id`.
pub(crate) fn frame_text(seq: u64, event_id: &str, body: &Value) -> String {
    let mut obj = body.as_object().cloned().unwrap_or_default();
    obj.insert("seq".to_owned(), json!(seq));
    obj.insert("event_id".to_owned(), json!(event_id));
    Value::Object(obj).to_string()
}

/// A fresh ULID with the `evt_` prefix. Assigned once, when the frame enters the outbox.
pub(crate) fn new_event_id() -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u128::from(u64::try_from(d.as_millis()).unwrap_or(0)))
        .unwrap_or(0);
    let random = rand::random::<u128>() & ((1u128 << 80) - 1);
    let value = (ms << 80) | random;
    let mut out = String::from("evt_");
    for i in (0..26).rev() {
        out.push(char::from(ALPHABET[((value >> (5 * i)) & 31) as usize]));
    }
    out
}

/// The bridge's `EventSink` over the tunnel. Cloneable; every clone feeds the same outbox.
#[derive(Clone)]
pub struct TunnelSink {
    pub(crate) shared: Arc<Shared>,
}

impl TunnelSink {
    /// Frames still waiting for the hub's ack (sent or not).
    pub fn unacked(&self) -> usize {
        self.shared
            .store
            .outbox_state()
            .map(|state| state.unacked.len())
            .unwrap_or(0)
    }

    /// The prompts typed here that the hub rejected, for the host to show. Taken once: later
    /// calls get `None`.
    pub fn prompt_refusals(&self) -> Option<mpsc::UnboundedReceiver<PromptRefusal>> {
        self.shared
            .refusals_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Queues `audit` frame bodies (tunnel.md §3.6c) in order.
    pub(crate) fn enqueue_audit(&self, bodies: Vec<Value>) -> Result<Vec<u64>, SinkError> {
        self.shared.enqueue_all(bodies)
    }

    /// `true` once the tunnel client stopped for good.
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    /// Where the connection to the hub stands, as it changes (`Connecting` until the first
    /// `welcome`).
    pub fn link_state(&self) -> watch::Receiver<Connectivity> {
        self.shared.link.subscribe()
    }

    /// Declares `thread_id` as started on this runner (a local session). Until
    /// [`TunnelSink::thread_open`] is called for it, events for it are refused.
    pub fn mark_local_thread(&self, thread_id: &str) {
        let mut local = self.shared.lock_local_threads();
        local.entry(thread_id.to_owned()).or_insert(false);
    }

    /// Queues `thread_open` (tunnel.md §3.4) for a thread started on this runner. Call it
    /// before the thread's first event. At most once per thread id: a second call is an error.
    /// The outbox sends frames in seq order, so the hub sees it first, also when the frames are
    /// resent after a reconnect. Returns the outbox seq.
    pub fn thread_open(
        &self,
        thread_id: &str,
        title: &str,
        agent: &str,
        workspace: &Workspace,
    ) -> Result<u64, SinkError> {
        self.thread_open_running(thread_id, title, agent, workspace, None)
    }

    /// [`TunnelSink::thread_open`] for a thread that already has a task running when it is
    /// opened (a session the hub has not seen yet): the frame carries `running_task`. This is
    /// the one place a `thread_open` frame is built.
    pub fn thread_open_running(
        &self,
        thread_id: &str,
        title: &str,
        agent: &str,
        workspace: &Workspace,
        running_task: Option<&str>,
    ) -> Result<u64, SinkError> {
        let workspace = serde_json::to_value(workspace)
            .map_err(|e| SinkError(format!("unserialisable workspace: {e}")))?;
        let mut local = self.shared.lock_local_threads();
        if local.get(thread_id) == Some(&true) {
            return Err(SinkError(format!("thread {thread_id} is already open")));
        }
        let mut frame = json!({
            "t": "thread_open",
            "thread_id": thread_id,
            "title": title,
            "agent": agent,
            "workspace": workspace,
        });
        if let Some(task) = running_task {
            frame["running_task"] = json!(task);
        }
        let seq = self.shared.enqueue(frame)?;
        local.insert(thread_id.to_owned(), true);
        Ok(seq)
    }

    /// Queues `thread_close` (tunnel.md §3.4a) for a thread this runner opened: its local
    /// session has ended or stopped sharing. The hub keeps the thread but leaves it out of the
    /// thread list. The thread counts as not opened again, so its events are refused until the
    /// next [`TunnelSink::thread_open`], which lists it again. Returns the outbox seq.
    pub fn thread_close(&self, thread_id: &str) -> Result<u64, SinkError> {
        let mut local = self.shared.lock_local_threads();
        if local.get(thread_id) != Some(&true) {
            return Err(SinkError(format!(
                "thread {thread_id} is not open on this runner"
            )));
        }
        let seq = self.shared.enqueue(json!({
            "t": "thread_close",
            "thread_id": thread_id,
        }))?;
        local.insert(thread_id.to_owned(), false);
        Ok(seq)
    }

    /// Sends an interrupt answer typed on this runner up and waits for the hub's verdict
    /// (tunnel.md §3.6a). The frame is in the durable outbox first, so it survives a dead
    /// socket; `Err` means no verdict came within `wait` (or the hub refused the frame), and
    /// the answer may still be applied by the hub later.
    pub async fn interrupt_answer(
        &self,
        thread_id: &str,
        interrupt_id: &str,
        outcome: &Outcome,
        wait: Duration,
    ) -> Result<AnswerReply, String> {
        let answer_id = new_event_id().replacen("evt_", "ans_", 1);
        let (tx, rx) = oneshot::channel();
        let body = json!({
            "t": "interrupt_answer",
            "thread_id": thread_id,
            "interrupt_id": interrupt_id,
            "answer_id": answer_id,
            "outcome": outcome,
        });
        self.shared.lock_answers().insert(
            answer_id.clone(),
            PendingAnswer {
                tx,
                body: body.clone(),
            },
        );
        let queued = self.shared.enqueue(body);
        if let Err(error) = queued {
            self.shared.lock_answers().remove(&answer_id);
            return Err(error.to_string());
        }
        let verdict = tokio::time::timeout(wait, rx).await;
        self.shared.lock_answers().remove(&answer_id);
        match verdict {
            Ok(Ok(verdict)) => verdict,
            Ok(Err(_)) => Err("the tunnel stopped before the hub answered".to_owned()),
            Err(_) => Err("the hub has not answered yet".to_owned()),
        }
    }

    /// Sends a prompt typed on this runner up (`prompt_submit`, tunnel.md §3.6b). The frame is in
    /// the durable outbox first, so it survives a dead socket and goes out once, in order with
    /// the events and answers before it. The hub queues it like a phone's prompt and sends it
    /// back as a `prompt` command; nothing is applied here. Returns the outbox seq.
    pub fn prompt_submit(
        &self,
        thread_id: &str,
        task_id: &str,
        message_id: &str,
        parts: &[ContentPart],
    ) -> Result<u64, SinkError> {
        let parts = serde_json::to_value(parts)
            .map_err(|e| SinkError(format!("unserialisable parts: {e}")))?;
        self.shared.enqueue(json!({
            "t": "prompt_submit",
            "thread_id": thread_id,
            "task_id": task_id,
            "message_id": message_id,
            "parts": parts,
        }))
    }

    /// Calls `hook` with `(thread_id, task_id)` each time a run ends with `RunFinished{success}`
    /// (after its frame is queued). The hook must not block: it runs on the sender's task.
    pub fn on_run_finished(&self, hook: RunFinishedHook) {
        *self
            .shared
            .run_finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hook);
    }

    /// Checkpoints each run that settles (`RunFinished` with outcome `success` or `interrupt`)
    /// before its `RunFinished` is queued: the bridge's send waits for the shadow commit and the
    /// hub's backup, so the run-scoped `Checkpoint` lands inside the run (M1A-012).
    pub fn set_settler(&self, settler: Arc<sidecar::checkpoint::Settler>) {
        *self
            .shared
            .settler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settler);
    }

    /// Queues event bodies, refusing the whole batch if an envelope belongs to a local thread
    /// that was never opened.
    pub(crate) fn send_events(&self, envelopes: &[Envelope]) -> Result<(), SinkError> {
        let mut bodies = Vec::with_capacity(envelopes.len());
        for envelope in envelopes {
            let envelope = serde_json::to_value(envelope)
                .map_err(|e| SinkError(format!("unserialisable envelope: {e}")))?;
            bodies.push(json!({ "t": "event", "envelope": envelope }));
        }
        let local = self.shared.lock_local_threads();
        for envelope in envelopes {
            if local.get(&envelope.thread_id) == Some(&false) {
                return Err(SinkError(format!(
                    "thread {} was started on this runner but not opened (thread_open first)",
                    envelope.thread_id
                )));
            }
        }
        self.shared.enqueue_all(bodies)?;
        drop(local);
        let hook = self
            .shared
            .run_finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            use protocol::turn_event::Event;
            for envelope in envelopes {
                let mut texts = self
                    .shared
                    .last_text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match &envelope.event {
                    // Jan 1 (live run): a run that goes on after an answer (an approval) is the same
                    // task's work, so what the agent said before the question is kept. It was wiped, and
                    // the pull request's title and text became the agent's last words about a refused check.
                    Event::RunStarted(started)
                        if started.reason == protocol::turn_event::RunReason::Resume => {}
                    Event::RunStarted(_) => {
                        texts.insert(envelope.thread_id.clone(), Said::default());
                    }
                    Event::TextMessageStart(_) => {
                        texts
                            .entry(envelope.thread_id.clone())
                            .or_default()
                            .next_message();
                    }
                    Event::TextMessageContent(chunk) => {
                        let kept = &mut texts.entry(envelope.thread_id.clone()).or_default().last;
                        if kept.chars().count() < ANSWER_KEPT {
                            kept.push_str(&chunk.delta);
                        }
                    }
                    Event::RunFinished(finished)
                        if matches!(
                            finished.outcome,
                            protocol::turn_event::RunOutcome::Success { .. }
                        ) =>
                    {
                        let answer = texts.remove(&envelope.thread_id).map(Said::answer);
                        drop(texts);
                        hook(
                            &envelope.thread_id,
                            envelope.task_id.as_deref(),
                            answer.as_deref().filter(|a| !a.trim().is_empty()),
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

impl EventSink for TunnelSink {
    async fn send(&self, envelopes: Vec<Envelope>) -> Result<(), SinkError> {
        let settler = self
            .shared
            .settler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let envelopes = match settler {
            Some(settler) => sidecar::checkpoint::with_checkpoints(&settler, envelopes).await,
            None => envelopes,
        };
        self.send_events(&envelopes)
    }

    async fn command_result(&self, failure: CommandFailure) -> Result<(), SinkError> {
        let code = serde_json::to_value(failure.code)
            .map_err(|e| SinkError(format!("unserialisable code: {e}")))?;
        self.shared
            .enqueue(json!({
                "t": "command_result",
                "idempotency_key": failure.idempotency_key,
                "ok": false,
                "code": code,
                "message": failure.message,
            }))
            .map(|_| ())
    }
}

/// The bridge's `CommandSource` over the tunnel.
pub struct TunnelCommands {
    pub(crate) rx: mpsc::UnboundedReceiver<IncomingCommand>,
    /// Idempotency keys of processed commands (the key, not the seq, so a late report for an
    /// old stream's command cannot be mistaken for a new command with the same seq).
    pub(crate) processed: mpsc::UnboundedSender<String>,
}

impl CommandSource for TunnelCommands {
    async fn next(&mut self) -> Option<IncomingCommand> {
        self.rx.recv().await
    }

    async fn processed(&mut self, _seq: u64, idempotency_key: &str) {
        // The client is gone when this fails; nothing is left to ack.
        let _ = self.processed.send(idempotency_key.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink() -> (TunnelSink, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("state dir");
        let store = Arc::new(Store::open(dir.path()).expect("store"));
        (
            TunnelSink {
                shared: Arc::new(Shared::new(store)),
            },
            dir,
        )
    }

    fn allow() -> Outcome {
        Outcome::Selected {
            option_id: "allow".to_owned(),
        }
    }

    /// The answer is a durable `interrupt_answer` up frame, and the caller gets the hub's verdict
    /// for exactly that `answer_id`.
    #[tokio::test]
    async fn an_interrupt_answer_is_queued_up_and_resolves_with_the_hubs_verdict() {
        let (sink, _dir) = sink();
        let waiting = {
            let sink = sink.clone();
            tokio::spawn(async move {
                sink.interrupt_answer("th_1", "int_1", &allow(), Duration::from_secs(5))
                    .await
            })
        };
        let body = loop {
            let rows = sink.shared.store.outbound_since(0).expect("outbox");
            if let Some(row) = rows.into_iter().next() {
                break row.body;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(body["t"], "interrupt_answer");
        assert_eq!(body["thread_id"], "th_1");
        assert_eq!(body["interrupt_id"], "int_1");
        assert_eq!(body["outcome"]["option_id"], "allow");
        let answer_id = body["answer_id"].as_str().expect("answer_id").to_owned();
        assert!(answer_id.starts_with("ans_"), "{answer_id}");

        // A verdict for another answer changes nothing; the right one resolves the wait.
        let winner = Actor {
            kind: protocol::tunnel::ActorKind::User,
            id: "usr_1".to_owned(),
            name: None,
            device_id: Some("dev_phone".to_owned()),
        };
        sink.shared
            .finish_answer("ans_other", Err("not for this wait".to_owned()));
        sink.shared.finish_answer(
            &answer_id,
            Ok(AnswerReply {
                status: AnswerStatus::AlreadyResolved,
                resolved_by: Some(winner.clone()),
                message: "this interrupt was already answered".to_owned(),
            }),
        );
        let reply = waiting.await.expect("task").expect("a verdict");
        assert_eq!(reply.status, AnswerStatus::AlreadyResolved);
        assert_eq!(reply.resolved_by, Some(winner));
    }

    /// A prompt typed here is a durable `prompt_submit` up frame, in order, and nothing else.
    #[tokio::test]
    async fn a_prompt_submit_is_queued_up_in_order_after_what_came_before() {
        let (sink, _dir) = sink();
        let text = |text: &str| {
            vec![ContentPart::Text {
                text: text.to_owned(),
            }]
        };
        sink.prompt_submit("th_1", "tk_1", "msg_1", &text("first"))
            .expect("first");
        sink.prompt_submit("th_1", "tk_2", "msg_2", &text("second"))
            .expect("second");
        let rows = sink.shared.store.outbound_since(0).expect("outbox");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].body["t"], "prompt_submit");
        assert_eq!(rows[0].body["thread_id"], "th_1");
        assert_eq!(rows[0].body["task_id"], "tk_1");
        assert_eq!(rows[0].body["message_id"], "msg_1");
        assert_eq!(rows[0].body["parts"][0]["text"], "first");
        assert_eq!(rows[1].body["task_id"], "tk_2");
        assert!(rows[0].seq < rows[1].seq);
    }

    /// No verdict in time is an error, never an acceptance, and the waiter is cleaned up.
    #[tokio::test]
    async fn an_interrupt_answer_without_a_verdict_is_an_error() {
        let (sink, _dir) = sink();
        let result = sink
            .interrupt_answer("th_1", "int_1", &allow(), Duration::from_millis(30))
            .await;
        assert!(result.is_err(), "{result:?}");
        assert!(sink.shared.lock_answers().is_empty());
    }

    /// A nacked prompt reaches the host with the task it was sent with, once it is taken.
    #[tokio::test]
    async fn a_refused_prompt_submit_is_handed_to_the_host() {
        let (sink, _dir) = sink();
        let mut refusals = sink.prompt_refusals().expect("the refusals");
        assert!(sink.prompt_refusals().is_none(), "taken once");
        sink.shared
            .refusals_tx
            .send(PromptRefusal {
                task_id: "tk_9".to_owned(),
                message: "not hosted here".to_owned(),
            })
            .expect("the host listens");
        assert_eq!(
            refusals.recv().await,
            Some(PromptRefusal {
                task_id: "tk_9".to_owned(),
                message: "not hosted here".to_owned(),
            })
        );
    }
    #[test]
    fn the_answer_is_the_last_message_but_for_a_line_about_a_check() {
        let said = |all: &[&str]| {
            let mut kept = Said::default();
            for text in all {
                kept.next_message();
                kept.last.push_str(text);
            }
            kept.answer()
        };
        assert_eq!(said(&["Looking.", "The app works."]), "The app works.");
        let check = "spec checks: 8 rules, all pass";
        assert_eq!(
            said(&["Looking.", "The app works.", check]),
            "The app works."
        );
        assert_eq!(said(&["The app works.", "", check]), "The app works.");
        assert_eq!(said(&[check]), check);
        assert_eq!(
            said(&["Old.", "Spec check\nand more"]),
            "Spec check\nand more"
        );
        assert_eq!(said(&[]), "");
    }

    /// Jan 1 live run: the agent answered, asked to run its own check, was told no and said so. The
    /// pull request took that last line, since the run that went on after the answer began anew.
    #[test]
    fn a_run_that_goes_on_after_an_answer_keeps_what_was_said_before_it() {
        use protocol::turn_event::{
            Envelope, RunFinished, RunOutcome, RunReason, RunStarted, TextMessageContent,
            TextMessageStart,
        };
        let (sink, _dir) = sink();
        let heard: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let into = Arc::clone(&heard);
        sink.on_run_finished(Arc::new(
            move |_thread: &str, _task: Option<&str>, answer: Option<&str>| {
                into.lock().unwrap().push(answer.map(str::to_owned));
            },
        ));
        let at = "2027-01-01T00:58:00.000Z";
        let env = |run: &str, event: protocol::turn_event::Event| {
            Envelope::new(
                "th_1",
                Some("tk_1".to_owned()),
                Some(run.to_owned()),
                at,
                event,
            )
        };
        let say = |run: &str, id: &str, text: &str| {
            vec![
                env(
                    run,
                    TextMessageStart {
                        message_id: id.to_owned(),
                        role: Default::default(),
                    }
                    .into(),
                ),
                env(
                    run,
                    TextMessageContent {
                        message_id: id.to_owned(),
                        delta: text.to_owned(),
                    }
                    .into(),
                ),
            ]
        };
        let start = |run: &str, reason: RunReason, parent: Option<&str>| {
            env(
                run,
                RunStarted {
                    reason,
                    parent_run_id: parent.map(str::to_owned),
                    agent_id: None,
                    machine_id: None,
                }
                .into(),
            )
        };
        let mut all = vec![start("run_1", RunReason::Prompt, None)];
        all.extend(say("run_1", "m1", "All four steps are done."));
        all.push(env(
            "run_1",
            RunFinished {
                outcome: RunOutcome::Interrupt {
                    interrupt_ids: vec!["int_1".to_owned()],
                },
            }
            .into(),
        ));
        all.push(start("run_2", RunReason::Resume, Some("run_1")));
        all.extend(say(
            "run_2",
            "m2",
            "spec checks: not run. The command was denied by the user.",
        ));
        all.push(env(
            "run_2",
            RunFinished {
                outcome: RunOutcome::Success { stop_reason: None },
            }
            .into(),
        ));
        sink.send_events(&all).unwrap();
        assert_eq!(
            *heard.lock().unwrap(),
            [Some("All four steps are done.".to_owned())]
        );
        // A new prompt starts anew.
        let mut next = vec![start("run_3", RunReason::Prompt, None)];
        next.extend(say("run_3", "m3", "pine"));
        next.push(env(
            "run_3",
            RunFinished {
                outcome: RunOutcome::Success { stop_reason: None },
            }
            .into(),
        ));
        sink.send_events(&next).unwrap();
        assert_eq!(
            heard.lock().unwrap().last().cloned().flatten().as_deref(),
            Some("pine")
        );
    }

    /// M6-001: the hook hears each run that finished successfully, after its frame is queued,
    /// and nothing else (a run paused on an interrupt has not settled).
    #[test]
    fn the_run_finished_hook_hears_successful_run_ends_only() {
        use protocol::turn_event::{Envelope, RunFinished, RunOutcome};
        let (sink, _dir) = sink();
        type Heard = Vec<(String, Option<String>)>;
        let heard: Arc<Mutex<Heard>> = Arc::default();
        let into = Arc::clone(&heard);
        sink.on_run_finished(Arc::new(
            move |thread: &str, task: Option<&str>, _answer: Option<&str>| {
                into.lock()
                    .unwrap()
                    .push((thread.to_owned(), task.map(str::to_owned)));
            },
        ));
        let finished = |task: &str, outcome: RunOutcome| {
            Envelope::new(
                "th_1",
                Some(task.to_owned()),
                Some("run_1".to_owned()),
                "2026-12-19T10:00:00.000Z",
                RunFinished { outcome },
            )
        };
        sink.send_events(&[finished(
            "tk_1",
            RunOutcome::Interrupt {
                interrupt_ids: vec!["int_1".to_owned()],
            },
        )])
        .unwrap();
        assert!(heard.lock().unwrap().is_empty());
        sink.send_events(&[finished("tk_1", RunOutcome::Success { stop_reason: None })])
            .unwrap();
        assert_eq!(
            *heard.lock().unwrap(),
            [("th_1".to_owned(), Some("tk_1".to_owned()))]
        );
        assert_eq!(sink.unacked(), 2, "both frames queued");
    }
}
