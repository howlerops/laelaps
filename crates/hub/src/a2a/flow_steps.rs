//! Agent steps of flow runs (M5C-003b), the hub's side. The Flow DO (crates/flows-worker) picks
//! the agent, writes the task and reads the reply with `flow::steps::agent`; it reaches these
//! through its service binding `A2A`, at `POST /internal/flow-agents/{action}`. The A2A Worker
//! has no public URL and the hub never forwards `/internal/...`, so only a binding reaches them.
//!
//! | Action | Body | Answer |
//! | --- | --- | --- |
//! | `candidates` | `{org_id}` | `{candidates: [{id, kind, labels, skills, harnesses, available}]}` |
//! | `schema` | `{org_id, name}` | `{schema}`, or `404` |
//! | `start` | `{org_id, agent_id, prompt, link, correction}` | `{child: {agent_id, kind, thread_id, task_id}}` |
//! | `run` | `{org_id, child}` | the task's status, after the outside agent answered |
//! | `status` | `{org_id, child}` | `{state, text?, error?}` |
//! | `cancel` | `{org_id, child}` | `{}` |
//! | `spend` | `{org_id, thread_ids}` | `{usd, threads}`: what the run's child threads spent (M5C-009b) |
//!
//! - **Candidates.** The org's published agents (kind `local`: a harness on one of its
//!   machines, available while the machine is online) and its outside agents (kind
//!   `outside`, always available; the ask finds out). An agent's labels are its name; its
//!   skills are its skills' ids and tags; a published agent runs its harness.
//! - **The child task.** Its thread and task ids come from the org, the attempt's idempotency
//!   key and the correction number, so a start sent twice (a restart of the DO) makes one
//!   task. A published agent's first task is a new thread on its machine, the prompt its first
//!   message; a correction is the next prompt in that thread, so the harness keeps what it
//!   said. An outside agent's thread is hosted by the agent itself (`thread_hosts.machine_id`
//!   is the agent's id: no runner serves it); `run` asks it there (the ingest, M2-005), and a
//!   correction is another ask in the same thread.
//! - **Status.** Read from the task's events: `succeeded` with the agent's last message once
//!   the run finishes, `input_required` when it waits on an interrupt, `failed` on a
//!   `RunError`, `cancelled` when the task was dropped, else `running`.
//! - **Spend.** The Flow DO's budget (M5C-009b) reads what its run spent: the sum over the
//!   child threads it made, each the whole thread's cumulative cost plus its subagents' (the
//!   Thread DO's `spend`). A thread of another org is refused; one that does not exist yet
//!   counts as nothing.
//! - **Saved schemas.** `GET /v1/a2a/schemas` (member), `PUT /v1/a2a/schemas/{name}`
//!   (`{schema}`, admin, `flow_schema.set`) and `DELETE /v1/a2a/schemas/{name}` (admin,
//!   `flow_schema.delete`) keep the org's named output schemas (D1 `flow_schemas`), which a
//!   step's `output.schema: <name>` uses.

use protocol::tunnel::{Actor, ActorKind, ContentPart};
use protocol::turn_event::{Event, RunOutcome, is_valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Agent, TaskLog, Threads, bad, checked_name, db_error, derived, title_of};
use crate::audit::{self, Event as AuditEvent};
use crate::auth::Principal;
use crate::db::{Db, Param, int, opt_text, text};
use crate::dispatch;
use crate::threads::ApiError;

/// The largest saved schema (bytes of JSON).
pub const MAX_SCHEMA_BYTES: usize = 16 * 1024;
/// The most saved schemas one org keeps.
pub const MAX_SCHEMAS_PER_ORG: i64 = 100;
/// The longest prompt a step sends (bytes).
pub const MAX_PROMPT_BYTES: usize = 32 * 1024;

/// Whether `path` is one of the saved-schema admin routes.
pub fn is_schemas_path(path: &str) -> bool {
    let path = path.trim_matches('/');
    path == "v1/a2a/schemas" || path.starts_with("v1/a2a/schemas/")
}

/// The attempt the child task belongs to (`flow::steps::agent::FlowLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub run_id: String,
    pub step_id: String,
    pub iteration: u32,
    pub attempt: u32,
    pub subagent_run_id: String,
    pub idempotency_key: String,
}

/// `start`'s body.
#[derive(Debug, Clone, Deserialize)]
pub struct StartRequest {
    pub org_id: String,
    pub agent_id: String,
    pub prompt: String,
    pub link: Link,
    /// 0 for the attempt's first task, 1 for its correction.
    #[serde(default)]
    pub correction: u32,
}

/// The child task the hub made for an attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Child {
    pub agent_id: String,
    /// `local` (a published agent) or `outside`.
    pub kind: String,
    pub thread_id: String,
    pub task_id: String,
    /// The message the task was asked with (an outside agent's ask needs it).
    pub message_id: String,
    /// The text it was asked (an outside agent's ask sends it on `run`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// The most child threads one `spend` reads.
pub const MAX_SPEND_THREADS: usize = 500;

/// `spend`'s body: the run's child threads.
#[derive(Debug, Clone, Deserialize)]
pub struct SpendRequest {
    pub org_id: String,
    pub thread_ids: Vec<String>,
}

/// What a flow run's child threads have spent in USD: `{usd, threads}`.
pub async fn spend(
    db: &impl Db,
    threads: &impl Threads,
    request: &SpendRequest,
) -> Result<Value, ApiError> {
    if request.thread_ids.len() > MAX_SPEND_THREADS {
        return Err(bad(format!(
            "at most {MAX_SPEND_THREADS} threads in one spend"
        )));
    }
    let ids: std::collections::BTreeSet<&str> =
        request.thread_ids.iter().map(String::as_str).collect();
    let mut usd = 0.0;
    for thread_id in &ids {
        if !is_valid_id(thread_id) {
            return Err(bad("thread_ids are thread ids"));
        }
        let owner = crate::db::queries::thread_org(db, thread_id)
            .await
            .map_err(db_error)?;
        match owner.as_deref() {
            Some(org) if org == request.org_id => usd += threads.spend(thread_id).await?,
            // Not mapped yet (a start that never reached the hub): nothing spent.
            None => {}
            Some(_) => return Err(ApiError::not_found(format!("no thread {thread_id}"))),
        }
    }
    Ok(json!({ "usd": (usd * 1e6).round() / 1e6, "threads": ids.len() }))
}

/// `run`, `status` and `cancel`'s body.
#[derive(Debug, Clone, Deserialize)]
pub struct ChildRequest {
    pub org_id: String,
    pub child: Child,
}

/// The thread, task and message ids of an attempt's task (`correction` 0) or its correction.
pub fn child_ids(org_id: &str, link: &Link, correction: u32) -> (String, String, String) {
    let n = correction.to_string();
    let thread = derived(&["flow-agent-thread", org_id, &link.idempotency_key]);
    let task = derived(&["flow-agent-task", org_id, &link.idempotency_key, &n]);
    (
        format!("th_{thread}"),
        format!("tk_{task}"),
        format!("msg_{task}"),
    )
}

/// The flow run as the author of the child task's messages.
pub fn run_actor(link: &Link) -> Actor {
    Actor {
        kind: ActorKind::System,
        id: link.run_id.clone(),
        name: Some(format!("flow run {} (step {})", link.run_id, link.step_id)),
        device_id: None,
    }
}

fn skills_of(list: impl IntoIterator<Item = (String, Vec<String>)>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (id, tags) in list {
        for skill in std::iter::once(id).chain(tags) {
            if !skill.is_empty() && !out.contains(&skill) {
                out.push(skill);
            }
        }
    }
    out
}

/// The skills an outside agent's cached card lists (ids and tags).
fn card_skills(card: Option<&Value>) -> Vec<String> {
    let skills = card
        .and_then(|card| card.get("skills"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    skills_of(skills.iter().map(|skill| {
        let id = skill["id"].as_str().unwrap_or_default().to_owned();
        let tags = skill["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .collect();
        (id, tags)
    }))
}

/// The org's agents a step can pick (`flow::steps::agent::Candidate`, with their kind).
pub async fn candidates(db: &impl Db, org_id: &str) -> Result<Vec<Value>, ApiError> {
    let mut out = Vec::new();
    let published = db
        .query(
            &format!(
                "SELECT {}, m.presence AS presence FROM a2a_agents a \
                 JOIN machines m ON m.id = a.machine_id \
                 WHERE a.org_id = ? AND m.revoked_at IS NULL ORDER BY a.id",
                super::AGENT_COLUMNS
            ),
            &[org_id.into()],
        )
        .await
        .map_err(db_error)?;
    for row in &published {
        let agent = Agent::from_row(row)?;
        let online = text(row, "presence").map_err(db_error)? == "online";
        let skills = skills_of(agent.skills.iter().map(|s| (s.id.clone(), s.tags.clone())));
        out.push(json!({
            "id": agent.id,
            "kind": "local",
            "labels": [agent.name],
            "skills": skills,
            "harnesses": [agent.harness],
            "available": online,
        }));
    }
    let outside = db
        .query(
            "SELECT id, name, card_json FROM agents WHERE org_id = ? AND kind = 'byo' ORDER BY id",
            &[org_id.into()],
        )
        .await
        .map_err(db_error)?;
    for row in &outside {
        let card = opt_text(row, "card_json")
            .map_err(db_error)?
            .and_then(|card| serde_json::from_str::<Value>(&card).ok());
        out.push(json!({
            "id": text(row, "id").map_err(db_error)?,
            "kind": "outside",
            "labels": [text(row, "name").map_err(db_error)?],
            "skills": card_skills(card.as_ref()),
            "harnesses": [],
            "available": true,
        }));
    }
    Ok(out)
}

/// A saved output schema of the org.
pub async fn saved_schema(
    db: &impl Db,
    org_id: &str,
    name: &str,
) -> Result<Option<Value>, ApiError> {
    let rows = db
        .query(
            "SELECT schema_json FROM flow_schemas WHERE org_id = ? AND name = ?",
            &[org_id.into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    rows.first()
        .map(|row| {
            let text = text(row, "schema_json").map_err(db_error)?;
            serde_json::from_str(&text)
                .map_err(|error| ApiError::internal(format!("flow schema: {error}")))
        })
        .transpose()
}

/// The agent a step picked: published or outside, of the org.
pub enum Target {
    Local(Box<Agent>),
    Outside { id: String },
}

/// `agent_id` of `org_id`, or `404`.
pub async fn target(db: &impl Db, org_id: &str, agent_id: &str) -> Result<Target, ApiError> {
    if let Some(agent) = super::agent_by_id(db, agent_id).await?
        && agent.org_id == org_id
    {
        return Ok(Target::Local(Box::new(agent)));
    }
    let rows = db
        .query(
            "SELECT id FROM agents WHERE id = ? AND org_id = ? AND kind = 'byo'",
            &[agent_id.into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    if rows.is_empty() {
        return Err(ApiError::not_found(format!("no agent {agent_id}")));
    }
    Ok(Target::Outside {
        id: agent_id.to_owned(),
    })
}

fn checked_start(request: &StartRequest) -> Result<(), ApiError> {
    if request.prompt.trim().is_empty() {
        return Err(bad("prompt is the task's first message"));
    }
    if request.prompt.len() > MAX_PROMPT_BYTES {
        return Err(bad(format!("prompt is at most {MAX_PROMPT_BYTES} bytes")));
    }
    if !is_valid_id(&request.link.run_id) || request.link.idempotency_key.is_empty() {
        return Err(bad("link names the run and the attempt"));
    }
    if request.correction > 1 {
        return Err(bad("an attempt is corrected at most once"));
    }
    Ok(())
}

/// Starts the attempt's task (or its correction) on the picked agent. A start sent again
/// answers the same child and makes nothing new.
pub async fn start(
    db: &impl Db,
    threads: &impl Threads,
    request: &StartRequest,
) -> Result<Child, ApiError> {
    checked_start(request)?;
    let org_id = request.org_id.as_str();
    let (thread_id, task_id, message_id) = child_ids(org_id, &request.link, request.correction);
    let parts = vec![ContentPart::Text {
        text: request.prompt.clone(),
    }];
    match target(db, org_id, &request.agent_id).await? {
        Target::Local(agent) => {
            let actor = run_actor(&request.link);
            let prompt = json!({ "task_id": task_id, "message_id": message_id, "parts": parts });
            let idempotency_key = format!("flow.{}", derived(&["flow-agent-key", &task_id]));
            if request.correction == 0 {
                let capabilities =
                    dispatch::machine_capabilities(db, &agent.machine_id, org_id).await?;
                let mut body = Map::new();
                body.insert("machine_id".to_owned(), json!(agent.machine_id));
                body.insert("agent".to_owned(), json!(agent.harness));
                body.insert("workspace".to_owned(), agent.workspace.clone());
                if let Some(mode) = &agent.permission_mode {
                    body.insert("permission_mode".to_owned(), json!(mode));
                }
                body.insert("title".to_owned(), json!(title_of(&parts)));
                body.insert("prompt".to_owned(), prompt);
                let body = Value::Object(body);
                dispatch::check_spawn(&body, capabilities.as_deref())?;
                claim(db, &thread_id, org_id, &agent.machine_id).await?;
                threads
                    .create(&thread_id, &body, &actor, &idempotency_key)
                    .await?;
            } else {
                threads
                    .prompt(&thread_id, &prompt, &actor, &idempotency_key)
                    .await?;
            }
            Ok(Child {
                agent_id: agent.id,
                kind: "local".to_owned(),
                thread_id,
                task_id,
                message_id,
                prompt: None,
            })
        }
        Target::Outside { id } => {
            // No runner serves this thread: the outside agent hosts it, the ingest writes it.
            claim(db, &thread_id, org_id, &id).await?;
            Ok(Child {
                agent_id: id,
                kind: "outside".to_owned(),
                thread_id,
                task_id,
                message_id,
                prompt: Some(request.prompt.clone()),
            })
        }
    }
}

async fn claim(db: &impl Db, thread_id: &str, org_id: &str, host: &str) -> Result<(), ApiError> {
    let mapped = crate::db::queries::claim_thread_host(db, thread_id, org_id, host)
        .await
        .map_err(db_error)?;
    if mapped {
        Ok(())
    } else {
        Err(ApiError::internal(format!(
            "flow agent: thread {thread_id} is taken"
        )))
    }
}

/// That `child` is a task the hub made for `org_id` (its thread is the org's).
pub async fn check_child(db: &impl Db, org_id: &str, child: &Child) -> Result<(), ApiError> {
    if !is_valid_id(&child.thread_id) || !is_valid_id(&child.task_id) {
        return Err(bad("child names a thread and a task"));
    }
    let owner = crate::db::queries::live_thread_org(db, &child.thread_id)
        .await
        .map_err(db_error)?;
    if owner.as_deref() == Some(org_id) {
        Ok(())
    } else {
        Err(ApiError::not_found(format!(
            "no thread {}",
            child.thread_id
        )))
    }
}

/// Where a child task stands, from its events.
pub fn status(log: &TaskLog) -> Value {
    if log.dropped {
        return json!({ "state": "cancelled" });
    }
    let mut order: Vec<String> = Vec::new();
    let mut texts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut state = "running";
    let mut error = None;
    for envelope in &log.events {
        match &envelope.event {
            Event::TextMessageStart(start) => {
                order.retain(|id| id != &start.message_id);
                order.push(start.message_id.clone());
                texts.entry(start.message_id.clone()).or_default();
            }
            Event::TextMessageContent(chunk) => {
                texts
                    .entry(chunk.message_id.clone())
                    .or_default()
                    .push_str(&chunk.delta);
            }
            Event::RunFinished(finished) => {
                state = match finished.outcome {
                    RunOutcome::Success { .. } => "succeeded",
                    RunOutcome::Interrupt { .. } => "input_required",
                };
            }
            Event::RunStarted(_) => state = "running",
            Event::RunError(failed) => {
                state = "failed";
                error = Some(failed.message.clone());
            }
            _ => {}
        }
    }
    let text = order
        .iter()
        .rev()
        .filter_map(|id| texts.get(id))
        .find(|t| !t.trim().is_empty())
        .cloned();
    let mut out = json!({ "state": state });
    if let Some(text) = text {
        out["text"] = json!(text);
    }
    if let Some(error) = error {
        out["error"] = json!(error);
    }
    out
}

// ---- saved schemas ------------------------------------------------------------------------

/// The saved-schema admin routes.
pub async fn schemas(
    db: &impl Db,
    caller: &Principal,
    method: &str,
    path: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = path
        .trim_matches('/')
        .strip_prefix("v1/a2a/schemas")
        .map(|rest| rest.trim_start_matches('/'))
        .filter(|rest| !rest.is_empty());
    match (method, name) {
        ("GET", None) => {
            let rows = db
                .query(
                    "SELECT name, schema_json, updated_at_ms FROM flow_schemas WHERE org_id = ? \
                     ORDER BY name",
                    &[caller.org_id.as_str().into()],
                )
                .await
                .map_err(db_error)?;
            let mut list = Vec::new();
            for row in &rows {
                let schema: Value =
                    serde_json::from_str(&text(row, "schema_json").map_err(db_error)?)
                        .unwrap_or(Value::Null);
                list.push(json!({
                    "name": text(row, "name").map_err(db_error)?,
                    "schema": schema,
                    "updated_at_ms": super::opt_int(row, "updated_at_ms"),
                }));
            }
            Ok((200, json!({ "schemas": list })))
        }
        ("PUT", Some(name)) => {
            let name = checked_name(name)?;
            let schema = body
                .get("schema")
                .filter(|s| s.is_object())
                .ok_or_else(|| bad("schema is a JSON Schema object"))?;
            let text = schema.to_string();
            if text.len() > MAX_SCHEMA_BYTES {
                return Err(bad(format!("schema is at most {MAX_SCHEMA_BYTES} bytes")));
            }
            let count = db
                .query(
                    "SELECT COUNT(*) AS n FROM flow_schemas WHERE org_id = ? AND name != ?",
                    &[caller.org_id.as_str().into(), name.into()],
                )
                .await
                .map_err(db_error)?;
            let n = count
                .first()
                .and_then(|row| int(row, "n").ok())
                .unwrap_or(0);
            if n >= MAX_SCHEMAS_PER_ORG {
                return Err(ApiError::new(
                    409,
                    "too_many",
                    format!("an org keeps at most {MAX_SCHEMAS_PER_ORG} schemas"),
                ));
            }
            db.execute(
                "INSERT INTO flow_schemas (org_id, name, schema_json, updated_at_ms) \
                 VALUES (?, ?, ?, ?) ON CONFLICT (org_id, name) DO UPDATE SET \
                 schema_json = excluded.schema_json, updated_at_ms = excluded.updated_at_ms",
                &[
                    caller.org_id.as_str().into(),
                    name.into(),
                    text.as_str().into(),
                    Param::Int(now_ms),
                ],
            )
            .await
            .map_err(db_error)?;
            audit::record(
                db,
                &AuditEvent::by(
                    caller,
                    "flow_schema.set",
                    "flow_schema",
                    name,
                    request_id,
                    json!({ "bytes": text.len() }),
                ),
            )
            .await?;
            Ok((200, json!({ "schema": { "name": name, "schema": schema } })))
        }
        ("DELETE", Some(name)) => {
            let name = checked_name(name)?;
            let removed = db
                .execute(
                    "DELETE FROM flow_schemas WHERE org_id = ? AND name = ?",
                    &[caller.org_id.as_str().into(), name.into()],
                )
                .await
                .map_err(db_error)?;
            if removed == 0 {
                return Err(ApiError::not_found(format!("no schema {name}")));
            }
            audit::record(
                db,
                &AuditEvent::by(
                    caller,
                    "flow_schema.delete",
                    "flow_schema",
                    name,
                    request_id,
                    json!({}),
                ),
            )
            .await?;
            Ok((200, json!({ "deleted": name })))
        }
        _ => Err(ApiError::not_found(format!("no route for {method} {path}"))),
    }
}

#[cfg(test)]
mod tests {
    use protocol::turn_event::{
        AssistantRole, Envelope, RunError, RunErrorReason, RunFinished, RunReason, RunStarted,
        TextMessageContent, TextMessageStart,
    };

    use super::*;

    fn link(key: &str) -> Link {
        Link {
            run_id: "fr_1".into(),
            step_id: "review".into(),
            iteration: 0,
            attempt: 1,
            subagent_run_id: format!("sub_{key}"),
            idempotency_key: key.into(),
        }
    }

    fn env(event: impl Into<Event>) -> Envelope {
        Envelope::new(
            "th_1",
            Some("tk_1".into()),
            None,
            "2026-12-16T00:00:00.000Z",
            event,
        )
    }

    #[test]
    fn a_child_has_one_thread_and_a_task_per_correction() {
        let (t0, k0, m0) = child_ids("org_1", &link("fr_1:review:0:1"), 0);
        let (t1, k1, _) = child_ids("org_1", &link("fr_1:review:0:1"), 1);
        assert_eq!(t0, t1);
        assert_ne!(k0, k1);
        assert!(t0.starts_with("th_") && k0.starts_with("tk_") && m0.starts_with("msg_"));
        assert!(is_valid_id(&t0) && is_valid_id(&k0) && is_valid_id(&m0));
        let (other, _, _) = child_ids("org_2", &link("fr_1:review:0:1"), 0);
        assert_ne!(t0, other, "another org's run never shares a thread");
        assert_eq!(child_ids("org_1", &link("fr_1:review:0:1"), 0).0, t0);
    }

    #[test]
    fn the_status_is_read_from_the_task_events() {
        let start = |id: &str| {
            env(TextMessageStart {
                message_id: id.into(),
                role: AssistantRole::default(),
            })
        };
        let chunk = |id: &str, delta: &str| {
            env(TextMessageContent {
                message_id: id.into(),
                delta: delta.into(),
            })
        };
        let mut log = TaskLog::default();
        assert_eq!(status(&log), json!({ "state": "running" }));
        log.events.push(env(RunStarted {
            reason: RunReason::Prompt,
            parent_run_id: None,
            agent_id: None,
            machine_id: None,
        }));
        log.events.push(start("m1"));
        log.events.push(chunk("m1", "Looking."));
        log.events.push(start("m2"));
        log.events.push(chunk("m2", "{\"ok\":"));
        log.events.push(chunk("m2", " true}"));
        assert_eq!(status(&log)["state"], "running");
        log.events.push(env(RunFinished {
            outcome: RunOutcome::Success { stop_reason: None },
        }));
        assert_eq!(
            status(&log),
            json!({ "state": "succeeded", "text": "{\"ok\": true}" })
        );
        log.events.push(env(RunError {
            reason: RunErrorReason::Error,
            code: None,
            message: "boom".into(),
        }));
        assert_eq!(status(&log)["state"], "failed");
        assert_eq!(status(&log)["error"], "boom");
        log.dropped = true;
        assert_eq!(status(&log), json!({ "state": "cancelled" }));
    }

    #[test]
    fn skills_are_ids_and_tags_once_each() {
        let card = json!({ "skills": [
            { "id": "review", "tags": ["code", "review"] },
            { "id": "notes", "tags": [] },
        ]});
        assert_eq!(card_skills(Some(&card)), ["review", "code", "notes"]);
        assert!(card_skills(None).is_empty());
    }

    #[test]
    fn the_schema_routes_are_named() {
        assert!(is_schemas_path("/v1/a2a/schemas"));
        assert!(is_schemas_path("/v1/a2a/schemas/verdict"));
        assert!(!is_schemas_path("/v1/a2a/schemasx"));
    }
}
