//! The HTTP surface of one Thread DO as a pure function: [`handle`] maps a parsed request to a
//! status and JSON body over a [`ThreadCore`]. The Worker authenticates and forwards; the DO
//! parses the HTTP request into an [`ApiRequest`], calls [`handle`], broadcasts
//! [`ThreadCore::take_appended`] and writes the answer. Everything here runs natively in tests.
//!
//! Public routes (client-api.md §5; the Worker has already authenticated the caller and put the
//! derived `Actor` in the request):
//!
//! | Route                                             | Notes                              |
//! | ------------------------------------------------- | ---------------------------------- |
//! | `GET  /v1/threads/{id}`                           | head seq and `states`              |
//! | `PATCH /v1/threads/{id}`                          | `{title?, archived?}` (M2-010)     |
//! | `DELETE /v1/threads/{id}`                         | soft delete, `Idempotency-Key` (M2-010) |
//! | `POST /v1/threads/{id}/prompts`                   | `Idempotency-Key`                  |
//! | `GET  /v1/threads/{id}/pending`                   |                                    |
//! | `DELETE /v1/threads/{id}/pending/{task_id}`       | `Idempotency-Key`                  |
//! | `POST /v1/threads/{id}/pending/{task_id}/now`     | `Idempotency-Key`; piece 34        |
//! | `POST /v1/threads/{id}/interrupts/{interrupt_id}` | `Idempotency-Key`                  |
//! | `POST /v1/threads/{id}/cancel`                    | `Idempotency-Key`                  |
//! | `POST /v1/threads/{id}/session`                   | `Idempotency-Key`; mode/config checked against `session` state (§5.5a) |
//! | `POST /v1/dev/threads/{id}/events`                | only with `DEV_FIXTURES=1`         |
//!
//! Internal routes (only reachable through a Durable Object stub; the Worker never exposes
//! them). They are the hooks the Machine DO (M2B-002) and thread creation call (`POST /v1/threads`
//! is forwarded here by the Worker with the thread id it derived from the `Idempotency-Key`):
//!
//! | Route                                             | Body / answer                      |
//! | ------------------------------------------------- | ---------------------------------- |
//! | `POST /internal/threads/{id}/events`              | `{event_id, envelope}` (deduped 24 h), or envelope(s) with `seq: 0` in, stamped out |
//! | `POST /internal/threads/{id}/create`              | `POST /v1/threads` body; creates the thread (`201`) |
//! | `GET  /internal/threads/{id}/commands?limit=N`    | `{commands: [...]}` not yet acked  |
//! | `POST /internal/threads/{id}/commands/ack`        | `{ids: [..]}`                      |
//! | `POST /internal/threads/{id}/init`                | `{machine_id, agent, workspace, permission_mode, title, detached?}` |
//! | `POST /internal/threads/{id}/local-prompts`      | `{task_id, message_id, parts, actor}` from a terminal prompt; queued like `POST /prompts` |
//! | `POST /internal/threads/{id}/interrupt-answers`   | `{answer_id, interrupt_id, outcome, actor}` from a terminal answer; `{status, resolved_by?, message}` |
//! | `POST /internal/threads/{id}/import`              | `{info, floor?, events}` from a backup (M2-015b); `201` |
//! | `GET  /internal/threads/{id}/floor`               | `{seq, states, carry}`: the retention floor (M2-012c) |
//! | `POST /internal/threads/{id}/prune`               | `{events_ttl_ms, terminal_ttl_ms}`: retention (M2-012c) |
//! | `POST /internal/threads/{id}/delegate`            | `{task_id, agent_id, prompt, wait?, name?, description?, tool_call_id?}`: a subagent (M5-014b); `201` with the child's ids and create body |
//! | `POST /internal/threads/{id}/create-child`        | `{create, parent, actor}`: creates the child thread of a delegation |
//! | `POST /internal/threads/{id}/child-events`        | `{envelopes}` a child thread stored for a delegated task |
//! | `POST /internal/threads/{id}/subagents/{run}/fail`| `{message}`: the child could not be created |
//! | `GET  /internal/threads/{id}/subagents?task_id=`  | `{subagents: [...]}` a task started |
//! | `GET  /internal/threads/{id}/tasks/{task}/state`  | `{task_id, status, error?, code?}` |
//! | `GET  /internal/threads/{id}/tasks/{task}/events` | `{events: [...]}`: one task's envelopes (A2A, M1A-005a) |
//! | `POST /internal/threads/{id}/tasks/{task}/cancel` | a cancel the hub asked for (cascade, `cancel_task`) |
//! | `GET  /internal/threads/{id}/fleet-context`       | `{machine_id, agent, parent}` |
//! | `GET  /internal/threads/{id}/spend`               | `{usd}`: the whole thread's spend (M5C-009b) |
//!
//! The subscription WebSocket (`GET /v1/threads/{id}/subscribe`) needs the runtime and lives in
//! `do/thread.rs`; its messages come from [`ThreadCore::catch_up`].

use protocol::tunnel::{Actor, ContentPart};
use protocol::turn_event::{Envelope, ResolvedOutcome};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use protocol::turn_event::is_valid_id;

use super::core::{
    CreateChildBody, CreateThreadBody, DelegateBody, PromptBody, Reply, SessionBody, ThreadCore,
    UpdateThreadBody, request_hash, valid_idempotency_key,
};
use super::error::ApiError;
use super::store::ThreadStore;
use crate::agui;

/// Commands returned by one `GET /internal/.../commands` call when `limit` is absent.
const DEFAULT_COMMAND_LIMIT: usize = 100;

/// A parsed request for the Thread DO.
#[derive(Debug, Clone)]
pub struct ApiRequest {
    /// `GET`, `POST` or `DELETE`.
    pub method: String,
    /// The URL path, for example `/v1/threads/th_1/prompts`.
    pub path: String,
    /// Decoded query pairs.
    pub query: Vec<(String, String)>,
    /// The authenticated caller (set by the Worker; never taken from a body).
    pub actor: Option<Actor>,
    /// The `Idempotency-Key` header.
    pub idempotency_key: Option<String>,
    /// The JSON body (`Null` when there is none).
    pub body: Value,
    /// `DEV_FIXTURES=1` is set (enables `/v1/dev/...`).
    pub dev_fixtures: bool,
}

/// An answer: status and JSON body (`Null` = no body, for 204).
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    pub status: u16,
    pub body: Value,
    /// `Some` for a non-JSON answer: `body` is a `Value::String` sent with this type.
    pub content_type: Option<&'static str>,
}

impl From<Result<Reply, ApiError>> for ApiResponse {
    fn from(result: Result<Reply, ApiError>) -> Self {
        match result {
            Ok(reply) => Self {
                status: reply.status,
                body: reply.body,
                content_type: reply.content_type,
            },
            Err(error) => Self {
                status: error.status,
                body: error.body(),
                content_type: None,
            },
        }
    }
}

/// The thread id in a request path, if it is one of ours.
pub fn thread_id_of(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match segments.as_slice() {
        ["v1", "threads", id, ..]
        | ["agui", "threads", id, ..]
        | ["v1", "dev", "threads", id, ..]
        | ["internal", "threads", id, ..] => Some((*id).to_owned()),
        _ => None,
    }
}

/// Runs one request against the thread. Appended envelopes are in
/// [`ThreadCore::take_appended`] afterwards, also when the answer is an error.
pub fn handle<S: ThreadStore>(
    core: &mut ThreadCore<S>,
    request: &ApiRequest,
    now_ms: u64,
) -> ApiResponse {
    route(core, request, now_ms).into()
}

fn route<S: ThreadStore>(
    core: &mut ThreadCore<S>,
    request: &ApiRequest,
    now_ms: u64,
) -> Result<Reply, ApiError> {
    let path = request.path.trim_matches('/').to_owned();
    let segments: Vec<&str> = path.split('/').collect();
    let method = request.method.as_str();
    // A soft-deleted thread answers 404 on every client route, like an unknown one. The
    // internal routes (the runner's events, the reindex) still reach it.
    if matches!(segments.first(), Some(&"v1") | Some(&"agui")) {
        core.ensure_live()?;
    }
    match (method, segments.as_slice()) {
        ("GET", ["v1", "threads", _]) => core.thread_info(),
        ("PATCH", ["v1", "threads", _]) => {
            let body: UpdateThreadBody = parse_body(&request.body)?;
            core.update_thread(body, now_ms)
        }
        ("DELETE", ["v1", "threads", _]) => write(core, request, now_ms, |core, _, _| {
            core.delete_thread(now_ms)
        }),
        ("GET", ["v1", "threads", _, "export"]) => core.export(),
        ("GET", ["v1", "threads", _, "pending"]) => core.list_pending(),
        ("GET", ["agui", "threads", _, "events"]) => {
            let query = |name: &str| {
                request
                    .query
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
            };
            let after = agui::cursor(query("last_event_id"), query("after"))?;
            let replay = agui::replay(core, after, None)?;
            Ok(Reply::text(agui::EVENT_STREAM, replay.text))
        }
        ("POST", ["agui", "threads", thread_id, "runs"]) => {
            agui_run(core, request, thread_id, now_ms)
        }
        ("POST", ["v1", "threads", _, "prompts"]) => {
            /// `now`: a message that has to wait may be offered to the agent while it works, with
            /// `true` at once. Left out, it always waits for its turn.
            #[derive(Deserialize)]
            struct Now {
                #[serde(default)]
                now: Option<bool>,
            }
            let Now { now } = parse_body(&request.body)?;
            let body: PromptBody = parse_body(&request.body)?;
            write(core, request, now_ms, |core, actor, key| match now {
                Some(now) => core.submit_prompt_now(actor, key, body, now, now_ms),
                None => core.submit_prompt(actor, key, body, now_ms),
            })
        }
        ("POST", ["v1", "threads", _, "pending", task_id, "now"]) => {
            write(core, request, now_ms, |core, _, _| {
                core.send_pending_now(task_id, now_ms)
            })
        }
        ("DELETE", ["v1", "threads", _, "pending", task_id]) => {
            write(core, request, now_ms, |core, _, _| {
                core.remove_pending(task_id, now_ms)
            })
        }
        ("POST", ["v1", "threads", _, "interrupts", interrupt_id]) => {
            #[derive(Deserialize)]
            struct AnswerBody {
                outcome: ResolvedOutcome,
            }
            let body: AnswerBody = parse_body(&request.body)?;
            write(core, request, now_ms, |core, actor, key| {
                core.answer_interrupt(actor, key, interrupt_id, body.outcome, now_ms)
            })
        }
        ("POST", ["v1", "threads", _, "cancel"]) => {
            #[derive(Deserialize)]
            struct CancelBody {
                task_id: String,
            }
            let body: CancelBody = parse_body(&request.body)?;
            write(core, request, now_ms, |core, actor, key| {
                core.cancel(actor, key, &body.task_id, now_ms)
            })
        }
        ("POST", ["v1", "threads", _, "session"]) => {
            let body: SessionBody = parse_body(&request.body)?;
            write(core, request, now_ms, |core, _, key| {
                core.session_config(key, body, now_ms)
            })
        }
        ("POST", ["v1", "dev", "threads", _, "events"]) => {
            if !request.dev_fixtures {
                return Err(ApiError::not_found(format!(
                    "no route for {method} {}",
                    request.path
                )));
            }
            append_events(core, &request.body, now_ms)
        }
        // A deleted thread keeps no events: a running task's late output is accepted and
        // dropped, so the runner's stream moves on (M2-012b).
        ("POST", ["internal", "threads", _, "events"]) if core.is_deleted()? => {
            Ok(Reply::new(200, json!({ "stored": [], "deleted": true })))
        }
        ("POST", ["internal", "threads", _, "events"]) => {
            append_events(core, &request.body, now_ms)
        }
        ("GET", ["internal", "threads", _, "commands"]) => {
            let limit = request
                .query
                .iter()
                .find(|(key, _)| key == "limit")
                .and_then(|(_, value)| value.parse::<usize>().ok())
                .unwrap_or(DEFAULT_COMMAND_LIMIT);
            Ok(Reply::new(
                200,
                json!({ "commands": core.pending_commands(limit)? }),
            ))
        }
        ("POST", ["internal", "threads", _, "commands", "ack"]) => {
            #[derive(Deserialize)]
            struct AckBody {
                ids: Vec<u64>,
            }
            let body: AckBody = parse_body(&request.body)?;
            let acked = core.ack_commands(&body.ids)?;
            Ok(Reply::new(200, json!({ "acked": acked })))
        }
        // An answer typed on the machine's terminal, forwarded by the Machine DO (tunnel.md
        // §3.6a): resolved like the phone's `POST /interrupts/{id}`, the actor is the local user.
        ("POST", ["internal", "threads", _, "interrupt-answers"]) => {
            #[derive(Deserialize)]
            struct MachineAnswer {
                answer_id: String,
                interrupt_id: String,
                outcome: ResolvedOutcome,
                actor: Actor,
            }
            let body: MachineAnswer = parse_body(&request.body)?;
            core.answer_from_machine(
                &body.actor,
                &body.answer_id,
                &body.interrupt_id,
                body.outcome,
                now_ms,
            )
        }
        // A prompt typed on the machine's terminal, forwarded by the Machine DO (tunnel.md
        // §3.6b): queued like the phone's `POST /prompts`, the actor is the local user.
        ("POST", ["internal", "threads", _, "local-prompts"]) => {
            #[derive(Deserialize)]
            struct MachinePrompt {
                task_id: String,
                message_id: String,
                parts: Vec<ContentPart>,
                actor: Actor,
            }
            let body: MachinePrompt = parse_body(&request.body)?;
            core.prompt_from_machine(
                &body.actor,
                PromptBody {
                    task_id: Some(body.task_id),
                    message_id: Some(body.message_id),
                    parts: body.parts,
                },
                now_ms,
            )
        }
        ("POST", ["internal", "threads", _, "create"]) => {
            let body: CreateThreadBody = parse_body(&request.body)?;
            write(core, request, now_ms, |core, actor, key| {
                core.create_thread(actor, key, body, now_ms)
            })
        }
        // The cron reconcile (`tasks::reconcile`): only checks the thread exists; the DO then
        // compares and refreshes its D1 index row (`do/thread.rs`).
        ("POST", ["internal", "threads", _, "reindex"]) => {
            core.index_row(0)?;
            Ok(Reply::new(204, Value::Null))
        }
        ("POST", ["internal", "threads", _, "import"]) => {
            let body: ImportBody = parse_body(&request.body)?;
            core.import(&body.info, body.floor, body.events, now_ms)
        }
        ("GET", ["internal", "threads", _, "floor"]) => core.floor(),
        ("POST", ["internal", "threads", _, "prune"]) => {
            #[derive(Deserialize)]
            struct PruneBody {
                events_ttl_ms: u64,
                terminal_ttl_ms: u64,
            }
            let body: PruneBody = parse_body(&request.body)?;
            core.prune(now_ms, body.events_ttl_ms, body.terminal_ttl_ms)
        }
        // Delegation (M5-014b, `threads::subagents`): the fleet tools and the child threads.
        ("POST", ["internal", "threads", _, "delegate"]) => {
            let body: DelegateBody = parse_body(&request.body)?;
            core.delegate(body, now_ms)
        }
        ("POST", ["internal", "threads", _, "create-child"]) => {
            let body: CreateChildBody = parse_body(&request.body)?;
            core.create_child(body, now_ms)
        }
        ("POST", ["internal", "threads", _, "child-events"]) => {
            #[derive(Deserialize)]
            struct ChildEvents {
                envelopes: Vec<Envelope>,
                /// The child task's total spend in USD so far (M5-014c).
                #[serde(default)]
                spent_usd: Option<f64>,
                #[serde(default)]
                child_thread_id: Option<String>,
            }
            let body: ChildEvents = parse_body(&request.body)?;
            let reply = core.child_events(body.envelopes, now_ms)?;
            if let (Some(spent), Some(child)) = (body.spent_usd, body.child_thread_id) {
                core.record_child_spend(&child, spent)?;
            }
            Ok(reply)
        }
        ("POST", ["internal", "threads", _, "subagents", run, "fail"]) => {
            #[derive(Deserialize)]
            struct Fail {
                message: String,
            }
            let body: Fail = parse_body(&request.body)?;
            core.fail_subagent(run, &body.message, now_ms)
        }
        ("GET", ["internal", "threads", _, "subagents"]) => {
            let task_id = request
                .query
                .iter()
                .find(|(key, _)| key == "task_id")
                .map(|(_, value)| value.as_str())
                .ok_or_else(|| ApiError::invalid_request("task_id is required"))?;
            core.subagents(task_id)
        }
        ("GET", ["internal", "threads", _, "spend"]) => core.spend(),
        ("GET", ["internal", "threads", _, "tasks", task_id, "state"]) => core.task_state(task_id),
        ("GET", ["internal", "threads", _, "tasks", task_id, "events"]) => {
            core.task_events(task_id)
        }
        ("POST", ["internal", "threads", _, "tasks", task_id, "cancel"]) => {
            core.cancel_delegated(task_id, now_ms)
        }
        ("GET", ["internal", "threads", _, "fleet-context"]) => core.fleet_context(),
        ("POST", ["internal", "threads", _, "init"]) => {
            let info: Map<String, Value> = parse_body(&request.body)?;
            core.init_thread(&info, now_ms)?;
            core.thread_info()
        }
        _ => Err(ApiError::not_found(format!(
            "no route for {method} {}",
            request.path
        ))),
    }
}

/// The body of `POST /internal/threads/{id}/import` (backups, M2-015b).
#[derive(serde::Deserialize)]
struct ImportBody {
    #[serde(default)]
    info: Map<String, Value>,
    #[serde(default)]
    floor: Option<super::core::ImportFloor>,
    events: Vec<protocol::turn_event::Envelope>,
}

fn parse_body<T: serde::de::DeserializeOwned>(body: &Value) -> Result<T, ApiError> {
    serde_json::from_value(body.clone())
        .map_err(|error| ApiError::invalid_request(format!("invalid body: {error}")))
}

/// Runs a client write under its `Idempotency-Key` (required, client-api.md §3).
fn write<S, F>(
    core: &mut ThreadCore<S>,
    request: &ApiRequest,
    now_ms: u64,
    op: F,
) -> Result<Reply, ApiError>
where
    S: ThreadStore,
    F: FnOnce(&mut ThreadCore<S>, &Actor, &str) -> Result<Reply, ApiError>,
{
    let actor = request
        .actor
        .as_ref()
        .ok_or_else(|| ApiError::unauthorized("missing or invalid access token"))?;
    let key = request.idempotency_key.as_deref().ok_or_else(|| {
        ApiError::new(
            400,
            "idempotency_key_required",
            "this request needs an Idempotency-Key header",
        )
    })?;
    if !valid_idempotency_key(key) {
        return Err(ApiError::invalid_request(
            "Idempotency-Key must be 1-128 characters of [A-Za-z0-9_:.-], not starting with local:",
        ));
    }
    // The note of shared context is the hub's own addition: a retry without it, or with another,
    // is the same request.
    let hash = match request.body.get("context") {
        Some(_) => {
            let mut body = request.body.clone();
            body.as_object_mut().map(|body| body.remove("context"));
            request_hash(&request.method, &request.path, &body)
        }
        None => request_hash(&request.method, &request.path, &request.body),
    };
    core.idempotent(actor, key, &hash, now_ms, |core| op(core, actor, key))
}

/// `POST /agui/threads/{id}/runs` (M2-007b): queues the prompt, or answers the interrupts, of a
/// `RunAgentInput` under its `runId` and answers `202 {stream_after, task_id}`. The DO turns that
/// answer into the run's event stream: every frame after `stream_after` until the run of
/// `task_id` finishes, pauses or fails. A retried POST gets the stored answer, so its stream
/// replays the same run.
fn agui_run<S: ThreadStore>(
    core: &mut ThreadCore<S>,
    request: &ApiRequest,
    thread_id: &str,
    now_ms: u64,
) -> Result<Reply, ApiError> {
    let actor = request
        .actor
        .as_ref()
        .ok_or_else(|| ApiError::unauthorized("missing or invalid access token"))?;
    let run = agui::parse_run(thread_id, &request.body)?;
    let hash = request_hash(&request.method, &request.path, &request.body);
    let stream_after = core.head_seq();
    match run.command {
        agui::RunCommand::Prompt(body) => {
            let key = agui::write_key(&run.run_id, 0);
            core.idempotent(actor, &key, &hash, now_ms, |core| {
                let reply = core.submit_prompt(actor, &key, body, now_ms)?;
                let task_id = reply.body.get("task_id").cloned().unwrap_or(Value::Null);
                Ok(Reply::new(
                    202,
                    json!({ "stream_after": stream_after, "task_id": task_id, "run_id": run.run_id }),
                ))
            })
        }
        agui::RunCommand::Resume(answers) => {
            let task_id = match answers.first() {
                Some((interrupt_id, _)) => agui::task_of_interrupt(core, interrupt_id)?,
                None => None,
            };
            let mut reply = None;
            for (index, (interrupt_id, outcome)) in answers.into_iter().enumerate() {
                let key = agui::write_key(&run.run_id, index);
                let item_hash = format!("{hash}.{index}");
                let task_id = task_id.clone();
                let run_id = run.run_id.clone();
                reply = Some(core.idempotent(actor, &key, &item_hash, now_ms, |core| {
                    core.answer_interrupt(actor, &key, &interrupt_id, outcome, now_ms)?;
                    Ok(Reply::new(
                        202,
                        json!({ "stream_after": stream_after, "task_id": task_id, "run_id": run_id }),
                    ))
                })?);
            }
            // The first answer's reply carries the cursor from before the first write, also
            // when a later one is replayed.
            reply.ok_or_else(|| ApiError::invalid_request("resume is empty"))
        }
    }
}

/// Appends one envelope (the body) or several (`{"envelopes": [...]}`); answers
/// `{"stored": [...]}` with the stamped envelopes. Stops at the first rejected one.
///
/// `{"event_id": "...", "envelope": {...}}` (the frame's shape, tunnel.md §3.3) appends one
/// envelope at most once per `event_id` in 24 hours: a repeat answers `{"stored": [],
/// "duplicate": true}` without a second append (tunnel.md §4.2). `{"events": [{"event_id",
/// "envelope"}...]}` does that for several in order, answering `{"stored", "duplicates"}`
/// (M2-005, the A2A ingest).
fn append_events<S: ThreadStore>(
    core: &mut ThreadCore<S>,
    body: &Value,
    now_ms: u64,
) -> Result<Reply, ApiError> {
    if let Some(Value::Array(list)) = body.get("events") {
        // Several of the frame's shape, in order (M2-005): each at most once per `event_id`.
        let mut stored: Vec<Envelope> = Vec::with_capacity(list.len());
        let mut duplicates = 0_usize;
        for item in list {
            let (event_id, envelope) = once_item(item)?;
            match core.append_once(event_id, envelope, now_ms)? {
                Some(envelope) => stored.push(envelope),
                None => duplicates += 1,
            }
        }
        return Ok(Reply::new(
            200,
            json!({ "stored": stored, "duplicates": duplicates }),
        ));
    }
    if body.get("event_id").is_some() {
        let (event_id, envelope) = once_item(body)?;
        return Ok(match core.append_once(event_id, envelope, now_ms)? {
            Some(stored) => Reply::new(200, json!({ "stored": [stored] })),
            None => Reply::new(200, json!({ "stored": [], "duplicate": true })),
        });
    }
    let raw: Vec<Value> = match body.get("envelopes") {
        Some(Value::Array(list)) => list.clone(),
        _ => vec![body.clone()],
    };
    let mut stored: Vec<Envelope> = Vec::with_capacity(raw.len());
    for value in raw {
        let envelope: Envelope = serde_json::from_value(value)
            .map_err(|error| ApiError::invalid_request(format!("invalid envelope: {error}")))?;
        stored.push(core.append(envelope, now_ms)?);
    }
    Ok(Reply::new(200, json!({ "stored": stored })))
}

/// `{"event_id", "envelope"}`, checked.
fn once_item(item: &Value) -> Result<(&str, Envelope), ApiError> {
    let event_id = item
        .get("event_id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_id(id))
        .ok_or_else(|| {
            ApiError::invalid_request("event_id must be 1-128 characters of [A-Za-z0-9_:.-]")
        })?;
    let envelope = item
        .get("envelope")
        .cloned()
        .ok_or_else(|| ApiError::invalid_request("event_id needs an envelope"))?;
    let envelope: Envelope = serde_json::from_value(envelope)
        .map_err(|error| ApiError::invalid_request(format!("invalid envelope: {error}")))?;
    Ok((event_id, envelope))
}
