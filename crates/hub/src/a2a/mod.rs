//! The A2A edge out (M1A-005a, PLAN §1 "Our agents & flows → the world"): any A2A 1.0 client can
//! call the fleet agents an org publishes.
//!
//! An admin publishes an agent (one harness on one machine, in one workspace) and makes A2A
//! keys; a client sends a key as `Authorization: Bearer sma_…` to
//!
//! - `GET /a2a/agents/{id}/.well-known/agent-card.json`: the agent's card;
//! - `POST /a2a/agents/{id}`: JSON-RPC with `A2A-Version: 1.0` (`a2a_edge::server::rpc`).
//!
//! `SendMessage` without a `contextId` makes a thread on the agent's machine with the message as
//! its first prompt; the A2A task is that prompt's task (`task_id`) and the context is the
//! thread (`thread_id`). With only a `contextId`, the message is the thread's next prompt: a new
//! task whose prompt names the one before it in `referenceTaskIds`. Thread and task ids are
//! derived from the key and the `messageId`, so a retried message makes nothing new. `GetTask`
//! projects the task's TurnEvents (`a2a_edge::server::task`).
//!
//! Admin routes: `GET /v1/a2a/keys` (admin), `POST /v1/a2a/keys` (admin, `a2a_key.create`; the
//! key is in the answer once), `DELETE /v1/a2a/keys/{id}` (admin, `a2a_key.revoke`),
//! `GET /v1/a2a/agents` (member), `PUT /v1/a2a/agents/{name}` (admin, `a2a_agent.set`),
//! `DELETE /v1/a2a/agents/{name}` (admin, `a2a_agent.delete`). A2A calls have no person to
//! audit; `a2a_tasks` is their record.
//!
//! Flows published as A2A agents (M5C-012) are `flows.rs`, at `/a2a/flows/{id}`.
//!
//! The edge in (M2-004) is `registry.rs`: the org's registry of agents at `/v1/agents`, with the
//! URL guard and card checks for outside (`byo`) agents.

use std::future::Future;

use a2a_edge::client::registry::UrlPolicy;
use a2a_edge::server::cancel::{self, Cancel};
use a2a_edge::server::card::{self, CardSpec, SkillSpec};
use a2a_edge::server::list::{Cursor, MAX_PAGE_SIZE, Query};
use a2a_edge::server::rpc::{Backend, SendParams, part_text};
use a2a_edge::server::stream::{StreamCall, TaskStream, task_not_found};
use a2a_edge::server::task::project;
use protocol::a2a::rpc::{A2aError, Id, RpcError, codes};
use protocol::a2a::{
    GetTaskRequest, ListPushConfigsRequest, ListPushConfigsResponse, ListTasksRequest,
    ListTasksResponse, PushConfigRequest, SendMessageResponse, Task, TaskIdRequest,
    TaskPushNotificationConfig, TaskState,
};
use protocol::tunnel::{Actor, ActorKind, ContentPart};
use protocol::turn_event::{Envelope, is_valid_id};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::audit::{self, Event};
use crate::auth::policy::OrgPolicy;
use crate::auth::token::{hash_token, hex, new_id};
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::dispatch;
use crate::threads::ApiError;

pub mod flow_steps;
pub mod flows;
pub mod ingest;
pub mod push_in;
pub mod push_out;
pub mod registry;

#[cfg(target_arch = "wasm32")]
pub mod registry_net;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(target_arch = "wasm32")]
pub mod forward;

#[cfg(target_arch = "wasm32")]
pub mod stream;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod registry_tests;

#[cfg(test)]
mod flows_tests;

/// Every A2A key starts with this.
pub const KEY_PREFIX: &str = "sma_";
/// The most keys (revoked ones too) one org keeps.
pub const MAX_KEYS_PER_ORG: i64 = 50;
/// The most agents one org publishes.
pub const MAX_AGENTS_PER_ORG: i64 = 50;
/// The most parts and text one A2A message brings.
const MAX_PARTS: usize = 32;
const MAX_TEXT_BYTES: usize = 32 * 1024;
const MAX_DESCRIPTION: usize = 1024;
const MAX_SKILLS: usize = 16;
/// `last_used_at_ms` is written at most this often per key.
const LAST_USED_EVERY_MS: i64 = 60_000;

/// The Thread DOs, as the A2A edge drives them: the Worker's stubs, a fake in tests.
pub trait Threads {
    /// Creates `thread_id` from a `POST /v1/threads` body (with its first prompt) as `actor`.
    /// A replay of the same `idempotency_key` is not an error.
    fn create(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>>;
    /// Queues a prompt (`POST /v1/threads/{id}/prompts` body) on `thread_id` as `actor`.
    fn prompt(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>>;
    /// The envelopes of `task_id` in `thread_id`'s log.
    fn task_events(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> impl Future<Output = Result<TaskLog, ApiError>>;
    /// What `thread_id` has spent in USD, all its tasks and subagents (M5C-009b,
    /// `GET /internal/threads/{id}/spend`). A thread that does not exist has spent nothing.
    fn spend(&self, thread_id: &str) -> impl Future<Output = Result<f64, ApiError>>;
    /// Cancels `task_id` (`POST /v1/threads/{id}/cancel`) as `actor` (M1A-005c).
    fn cancel(
        &self,
        thread_id: &str,
        task_id: &str,
        actor: &Actor,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>>;
}

/// One task's part of a thread's log.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskLog {
    pub events: Vec<Envelope>,
    /// The task was dropped from the thread's queue before it started: it has no events and
    /// never will, and counts as cancelled.
    pub dropped: bool,
}

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("a2a: {error}"))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::invalid_request(message)
}

fn opt_int(row: &Row, column: &str) -> Option<i64> {
    row.get(column).and_then(Value::as_i64)
}

/// 32 hex digits of `SHA-256` over the parts, one per line.
fn derived(parts: &[&str]) -> String {
    let digest = Sha256::digest(parts.join("\n").as_bytes());
    hex(&digest[..16])
}

// ---- admin routes -------------------------------------------------------------------------

/// The admin route table: role, audit action and target (a key id or an agent name).
pub fn a2a_policy(method: &str, path: &str) -> Option<OrgPolicy> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let make = |role, action, target: Option<&str>| {
        Some(OrgPolicy {
            role,
            action,
            target: target.map(str::to_owned),
        })
    };
    match (method, segments.as_slice()) {
        ("GET", ["v1", "a2a", "keys"]) => make(Role::Admin, None, None),
        ("POST", ["v1", "a2a", "keys"]) => make(Role::Admin, Some("a2a_key.create"), None),
        ("DELETE", ["v1", "a2a", "keys", id]) => {
            make(Role::Admin, Some("a2a_key.revoke"), Some(id))
        }
        ("GET", ["v1", "a2a", "agents"]) => make(Role::Member, None, None),
        ("PUT", ["v1", "a2a", "agents", name]) => {
            make(Role::Admin, Some("a2a_agent.set"), Some(name))
        }
        ("DELETE", ["v1", "a2a", "agents", name]) => {
            make(Role::Admin, Some("a2a_agent.delete"), Some(name))
        }
        // Flows as A2A agents (M5C-012, `flows.rs`).
        ("GET", ["v1", "a2a", "flows"]) => make(Role::Member, None, None),
        ("PUT", ["v1", "a2a", "flows", name]) => {
            make(Role::Admin, Some("a2a_flow.set"), Some(name))
        }
        ("DELETE", ["v1", "a2a", "flows", name]) => {
            make(Role::Admin, Some("a2a_flow.delete"), Some(name))
        }
        // Saved output schemas of flow agent steps (M5C-003b, `flow_steps.rs`).
        ("GET", ["v1", "a2a", "schemas"]) => make(Role::Member, None, None),
        ("PUT", ["v1", "a2a", "schemas", name]) => {
            make(Role::Admin, Some("flow_schema.set"), Some(name))
        }
        ("DELETE", ["v1", "a2a", "schemas", name]) => {
            make(Role::Admin, Some("flow_schema.delete"), Some(name))
        }
        // The registry of agents (M2-004, `registry.rs`).
        ("GET", ["v1", "agents"]) => make(Role::Member, None, None),
        ("POST", ["v1", "agents"]) => make(Role::Admin, Some("agent.create"), None),
        ("DELETE", ["v1", "agents", id]) => make(Role::Admin, Some("agent.delete"), Some(id)),
        ("POST", ["v1", "agents", id, "refresh"]) => {
            make(Role::Admin, Some("agent.refresh"), Some(id))
        }
        // Asking an outside agent into a thread (M2-005, `ingest.rs`).
        ("POST", ["v1", "agents", id, "messages"]) => {
            make(Role::Member, Some("agent.message"), Some(id))
        }
        _ => None,
    }
}

/// Authenticates the caller and checks the route's role (an unknown route is `404`).
pub async fn gate(
    db: &impl Db,
    authorization: Option<&str>,
    dev_fixtures: bool,
    method: &str,
    path: &str,
) -> Result<(Principal, OrgPolicy), ApiError> {
    let principal = authenticate(db, authorization, dev_fixtures).await?;
    let policy = a2a_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated admin route. `origin` is the hub's public origin (for card URLs).
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    path: &str,
    body: &Value,
    origin: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    if registry::is_registry_path(path) || flows::is_flows_path(path) {
        // Served by `registry::handle` and `flows::handle`, which also need the network or
        // the Flow DOs.
        return Err(ApiError::not_found(format!("no route for {method} {path}")));
    }
    if flow_steps::is_schemas_path(path) {
        return flow_steps::schemas(db, caller, method, path, body, now_ms, request_id).await;
    }
    let target = policy.target.as_deref().unwrap_or_default();
    let keys = path.trim_matches('/').starts_with("v1/a2a/keys");
    match (method, keys) {
        ("GET", true) => Ok((200, list_keys(db, caller).await?)),
        ("POST", true) => create_key(db, caller, body, now_ms, request_id).await,
        ("DELETE", true) => Ok((
            200,
            revoke_key(db, caller, target, now_ms, request_id).await?,
        )),
        ("GET", false) => Ok((200, list_agents(db, caller, origin).await?)),
        ("PUT", false) => put_agent(db, caller, target, body, origin, now_ms, request_id).await,
        ("DELETE", false) => Ok((200, delete_agent(db, caller, target, request_id).await?)),
        _ => Err(ApiError::not_found(format!("no route for {method} {path}"))),
    }
}

fn checked_name(name: &str) -> Result<&str, ApiError> {
    if crate::secrets::valid_name(name) {
        Ok(name)
    } else {
        Err(bad(
            "name must be 1-64 of [a-z0-9_.-], starting with a letter or digit",
        ))
    }
}

const KEY_COLUMNS: &str =
    "id, name, prefix, created_by_user_id, created_at_ms, last_used_at_ms, revoked_at_ms";

fn key_view(row: &Row) -> Result<Value, ApiError> {
    Ok(json!({
        "id": text(row, "id").map_err(db_error)?,
        "name": text(row, "name").map_err(db_error)?,
        "prefix": text(row, "prefix").map_err(db_error)?,
        "created_by": opt_text(row, "created_by_user_id").map_err(db_error)?,
        "created_at_ms": int(row, "created_at_ms").map_err(db_error)?,
        "last_used_at_ms": opt_int(row, "last_used_at_ms"),
        "revoked_at_ms": opt_int(row, "revoked_at_ms"),
    }))
}

async fn list_keys(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {KEY_COLUMNS} FROM a2a_keys WHERE org_id = ? ORDER BY created_at_ms, id"
            ),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let keys = rows.iter().map(key_view).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "keys": keys }))
}

async fn create_key(
    db: &impl Db,
    caller: &Principal,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let Some(object) = body.as_object() else {
        return Err(bad("the body is a JSON object"));
    };
    if let Some(field) = object.keys().find(|k| k.as_str() != "name") {
        return Err(bad(format!("unknown field {field}")));
    }
    let name = checked_name(
        object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let count = db
        .query(
            "SELECT COUNT(*) AS n FROM a2a_keys WHERE org_id = ?",
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    if count.first().and_then(|r| opt_int(r, "n")).unwrap_or(0) >= MAX_KEYS_PER_ORG {
        return Err(ApiError::new(
            409,
            "limit_reached",
            format!("an org keeps at most {MAX_KEYS_PER_ORG} A2A keys"),
        ));
    }
    let id = new_id("a2k")?;
    let secret = format!("{KEY_PREFIX}{}{}", &new_id("x")?[2..], &new_id("x")?[2..]);
    let prefix = secret[..KEY_PREFIX.len() + 8].to_owned();
    let inserted = db
        .execute(
            "INSERT OR IGNORE INTO a2a_keys (id, org_id, name, key_hash, prefix, created_by_user_id, \
             created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                id.as_str().into(),
                caller.org_id.as_str().into(),
                name.into(),
                hash_token(&secret).into(),
                prefix.as_str().into(),
                caller.user_id.as_str().into(),
                now_ms.into(),
            ],
        )
        .await
        .map_err(db_error)?;
    if inserted == 0 {
        return Err(ApiError::new(
            409,
            "conflict",
            format!("an A2A key named {name} exists"),
        ));
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "a2a_key.create",
            "a2a_key",
            &id,
            request_id,
            json!({ "name": name, "prefix": prefix }),
        ),
    )
    .await?;
    let rows = db
        .query(
            &format!("SELECT {KEY_COLUMNS} FROM a2a_keys WHERE id = ?"),
            &[id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let view = rows
        .first()
        .map(key_view)
        .transpose()?
        .unwrap_or(Value::Null);
    Ok((201, json!({ "key": view, "secret": secret })))
}

async fn revoke_key(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {KEY_COLUMNS} FROM a2a_keys WHERE id = ? AND org_id = ?"),
            &[id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(format!("no A2A key {id}")));
    };
    if opt_int(row, "revoked_at_ms").is_none() {
        db.execute(
            "UPDATE a2a_keys SET revoked_at_ms = ? WHERE id = ? AND revoked_at_ms IS NULL",
            &[now_ms.into(), id.into()],
        )
        .await
        .map_err(db_error)?;
        audit::record(
            db,
            &Event::by(
                caller,
                "a2a_key.revoke",
                "a2a_key",
                id,
                request_id,
                json!({ "name": text(row, "name").map_err(db_error)? }),
            ),
        )
        .await?;
    }
    let mut view = key_view(row)?;
    view["revoked_at_ms"] = json!(opt_int(row, "revoked_at_ms").unwrap_or(now_ms));
    Ok(json!({ "key": view }))
}

// ---- published agents ---------------------------------------------------------------------

/// One published agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Agent {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub description: String,
    pub machine_id: String,
    pub harness: String,
    pub workspace: Value,
    pub permission_mode: Option<String>,
    pub skills: Vec<SkillSpec>,
}

const AGENT_COLUMNS: &str = "a.id, a.org_id, a.name, a.description, a.machine_id, a.harness, a.workspace_json, \
     a.permission_mode, a.skills_json";

impl Agent {
    fn from_row(row: &Row) -> Result<Self, ApiError> {
        let json_of = |column: &str| -> Result<Value, ApiError> {
            serde_json::from_str(&text(row, column).map_err(db_error)?)
                .map_err(|error| ApiError::internal(format!("a2a: {column}: {error}")))
        };
        let skills = json_of("skills_json")?
            .as_array()
            .map(|list| list.iter().filter_map(skill_of).collect())
            .unwrap_or_default();
        Ok(Self {
            id: text(row, "id").map_err(db_error)?,
            org_id: text(row, "org_id").map_err(db_error)?,
            name: text(row, "name").map_err(db_error)?,
            description: text(row, "description").map_err(db_error)?,
            machine_id: text(row, "machine_id").map_err(db_error)?,
            harness: text(row, "harness").map_err(db_error)?,
            workspace: json_of("workspace_json")?,
            permission_mode: opt_text(row, "permission_mode").map_err(db_error)?,
            skills,
        })
    }

    /// The agent's JSON-RPC endpoint.
    pub fn url(&self, origin: &str) -> String {
        format!("{}/a2a/agents/{}", origin.trim_end_matches('/'), self.id)
    }

    /// The agent's card.
    pub fn card(&self, origin: &str) -> Value {
        let description = if self.description.is_empty() {
            format!("{} on a Laelaps fleet machine.", self.harness)
        } else {
            self.description.clone()
        };
        card::to_json(&card::build(&CardSpec {
            name: self.name.clone(),
            description,
            url: self.url(origin),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            skills: self.skills.clone(),
            provider: None,
            streaming: true,
            push_notifications: true,
        }))
    }

    fn view(&self, origin: &str) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "machine_id": self.machine_id,
            "harness": self.harness,
            "workspace": self.workspace,
            "permission_mode": self.permission_mode,
            "skills": self.skills.iter().map(skill_json).collect::<Vec<_>>(),
            "url": self.url(origin),
            "card_url": format!("{}/.well-known/agent-card.json", self.url(origin)),
        })
    }
}

fn skill_json(skill: &SkillSpec) -> Value {
    json!({
        "id": skill.id,
        "name": skill.name,
        "description": skill.description,
        "tags": skill.tags,
        "examples": skill.examples,
    })
}

fn skill_of(value: &Value) -> Option<SkillSpec> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let list = |key: &str| -> Vec<String> {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    Some(SkillSpec {
        id: text("id")?,
        name: text("name")?,
        description: text("description").unwrap_or_default(),
        tags: list("tags"),
        examples: list("examples"),
    })
}

/// The agent `id`, of any org, if published on a machine that is not revoked.
pub async fn agent_by_id(db: &impl Db, id: &str) -> Result<Option<Agent>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {AGENT_COLUMNS} FROM a2a_agents a JOIN machines m ON m.id = a.machine_id \
                 WHERE a.id = ? AND m.revoked_at IS NULL"
            ),
            &[id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.first().map(Agent::from_row).transpose()
}

async fn list_agents(db: &impl Db, caller: &Principal, origin: &str) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {AGENT_COLUMNS} FROM a2a_agents a WHERE a.org_id = ? ORDER BY a.name"),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let agents = rows
        .iter()
        .map(|row| Agent::from_row(row).map(|agent| agent.view(origin)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "agents": agents }))
}

fn parse_skills(value: Option<&Value>) -> Result<Value, ApiError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(json!([]));
    };
    let list = value.as_array().ok_or_else(|| bad("skills is a list"))?;
    if list.len() > MAX_SKILLS {
        return Err(bad(format!("at most {MAX_SKILLS} skills")));
    }
    let mut out = Vec::new();
    for skill in list {
        let parsed = skill_of(skill)
            .filter(|s| is_valid_id(&s.id) && !s.name.is_empty() && s.name.len() <= 128)
            .ok_or_else(|| bad("a skill needs an id ([A-Za-z0-9_:.-]) and a name"))?;
        if parsed.description.len() > MAX_DESCRIPTION
            || parsed.tags.len() > 16
            || parsed.examples.len() > 16
        {
            return Err(bad("a skill's description, tags or examples are too long"));
        }
        out.push(skill_json(&parsed));
    }
    Ok(Value::Array(out))
}

#[allow(clippy::too_many_arguments)]
async fn put_agent(
    db: &impl Db,
    caller: &Principal,
    name: &str,
    body: &Value,
    origin: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = checked_name(name)?;
    let Some(object) = body.as_object() else {
        return Err(bad("the body is a JSON object"));
    };
    const FIELDS: &[&str] = &[
        "machine_id",
        "harness",
        "workspace",
        "description",
        "permission_mode",
        "skills",
    ];
    if let Some(field) = object.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(bad(format!("unknown field {field}")));
    }
    let machine_id = object
        .get("machine_id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_id(id))
        .ok_or_else(|| bad("machine_id is required"))?;
    let harness = object
        .get("harness")
        .and_then(Value::as_str)
        .filter(|id| is_valid_id(id))
        .ok_or_else(|| bad("harness is required"))?;
    let workspace = object
        .get("workspace")
        .filter(|w| {
            w.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| !p.is_empty())
        })
        .ok_or_else(|| bad("workspace.path is required"))?;
    // A `protocol::tunnel::Workspace`, checked by hand (a serde decode from JSON values put a
    // decoder only this route used into the Worker bundle).
    if !workspace.is_object()
        || ["branch", "spawn"].iter().any(|key| {
            workspace
                .get(*key)
                .is_some_and(|v| !v.is_null() && !v.is_string())
        })
    {
        return Err(bad(
            "workspace is {path, branch?, spawn?} with string values",
        ));
    }
    let description = object
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if description.len() > MAX_DESCRIPTION {
        return Err(bad(format!(
            "description is at most {MAX_DESCRIPTION} bytes"
        )));
    }
    let permission_mode = object.get("permission_mode").and_then(Value::as_str);
    if permission_mode.is_some_and(|mode| !is_valid_id(mode)) {
        return Err(bad("permission_mode is an id"));
    }
    let skills = parse_skills(object.get("skills"))?;

    // The machine is the org's and not revoked; the harness and spawn mode are ones it offers.
    let machines = db
        .query(
            "SELECT capabilities FROM machines WHERE id = ? AND org_id = ? AND revoked_at IS NULL",
            &[machine_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let Some(machine) = machines.first() else {
        return Err(ApiError::not_found(format!("no machine {machine_id}")));
    };
    // Whoever holds one of the org's keys can then run it there, so that is its person's to say.
    crate::machines::owner::guard(db, caller, machine_id).await?;
    let capabilities = opt_text(machine, "capabilities").map_err(db_error)?;
    let offered = crate::fleet::agents(capabilities.as_deref(), None);
    if !offered.is_empty() && !offered.iter().any(|a| a.id == harness) {
        return Err(bad(format!(
            "machine {machine_id} does not offer the harness {harness}"
        )));
    }
    dispatch::check_spawn(&json!({ "workspace": workspace }), capabilities.as_deref())?;

    let existing = db
        .query(
            "SELECT id FROM a2a_agents WHERE org_id = ? AND name = ?",
            &[caller.org_id.as_str().into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    let (id, status) = match existing.first() {
        Some(row) => (text(row, "id").map_err(db_error)?, 200),
        None => {
            let count = db
                .query(
                    "SELECT COUNT(*) AS n FROM a2a_agents WHERE org_id = ?",
                    &[caller.org_id.as_str().into()],
                )
                .await
                .map_err(db_error)?;
            if count.first().and_then(|r| opt_int(r, "n")).unwrap_or(0) >= MAX_AGENTS_PER_ORG {
                return Err(ApiError::new(
                    409,
                    "limit_reached",
                    format!("an org publishes at most {MAX_AGENTS_PER_ORG} A2A agents"),
                ));
            }
            (new_id("aa")?, 201)
        }
    };
    let permission = permission_mode.map_or(Param::Null, Param::from);
    db.execute(
        "INSERT INTO a2a_agents (id, org_id, name, description, machine_id, harness, \
         workspace_json, permission_mode, skills_json, created_by_user_id, created_at_ms, \
         updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (id) DO UPDATE SET description = excluded.description, \
         machine_id = excluded.machine_id, harness = excluded.harness, \
         workspace_json = excluded.workspace_json, permission_mode = excluded.permission_mode, \
         skills_json = excluded.skills_json, updated_at_ms = excluded.updated_at_ms",
        &[
            id.as_str().into(),
            caller.org_id.as_str().into(),
            name.into(),
            description.into(),
            machine_id.into(),
            harness.into(),
            workspace.to_string().into(),
            permission,
            skills.to_string().into(),
            caller.user_id.as_str().into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "a2a_agent.set",
            "a2a_agent",
            &id,
            request_id,
            json!({ "name": name, "machine_id": machine_id, "harness": harness }),
        ),
    )
    .await?;
    let agent = agent_by_id(db, &id)
        .await?
        .ok_or_else(|| ApiError::internal("a2a: the agent was not stored"))?;
    Ok((status, json!({ "agent": agent.view(origin) })))
}

async fn delete_agent(
    db: &impl Db,
    caller: &Principal,
    name: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    let rows = db
        .query(
            "SELECT id FROM a2a_agents WHERE org_id = ? AND name = ?",
            &[caller.org_id.as_str().into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(format!("no A2A agent {name}")));
    };
    let id = text(row, "id").map_err(db_error)?;
    db.execute("DELETE FROM a2a_agents WHERE id = ?", &[id.as_str().into()])
        .await
        .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "a2a_agent.delete",
            "a2a_agent",
            &id,
            request_id,
            json!({ "name": name }),
        ),
    )
    .await?;
    Ok(json!({ "deleted": name }))
}

// ---- A2A callers --------------------------------------------------------------------------

/// The key behind an A2A call.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub id: String,
    pub org_id: String,
    pub name: String,
}

impl Key {
    /// The actor recorded on the threads and prompts this key makes.
    pub fn actor(&self) -> Actor {
        Actor {
            kind: ActorKind::Agent,
            id: self.id.clone(),
            name: Some(format!("A2A key {}", self.name)),
            device_id: None,
        }
    }
}

/// `401` unless `authorization` is `Bearer sma_…` naming a key that is not revoked.
pub async fn authenticate_key(
    db: &impl Db,
    authorization: Option<&str>,
    now_ms: i64,
) -> Result<Key, ApiError> {
    let unauthorized = || ApiError::unauthorized("missing or invalid A2A key");
    let token = authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| {
            token.len() == KEY_PREFIX.len() + 64
                && token.starts_with(KEY_PREFIX)
                && token[KEY_PREFIX.len()..]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
        })
        .ok_or_else(unauthorized)?;
    let rows = db
        .query(
            "SELECT id, org_id, name, last_used_at_ms FROM a2a_keys \
             WHERE key_hash = ? AND revoked_at_ms IS NULL",
            &[hash_token(token).into()],
        )
        .await
        .map_err(db_error)?;
    let row = rows.first().ok_or_else(unauthorized)?;
    let key = Key {
        id: text(row, "id").map_err(db_error)?,
        org_id: text(row, "org_id").map_err(db_error)?,
        name: text(row, "name").map_err(db_error)?,
    };
    if opt_int(row, "last_used_at_ms").is_none_or(|at| now_ms - at >= LAST_USED_EVERY_MS) {
        db.execute(
            "UPDATE a2a_keys SET last_used_at_ms = ? WHERE id = ?",
            &[now_ms.into(), key.id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    }
    Ok(key)
}

/// The agent a key may call: `404` for an unknown agent and for another org's alike.
pub async fn agent_for(db: &impl Db, key: &Key, agent_id: &str) -> Result<Agent, ApiError> {
    match agent_by_id(db, agent_id).await? {
        Some(agent) if agent.org_id == key.org_id => Ok(agent),
        _ => Err(ApiError::not_found(format!("no A2A agent {agent_id}"))),
    }
}

/// One A2A task's row.
struct TaskRow {
    agent_id: String,
    thread_id: String,
    prev_task_id: Option<String>,
}

async fn task_row(db: &impl Db, org_id: &str, task_id: &str) -> Result<Option<TaskRow>, ApiError> {
    let rows = db
        .query(
            "SELECT agent_id, thread_id, prev_task_id FROM a2a_tasks WHERE task_id = ? AND org_id = ?",
            &[task_id.into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.first()
        .map(|row| {
            Ok(TaskRow {
                agent_id: text(row, "agent_id").map_err(db_error)?,
                thread_id: text(row, "thread_id").map_err(db_error)?,
                prev_task_id: opt_text(row, "prev_task_id").map_err(db_error)?,
            })
        })
        .transpose()
}

fn internal(error: ApiError) -> RpcError {
    RpcError::new(codes::INTERNAL_ERROR, error.message)
}

fn invalid_params(message: impl Into<String>) -> RpcError {
    RpcError::new(codes::INVALID_PARAMS, message)
}

/// The JSON-RPC methods of one agent, for one key.
pub struct AgentBackend<'a, D, T> {
    pub db: &'a D,
    pub threads: &'a T,
    pub key: &'a Key,
    pub agent: &'a Agent,
    pub now_ms: i64,
    /// What a push config's URL may be (loopback in dev runs only; M1A-008).
    pub urls: &'a UrlPolicy,
}

impl<D: Db, T: Threads> AgentBackend<'_, D, T> {
    async fn project(
        &self,
        task_id: &str,
        row: &TaskRow,
        history_length: Option<i32>,
    ) -> Result<Task, RpcError> {
        let log = self
            .threads
            .task_events(&row.thread_id, task_id)
            .await
            .map_err(internal)?;
        let refs: Vec<String> = row.prev_task_id.iter().cloned().collect();
        let mut task = project(task_id, &row.thread_id, &log.events, &refs, history_length);
        if log.dropped && !task.status.state.is_terminal() {
            task.status.state = TaskState::Canceled;
        }
        Ok(task)
    }

    /// `task` with its push configs' state in its metadata (M1A-008).
    async fn with_push_states(&self, mut task: Task) -> Result<Task, RpcError> {
        let states = push_out::states(self.db, &task.id)
            .await
            .map_err(internal)?;
        push_out::annotate(&mut task, states);
        Ok(task)
    }

    /// A client's push config, checked (`InvalidParams` when it is not a config).
    fn checked_push(
        &self,
        config: &TaskPushNotificationConfig,
    ) -> Result<a2a_edge::server::push::Checked, RpcError> {
        a2a_edge::server::push::check(config, self.urls)
    }

    async fn save_push(
        &self,
        task_id: &str,
        checked: a2a_edge::server::push::Checked,
    ) -> Result<TaskPushNotificationConfig, RpcError> {
        let owner = push_out::Owner {
            org_id: &self.key.org_id,
            agent_id: &self.agent.id,
            key_id: &self.key.id,
        };
        push_out::upsert(
            self.db,
            task_id,
            owner,
            checked,
            self.urls.allow_loopback,
            self.now_ms,
        )
        .await
        .map_err(rpc_error)
    }

    /// The caller's task of this agent, or `TaskNotFoundError`.
    async fn own_task(&self, task_id: &str) -> Result<TaskRow, RpcError> {
        match task_row(self.db, &self.key.org_id, task_id)
            .await
            .map_err(internal)?
        {
            Some(row) if row.agent_id == self.agent.id => Ok(row),
            _ => Err(RpcError::a2a(
                A2aError::TaskNotFound,
                format!("no task {task_id}"),
            )),
        }
    }

    async fn record(
        &self,
        task_id: &str,
        thread_id: &str,
        prev: Option<&str>,
    ) -> Result<bool, RpcError> {
        let inserted = self
            .db
            .execute(
                "INSERT OR IGNORE INTO a2a_tasks (task_id, org_id, agent_id, thread_id, key_id, \
                 prev_task_id, created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?)",
                &[
                    task_id.into(),
                    self.key.org_id.as_str().into(),
                    self.agent.id.as_str().into(),
                    thread_id.into(),
                    self.key.id.as_str().into(),
                    prev.map_or(Param::Null, Param::from),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(|error| internal(db_error(error)))?;
        Ok(inserted > 0)
    }

    async fn forget(&self, task_id: &str) {
        let _ = self
            .db
            .execute("DELETE FROM a2a_tasks WHERE task_id = ?", &[task_id.into()])
            .await;
    }
}

/// The prompt parts of an A2A message: text only for now (files and data are refused rather
/// than fetched from wherever a caller points).
fn prompt_parts(message: &SendParams) -> Result<Vec<ContentPart>, RpcError> {
    if message.role != "ROLE_USER" {
        return Err(invalid_params("the message must have role ROLE_USER"));
    }
    if message.message_id.is_empty() || message.message_id.len() > 128 {
        return Err(invalid_params("messageId must be 1-128 characters"));
    }
    if message.parts.is_empty() || message.parts.len() > MAX_PARTS {
        return Err(invalid_params(format!("a message has 1-{MAX_PARTS} parts")));
    }
    let mut total = 0;
    let mut parts = Vec::new();
    for part in &message.parts {
        let Some(text) = part_text(part)? else {
            return Err(RpcError::a2a(
                A2aError::ContentTypeNotSupported,
                "this agent takes text parts only",
            ));
        };
        total += text.len();
        parts.push(ContentPart::Text {
            text: text.to_owned(),
        });
    }
    if total == 0 {
        return Err(invalid_params("the message has no text"));
    }
    if total > MAX_TEXT_BYTES {
        return Err(invalid_params(format!(
            "the message's text is at most {MAX_TEXT_BYTES} bytes"
        )));
    }
    Ok(parts)
}

/// A thread title from the first line of the prompt.
fn title_of(parts: &[ContentPart]) -> String {
    let first = parts
        .iter()
        .find_map(|part| match part {
            ContentPart::Text { text } => Some(text.as_str()),
            ContentPart::File { .. } => None,
        })
        .unwrap_or_default();
    let line = first
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("A2A task");
    let mut title: String = line.trim().chars().take(80).collect();
    if title.is_empty() {
        title = "A2A task".to_owned();
    }
    title
}

impl<D: Db, T: Threads> Backend for AgentBackend<'_, D, T> {
    async fn send_message(&mut self, request: SendParams) -> Result<SendMessageResponse, RpcError> {
        let parts = prompt_parts(&request)?;
        let history_length = request.history_length;
        // A push config on the message (M1A-008): checked before anything is made. Without an
        // id it gets one from the message, so a retried message replaces it.
        let push = match &request.push {
            Some(value) => {
                let config: TaskPushNotificationConfig = serde_json::from_value(value.clone())
                    .map_err(|error| {
                        invalid_params(format!("taskPushNotificationConfig: {error}"))
                    })?;
                let mut checked = self.checked_push(&config)?;
                if checked.id.is_none() {
                    checked.id = Some(format!(
                        "ppc_{}",
                        derived(&["a2a-push", &self.key.id, &request.message_id])
                    ));
                }
                Some(checked)
            }
            None => None,
        };
        let message = &request;
        if let Some(task_id) = message.task_id.as_deref() {
            return match task_row(self.db, &self.key.org_id, task_id)
                .await
                .map_err(internal)?
            {
                Some(row) if row.agent_id == self.agent.id => Err(RpcError::a2a(
                    A2aError::UnsupportedOperation,
                    "answering a task that waits for input is not served yet; \
                     send a new message with its contextId",
                )),
                _ => Err(RpcError::a2a(
                    A2aError::TaskNotFound,
                    format!("no task {task_id}"),
                )),
            };
        }
        let task_id = format!(
            "tk_{}",
            derived(&["a2a-task", &self.key.id, &message.message_id])
        );
        let idempotency_key = format!(
            "a2a.{}",
            derived(&["a2a-key", &self.key.id, &message.message_id])
        );
        // A retried message: the task it already made.
        if let Some(row) = task_row(self.db, &self.key.org_id, &task_id)
            .await
            .map_err(internal)?
        {
            if let Some(checked) = push {
                self.save_push(&task_id, checked).await?;
            }
            let task = self.project(&task_id, &row, history_length).await?;
            return Ok(SendMessageResponse::Task(
                self.with_push_states(task).await?,
            ));
        }
        let actor = self.key.actor();
        let prompt = json!({
            "task_id": task_id,
            "message_id": message.message_id,
            "parts": parts,
        });

        let row = if let Some(context) = message.context_id.as_deref() {
            // A follow-up: the next prompt of a context this org's A2A calls made.
            let rows = self
                .db
                .query(
                    "SELECT task_id, agent_id FROM a2a_tasks WHERE thread_id = ? AND org_id = ? \
                     ORDER BY created_at_ms DESC, rowid DESC LIMIT 1",
                    &[context.into(), self.key.org_id.as_str().into()],
                )
                .await
                .map_err(|error| internal(db_error(error)))?;
            let Some(last) = rows.first() else {
                return Err(invalid_params(format!("no context {context}")));
            };
            if text(last, "agent_id").ok().as_deref() != Some(self.agent.id.as_str()) {
                return Err(invalid_params(format!(
                    "context {context} belongs to another agent"
                )));
            }
            let prev = text(last, "task_id").map_err(|error| internal(db_error(error)))?;
            if !self.record(&task_id, context, Some(&prev)).await? {
                return Err(internal(ApiError::internal("a2a: the task is taken")));
            }
            if let Err(error) = self
                .threads
                .prompt(context, &prompt, &actor, &idempotency_key)
                .await
            {
                self.forget(&task_id).await;
                return Err(rpc_error(error));
            }
            TaskRow {
                agent_id: self.agent.id.clone(),
                thread_id: context.to_owned(),
                prev_task_id: Some(prev),
            }
        } else {
            // A new context: a thread on the agent's machine with this message as its prompt.
            let thread_id = format!(
                "th_{}",
                derived(&["a2a-thread", &self.key.id, &message.message_id])
            );
            let capabilities =
                dispatch::machine_capabilities(self.db, &self.agent.machine_id, &self.key.org_id)
                    .await
                    .map_err(internal)?;
            let mut body = Map::new();
            body.insert("machine_id".to_owned(), json!(self.agent.machine_id));
            body.insert("agent".to_owned(), json!(self.agent.harness));
            body.insert("workspace".to_owned(), self.agent.workspace.clone());
            if let Some(mode) = &self.agent.permission_mode {
                body.insert("permission_mode".to_owned(), json!(mode));
            }
            body.insert("title".to_owned(), json!(title_of(&parts)));
            body.insert("prompt".to_owned(), prompt);
            let body = Value::Object(body);
            dispatch::check_spawn(&body, capabilities.as_deref()).map_err(rpc_error)?;
            let mapped = crate::db::queries::claim_thread_host(
                self.db,
                &thread_id,
                &self.key.org_id,
                &self.agent.machine_id,
            )
            .await
            .map_err(|error| internal(db_error(error)))?;
            if !mapped {
                return Err(internal(ApiError::internal(format!(
                    "a2a: thread {thread_id} is taken"
                ))));
            }
            if !self.record(&task_id, &thread_id, None).await? {
                return Err(internal(ApiError::internal("a2a: the task is taken")));
            }
            if let Err(error) = self
                .threads
                .create(&thread_id, &body, &actor, &idempotency_key)
                .await
            {
                self.forget(&task_id).await;
                return Err(rpc_error(error));
            }
            TaskRow {
                agent_id: self.agent.id.clone(),
                thread_id,
                prev_task_id: None,
            }
        };
        if let Some(checked) = push {
            self.save_push(&task_id, checked).await?;
        }
        let task = self.project(&task_id, &row, history_length).await?;
        Ok(SendMessageResponse::Task(
            self.with_push_states(task).await?,
        ))
    }

    async fn get_task(&mut self, request: GetTaskRequest) -> Result<Task, RpcError> {
        if request.history_length.is_some_and(|n| n < 0) {
            return Err(invalid_params("historyLength is at least 0"));
        }
        match task_row(self.db, &self.key.org_id, &request.id)
            .await
            .map_err(internal)?
        {
            Some(row) if row.agent_id == self.agent.id => {
                let task = self
                    .project(&request.id, &row, request.history_length)
                    .await?;
                self.with_push_states(task).await
            }
            _ => Err(RpcError::a2a(
                A2aError::TaskNotFound,
                format!("no task {}", request.id),
            )),
        }
    }

    async fn list_tasks(
        &mut self,
        request: ListTasksRequest,
    ) -> Result<ListTasksResponse, RpcError> {
        let query = Query::new(request)?;
        let scan = if query.counts_rows() {
            query.page_size
        } else {
            MAX_PAGE_SIZE
        };
        let mut sql = String::from(
            "SELECT task_id, thread_id, prev_task_id, created_at_ms FROM a2a_tasks \
             WHERE org_id = ? AND agent_id = ?",
        );
        let mut params: Vec<Param> = vec![
            self.key.org_id.as_str().into(),
            self.agent.id.as_str().into(),
        ];
        if let Some(context) = query.context_id.as_deref() {
            sql.push_str(" AND thread_id = ?");
            params.push(context.into());
        }
        let total = if query.counts_rows() {
            let rows = self
                .db
                .query(
                    &sql.replacen(
                        "task_id, thread_id, prev_task_id, created_at_ms",
                        "COUNT(*) AS n",
                        1,
                    ),
                    &params,
                )
                .await
                .map_err(|error| internal(db_error(error)))?;
            rows.first()
                .and_then(|row| int(row, "n").ok())
                .and_then(|n| i32::try_from(n).ok())
        } else {
            None
        };
        if let Some(after) = &query.after {
            sql.push_str(" AND (created_at_ms < ? OR (created_at_ms = ? AND task_id < ?))");
            params.push(after.created_at_ms.into());
            params.push(after.created_at_ms.into());
            params.push(after.task_id.as_str().into());
        }
        sql.push_str(" ORDER BY created_at_ms DESC, task_id DESC LIMIT ?");
        params.push(i64::try_from(scan + 1).unwrap_or(i64::MAX).into());
        let rows = self
            .db
            .query(&sql, &params)
            .await
            .map_err(|error| internal(db_error(error)))?;
        let mut tasks = Vec::new();
        let mut last: Option<Cursor> = None;
        let mut more = rows.len() > scan;
        for (at, row) in rows.iter().take(scan).enumerate() {
            let task_id = text(row, "task_id").map_err(|e| internal(db_error(e)))?;
            let found = TaskRow {
                agent_id: self.agent.id.clone(),
                thread_id: text(row, "thread_id").map_err(|e| internal(db_error(e)))?,
                prev_task_id: opt_text(row, "prev_task_id").map_err(|e| internal(db_error(e)))?,
            };
            let task = self.project(&task_id, &found, None).await?;
            last = Some(Cursor {
                created_at_ms: int(row, "created_at_ms").map_err(|e| internal(db_error(e)))?,
                task_id,
            });
            if let Some(task) = query.keep(task) {
                tasks.push(task);
                if tasks.len() == query.page_size {
                    more = more || at + 1 < rows.len().min(scan);
                    break;
                }
            }
        }
        Ok(ListTasksResponse {
            tasks,
            next_page_token: match (more, last) {
                (true, Some(cursor)) => cursor.token(),
                _ => String::new(),
            },
            page_size: i32::try_from(query.page_size).ok(),
            total_size: total,
        })
    }

    async fn cancel_task(&mut self, request: TaskIdRequest) -> Result<Task, RpcError> {
        let row = self.own_task(&request.id).await?;
        let task = self.project(&request.id, &row, None).await?;
        if cancel::decide(&request.id, task.status.state)? == Cancel::AlreadyCanceled {
            return Ok(task);
        }
        let key = format!("a2a.{}", derived(&["a2a-cancel", &request.id]));
        self.threads
            .cancel(&row.thread_id, &request.id, &self.key.actor(), &key)
            .await
            .map_err(rpc_error)?;
        let task = self.project(&request.id, &row, None).await?;
        // It may have ended on its own meanwhile.
        cancel::decide(&request.id, task.status.state)?;
        Ok(task)
    }

    async fn create_push_config(
        &mut self,
        request: TaskPushNotificationConfig,
    ) -> Result<TaskPushNotificationConfig, RpcError> {
        let Some(task_id) = request.task_id.clone().filter(|id| !id.is_empty()) else {
            return Err(invalid_params("taskId is required"));
        };
        self.own_task(&task_id).await?;
        let checked = self.checked_push(&request)?;
        self.save_push(&task_id, checked).await
    }

    async fn get_push_config(
        &mut self,
        request: PushConfigRequest,
    ) -> Result<TaskPushNotificationConfig, RpcError> {
        self.own_task(&request.task_id).await?;
        push_out::get(self.db, &request.task_id, &request.id)
            .await
            .map_err(internal)?
            .ok_or_else(|| no_push_config(&request))
    }

    async fn list_push_configs(
        &mut self,
        request: ListPushConfigsRequest,
    ) -> Result<ListPushConfigsResponse, RpcError> {
        self.own_task(&request.task_id).await?;
        // At most `MAX_CONFIGS_PER_TASK`: one page.
        Ok(ListPushConfigsResponse {
            configs: push_out::list(self.db, &request.task_id)
                .await
                .map_err(internal)?,
            next_page_token: String::new(),
        })
    }

    async fn delete_push_config(&mut self, request: PushConfigRequest) -> Result<(), RpcError> {
        self.own_task(&request.task_id).await?;
        if push_out::delete(self.db, &request.task_id, &request.id)
            .await
            .map_err(internal)?
        {
            Ok(())
        } else {
            Err(no_push_config(&request))
        }
    }
}

fn no_push_config(request: &PushConfigRequest) -> RpcError {
    invalid_params(format!(
        "task {} has no push config {}",
        request.task_id, request.id
    ))
}

impl<D: Db, T: Threads> AgentBackend<'_, D, T> {
    /// The task a streaming call reads (M1A-005b), and its thread: for `SendStreamingMessage`
    /// the task the message makes (sent like `SendMessage`, so a retry makes nothing new), for
    /// `SubscribeToTask` the caller's task of this agent. The stream itself is the Thread DO's
    /// `GET /internal/threads/{id}/tasks/{task}/stream` through [`TaskStream`].
    pub async fn stream_target(
        &mut self,
        id: Id,
        call: StreamCall,
    ) -> Result<(String, TaskStream), RpcError> {
        let (task_id, history_length) = match call {
            StreamCall::Send(params) => {
                let history_length = params.history_length;
                match self.send_message(params).await? {
                    SendMessageResponse::Task(task) => (task.id, history_length),
                    SendMessageResponse::Message(_) => {
                        return Err(RpcError::new(codes::INTERNAL_ERROR, "no task to stream"));
                    }
                }
            }
            StreamCall::Subscribe(task_id) => (task_id, None),
        };
        match task_row(self.db, &self.key.org_id, &task_id)
            .await
            .map_err(internal)?
        {
            Some(row) if row.agent_id == self.agent.id => {
                let refs = row.prev_task_id.iter().cloned().collect();
                let stream = TaskStream::new(id, &task_id, &row.thread_id, refs, history_length);
                Ok((row.thread_id, stream))
            }
            _ => Err(task_not_found(&task_id)),
        }
    }
}

/// A hub error as a JSON-RPC error: a refused request is invalid params, the rest internal.
fn rpc_error(error: ApiError) -> RpcError {
    if (400..500).contains(&error.status) {
        invalid_params(error.message)
    } else {
        internal(error)
    }
}
