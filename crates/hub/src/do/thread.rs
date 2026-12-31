//! The Thread Durable Object (M2-008, wasm32 only): one per thread, SQLite-backed.
//!
//! - The event log, per-scope state, tasks, interrupts, the commands outbox and the idempotency
//!   records live in the DO's SQLite database (`threads::sqlite::SqlStore`); all rules are in
//!   the runtime-agnostic [`ThreadCore`], which this class only wires to HTTP and WebSockets.
//! - The subscription (`GET /v1/threads/{id}/subscribe?after=<seq>`, turn-event.md §6) uses the
//!   hibernation API: `accept_web_socket`, `websocket_message`, and
//!   `setWebSocketAutoResponse` for `{"type":"ping"}` -> `{"type":"pong"}` (answered by the
//!   runtime without waking the DO). There are no per-connection timers. After an eviction the
//!   next request rebuilds the core (and its §5 validator) from the stored log.
//! - Every request carries the thread id in its path (a DO cannot recover the name it was
//!   addressed by). The Worker has authenticated the caller and passes the derived actor in the
//!   `x-sm-actor` header, replacing anything the client sent. Internal routes
//!   (`/internal/threads/{id}/...`) are only reachable through a DO stub; see `threads::api`.
//!
//! Handlers never `.await` between storage calls (the body is read first), so one request's
//! writes are applied atomically and a subscriber's catch-up cannot interleave with an append.

use std::cell::RefCell;

use futures_channel::mpsc::{UnboundedSender, unbounded};

use protocol::tunnel::Actor;
use protocol::turn_event::{Envelope, Event};
use serde_json::{Value, json};
// `#[durable_object]` expands to wasm-bindgen code that expects `wasm_bindgen` in scope.
use worker::wasm_bindgen;
use worker::{
    DurableObject, Env, Method, Request, Response, State, WebSocket, WebSocketIncomingMessage,
    WebSocketPair, WebSocketRequestResponsePair, durable_object,
};

use crate::agui;
use crate::machines::internal::{THREAD_BINDING, call, push_body, push_to_machine};
use crate::machines::store::HostKind;
use crate::tasks::index::changes_index;
use crate::threads::api::{self, ApiRequest, ApiResponse, thread_id_of};
use crate::threads::auth::dev_fixtures_enabled;
use crate::threads::sqlite::SqlStore;
use crate::threads::{ApiError, ThreadCore, event_message};

/// Header the Worker uses to hand the authenticated actor (JSON) to the DO.
pub const ACTOR_HEADER: &str = "x-sm-actor";

/// The Thread DO (binding `THREAD`).
#[durable_object]
pub struct Thread {
    state: State,
    env: Env,
    /// Built on the first request after construction, from the stored log.
    core: RefCell<Option<ThreadCore<SqlStore>>>,
    /// The command ids last pushed to the Machine DO (M2B-002), so an unchanged outbox is not
    /// pushed again. `None` after construction: the first push after a wake is unconditional.
    last_pushed: RefCell<Option<Vec<u64>>>,
    /// Open AG-UI event streams (M2-007b), fed with every append. Lost when the object is
    /// evicted; the client reconnects with `Last-Event-ID` and is primed from the log.
    sse: RefCell<Vec<SseSink>>,
}

/// One open `text/event-stream` answer.
struct SseSink {
    tx: UnboundedSender<Result<Vec<u8>, worker::Error>>,
    /// `None` for an A2A task stream (M1A-005b): NDJSON, one line per envelope.
    projector: Option<agui_edge::Projector>,
    /// For a `POST .../runs` stream: the task whose run's end closes it.
    until: Option<String>,
}

impl DurableObject for Thread {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            core: RefCell::new(None),
            last_pushed: RefCell::new(None),
            sse: RefCell::new(Vec::new()),
        }
    }

    async fn fetch(&self, mut req: Request) -> worker::Result<Response> {
        let url = req.url()?;
        let path = url.path().to_owned();
        let Some(thread_id) = thread_id_of(&path) else {
            return json_error(&ApiError::not_found(format!("no route for {path}")));
        };
        let method = req.method();
        if method == Method::Get && path.ends_with("/subscribe") && path.starts_with("/v1/") {
            return self.subscribe(&req, &url, &thread_id);
        }
        if method == Method::Get && path.starts_with("/agui/") && path.ends_with("/events") {
            let last_event_id = req.headers().get("Last-Event-ID")?;
            let after = url
                .query_pairs()
                .find(|(key, _)| key == "after")
                .map(|(_, value)| value.into_owned());
            return match agui::cursor(last_event_id.as_deref(), after.as_deref()) {
                Ok(after) => self.agui_stream(&thread_id, after, None),
                Err(error) => json_error(&error),
            };
        }

        if method == Method::Get && path.starts_with("/internal/") && path.ends_with("/stream") {
            return self.task_stream(&thread_id, &path);
        }

        let body = if matches!(method, Method::Get | Method::Head) {
            Value::Null
        } else {
            let text = req.text().await?;
            if text.trim().is_empty() {
                Value::Null
            } else {
                match serde_json::from_str(&text) {
                    Ok(value) => value,
                    Err(error) => {
                        return json_error(&ApiError::invalid_request(format!(
                            "body is not JSON: {error}"
                        )));
                    }
                }
            }
        };
        let actor = req
            .headers()
            .get(ACTOR_HEADER)?
            .and_then(|value| serde_json::from_str::<Actor>(&value).ok());
        let request = ApiRequest {
            method: method.to_string(),
            path,
            query: url
                .query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect(),
            actor,
            idempotency_key: req.headers().get("Idempotency-Key")?,
            body,
            dev_fixtures: self.dev_fixtures(),
        };

        // No await from here to the response: the writes of this request commit together.
        let (response, appended, purged, cancels, to_parent, last_message) =
            match self.with_core(&thread_id, |core| {
                let response = api::handle(core, &request, now_ms());
                let appended = core.take_appended();
                // M5-014b: a child thread's delegated task reports to its parent.
                // M5-014c: with what its task has spent, for the parent's budget.
                let to_parent =
                    core.for_parent(&appended)
                        .ok()
                        .flatten()
                        .map(|(parent, envelopes)| {
                            let spent = core.spend_for_parent().ok().flatten();
                            (parent, envelopes, spent)
                        });
                // CTX-001: what the agent's last message suggests keeping.
                let last_message = core.last_message(&appended).ok().flatten();
                (
                    response,
                    appended,
                    core.take_purged_attachments(),
                    core.take_child_cancels(),
                    to_parent,
                    last_message,
                )
            }) {
                Ok(done) => done,
                Err(error) => return json_error(&error),
            };
        for envelope in &appended {
            self.broadcast(&event_message(envelope).to_string());
        }
        if let Some((parent, envelopes, spent)) = to_parent {
            self.report_to_parent(&thread_id, &parent, envelopes, spent)
                .await;
        }
        for cancel in cancels {
            self.cancel_child(&thread_id, &cancel).await;
        }
        self.feed_sse(&appended);
        if request.method == "DELETE" && response.status == 204 && is_thread_path(&request.path) {
            self.after_delete(&thread_id, purged).await;
        }
        if request.path.ends_with("/reindex") {
            self.reconcile_index(&thread_id).await;
        } else if changes_index(&request.method, &request.path, &appended) {
            self.sync_index(&thread_id).await;
        }
        // M2-011: an Interrupt, a finished run or a failed run notifies; the NOTIFY queue job
        // carries ids only (`notify::job`).
        // A restore replays old events: they notified when they first happened.
        if !request.path.ends_with("/import") {
            let mut jobs = crate::notify::job::jobs_for(&appended);
            // M6-001: a pull request the sandbox runner opened is recorded as a link of its task
            // and notifies once (`github::record`).
            if appended
                .iter()
                .any(|e| crate::github::pr_opened(e).is_some())
            {
                let recorded = match self.env.d1("DB") {
                    Ok(db) => {
                        crate::github::record(&crate::db::d1::D1::new(&db), &thread_id, &appended)
                            .await
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
                };
                match recorded {
                    Ok(more) => jobs.extend(more),
                    Err(e) => worker::console_error!("thread {thread_id}: pull request links: {e}"),
                }
            }
            if let Some(last) = last_message {
                self.record_suggestions(&thread_id, &last).await;
            }
            crate::queues_notify::enqueue(&self.env, &jobs).await;
            // M1A-008: a task whose status changed, for its A2A clients' webhooks.
            crate::queues_a2a_push_out::enqueue(
                &self.env,
                &crate::a2a::push_out::jobs_for(&appended),
            )
            .await;
        }
        if pushes_commands(&request.method, &request.path, &appended) {
            self.push_commands(&thread_id).await;
        }
        // AG-UI: a queued run answers with its event stream (M2-007b).
        if response.status == 202 && request.path.starts_with("/agui/") {
            let after = response.body["stream_after"].as_u64().unwrap_or(0);
            let task = response.body["task_id"].as_str().map(str::to_owned);
            return self.agui_stream(&thread_id, after, task);
        }
        respond(&response)
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        msg: WebSocketIncomingMessage,
    ) -> worker::Result<()> {
        match msg {
            // Clients send nothing but `{"type":"ping"}` (turn-event.md §6). The exact string is
            // answered by the runtime's auto-response; this covers other spellings of it.
            WebSocketIncomingMessage::String(text) => {
                let is_ping = serde_json::from_str::<Value>(&text)
                    .ok()
                    .is_some_and(|value| value.get("type").and_then(Value::as_str) == Some("ping"));
                if is_ping {
                    ws.send_with_str(PONG)?;
                }
                Ok(())
            }
            WebSocketIncomingMessage::Binary(_) => {
                ws.close(Some(1003), Some("binary not supported"))
            }
        }
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _clean: bool,
    ) -> worker::Result<()> {
        // Complete the close handshake. 1005/1006 cannot be sent, so always answer 1000.
        let _ = ws.close(Some(1000), Some("bye"));
        Ok(())
    }

    async fn websocket_error(&self, _ws: WebSocket, _error: worker::Error) -> worker::Result<()> {
        Ok(())
    }
}

/// Most commands one push carries (a longer outbox is pushed without withdrawing anything).
const COMMAND_PUSH_LIMIT: usize = 500;

/// `true` for the requests that can change the commands outbox: every write, except the Machine
/// DO's own ack of a delivered command (which would only echo back). Appended events only start
/// the next pending task when a run ends, so only those are checked.
fn pushes_commands(method: &str, path: &str, appended: &[Envelope]) -> bool {
    if method == "GET" || path.ends_with("/commands/ack") {
        return false;
    }
    if path.ends_with("/events") {
        // A message sent again after its runner lost the conversation (`message_resent`) is a
        // new command too, queued while an event was appended (Dec 29).
        return appended.iter().any(|e| match &e.event {
            Event::RunFinished(_) | Event::RunError(_) => true,
            Event::Custom(custom) => custom.name == protocol::turn_event::Custom::MESSAGE_RESENT,
            _ => false,
        });
    }
    true
}

const PING: &str = r#"{"type":"ping"}"#;
const PONG: &str = r#"{"type":"pong"}"#;

impl Thread {
    /// CTX-001: stores what the agent suggested keeping, for a person to decide on. A failure is
    /// logged and never fails the run.
    async fn record_suggestions(
        &self,
        thread_id: &str,
        last: &crate::context::suggest::LastMessage,
    ) {
        // Most answers suggest nothing: those are not passed on.
        if !last.text.contains(crate::context::suggest::FENCE) {
            return;
        }
        let ask = serde_json::json!({
            "op": "suggest",
            "thread_id": thread_id,
            "task_id": last.task_id,
            "message_id": last.message_id,
            "agent": last.agent,
            "text": last.text,
        });
        if let Err(error) = crate::context::routes::ask(&self.env, &ask).await {
            worker::console_error!("thread {thread_id}: suggestions: {}", error.message);
        }
    }

    fn dev_fixtures(&self) -> bool {
        let var = self
            .env
            .var("DEV_FIXTURES")
            .ok()
            .map(|value| value.to_string());
        dev_fixtures_enabled(var.as_deref())
    }

    /// Runs `f` on the core for `thread_id`, opening it from the stored log first if needed.
    fn with_core<T>(
        &self,
        thread_id: &str,
        f: impl FnOnce(&mut ThreadCore<SqlStore>) -> T,
    ) -> Result<T, ApiError> {
        let mut slot = self.core.borrow_mut();
        if slot.is_none() {
            let store = SqlStore::open(self.state.storage().sql())?;
            *slot = Some(ThreadCore::open(thread_id, store)?);
        }
        match slot.as_mut() {
            Some(core) if core.thread_id() == thread_id => Ok(f(core)),
            Some(core) => Err(ApiError::invalid_request(format!(
                "this object is thread {}, not {thread_id}",
                core.thread_id()
            ))),
            None => Err(ApiError::internal("thread core is not open")),
        }
    }

    /// `GET /v1/threads/{id}/subscribe?after=<seq>`: hello, snapshot, replay, live (§6).
    fn subscribe(
        &self,
        req: &Request,
        url: &worker::Url,
        thread_id: &str,
    ) -> worker::Result<Response> {
        let upgrade = req.headers().get("Upgrade")?.unwrap_or_default();
        if !upgrade.eq_ignore_ascii_case("websocket") {
            return Response::error("expected Upgrade: websocket", 426);
        }
        let after = match url.query_pairs().find(|(key, _)| key == "after") {
            None => 0,
            Some((_, value)) => match value.parse::<u64>() {
                Ok(after) => after,
                Err(_) => {
                    return json_error(&ApiError::invalid_request(
                        "after must be a non-negative integer",
                    ));
                }
            },
        };
        let messages = match self.with_core(thread_id, |core| core.catch_up(after)) {
            Ok(Ok(messages)) => messages,
            Ok(Err(error)) | Err(error) => return json_error(&error),
        };
        let pair = WebSocketPair::new()?;
        // Hibernation API: the runtime owns the socket; events arrive via websocket_* methods.
        self.state.accept_web_socket(&pair.server);
        crate::telemetry::emit(
            &self.env,
            &crate::telemetry::subscribers(self.state.get_websockets().len()),
        );
        // Answered by the runtime without waking the DO. Setting it per accept is idempotent.
        self.state
            .set_websocket_auto_response(&WebSocketRequestResponsePair::new(PING, PONG)?);
        // Synchronous from the log read above: no append can slip in before `live`.
        for message in messages {
            pair.server.send_with_str(message.to_string())?;
        }
        Response::from_websocket(pair.client)
    }

    /// Tells the Machine DO about this thread's unacked commands (M2B-002, tunnel.md §5): the
    /// full set, oldest first, so the Machine DO queues the new ones in order and withdraws the
    /// ones that are gone (a prompt retracted by a cancel). The push is a notification, not the
    /// source of truth: a failed push leaves the commands here, and the Machine DO pulls them
    /// (`GET /internal/threads/{id}/commands`) when its runner reconnects.
    async fn push_commands(&self, thread_id: &str) {
        let listed = self.with_core(thread_id, |core| {
            Ok::<_, ApiError>((
                core.machine_id()?,
                core.pending_commands(COMMAND_PUSH_LIMIT)?,
            ))
        });
        let Ok(Ok((Some(machine_id), commands))) = listed else {
            return;
        };
        let ids: Vec<u64> = commands
            .iter()
            .filter_map(|command| command.get("id").and_then(Value::as_u64))
            .collect();
        let unchanged = self.last_pushed.borrow().as_deref() == Some(ids.as_slice());
        // Nothing pushed yet and nothing to push: there is nothing to withdraw either.
        let nothing = self.last_pushed.borrow().is_none() && ids.is_empty();
        if unchanged || nothing {
            return;
        }
        let pushed: Vec<Value> = commands
            .iter()
            .map(|command| {
                json!({
                    "source_id": command
                        .get("id")
                        .and_then(Value::as_u64)
                        .map(|id| id.to_string()),
                    "idempotency_key": command.get("idempotency_key"),
                    "issued_at": command.get("issued_at"),
                    "command": command.get("command"),
                })
            })
            .collect();
        // A list cut at the limit is not the whole outbox, so it must not withdraw anything.
        let snapshot = commands.len() < COMMAND_PUSH_LIMIT;
        let body = push_body(thread_id, HostKind::Thread, snapshot, pushed);
        match push_to_machine(&self.env, &machine_id, &body).await {
            Ok(()) => *self.last_pushed.borrow_mut() = Some(ids),
            Err(message) => worker::console_log!("thread {thread_id}: {message}"),
        }
    }

    /// After `DELETE /v1/threads/{id}` (M2-012b): closes every subscription and removes the
    /// attachments the log named that belong to the thread's org (R2 and D1). The content is
    /// already purged from this DO's storage; a failure here is logged, and the hourly sweep
    /// does not cover uploaded attachments, so it is reported loudly.
    async fn after_delete(&self, thread_id: &str, purged: Vec<(String, String)>) {
        for ws in self.state.get_websockets() {
            let _ = ws.close(Some(1000), Some("thread deleted"));
        }
        let org_id = match thread_org(&self.env, thread_id).await {
            Ok(Some(org_id)) => org_id,
            Ok(None) => return,
            Err(message) => {
                worker::console_error!("thread {thread_id}: delete: org lookup: {message}");
                return;
            }
        };
        if let Err(error) =
            crate::attachments::routes::delete_thread_apps(&self.env, &org_id, thread_id).await
        {
            worker::console_error!("thread {thread_id}: delete: apps: {}", error.body());
        }
        let ids: Vec<String> = purged
            .into_iter()
            .filter(|(org, _)| *org == org_id)
            .map(|(_, id)| id)
            .collect();
        if ids.is_empty() {
            return;
        }
        match crate::attachments::routes::delete_thread_attachments(&self.env, &org_id, &ids).await
        {
            Ok(removed) => {
                worker::console_log!("thread {thread_id}: delete: {removed} attachments removed");
            }
            Err(error) => {
                worker::console_error!("thread {thread_id}: delete: attachments: {}", error.body())
            }
        }
    }

    /// Upserts this thread's row in the D1 task index (M2-010, `tasks::sync`). A failure is only
    /// logged: the events are stored, and the next change to the thread upserts the row again.
    async fn sync_index(&self, thread_id: &str) {
        let row = match self.with_core(thread_id, |core| core.index_row(now_ms())) {
            Ok(Ok(row)) => row,
            _ => return,
        };
        if let Err(message) = crate::tasks::sync::upsert_thread(&self.env, &row).await {
            worker::console_log!("thread {thread_id}: task index: {message}");
        }
    }

    /// The cron reconcile (`tasks::reconcile`): writes this thread's index row only when D1's is
    /// missing or differs.
    async fn reconcile_index(&self, thread_id: &str) {
        let Ok(Ok(row)) = self.with_core(thread_id, |core| core.index_row(now_ms())) else {
            return;
        };
        if let Err(message) = crate::tasks::sync::reconcile_thread(&self.env, &row).await {
            worker::console_log!("thread {thread_id}: task index reconcile: {message}");
        }
    }

    /// Hands the envelopes of this child thread's delegated task to its parent thread
    /// (M5-014b), with what the task has spent so far (M5-014c). A failure is logged: the
    /// child's log has them, and the parent closes the subagent when its own task ends.
    async fn report_to_parent(
        &self,
        thread_id: &str,
        parent: &str,
        envelopes: Vec<Envelope>,
        spent_usd: Option<f64>,
    ) {
        let path = format!("/internal/threads/{parent}/child-events");
        let mut body = json!({ "envelopes": envelopes });
        if let Some(spent) = spent_usd {
            body["spent_usd"] = json!(spent);
            body["child_thread_id"] = json!(thread_id);
        }
        match call(
            &self.env,
            THREAD_BINDING,
            parent,
            Method::Post,
            &path,
            Some(&body),
        )
        .await
        {
            Ok((200, _)) => {}
            Ok((status, text)) => {
                worker::console_log!("thread {thread_id}: report to {parent}: {status} {text}")
            }
            Err(error) => worker::console_log!("thread {thread_id}: report to {parent}: {error}"),
        }
    }

    /// Cancels a child task whose parent task ended (M5-014b).
    async fn cancel_child(&self, thread_id: &str, cancel: &crate::delegation::CancelChild) {
        let child = &cancel.child_thread_id;
        let path = format!(
            "/internal/threads/{child}/tasks/{}/cancel",
            cancel.child_task_id
        );
        match call(&self.env, THREAD_BINDING, child, Method::Post, &path, None).await {
            Ok((status, _)) if status < 300 => {}
            Ok((status, text)) => {
                worker::console_log!("thread {thread_id}: cancel child {child}: {status} {text}")
            }
            Err(error) => worker::console_log!("thread {thread_id}: cancel child {child}: {error}"),
        }
    }

    /// Sends one text message to every subscriber. A socket that fails is closed by the
    /// runtime; the client resubscribes with `?after=` (turn-event.md §3).
    /// An AG-UI event stream (M2-007b): the frames after `after`, then live frames as envelopes
    /// are appended. With `until`, it ends after that task's run ends.
    fn agui_stream(
        &self,
        thread_id: &str,
        after: u64,
        until: Option<String>,
    ) -> worker::Result<Response> {
        let replay = match self.with_core(thread_id, |core| {
            agui::replay(core, after, until.as_deref())
        }) {
            Ok(Ok(replay)) => replay,
            Ok(Err(error)) | Err(error) => return json_error(&error),
        };
        let (tx, rx) = unbounded::<Result<Vec<u8>, worker::Error>>();
        let _ = tx.unbounded_send(Ok(replay.text.into_bytes()));
        if !replay.ended {
            self.sse.borrow_mut().push(SseSink {
                tx,
                projector: Some(replay.projector),
                until,
            });
        }
        // With `ended`, `tx` drops here and the stream closes after the replay.
        let mut response = Response::from_stream(rx)?;
        let headers = response.headers_mut();
        headers.set("Content-Type", agui::EVENT_STREAM)?;
        headers.set("Cache-Control", "no-store")?;
        headers.set("X-Accel-Buffering", "no")?;
        Ok(response)
    }

    /// `GET /internal/threads/{id}/tasks/{task}/stream` (M1A-005b): the task's stored envelopes,
    /// `{"head":N}`, then every appended envelope, as NDJSON. The A2A Worker reads it and closes
    /// it when the task is final; a closed stream is dropped at the next append.
    fn task_stream(&self, thread_id: &str, path: &str) -> worker::Result<Response> {
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        let ["internal", "threads", _, "tasks", task_id, "stream"] = segments.as_slice() else {
            return json_error(&ApiError::not_found(format!("no route for {path}")));
        };
        let replay = match self.with_core(thread_id, |core| core.task_stream_replay(task_id)) {
            Ok(Ok(replay)) => replay,
            Ok(Err(error)) | Err(error) => return json_error(&error),
        };
        let (tx, rx) = unbounded::<Result<Vec<u8>, worker::Error>>();
        let _ = tx.unbounded_send(Ok(replay.into_bytes()));
        self.sse.borrow_mut().push(SseSink {
            tx,
            projector: None,
            until: None,
        });
        let mut response = Response::from_stream(rx)?;
        let headers = response.headers_mut();
        headers.set("Content-Type", "application/x-ndjson")?;
        headers.set("Cache-Control", "no-store")?;
        Ok(response)
    }

    /// Feeds appended envelopes to the open AG-UI streams; drops the ones whose client went
    /// away or whose run ended.
    fn feed_sse(&self, appended: &[Envelope]) {
        if appended.is_empty() {
            return;
        }
        self.sse.borrow_mut().retain_mut(|sink| {
            for envelope in appended {
                let text = match sink.projector.as_mut() {
                    Some(projector) => agui::frames(projector, envelope),
                    None => {
                        let mut envelope = envelope.clone();
                        envelope.raw = None;
                        crate::threads::ndjson_line(&envelope)
                    }
                };
                if !text.is_empty() && sink.tx.unbounded_send(Ok(text.into_bytes())).is_err() {
                    return false;
                }
                if sink
                    .until
                    .as_deref()
                    .is_some_and(|task| agui::ends_run_of(envelope, task))
                {
                    return false;
                }
            }
            !sink.tx.is_closed()
        });
    }

    fn broadcast(&self, text: &str) {
        for ws in self.state.get_websockets() {
            let _ = ws.send_with_str(text);
        }
    }
}

fn respond(response: &ApiResponse) -> worker::Result<Response> {
    if let (Some(content_type), Value::String(text)) = (response.content_type, &response.body) {
        let mut answer = Response::ok(text.clone())?.with_status(response.status);
        answer.headers_mut().set("Content-Type", content_type)?;
        answer.headers_mut().set("Cache-Control", "no-store")?;
        return Ok(answer);
    }
    if response.status == 204 || response.body.is_null() {
        return Ok(Response::empty()?.with_status(response.status));
    }
    Ok(Response::from_json(&response.body)?.with_status(response.status))
}

fn json_error(error: &ApiError) -> worker::Result<Response> {
    Ok(Response::from_json(&error.body())?.with_status(error.status))
}

fn now_ms() -> u64 {
    worker::Date::now().as_millis()
}

/// `true` for `/v1/threads/{id}` itself (not a sub-route like `/pending/{task}`).
fn is_thread_path(path: &str) -> bool {
    matches!(
        path.trim_matches('/')
            .split('/')
            .collect::<Vec<_>>()
            .as_slice(),
        ["v1", "threads", _]
    )
}

/// The org that owns the thread's host row (`thread_hosts`), as the task index uses it.
async fn thread_org(env: &Env, thread_id: &str) -> Result<Option<String>, String> {
    let database = env
        .d1("DB")
        .map_err(|error| format!("D1 binding DB: {error}"))?;
    crate::db::queries::thread_org(&crate::db::d1::D1::new(&database), thread_id)
        .await
        .map_err(|error| error.to_string())
}
