//! The Machine Durable Object (M2B-002, wasm32 only): one per machine, SQLite-backed. It is the
//! hub end of the runner's tunnel (docs/specs/tunnel.md).
//!
//! - `GET /v1/machines/{id}/tunnel` (the Worker forwards it): subprotocol `sm.tunnel.v1`,
//!   `Authorization: Bearer <machine credential>` checked against the stored hash. Missing
//!   credential: HTTP 401. Wrong credential: the socket is accepted and closed with
//!   `close{auth_invalid}`; the revoked machine's own credential: `close{auth_revoked}`. A new
//!   authenticated connection closes the old one with `close{superseded}`.
//! - Hibernation API (`accept_websocket_with_tags`, `websocket_message`, auto-response for the
//!   literal ping, tunnel.md §3.7). Frames of one socket are handled strictly one after the
//!   other (a queue drained by one loop), because handling a frame awaits the Thread DO.
//! - `alarm()` is the heartbeat watchdog: no traffic for 3 x `heartbeat_ms` closes the socket
//!   with `heartbeat_timeout` and publishes presence `offline`. The same alarm runs the sweep
//!   (M2B-002a): when a queued command turns 7 days old or a dedupe record leaves its window
//!   (`MachineCore::next_sweep_ms`), it fails and drops the command and prunes the records, so
//!   a machine that never reconnects is still cleaned up. Every push, socket loss and alarm
//!   leaves the alarm at the earlier of the heartbeat check and the next sweep.
//! - Internal routes (only reachable through a DO stub): `provision`, `revoke`, `disconnect`, `commands`
//!   (the push of a Thread DO), `wake` (its owner types a message, M7-020) and `state`.
//! - `GET /internal/machines/{id}/connect` (the Worker's `sm connect` route, after its checks):
//!   a client socket of `sm.connect.v1`, relayed frame by frame to the runner as `exec_*`
//!   frames (docs/specs/connect.md). The DO keeps no pipe data, only each socket's tags.
//!
//! All rules live in `machines::{core, driver}`, which are native-tested; this file only wires
//! them to sockets, storage and the other objects.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::pin;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt;
use futures_util::future::{Either, select};

use protocol::connect::{self as pipe, ClientFrame, HubFrame};
use protocol::tunnel::{
    CloseCode, Command, ConnectFrom, ExecErrorCode, Frame, RelayErrorCode, SUBPROTOCOL,
};
use serde::Deserialize;
use serde_json::{Value, json};
// `#[durable_object]` expands to wasm-bindgen code that expects `wasm_bindgen` in scope.
use worker::wasm_bindgen;
use worker::wasm_bindgen::JsValue;
use worker::{
    Delay, DurableObject, Env, Method, Request, Response, State, WebSocket,
    WebSocketIncomingMessage, WebSocketPair, WebSocketRequestResponsePair, durable_object,
};

use crate::agents::relay::{
    HEAD_GRACE_MS, HEADERS_HEADER, RELAY_HEADER, RelayCall, STATUS_HEADER, code_name, status_of,
};
use crate::machines::core::{HELLO_TIMEOUT_MS, Heartbeat, Provisioned, PushBody, PushCommand};
use crate::machines::driver::{self, Core};
use crate::machines::internal::WorkerHost;
use crate::machines::sqlite::SqlMachineStore;
use crate::machines::store::{HostKind, MachineStore};
use crate::machines::{Auth, MachineCore, Out};
use crate::notify::presence::{MachineBackDebounce, machine_back_job, machine_back_thread};
use crate::queues_notify;

const TUNNEL_TAG: &str = "tunnel";
/// Tag of every `sm connect` client socket; each also has `cx:<stream id>`.
const CONNECT_TAG: &str = "connect";
/// The storage key of the machine-back debounce (`notify::presence`), one value per machine.
const BACK_DEBOUNCE_KEY: &str = "machine_back_debounce";
const PING: &str = r#"{"t":"ping"}"#;
const PONG: &str = r#"{"t":"pong"}"#;

/// WebSocket close reasons are limited to 123 bytes.
const MAX_REASON_BYTES: usize = 120;

/// One event waiting for its turn. Frames and socket losses share the queue, so a loss is
/// handled (and its presence published) before the frames of the connection that follows it.
enum Queued {
    Frame {
        ws: WebSocket,
        conn: u64,
        text: String,
    },
    Gone {
        conn: u64,
        heartbeat_timeout: bool,
    },
}

/// What the runtime knows about the pings it answered without waking the DO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoResponse {
    /// This runtime has no such record.
    Unsupported,
    /// No ping was auto-answered on the socket yet.
    Never,
    /// The last auto-answered ping, in ms since the epoch.
    At(u64),
}

impl AutoResponse {
    fn millis(self) -> Option<u64> {
        match self {
            Self::At(ms) => Some(ms),
            Self::Unsupported | Self::Never => None,
        }
    }
}

/// Resets the "a loop is draining the queue" flag, also when the loop ends early.
struct DrainGuard<'a>(&'a Cell<bool>);

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// The Machine DO (binding `MACHINE`).
#[durable_object]
pub struct Machine {
    state: State,
    env: Env,
    core: OnceCell<Core<SqlMachineStore>>,
    queue: RefCell<VecDeque<Queued>>,
    draining: Cell<bool>,
    /// Relayed agent requests waiting for the runner's frames (M2B-018), by request id. Kept in
    /// memory only: the fetch that waits keeps the object alive.
    relays: RefCell<HashMap<String, UnboundedSender<Frame>>>,
    /// Throttles keep-alive touches of a sandbox machine's workspace (M0-011).
    touches: crate::workspace_do::keepalive::Throttle,
    /// Asks for a sleeping workspace's wake once per sleep (M1A-010b).
    wakes: crate::workspace_do::keepalive::WakeGate,
}

impl DurableObject for Machine {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            core: OnceCell::new(),
            queue: RefCell::new(VecDeque::new()),
            draining: Cell::new(false),
            relays: RefCell::new(HashMap::new()),
            touches: Default::default(),
            wakes: Default::default(),
        }
    }

    async fn fetch(&self, mut req: Request) -> worker::Result<Response> {
        let path = req.path();
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (req.method(), segments.as_slice()) {
            (Method::Get, ["v1", "machines", machine_id, "tunnel"]) => {
                self.accept_tunnel(&req, machine_id).await
            }
            (Method::Post, ["internal", "machines", machine_id, action]) => {
                let body = match req.text().await {
                    Ok(text) if text.trim().is_empty() => Value::Null,
                    Ok(text) => match serde_json::from_str(&text) {
                        Ok(value) => value,
                        Err(error) => {
                            return json_response(
                                400,
                                &error_body(&format!("body is not JSON: {error}")),
                            );
                        }
                    },
                    Err(error) => return json_response(400, &error_body(&error.to_string())),
                };
                match *action {
                    "provision" => self.provision(machine_id, &body),
                    "revoke" => self.revoke().await,
                    "disconnect" => self.disconnect().await,
                    "commands" => self.push(&body).await,
                    "wake" => {
                        // Its owner types a message for it (M7-020): up already, it stays up;
                        // asleep, it wakes now, and the message finds the gate taken.
                        self.keep_workspace_awake().await;
                        self.wake_workspace(crate::workspace_do::keepalive::TYPING);
                        json_response(200, &json!({ "asked": true }))
                    }
                    "wake-failed" => self.wake_failed(&body).await,
                    "relay" => self.relay_call(body).await,
                    _ => json_response(404, &error_body("no such internal route")),
                }
            }
            (Method::Get, ["internal", "machines", _, "state"]) => self.dump(),
            (Method::Get, ["internal", "machines", _, "connect"]) => self.accept_connect(&req),
            _ => json_response(404, &error_body("not found")),
        }
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        msg: WebSocketIncomingMessage,
    ) -> worker::Result<()> {
        if let Some(stream_id) = self.pipe_of(&ws) {
            self.pipe_message(&ws, &stream_id, msg);
            return Ok(());
        }
        let conn = ws
            .deserialize_attachment::<u64>()
            .ok()
            .flatten()
            .unwrap_or(0);
        let text = match msg {
            WebSocketIncomingMessage::String(text) => text,
            // Frames are UTF-8 JSON text; binary is a protocol error (tunnel.md §2).
            WebSocketIncomingMessage::Binary(_) => {
                self.send_out(
                    &ws,
                    Out::close(CloseCode::ProtocolError, "binary frames are not allowed"),
                );
                return Ok(());
            }
        };
        self.enqueue(Queued::Frame { ws, conn, text }).await
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _clean: bool,
    ) -> worker::Result<()> {
        if let Some(stream_id) = self.pipe_of(&ws) {
            self.pipe_gone(&stream_id);
            let _ = ws.close(Some(1000), Some("bye"));
            return Ok(());
        }
        let result = self.socket_gone(&ws).await;
        // Complete the close handshake. 1005/1006 cannot be sent, so always answer 1000.
        let _ = ws.close(Some(1000), Some("bye"));
        result
    }

    async fn websocket_error(&self, ws: WebSocket, _error: worker::Error) -> worker::Result<()> {
        if let Some(stream_id) = self.pipe_of(&ws) {
            self.pipe_gone(&stream_id);
            return Ok(());
        }
        self.socket_gone(&ws).await
    }

    async fn alarm(&self) -> worker::Result<Response> {
        let core = self.core()?;
        let now = now_ms();
        let due = core
            .borrow()
            .next_sweep_ms()
            .map_err(storage_error)?
            .is_some_and(|at| at <= now);
        if due {
            let result = driver::sweep(core, &self.host(), now, &mut |out| {
                self.send_current(out);
            })
            .await;
            if let Err(error) = result {
                worker::console_log!("machine: sweep: {error}");
            }
        }
        let conn = core.borrow().state().cur_conn;
        let auto = self
            .sockets_of(conn)
            .first()
            .map_or(AutoResponse::Never, |ws| self.auto_response(ws));
        let mut verdict = core.borrow().heartbeat(now, auto.millis());
        if verdict == Heartbeat::Overdue && auto == AutoResponse::Unsupported {
            // Without the runtime's record of auto-answered pings the hub cannot tell a quiet
            // healthy runner from a dead one: do not close a socket on that guess.
            verdict = Heartbeat::Healthy {
                next_check_ms: now + 60_000,
            };
        }
        match verdict {
            Heartbeat::Idle => {}
            Heartbeat::Healthy { next_check_ms } => {
                let delay = next_check_ms.saturating_sub(now).max(1_000);
                self.state
                    .storage()
                    .set_alarm(i64::try_from(delay).unwrap_or(i64::MAX))
                    .await?;
            }
            Heartbeat::Overdue => {
                for ws in self.sockets_of(conn) {
                    close_socket(&ws, CloseCode::HeartbeatTimeout, "no heartbeat");
                }
                self.enqueue(Queued::Gone {
                    conn,
                    heartbeat_timeout: true,
                })
                .await?;
            }
            Heartbeat::HelloTimeout => {
                for ws in self.sockets_of(conn) {
                    close_socket(&ws, CloseCode::ProtocolError, "no hello within 10 s");
                }
                self.enqueue(Queued::Gone {
                    conn,
                    heartbeat_timeout: false,
                })
                .await?;
            }
        }
        self.schedule_sweep().await;
        Response::ok("ok")
    }
}

impl Machine {
    /// The core, opened from SQLite on first use.
    fn core(&self) -> worker::Result<&Core<SqlMachineStore>> {
        if let Some(core) = self.core.get() {
            return Ok(core);
        }
        let store = SqlMachineStore::open(self.state.storage().sql()).map_err(storage_error)?;
        let opened = MachineCore::open(store).map_err(storage_error)?;
        let _ = self.core.set(RefCell::new(opened));
        self.core
            .get()
            .ok_or_else(|| worker::Error::RustError("the machine core did not open".to_owned()))
    }

    fn host(&self) -> WorkerHost<'_> {
        WorkerHost { env: &self.env }
    }

    /// Moves the alarm up to the next sweep when that comes before the alarm already set (the
    /// heartbeat check or an earlier sweep). Failures are logged: the next push, socket loss or
    /// alarm tries again.
    async fn schedule_sweep(&self) {
        let next = match self.core().map(|core| core.borrow().next_sweep_ms()) {
            Ok(Ok(Some(at))) => at,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                worker::console_log!("machine: next sweep: {error}");
                return;
            }
            Err(error) => {
                worker::console_log!("machine: next sweep: {error}");
                return;
            }
        };
        let storage = self.state.storage();
        let current = storage.get_alarm().await.ok().flatten();
        let at = i64::try_from(next).unwrap_or(i64::MAX);
        if current.is_some_and(|current| current <= at) {
            return;
        }
        let delay = next.saturating_sub(now_ms()).max(1_000);
        if let Err(error) = storage
            .set_alarm(i64::try_from(delay).unwrap_or(i64::MAX))
            .await
        {
            worker::console_log!("machine: set the sweep alarm: {error}");
        }
    }

    /// The sockets tagged with connection number `conn`.
    fn sockets_of(&self, conn: u64) -> Vec<WebSocket> {
        if conn == 0 {
            return Vec::new();
        }
        self.state.get_websockets_with_tag(&format!("conn:{conn}"))
    }

    async fn accept_tunnel(&self, req: &Request, machine_id: &str) -> worker::Result<Response> {
        let upgrade = req.headers().get("Upgrade")?.unwrap_or_default();
        if !upgrade.eq_ignore_ascii_case("websocket") {
            return Response::error("expected Upgrade: websocket", 426);
        }
        let protocols = req
            .headers()
            .get("Sec-WebSocket-Protocol")?
            .unwrap_or_default();
        if !protocols.split(',').any(|p| p.trim() == SUBPROTOCOL) {
            return Response::error(format!("subprotocol {SUBPROTOCOL} required"), 426);
        }
        let core = self.core()?;
        let authorization = req.headers().get("Authorization")?;
        let mut auth = core
            .borrow()
            .authenticate(authorization.as_deref(), now_ms());
        if core.borrow().machine_id() != machine_id {
            auth = Auth::Invalid;
        }
        match auth {
            Auth::Missing => json_response(401, &error_body("missing machine credential")),
            Auth::Invalid => self.refuse(CloseCode::AuthInvalid, "invalid machine credential"),
            Auth::Revoked => self.refuse(CloseCode::AuthRevoked, "the machine was revoked"),
            Auth::Expired => self.refuse(CloseCode::AuthInvalid, "the machine credential expired"),
            Auth::Ok => {
                // One tunnel per machine: the new connection supersedes the old one (§2).
                for old in self.state.get_websockets_with_tag(TUNNEL_TAG) {
                    close_socket(
                        &old,
                        CloseCode::Superseded,
                        "a newer connection for this machine was accepted",
                    );
                }
                // Pipes live only as long as the connection they started on (connect.md §4).
                self.drop_pipes("the machine reconnected");
                let conn = core
                    .borrow_mut()
                    .begin_connection(now_ms())
                    .map_err(storage_error)?;
                let pair = WebSocketPair::new()?;
                self.state.accept_websocket_with_tags(
                    &pair.server,
                    &[TUNNEL_TAG, &format!("conn:{conn}")],
                );
                pair.server.serialize_attachment(conn)?;
                // Answered by the runtime without waking the DO (tunnel.md §3.7).
                self.state
                    .set_websocket_auto_response(&WebSocketRequestResponsePair::new(PING, PONG)?);
                self.state
                    .storage()
                    .set_alarm(i64::try_from(HELLO_TIMEOUT_MS + 1_000).unwrap_or(i64::MAX))
                    .await?;
                let mut response = Response::from_websocket(pair.client)?;
                response
                    .headers_mut()
                    .set("Sec-WebSocket-Protocol", SUBPROTOCOL)?;
                Ok(response)
            }
        }
    }

    /// Accepts the socket and closes it at once with `code`, so the runner learns why.
    fn refuse(&self, code: CloseCode, message: &str) -> worker::Result<Response> {
        let pair = WebSocketPair::new()?;
        self.state.accept_web_socket(&pair.server);
        close_socket(&pair.server, code, message);
        let mut response = Response::from_websocket(pair.client)?;
        response
            .headers_mut()
            .set("Sec-WebSocket-Protocol", SUBPROTOCOL)?;
        Ok(response)
    }

    /// Queues an event and, unless a loop is already draining the queue, drains it. One loop at
    /// a time keeps everything in order across the `await`s of a thread host call.
    async fn enqueue(&self, item: Queued) -> worker::Result<()> {
        self.queue.borrow_mut().push_back(item);
        if self.draining.replace(true) {
            return Ok(());
        }
        let _guard = DrainGuard(&self.draining);
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some(item) = next else {
                return Ok(());
            };
            self.process(item).await?;
        }
    }

    /// Handles one queued event.
    async fn process(&self, item: Queued) -> worker::Result<()> {
        let core = self.core()?;
        let host = self.host();
        match item {
            Queued::Frame { ws, conn, text } => {
                let working = crate::workspace_do::keepalive::keeps_awake(&text);
                let before = core.borrow().state().presence.clone();
                driver::handle_text(core, &host, conn, &text, now_ms(), &mut |out| {
                    self.send_out(&ws, out);
                })
                .await;
                let after = core.borrow().state().presence.clone();
                if before != after {
                    self.announce_machine_back(core, &before, &after).await;
                }
                // The batched ack goes out once the frames queued behind this one are handled.
                if self.queue.borrow().is_empty()
                    && let Some(out) = driver::flush_ack(core)
                {
                    self.send_out(&ws, out);
                }
                if working {
                    self.keep_workspace_awake().await;
                }
            }
            Queued::Gone {
                conn,
                heartbeat_timeout,
            } => {
                if let Err(error) =
                    driver::connection_closed(core, &host, conn, heartbeat_timeout, now_ms()).await
                {
                    worker::console_log!("machine: closing connection {conn}: {error}");
                }
                self.schedule_sweep().await;
            }
        }
        Ok(())
    }

    /// A sandbox machine's runner is working: tell its workspace, at most once per throttle
    /// window, so the workspace does not sleep under it (M0-011). Other machines have no
    /// workspace. A failed touch only loses this one.
    async fn keep_workspace_awake(&self) {
        let Ok(core) = self.core() else { return };
        let object = {
            let core = core.borrow();
            let state = core.state();
            let Some(workspace_id) = &state.workspace_id else {
                return;
            };
            crate::workspace_do::credential::workspace_object(&state.org_id, workspace_id)
        };
        if !self.touches.due(now_ms()) {
            return;
        }
        // Only the call matters: its answer is not read.
        let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(&self.env, &object);
        if let Err(error) = workspace.post_raw("touch", "{}").await {
            worker::console_log!("machine: keeping workspace awake: {}", error.message);
        }
    }

    /// A command was pushed to a sandbox machine whose runner is away: if its workspace went to
    /// sleep, wake it (M1A-010b), once per sleep. The A2A Worker does the wake (new credential,
    /// resume token kept) at its internal route, which only the hub reaches; the command waits
    /// in the outbox and goes down when the runner says `hello`.
    ///
    /// Dec 30: the wake runs after the push has answered, under `wait_until`, which keeps this
    /// object running until it ends (pending I/O, compatibility date 2026-10-01). A workspace
    /// that cannot be woken ends the tasks that wait for it with a reason (`wake-failed`). A wake
    /// that errored may still be starting the container (61 s on a new image), so it is looked
    /// at again `WAKE_RETRY_MS` later (`check`), and the tasks end only if the runner is still
    /// away and a second ask fails too. None waits on Working for a runner that is not coming,
    /// and none runs twice: a command goes down once, when the runner says `hello`.
    fn wake_workspace(&self, trigger: &'static str) {
        use crate::workspace_do::keepalive::{WAKE_RETRY_MS, WakeAnswer};
        let Some((machine_id, path, body)) = self.wake_target(trigger) else {
            return;
        };
        if !self.wakes.due(self.runner_connecting(), now_ms()) {
            return;
        }
        let env = self.env.clone();
        self.state.wait_until(async move {
            let told = match ask_wake(&env, &path, &body).await {
                WakeAnswer::Done => return,
                WakeAnswer::Fail(reason) => json!({ "reason": reason }),
                WakeAnswer::Retry(reason) => {
                    worker::console_log!("machine: waking workspace: {reason}; looking again");
                    worker::Delay::from(Duration::from_millis(WAKE_RETRY_MS)).await;
                    json!({ "reason": reason, "check": true })
                }
            };
            let told = crate::machines::internal::call(
                &env,
                crate::machines::internal::MACHINE_BINDING,
                &machine_id,
                Method::Post,
                &format!("/internal/machines/{machine_id}/wake-failed"),
                Some(&told),
            )
            .await;
            if let Err(error) = told {
                worker::console_log!("machine: after a failed wake: {error}");
            }
        });
    }

    /// The machine id, the A2A Worker's wake route and its body, for a sandbox machine.
    fn wake_target(&self, trigger: &str) -> Option<(String, String, String)> {
        let core = self.core().ok()?.borrow();
        let state = core.state();
        let workspace_id = state.workspace_id.as_ref()?;
        Some((
            state.machine_id.clone(),
            format!("https://a2a.internal/internal/workspaces/{workspace_id}/wake"),
            json!({ "org_id": state.org_id, "machine_id": state.machine_id, "trigger": trigger })
                .to_string(),
        ))
    }

    /// Whether a runner socket is open (connected, or connecting before its `hello`).
    fn runner_connecting(&self) -> bool {
        self.core()
            .ok()
            .is_some_and(|core| !self.sockets_of(core.borrow().state().cur_conn).is_empty())
    }

    /// `POST /internal/machines/{id}/wake-failed` `{reason, check?}`, from this object's own wake
    /// (`wake_workspace`): ends the tasks that wait for the runner with `reason`. With `check`
    /// the wake only errored, `WAKE_RETRY_MS` ago: a runner that is back, or a newer wake, leaves
    /// them; otherwise one more ask decides. A runner that came back changes nothing either way.
    async fn wake_failed(&self, body: &Value) -> worker::Result<Response> {
        use crate::workspace_do::keepalive::{AfterFailedWake, after_failed_wake, reason_to_end};
        let Some(reason) = body.get("reason").and_then(Value::as_str) else {
            return json_response(400, &error_body("reason is missing"));
        };
        let reason = if body.get("check") == Some(&Value::Bool(true)) {
            let connecting = self.runner_connecting();
            let next = after_failed_wake(connecting, self.wakes.due(connecting, now_ms()));
            let target = self.wake_target(crate::workspace_do::keepalive::MESSAGE);
            let (AfterFailedWake::AskAgain, Some((_, path, ask))) = (next, target) else {
                return json_response(200, &json!({ "ended": false }));
            };
            match reason_to_end(&ask_wake(&self.env, &path, &ask).await) {
                Some(reason) => reason,
                None => return json_response(200, &json!({ "ended": false })),
            }
        } else {
            reason.to_owned()
        };
        worker::console_log!("machine: waking workspace: {reason}");
        let core = self.core()?;
        driver::wake_failed(core, &self.host(), &reason, now_ms(), &mut |out| {
            self.send_current(out);
        })
        .await
        .map_err(storage_error)?;
        self.schedule_sweep().await;
        json_response(200, &json!({ "ended": true }))
    }

    fn send_out(&self, ws: &WebSocket, out: Out) {
        match out {
            Out::Send(frame) => {
                let frame = self.with_fleet_token(*frame);
                if let Ok(text) = serde_json::to_string(&frame) {
                    let _ = ws.send_with_str(&text);
                }
            }
            Out::Close(code, message) => close_socket(ws, code, &message),
            Out::Relay(stream_id, frame) => self.relay(&stream_id, &frame),
            Out::Relayed(frame) => self.relayed(*frame),
        }
    }

    /// A `prompt` / `dispatch` command gets a fresh thread token for the fleet MCP server
    /// (M5-014c) as it goes out, so a replay after a reconnect carries a live one. No key, or
    /// the core busy, sends the command as it was.
    fn with_fleet_token(&self, frame: Frame) -> Frame {
        let Frame::Command {
            seq,
            idempotency_key,
            issued_at,
            command,
        } = frame
        else {
            return frame;
        };
        let key = crate::fleet::routes::fleet_key(&self.env);
        let org = self
            .core()
            .ok()
            .and_then(|core| core.try_borrow().ok().map(|c| c.state().org_id.clone()))
            .filter(|org| !org.is_empty());
        let command = match (key, org) {
            (Some(key), Some(org)) => crate::fleet::with_fleet_token(command, &key, &org, now_ms()),
            _ => command,
        };
        Frame::Command {
            seq,
            idempotency_key,
            issued_at,
            command,
        }
    }

    /// The stream id of an `sm connect` client socket; `None` for a tunnel socket.
    fn pipe_of(&self, ws: &WebSocket) -> Option<String> {
        self.state
            .get_tags(ws)
            .into_iter()
            .find_map(|tag| tag.strip_prefix("cx:").map(str::to_owned))
    }

    /// The live tunnel socket of the current connection, if the runner is connected.
    fn tunnel_socket(&self) -> Option<WebSocket> {
        let core = self.core().ok()?;
        let core = core.borrow();
        if !core.hello_done() {
            return None;
        }
        let conn = core.state().cur_conn;
        drop(core);
        self.sockets_of(conn).into_iter().next()
    }

    fn send_down(&self, frame: &Frame) -> bool {
        let Some(tunnel) = self.tunnel_socket() else {
            return false;
        };
        match serde_json::to_string(frame) {
            Ok(text) => tunnel.send_with_str(&text).is_ok(),
            Err(_) => false,
        }
    }

    /// `GET /internal/machines/{id}/connect`: the Worker checked who may connect and passes the
    /// caller in `X-Sm-Connect-From` (JSON [`ConnectFrom`]). Accepts the client socket; refusals
    /// that come after the upgrade are an `error` frame and a close (connect.md §3, §5).
    fn accept_connect(&self, req: &Request) -> worker::Result<Response> {
        let upgrade = req.headers().get("Upgrade")?.unwrap_or_default();
        if !upgrade.eq_ignore_ascii_case("websocket") {
            return Response::error("expected Upgrade: websocket", 426);
        }
        let from = req
            .headers()
            .get("X-Sm-Connect-From")?
            .and_then(|raw| serde_json::from_str::<ConnectFrom>(&raw).ok());
        let Some(from) = from else {
            return json_response(400, &error_body("missing caller"));
        };
        let stream_id = crate::auth::token::new_id("cx")
            .map_err(|error| worker::Error::RustError(format!("stream id: {error:?}")))?;
        let pair = WebSocketPair::new()?;
        let refusal = if self.tunnel_socket().is_none() {
            Some(pipe::hub_error(
                ExecErrorCode::MachineOffline,
                "the machine is not connected to the hub",
            ))
        } else if self.state.get_websockets_with_tag(CONNECT_TAG).len() >= pipe::MAX_PIPES {
            Some(pipe::hub_error(
                ExecErrorCode::TooMany,
                "too many sm connect pipes on this machine",
            ))
        } else {
            None
        };
        match refusal {
            Some(frame) => {
                self.state.accept_web_socket(&pair.server);
                send_last(&pair.server, &frame);
            }
            None => {
                self.state.accept_websocket_with_tags(
                    &pair.server,
                    &[CONNECT_TAG, &format!("cx:{stream_id}")],
                );
                pair.server.serialize_attachment(PipeState {
                    from,
                    opened: false,
                })?;
            }
        }
        let mut response = Response::from_websocket(pair.client)?;
        response
            .headers_mut()
            .set("Sec-WebSocket-Protocol", pipe::SUBPROTOCOL)?;
        Ok(response)
    }

    /// One frame from an `sm connect` client: checked, then passed down as `exec_*`.
    fn pipe_message(&self, ws: &WebSocket, stream_id: &str, msg: WebSocketIncomingMessage) {
        let Ok(Some(mut state)) = ws.deserialize_attachment::<PipeState>() else {
            return;
        };
        let parsed = match msg {
            WebSocketIncomingMessage::String(text) if text.len() <= MAX_PIPE_FRAME => {
                pipe::parse_client(&text, state.opened).map_err(|refused| refused.0)
            }
            WebSocketIncomingMessage::String(_) => Err("frame larger than 1 MiB".to_owned()),
            WebSocketIncomingMessage::Binary(_) => Err("binary frames are not allowed".to_owned()),
        };
        let frame = match parsed {
            Ok(frame) => frame,
            Err(message) => {
                if state.opened {
                    self.send_down(&Frame::ExecKill {
                        stream_id: stream_id.to_owned(),
                    });
                }
                send_last(ws, &pipe::hub_error(ExecErrorCode::Protocol, &message));
                return;
            }
        };
        if let ClientFrame::Open { .. } = frame {
            state.opened = true;
            let _ = ws.serialize_attachment(&state);
        }
        let down = pipe::down(stream_id, frame, &state.from);
        if !self.send_down(&down) {
            send_last(
                ws,
                &pipe::hub_error(
                    ExecErrorCode::MachineOffline,
                    "the machine is not connected to the hub",
                ),
            );
        }
    }

    /// The client of pipe `stream_id` went away: the runner kills the process.
    fn pipe_gone(&self, stream_id: &str) {
        self.send_down(&Frame::ExecKill {
            stream_id: stream_id.to_owned(),
        });
    }

    /// A frame from the runner for the client of pipe `stream_id`.
    fn relay(&self, stream_id: &str, frame: &HubFrame) {
        for ws in self
            .state
            .get_websockets_with_tag(&format!("cx:{stream_id}"))
        {
            match frame.is_last() {
                true => send_last(&ws, frame),
                false => {
                    if let Ok(text) = serde_json::to_string(frame) {
                        let _ = ws.send_with_str(&text);
                    }
                }
            }
        }
    }

    /// `POST /internal/machines/{id}/relay` (M2B-018): one request to an agent this machine
    /// relays, sent down the tunnel; the answer is the agent's, streamed (`agents::relay`).
    async fn relay_call(&self, body: Value) -> worker::Result<Response> {
        let call: RelayCall = match serde_json::from_value(body) {
            Ok(call) => call,
            Err(error) => {
                return relay_refused(
                    RelayErrorCode::Protocol,
                    &format!("bad relay call: {error}"),
                );
            }
        };
        let listed = {
            let core = self.core()?.borrow();
            core.state()
                .capabilities
                .as_ref()
                .map(crate::agents::relay::listed_of)
                .unwrap_or_default()
        };
        if let Err((code, message)) = call.check(&listed) {
            return relay_refused(code, &message);
        }
        if self.relays.borrow().len() >= protocol::tunnel::relay::MAX_LIVE {
            return relay_refused(RelayErrorCode::TooMany, "too many relayed requests");
        }
        let request_id = crate::auth::token::new_id("rly").map_err(|e| storage_error(e.message))?;
        let (tx, mut rx) = unbounded::<Frame>();
        self.relays.borrow_mut().insert(request_id.clone(), tx);
        if !self.send_down(&call.frame(&request_id)) {
            self.relays.borrow_mut().remove(&request_id);
            return relay_refused(
                RelayErrorCode::MachineOffline,
                "the machine is not connected",
            );
        }
        let wait = Delay::from(Duration::from_millis(call.timeout_ms + HEAD_GRACE_MS));
        let first = match select(rx.next(), pin!(wait)).await {
            Either::Left((frame, _)) => frame,
            Either::Right(_) => None,
        };
        let (status, headers) = match first {
            Some(Frame::RelayHead {
                status, headers, ..
            }) => (status, headers),
            Some(Frame::RelayError { code, message, .. }) => return relay_refused(code, &message),
            other => {
                self.relays.borrow_mut().remove(&request_id);
                let code = if other.is_none() {
                    RelayErrorCode::Timeout
                } else {
                    RelayErrorCode::Protocol
                };
                self.send_down(&Frame::RelayCancel { request_id });
                return relay_refused(code, "the machine did not answer the request");
            }
        };
        // Ends at `relay_end`; a `relay_error` after the head breaks the stream.
        let body = futures_util::stream::unfold(rx, |mut rx| async move {
            match rx.next().await {
                Some(Frame::RelayBody { data, .. }) => Some((
                    B64.decode(data.as_bytes())
                        .map_err(|_| worker::Error::RustError("bad relay chunk".to_owned())),
                    rx,
                )),
                Some(Frame::RelayError { code, message, .. }) => Some((
                    Err(worker::Error::RustError(format!(
                        "relay {}: {message}",
                        code_name(code)
                    ))),
                    rx,
                )),
                _ => None,
            }
        });
        let mut response = Response::from_stream(body)?;
        let set = response.headers_mut();
        set.set(RELAY_HEADER, "ok")?;
        set.set(STATUS_HEADER, &status.to_string())?;
        set.set(
            HEADERS_HEADER,
            &serde_json::to_string(&headers).unwrap_or_else(|_| "[]".to_owned()),
        )?;
        Ok(response)
    }

    /// A frame from the runner for a relayed request. A caller that went away gets its
    /// request cancelled.
    fn relayed(&self, frame: Frame) {
        let (Frame::RelayHead { request_id, .. }
        | Frame::RelayBody { request_id, .. }
        | Frame::RelayEnd { request_id }
        | Frame::RelayError { request_id, .. }) = &frame
        else {
            return;
        };
        let request_id = request_id.clone();
        let last = matches!(frame, Frame::RelayEnd { .. } | Frame::RelayError { .. });
        let sent = self
            .relays
            .borrow()
            .get(&request_id)
            .map(|tx| tx.unbounded_send(frame).is_ok());
        match sent {
            None => {}
            Some(true) if !last => {}
            Some(true) => {
                self.relays.borrow_mut().remove(&request_id);
            }
            Some(false) => {
                self.relays.borrow_mut().remove(&request_id);
                if !last {
                    self.send_down(&Frame::RelayCancel { request_id });
                }
            }
        }
    }

    /// Ends every relayed request with `tunnel_lost`.
    fn drop_relays(&self) {
        for (request_id, tx) in self.relays.borrow_mut().drain() {
            let _ = tx.unbounded_send(Frame::RelayError {
                request_id,
                code: RelayErrorCode::TunnelLost,
                message: "the machine's connection to the hub dropped".to_owned(),
            });
        }
    }

    /// Ends every open pipe with `tunnel_lost` (the tunnel connection they ran on is gone).
    fn drop_pipes(&self, why: &str) {
        let frame = pipe::hub_error(ExecErrorCode::TunnelLost, why);
        for ws in self.state.get_websockets_with_tag(CONNECT_TAG) {
            send_last(&ws, &frame);
        }
    }

    /// Sends on the current connection's socket (commands pushed from outside a frame).
    fn send_current(&self, out: Out) {
        let conn = self.core().map_or(0, |core| core.borrow().state().cur_conn);
        for ws in self.sockets_of(conn) {
            self.send_out(&ws, out.clone());
        }
    }

    /// A presence change to `online` with commands still queued for this machine (the outbox)
    /// sends one machine-back job to the NOTIFY queue, at most once per debounce window. The
    /// debounce is kept in the DO storage, so the window holds across evictions. A storage error
    /// sends nothing: a missed "back" push is better than a repeated one.
    async fn announce_machine_back(&self, core: &Core<SqlMachineStore>, from: &str, to: &str) {
        if to != "online" || from == "online" {
            return;
        }
        let (machine_id, queued) = {
            let core = core.borrow();
            let rows = match core.store().outbox() {
                Ok(rows) => rows,
                Err(error) => {
                    worker::console_log!("machine: outbox read failed: {error}");
                    return;
                }
            };
            let mut threads: Vec<String> = Vec::new();
            for row in rows {
                if !threads.contains(&row.thread_id) {
                    threads.push(row.thread_id);
                }
            }
            (core.machine_id().to_owned(), threads)
        };
        if queued.is_empty() {
            return;
        }
        let storage = self.state.storage();
        let mut debounce = match storage.get::<MachineBackDebounce>(BACK_DEBOUNCE_KEY).await {
            Ok(saved) => saved.unwrap_or_default(),
            Err(error) => {
                worker::console_log!("machine {machine_id}: debounce read failed: {error}");
                return;
            }
        };
        let Some(thread) =
            machine_back_thread(from, to, &queued, &mut debounce, now_ms()).map(str::to_owned)
        else {
            return;
        };
        if let Err(error) = storage.put(BACK_DEBOUNCE_KEY, &debounce).await {
            worker::console_log!("machine {machine_id}: debounce write failed: {error}");
            return;
        }
        queues_notify::enqueue(&self.env, &[machine_back_job(&thread, &machine_id)]).await;
    }

    /// A socket closed or failed: presence, if it was the current connection.
    async fn socket_gone(&self, ws: &WebSocket) -> worker::Result<()> {
        let conn = ws
            .deserialize_attachment::<u64>()
            .ok()
            .flatten()
            .unwrap_or(0);
        if conn != 0
            && self
                .core()
                .is_ok_and(|core| core.borrow().state().cur_conn == conn)
        {
            self.drop_pipes("the machine's connection to the hub dropped");
            self.drop_relays();
        }
        self.enqueue(Queued::Gone {
            conn,
            heartbeat_timeout: false,
        })
        .await
    }

    /// The runtime's record of the last ping it answered without waking the DO
    /// (`getWebSocketAutoResponseTimestamp`; the `worker` crate has no binding for it, so it is
    /// called through `Reflect`).
    fn auto_response(&self, ws: &WebSocket) -> AutoResponse {
        use worker::wasm_bindgen::JsCast;
        let raw: &JsValue = self.state.as_raw().as_ref();
        let Some(function) = worker::js_sys::Reflect::get(
            raw,
            &JsValue::from_str("getWebSocketAutoResponseTimestamp"),
        )
        .ok()
        .and_then(|method| method.dyn_into::<worker::js_sys::Function>().ok()) else {
            return AutoResponse::Unsupported;
        };
        let socket: &worker::web_sys::WebSocket = ws.as_ref();
        let Ok(value) = function.call1(raw, socket.as_ref()) else {
            return AutoResponse::Unsupported;
        };
        if value.is_null() || value.is_undefined() {
            return AutoResponse::Never;
        }
        match value.dyn_into::<worker::js_sys::Date>() {
            Ok(date) if date.get_time().is_finite() && date.get_time() >= 0.0 => {
                AutoResponse::At(date.get_time() as u64)
            }
            _ => AutoResponse::Unsupported,
        }
    }

    // ---- internal routes ---------------------------------------------------------------------

    fn provision(&self, machine_id: &str, body: &Value) -> worker::Result<Response> {
        let (Some(org_id), Some(hash)) = (
            body.get("org_id").and_then(Value::as_str),
            body.get("credential_hash").and_then(Value::as_str),
        ) else {
            return json_response(400, &error_body("org_id and credential_hash are required"));
        };
        let replace = body
            .get("replace")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let paired_by = body.get("paired_user_id").and_then(Value::as_str);
        // `expires_ms`: a sandbox runner's short-lived credential (M1A-016); only with `replace`.
        let expires_ms = body.get("expires_ms").and_then(Value::as_u64);
        // `keep_resume`: a sandbox waking from sleep keeps its resume token (M0-011).
        let keep_resume = body
            .get("keep_resume")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let workspace_id = body.get("workspace_id").and_then(Value::as_str);
        let mut core = self.core()?.borrow_mut();
        let outcome = if replace {
            core.rotate_credential(machine_id, org_id, hash, keep_resume)
        } else {
            core.provision(machine_id, org_id, hash, false)
        }
        .map_err(storage_error)?;
        if outcome == Provisioned::Replaced || outcome == Provisioned::Created {
            core.set_credential_expiry(expires_ms)
                .map_err(storage_error)?;
            if workspace_id.is_some() {
                core.set_workspace(workspace_id).map_err(storage_error)?;
            }
        }
        if let Some(user_id) = paired_by
            && outcome != Provisioned::Conflict
        {
            core.set_paired_user(user_id).map_err(storage_error)?;
        }
        drop(core);
        match outcome {
            Provisioned::Conflict => {
                json_response(409, &error_body("the machine is already provisioned"))
            }
            Provisioned::Created => json_response(200, &json!({ "status": "created" })),
            Provisioned::Unchanged => json_response(200, &json!({ "status": "unchanged" })),
            Provisioned::Replaced => json_response(200, &json!({ "status": "replaced" })),
        }
    }

    async fn revoke(&self) -> worker::Result<Response> {
        let core = self.core()?;
        if !core.borrow().is_provisioned() {
            return json_response(404, &error_body("no such machine"));
        }
        let live = self.state.get_websockets_with_tag(TUNNEL_TAG);
        driver::revoke(core, &self.host(), now_ms())
            .await
            .map_err(storage_error)?;
        for ws in live {
            close_socket(&ws, CloseCode::AuthRevoked, "the machine was revoked");
        }
        json_response(200, &json!({ "status": "revoked" }))
    }

    /// Closes the live tunnel with `device_untrusted` (SPEC-007) but leaves the machine usable: nothing is
    /// persisted as revoked, so its credential works again on the next connect. The socket's
    /// close takes presence offline like any other drop.
    async fn disconnect(&self) -> worker::Result<Response> {
        let core = self.core()?;
        if !core.borrow().is_provisioned() {
            return json_response(404, &error_body("no such machine"));
        }
        for ws in self.state.get_websockets_with_tag(TUNNEL_TAG) {
            close_socket(
                &ws,
                CloseCode::DeviceUntrusted,
                "the machine is not a trusted device",
            );
        }
        json_response(200, &json!({ "status": "disconnected" }))
    }

    async fn push(&self, body: &Value) -> worker::Result<Response> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct PushIn {
            thread_id: String,
            #[serde(default)]
            host: Option<String>,
            #[serde(default)]
            snapshot: bool,
            commands: Vec<CommandIn>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct CommandIn {
            source_id: String,
            idempotency_key: String,
            issued_at: String,
            command: Command,
        }
        let parsed: PushIn = match serde_json::from_value(body.clone()) {
            Ok(parsed) => parsed,
            Err(error) => {
                return json_response(400, &error_body(&format!("invalid push: {error}")));
            }
        };
        let host_kind = match parsed.host.as_deref() {
            None => HostKind::Thread,
            Some(name) => match HostKind::parse(name) {
                Some(kind) => kind,
                None => return json_response(400, &error_body("host must be thread")),
            },
        };
        let queued = parsed.commands.len();
        let push = PushBody {
            thread_id: parsed.thread_id,
            host: host_kind,
            snapshot: parsed.snapshot,
            commands: parsed
                .commands
                .into_iter()
                .map(|c| PushCommand {
                    source_id: c.source_id,
                    idempotency_key: c.idempotency_key,
                    issued_at: c.issued_at,
                    command: c.command,
                })
                .collect(),
        };
        let core = self.core()?;
        let result = driver::push_commands(core, &self.host(), push, now_ms(), &mut |out| {
            self.send_current(out);
        })
        .await
        .map_err(storage_error)?;
        self.schedule_sweep().await;
        match result {
            Ok(()) => {
                self.keep_workspace_awake().await;
                // Dec 30: the message is stored, so answer now. The wake (seconds, sometimes a
                // minute) goes on after the answer: its gate is set before it, so a repeat of
                // this push starts no second wake.
                self.wake_workspace(crate::workspace_do::keepalive::MESSAGE);
                json_response(200, &json!({ "queued": queued }))
            }
            Err(error) => json_response(409, &error_body(&error.0)),
        }
    }

    fn dump(&self) -> worker::Result<Response> {
        let core = self.core()?.borrow();
        let state = core.state();
        let outbox = core.store().outbox().map_err(storage_error)?;
        let auto_response = match self
            .sockets_of(state.cur_conn)
            .first()
            .map(|ws| self.auto_response(ws))
        {
            Some(AutoResponse::At(ms)) => json!(ms),
            Some(AutoResponse::Unsupported) => json!("unsupported"),
            Some(AutoResponse::Never) | None => Value::Null,
        };
        let hosted: Vec<Value> = core
            .hosted_threads()
            .map_err(storage_error)?
            .into_iter()
            .map(|(thread, host)| json!({ "thread_id": thread, "host": host.as_str() }))
            .collect();
        json_response(
            200,
            &json!({
                "machine_id": state.machine_id,
                "revoked": state.revoked,
                "presence": state.presence,
                "presence_since": state.presence_since,
                "connected": state.cur_conn != 0 && state.hello_done,
                "stream_epoch": state.stream_epoch,
                "auto_response_ms": auto_response,
                "up_last": state.up_last,
                "down_base": state.down_base,
                "down_sent": state.down_sent,
                "outbox_len": outbox.len(),
                "outbox": outbox
                    .iter()
                    .map(|row| json!({
                        "thread_id": row.thread_id,
                        "source_id": row.source_id,
                        "idempotency_key": row.idempotency_key,
                    }))
                    .collect::<Vec<_>>(),
                "hosted": hosted,
                "runner_version": state.runner_version,
                "capabilities": state.capabilities,
            }),
        )
    }
}

/// Sends `close{code}` and closes the socket with `4000 + n` (tunnel.md §3.8).
/// What the DO keeps on an `sm connect` client socket (its attachment).
#[derive(serde::Serialize, Deserialize)]
struct PipeState {
    from: ConnectFrom,
    opened: bool,
}

/// Largest client frame (connect.md §3).
const MAX_PIPE_FRAME: usize = protocol::tunnel::MAX_FRAME_BYTES;

/// Sends the pipe's last frame (`exit` or `error`) and closes the client socket.
fn send_last(ws: &WebSocket, frame: &HubFrame) {
    if let Ok(text) = serde_json::to_string(frame) {
        let _ = ws.send_with_str(&text);
    }
    let _ = ws.close(Some(1000), Some("done"));
}

fn close_socket(ws: &WebSocket, code: CloseCode, message: &str) {
    let frame = Frame::Close {
        code,
        message: message.to_owned(),
    };
    if let Ok(text) = serde_json::to_string(&frame) {
        let _ = ws.send_with_str(&text);
    }
    let _ = ws.close(Some(code.ws_code()), Some(short(message)));
}

/// `message` cut to what a WebSocket close reason can carry.
fn short(message: &str) -> &str {
    let mut end = message.len().min(MAX_REASON_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    &message[..end]
}

fn storage_error(error: impl std::fmt::Display) -> worker::Error {
    worker::Error::RustError(format!("machine storage: {error}"))
}

/// A relayed request that failed (`agents::relay`).
fn relay_refused(code: RelayErrorCode, message: &str) -> worker::Result<Response> {
    let mut response = json_response(
        status_of(code),
        &json!({ "code": code, "message": short(message) }),
    )?;
    response.headers_mut().set(RELAY_HEADER, "error")?;
    Ok(response)
}

fn json_response(status: u16, body: &Value) -> worker::Result<Response> {
    Ok(Response::from_json(body)?.with_status(status))
}

fn error_body(message: &str) -> Value {
    json!({ "error": "machine", "message": message })
}

fn now_ms() -> u64 {
    worker::Date::now().as_millis()
}

/// Most bytes of a wake's answer read: it is a short JSON object.
const WAKE_ANSWER_LIMIT: usize = 64 * 1024;

/// One ask for a workspace's wake at the A2A Worker, read as a
/// [`crate::workspace_do::keepalive::WakeAnswer`].
async fn ask_wake(env: &Env, path: &str, body: &str) -> crate::workspace_do::keepalive::WakeAnswer {
    let mut init = worker::RequestInit::new();
    init.with_method(Method::Post)
        .with_body(Some(body.to_owned().into()));
    let answer = async {
        let response = env
            .service(crate::a2a::forward::A2A_BINDING)?
            .fetch(path, Some(init))
            .await?;
        let status = response.status().as_u16();
        let body = axum::body::Body::new(response.into_body());
        let bytes = axum::body::to_bytes(body, WAKE_ANSWER_LIMIT)
            .await
            .unwrap_or_default();
        Ok::<_, worker::Error>((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
    .await;
    match answer {
        Ok((status, text)) => crate::workspace_do::keepalive::read_wake_answer(Some(status), &text),
        Err(error) => {
            worker::console_log!("machine: waking workspace: {error}");
            crate::workspace_do::keepalive::read_wake_answer(None, "")
        }
    }
}
