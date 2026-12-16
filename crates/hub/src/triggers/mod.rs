//! Flow triggers (M5C-013, PLAN §4.9): what starts a flow run besides a person typing.
//!
//! A trigger belongs to an org and has a unique name, a flow file (YAML), input templates and a
//! kind:
//!
//! - `manual`: `POST /v1/triggers/{name}/run` (member) starts it.
//! - `github`: a repository webhook at `POST /v1/hooks/github/{trigger_id}`, signed with a
//!   secret the hub generates and shows once ([`github`] matches the events).
//! - `schedule`: a five-field UTC cron ([`cron`]); the Worker's Cron Trigger sweeps due
//!   schedules every five minutes ([`sweep`]), adds a stable jitter, and by default skips a time
//!   while the last run is still going (`overlap: "skip"`; `"allow"` starts anyway). A missed
//!   window is not caught up: the next time is counted from now.
//!
//! Routes: `GET /v1/triggers` (member), `PUT /v1/triggers/{name}` (admin, audit
//! `flow_trigger.set`), `DELETE /v1/triggers/{name}` (admin, `flow_trigger.delete`),
//! `POST /v1/triggers/{name}/run` (member, `flow_trigger.run`).
//!
//! Each fire is a `flow_trigger_fires` row keyed by the delivery id or schedule time, so a
//! redelivered webhook or a repeated sweep starts nothing new. Runs started by GitHub or a
//! schedule have no person to audit; their fire rows are the record. Input templates are JSON
//! whose strings may hold `{{event.number}}`-style paths over `{event, trigger, fired_at_ms}`:
//! a string that is one template keeps the value's JSON type (`null` when missing); text around
//! a template makes it text (`""` when missing).

use std::future::Future;

use serde_json::{Map, Value, json};

use crate::audit::{self, Event};
use crate::auth::policy::OrgPolicy;
use crate::auth::token::new_id;
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::secrets::envelope::{Keyring, Sealed, open, rewrap, seal};
use crate::threads::ApiError;

pub mod cron;
pub mod github;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

/// The trigger kinds.
pub const KINDS: &[&str] = &["manual", "github", "schedule"];
/// The most triggers one org keeps.
pub const MAX_TRIGGERS_PER_ORG: i64 = 100;
/// The largest flow file a trigger stores.
pub const MAX_FLOW_BYTES: usize = 64 * 1024;
const MAX_INPUTS_BYTES: usize = 16 * 1024;
/// How many due schedules one sweep starts.
pub const SWEEP_BATCH: i64 = 50;
/// How long fire rows are kept (GitHub redelivers within days).
pub const FIRE_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The cron expression of the Worker's schedule sweep (wrangler.toml `[triggers]`).
pub const SWEEP_CRON: &str = "*/5 * * * *";

/// What starts and reads flow runs: the Flow Durable Object on the Worker, a fake in tests.
pub trait FlowRuns {
    /// Starts run `run_id` of `flow` (YAML) with `inputs`, for `org_id` (whose agents its agent
    /// steps ask, M5C-003b). A flow the engine refuses is `400`.
    fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &Value,
    ) -> impl Future<Output = Result<(), ApiError>>;
    /// Whether run `run_id` is still running or paused at a gate.
    fn is_active(&self, run_id: &str) -> impl Future<Output = Result<bool, ApiError>>;
}

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("flow triggers: {error}"))
}

fn opt_int(row: &Row, column: &str) -> Option<i64> {
    row.get(column).and_then(Value::as_i64)
}

/// The route table: role, audit action and target (the trigger's name).
pub fn trigger_policy(method: &str, path: &str) -> Option<OrgPolicy> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let make = |role, action, target: Option<&str>| {
        Some(OrgPolicy {
            role,
            action,
            target: target.map(str::to_owned),
        })
    };
    match (method, segments.as_slice()) {
        ("GET", ["v1", "triggers"]) => make(Role::Member, None, None),
        ("PUT", ["v1", "triggers", name]) => {
            make(Role::Admin, Some("flow_trigger.set"), Some(name))
        }
        ("DELETE", ["v1", "triggers", name]) => {
            make(Role::Admin, Some("flow_trigger.delete"), Some(name))
        }
        ("POST", ["v1", "triggers", name, "run"]) => {
            make(Role::Member, Some("flow_trigger.run"), Some(name))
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
    let policy = trigger_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated route. `keys` is `None` when no master key is configured; only a GitHub
/// trigger's secret needs it.
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    keys: Option<&Keyring>,
    runs: &impl FlowRuns,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = policy.target.as_deref().unwrap_or_default();
    match (method, policy.action) {
        ("GET", None) => Ok((200, list(db, caller).await?)),
        ("PUT", Some(_)) => put(db, keys, caller, name, body, now_ms, request_id).await,
        ("DELETE", Some(_)) => Ok((200, delete(db, caller, name, request_id).await?)),
        ("POST", Some(_)) => run_manual(db, runs, caller, name, body, now_ms, request_id).await,
        _ => Err(ApiError::not_found(format!("no route for {method}"))),
    }
}

/// The associated data of a trigger's sealed webhook secret.
pub fn trigger_aad(org_id: &str, trigger_id: &str, version: i64) -> Vec<u8> {
    format!("sm-flow-trigger/v1\0{org_id}\0{trigger_id}\0{version}").into_bytes()
}

/// The path GitHub posts a trigger's deliveries to.
pub fn webhook_path(trigger_id: &str) -> String {
    format!("/v1/hooks/github/{trigger_id}")
}

const COLUMNS: &str = "id, org_id, name, kind, flow, inputs_json, config_json, enabled, \
    next_at_ms, next_due_ms, last_run_id, last_fired_at_ms, secret_version, key_id, \
    wrapped_key, ciphertext, created_at_ms, updated_at_ms";

/// One stored trigger.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub kind: String,
    pub flow: String,
    pub inputs: Value,
    pub config: Value,
    pub enabled: bool,
    pub next_at_ms: Option<i64>,
    pub next_due_ms: Option<i64>,
    pub last_run_id: Option<String>,
    pub last_fired_at_ms: Option<i64>,
    pub secret_version: i64,
    pub sealed: Option<Sealed>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

fn json_column(row: &Row, column: &str) -> Result<Value, ApiError> {
    serde_json::from_str(&text(row, column).map_err(db_error)?)
        .map_err(|error| ApiError::internal(format!("flow triggers: {column}: {error}")))
}

impl Trigger {
    fn from_row(row: &Row) -> Result<Self, ApiError> {
        let sealed = match opt_text(row, "ciphertext").map_err(db_error)? {
            Some(ciphertext) => Some(Sealed {
                key_id: text(row, "key_id").map_err(db_error)?,
                wrapped_key: text(row, "wrapped_key").map_err(db_error)?,
                ciphertext,
            }),
            None => None,
        };
        Ok(Self {
            id: text(row, "id").map_err(db_error)?,
            org_id: text(row, "org_id").map_err(db_error)?,
            name: text(row, "name").map_err(db_error)?,
            kind: text(row, "kind").map_err(db_error)?,
            flow: text(row, "flow").map_err(db_error)?,
            inputs: json_column(row, "inputs_json")?,
            config: json_column(row, "config_json")?,
            enabled: int(row, "enabled").map_err(db_error)? != 0,
            next_at_ms: opt_int(row, "next_at_ms"),
            next_due_ms: opt_int(row, "next_due_ms"),
            last_run_id: opt_text(row, "last_run_id").map_err(db_error)?,
            last_fired_at_ms: opt_int(row, "last_fired_at_ms"),
            secret_version: int(row, "secret_version").map_err(db_error)?,
            sealed,
            created_at_ms: int(row, "created_at_ms").map_err(db_error)?,
            updated_at_ms: int(row, "updated_at_ms").map_err(db_error)?,
        })
    }

    /// The trigger as the API shows it: never the secret.
    pub fn view(&self) -> Value {
        let mut view = json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind,
            "flow": self.flow,
            "inputs": self.inputs,
            "enabled": self.enabled,
            "last_run_id": self.last_run_id,
            "last_fired_at_ms": self.last_fired_at_ms,
            "created_at_ms": self.created_at_ms,
            "updated_at_ms": self.updated_at_ms,
        });
        match self.kind.as_str() {
            "github" => {
                view["github"] = self.config.clone();
                view["webhook_path"] = json!(webhook_path(&self.id));
            }
            "schedule" => {
                view["schedule"] = self.config.clone();
                view["next_at_ms"] = json!(self.next_at_ms);
                view["next_due_ms"] = json!(self.next_due_ms);
            }
            _ => {}
        }
        view
    }

    fn webhook_secret(&self, keys: &Keyring) -> Result<Vec<u8>, ApiError> {
        let sealed = self
            .sealed
            .as_ref()
            .ok_or_else(|| ApiError::internal("flow triggers: a GitHub trigger has no secret"))?;
        open(
            keys,
            &trigger_aad(&self.org_id, &self.id, self.secret_version),
            sealed,
        )
        .map_err(|error| ApiError::internal(format!("flow triggers: {error}")))
    }
}

async fn load(db: &impl Db, org_id: &str, name: &str) -> Result<Option<Trigger>, ApiError> {
    db.query(
        &format!("SELECT {COLUMNS} FROM flow_triggers WHERE org_id = ? AND name = ?"),
        &[org_id.into(), name.into()],
    )
    .await
    .map_err(db_error)?
    .first()
    .map(Trigger::from_row)
    .transpose()
}

/// A trigger by id (the webhook route has no org until the trigger is found).
pub async fn load_by_id(db: &impl Db, id: &str) -> Result<Option<Trigger>, ApiError> {
    db.query(
        &format!("SELECT {COLUMNS} FROM flow_triggers WHERE id = ?"),
        &[id.into()],
    )
    .await
    .map_err(db_error)?
    .first()
    .map(Trigger::from_row)
    .transpose()
}

async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM flow_triggers WHERE org_id = ? ORDER BY name"),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let triggers = rows
        .iter()
        .map(|row| Trigger::from_row(row).map(|trigger| trigger.view()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "triggers": triggers }))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::invalid_request(message)
}

fn checked_name(name: &str) -> Result<&str, ApiError> {
    if crate::secrets::valid_name(name) {
        Ok(name)
    } else {
        Err(ApiError::invalid_request(
            "name must be 1-64 of [a-z0-9_.-], starting with a letter or digit",
        ))
    }
}

fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let ok = |part: Option<&str>| {
        part.is_some_and(|part| {
            (1..=100).contains(&part.len())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
    };
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// A checked PUT body.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub kind: String,
    pub flow: String,
    pub inputs: Value,
    pub enabled: bool,
    pub config: Value,
    /// A schedule's parsed cron.
    pub cron: Option<cron::Cron>,
    pub rotate_secret: bool,
}

/// Checks a PUT body: `{kind, flow, inputs?, enabled?, github?: {repo, on, label?},
/// schedule?: {cron, jitter?, overlap?}, rotate_secret?}`.
pub fn parse_spec(body: &Value) -> Result<Spec, ApiError> {
    let object = body
        .as_object()
        .ok_or_else(|| bad("the body must be a JSON object"))?;
    for key in object.keys() {
        if ![
            "kind",
            "flow",
            "inputs",
            "enabled",
            "github",
            "schedule",
            "rotate_secret",
        ]
        .contains(&key.as_str())
        {
            return Err(bad(format!("unknown field {key:?}")));
        }
    }
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| KINDS.contains(kind))
        .ok_or_else(|| bad("kind must be manual, github or schedule"))?
        .to_owned();
    let flow = object
        .get("flow")
        .and_then(Value::as_str)
        .filter(|flow| !flow.trim().is_empty())
        .ok_or_else(|| bad("flow must be the flow file (YAML)"))?;
    if flow.len() > MAX_FLOW_BYTES {
        return Err(bad(format!("flow is over {MAX_FLOW_BYTES} bytes")));
    }
    let inputs = match object.get("inputs") {
        None | Some(Value::Null) => json!({}),
        Some(inputs @ Value::Object(_)) => inputs.clone(),
        Some(_) => return Err(bad("inputs must be an object of input templates")),
    };
    if inputs.to_string().len() > MAX_INPUTS_BYTES {
        return Err(bad(format!("inputs are over {MAX_INPUTS_BYTES} bytes")));
    }
    let flag = |key: &str, default: bool| match object.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(bad(format!("{key} must be true or false"))),
    };
    let enabled = flag("enabled", true)?;
    let rotate_secret = flag("rotate_secret", false)?;
    for (other, owner) in [("github", "github"), ("schedule", "schedule")] {
        if kind != owner && object.get(other).is_some_and(|v| !v.is_null()) {
            return Err(bad(format!("{other} only goes with kind {owner}")));
        }
    }
    if rotate_secret && kind != "github" {
        return Err(bad("rotate_secret only goes with kind github"));
    }
    let (config, cron) = match kind.as_str() {
        "github" => (github_config(object.get("github"))?, None),
        "schedule" => {
            let (config, cron) = schedule_config(object.get("schedule"))?;
            (config, Some(cron))
        }
        _ => (json!({}), None),
    };
    Ok(Spec {
        kind,
        flow: flow.to_owned(),
        inputs,
        enabled,
        config,
        cron,
        rotate_secret,
    })
}

fn github_config(value: Option<&Value>) -> Result<Value, ApiError> {
    let object = value
        .and_then(Value::as_object)
        .ok_or_else(|| bad("a github trigger needs github: {repo, on}"))?;
    for key in object.keys() {
        if !["repo", "on", "label"].contains(&key.as_str()) {
            return Err(bad(format!("unknown github field {key:?}")));
        }
    }
    let repo = object
        .get("repo")
        .and_then(Value::as_str)
        .filter(|repo| valid_repo(repo))
        .ok_or_else(|| bad("github.repo must be owner/name"))?;
    let on = object
        .get("on")
        .and_then(Value::as_array)
        .filter(|on| !on.is_empty())
        .ok_or_else(|| bad("github.on must list issue_labelled, pr_comment or ci_failed"))?;
    let mut events = Vec::new();
    for event in on {
        let event = event
            .as_str()
            .filter(|event| github::EVENTS.contains(event))
            .ok_or_else(|| {
                bad(format!(
                    "github.on: {event} is not an event a trigger knows"
                ))
            })?;
        if !events.contains(&event) {
            events.push(event);
        }
    }
    let label = match object.get("label") {
        None | Some(Value::Null) => None,
        Some(Value::String(label)) if (1..=100).contains(&label.len()) => Some(label.as_str()),
        Some(_) => return Err(bad("github.label must be a label name")),
    };
    if label.is_some() && !events.contains(&"issue_labelled") {
        return Err(bad("github.label only goes with issue_labelled"));
    }
    Ok(json!({ "repo": repo, "on": events, "label": label }))
}

fn schedule_config(value: Option<&Value>) -> Result<(Value, cron::Cron), ApiError> {
    let object = value
        .and_then(Value::as_object)
        .ok_or_else(|| bad("a schedule trigger needs schedule: {cron}"))?;
    for key in object.keys() {
        if !["cron", "jitter", "overlap"].contains(&key.as_str()) {
            return Err(bad(format!("unknown schedule field {key:?}")));
        }
    }
    let text = object
        .get("cron")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("schedule.cron must be a five-field cron expression (UTC)"))?;
    let parsed = cron::Cron::parse(text).map_err(|why| bad(format!("schedule.cron: {why}")))?;
    let jitter = match object.get("jitter") {
        None | Some(Value::Null) => 0,
        Some(value) => value
            .as_u64()
            .filter(|secs| *secs <= cron::MAX_JITTER_SECS)
            .ok_or_else(|| bad("schedule.jitter must be 0 to 3600 seconds"))?,
    };
    let overlap = match object.get("overlap") {
        None | Some(Value::Null) => "skip",
        Some(Value::String(policy)) if policy == "skip" || policy == "allow" => policy.as_str(),
        Some(_) => return Err(bad("schedule.overlap must be skip or allow")),
    };
    Ok((
        json!({ "cron": text.split_whitespace().collect::<Vec<_>>().join(" "),
                "jitter": jitter, "overlap": overlap }),
        parsed,
    ))
}

/// A schedule's next cron time after `after_ms` and the time it is due (with its jitter).
pub fn next_times(trigger_id: &str, config: &Value, after_ms: i64) -> Option<(i64, i64)> {
    let parsed = cron::Cron::parse(config.get("cron")?.as_str()?).ok()?;
    let at = parsed.next_after(after_ms)?;
    let jitter = config.get("jitter").and_then(Value::as_u64).unwrap_or(0);
    Some((at, at + cron::jitter_ms(trigger_id, at, jitter)))
}

/// A fresh webhook secret: `whsec_` and 256 random bits as hex.
fn new_webhook_secret() -> Result<String, ApiError> {
    let a = new_id("x")?;
    let b = new_id("x")?;
    Ok(format!("whsec_{}{}", &a[2..], &b[2..]))
}

fn need_keys(keys: Option<&Keyring>) -> Result<&Keyring, ApiError> {
    keys.ok_or_else(|| {
        ApiError::new(
            503,
            "not_configured",
            "MASTER_KEY is not set, so the hub cannot keep a webhook secret; see docs/ops/secrets.md",
        )
    })
}

/// `PUT /v1/triggers/{name}`: create or replace. `201` when new. A GitHub trigger's answer
/// carries `webhook_secret` when it was created or `rotate_secret` was set: the only time the
/// hub shows it.
async fn put(
    db: &impl Db,
    keys: Option<&Keyring>,
    caller: &Principal,
    name: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = checked_name(name)?;
    let spec = parse_spec(body)?;
    let existing = load(db, &caller.org_id, name).await?;
    if let Some(existing) = &existing
        && existing.kind != spec.kind
    {
        return Err(ApiError::new(
            409,
            "conflict",
            format!(
                "trigger {name} is a {} trigger; delete it to make a {} one",
                existing.kind, spec.kind
            ),
        ));
    }
    if existing.is_none() {
        let count = db
            .query(
                "SELECT COUNT(*) AS n FROM flow_triggers WHERE org_id = ?",
                &[caller.org_id.as_str().into()],
            )
            .await
            .map_err(db_error)?
            .first()
            .map(|row| int(row, "n"))
            .transpose()
            .map_err(db_error)?
            .unwrap_or(0);
        if count >= MAX_TRIGGERS_PER_ORG {
            return Err(ApiError::new(
                409,
                "limit_reached",
                format!("an org keeps at most {MAX_TRIGGERS_PER_ORG} triggers"),
            ));
        }
    }
    let id = match &existing {
        Some(existing) => existing.id.clone(),
        None => new_id("trg")?,
    };
    // A new GitHub trigger, or a rotation, gets a new secret.
    let mut secret = None;
    let mut version = existing.as_ref().map_or(0, |t| t.secret_version);
    let mut sealed = existing.as_ref().and_then(|t| t.sealed.clone());
    if spec.kind == "github" && (existing.is_none() || spec.rotate_secret) {
        let keys = need_keys(keys)?;
        let value = new_webhook_secret()?;
        version += 1;
        sealed = Some(
            seal(
                keys,
                &trigger_aad(&caller.org_id, &id, version),
                value.as_bytes(),
            )
            .map_err(|error| ApiError::internal(format!("flow triggers: {error}")))?,
        );
        secret = Some(value);
    }
    let (next_at, next_due) = match &spec.cron {
        Some(parsed) => {
            let at = parsed.next_after(now_ms).ok_or_else(|| {
                ApiError::invalid_request("schedule.cron never matches a real date")
            })?;
            let jitter = spec.config["jitter"].as_u64().unwrap_or(0);
            (Some(at), Some(at + cron::jitter_ms(&id, at, jitter)))
        }
        None => (None, None),
    };
    let opt = |value: Option<i64>| value.map_or(Param::Null, Param::Int);
    let sealed_params = |sealed: &Option<Sealed>| match sealed {
        Some(sealed) => [
            Param::from(sealed.key_id.as_str()),
            sealed.wrapped_key.as_str().into(),
            sealed.ciphertext.as_str().into(),
        ],
        None => [Param::Null, Param::Null, Param::Null],
    };
    let [key_id, wrapped_key, ciphertext] = sealed_params(&sealed);
    if existing.is_some() {
        db.execute(
            "UPDATE flow_triggers SET flow = ?, inputs_json = ?, config_json = ?, enabled = ?, \
             next_at_ms = ?, next_due_ms = ?, secret_version = ?, key_id = ?, wrapped_key = ?, \
             ciphertext = ?, updated_at_ms = ? WHERE id = ?",
            &[
                spec.flow.as_str().into(),
                spec.inputs.to_string().into(),
                spec.config.to_string().into(),
                spec.enabled.into(),
                opt(next_at),
                opt(next_due),
                Param::Int(version),
                key_id,
                wrapped_key,
                ciphertext,
                Param::Int(now_ms),
                id.as_str().into(),
            ],
        )
        .await
        .map_err(db_error)?;
    } else {
        db.execute(
            "INSERT INTO flow_triggers (id, org_id, name, kind, flow, inputs_json, config_json, \
             enabled, next_at_ms, next_due_ms, secret_version, key_id, wrapped_key, ciphertext, \
             created_by_user_id, created_at_ms, updated_at_ms) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                id.as_str().into(),
                caller.org_id.as_str().into(),
                name.into(),
                spec.kind.as_str().into(),
                spec.flow.as_str().into(),
                spec.inputs.to_string().into(),
                spec.config.to_string().into(),
                spec.enabled.into(),
                opt(next_at),
                opt(next_due),
                Param::Int(version),
                key_id,
                wrapped_key,
                ciphertext,
                caller.user_id.as_str().into(),
                Param::Int(now_ms),
                Param::Int(now_ms),
            ],
        )
        .await
        .map_err(db_error)?;
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "flow_trigger.set",
            "flow_trigger",
            &id,
            request_id,
            json!({
                "name": name,
                "kind": spec.kind,
                "enabled": spec.enabled,
                "created": existing.is_none(),
                "secret_rotated": secret.is_some() && existing.is_some(),
            }),
        ),
    )
    .await?;
    let trigger = load(db, &caller.org_id, name)
        .await?
        .ok_or_else(|| ApiError::internal("flow triggers: the saved trigger is gone"))?;
    let mut answer = json!({ "trigger": trigger.view() });
    if let Some(secret) = secret {
        answer["webhook_secret"] = json!(secret);
    }
    Ok((if existing.is_none() { 201 } else { 200 }, answer))
}

async fn delete(
    db: &impl Db,
    caller: &Principal,
    name: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    let name = checked_name(name)?;
    let trigger = load(db, &caller.org_id, name)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no trigger named {name}")))?;
    db.execute(
        "DELETE FROM flow_triggers WHERE id = ?",
        &[trigger.id.as_str().into()],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "flow_trigger.delete",
            "flow_trigger",
            &trigger.id,
            request_id,
            json!({ "name": name, "kind": trigger.kind }),
        ),
    )
    .await?;
    Ok(json!({ "deleted": name }))
}

/// `POST /v1/triggers/{name}/run`: `{inputs?}` overrides the rendered inputs. Any kind of
/// trigger can be run by hand, enabled or not.
async fn run_manual(
    db: &impl Db,
    runs: &impl FlowRuns,
    caller: &Principal,
    name: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = checked_name(name)?;
    let extra = match body.get("inputs") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(inputs)) => inputs.clone(),
        Some(_) => return Err(ApiError::invalid_request("inputs must be an object")),
    };
    let trigger = load(db, &caller.org_id, name)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no trigger named {name}")))?;
    let event = json!({
        "kind": "manual",
        "by": caller.user_id,
        "by_name": caller.display_name,
        "inputs": extra,
    });
    let key = format!("manual:{}", new_id("x")?);
    let fired = fire(db, runs, &trigger, &key, &event, &extra, now_ms).await?;
    let run_id = match &fired {
        Fired::Started(run_id) | Fired::Duplicate(Some(run_id)) => run_id.clone(),
        Fired::Duplicate(None) => {
            return Err(ApiError::internal(
                "flow triggers: a fresh fire key repeated",
            ));
        }
    };
    audit::record(
        db,
        &Event::by(
            caller,
            "flow_trigger.run",
            "flow_trigger",
            &trigger.id,
            request_id,
            json!({ "name": name, "run_id": run_id }),
        ),
    )
    .await?;
    Ok((201, json!({ "run_id": run_id, "trigger": name })))
}

/// What a fire did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fired {
    /// A new run with this id.
    Started(String),
    /// The key already fired: its run, if it started one.
    Duplicate(Option<String>),
}

/// Starts `trigger`'s flow once for `fire_key`: claims the key, renders the inputs over the
/// event, starts the run, and records it. When the start fails the claim is let go, so a
/// redelivery can try again.
pub async fn fire(
    db: &impl Db,
    runs: &impl FlowRuns,
    trigger: &Trigger,
    fire_key: &str,
    event: &Value,
    overrides: &Map<String, Value>,
    now_ms: i64,
) -> Result<Fired, ApiError> {
    let run_id = new_id("fr")?;
    let claimed = db
        .execute(
            "INSERT OR IGNORE INTO flow_trigger_fires (trigger_id, fire_key, status, run_id, \
             at_ms) VALUES (?, ?, 'starting', ?, ?)",
            &[
                trigger.id.as_str().into(),
                fire_key.into(),
                run_id.as_str().into(),
                Param::Int(now_ms),
            ],
        )
        .await
        .map_err(db_error)?;
    if claimed == 0 {
        let earlier = db
            .query(
                "SELECT status, run_id FROM flow_trigger_fires WHERE trigger_id = ? AND \
                 fire_key = ?",
                &[trigger.id.as_str().into(), fire_key.into()],
            )
            .await
            .map_err(db_error)?;
        let run = earlier
            .first()
            .filter(|row| row.get("status").and_then(Value::as_str) != Some("skipped"))
            .and_then(|row| opt_text(row, "run_id").ok().flatten());
        return Ok(Fired::Duplicate(run));
    }
    let context = json!({
        "event": event,
        "trigger": { "id": trigger.id, "name": trigger.name, "kind": trigger.kind },
        "fired_at_ms": now_ms,
    });
    let mut inputs = match render(&trigger.inputs, &context) {
        Value::Object(inputs) => inputs,
        _ => Map::new(),
    };
    for (key, value) in overrides {
        inputs.insert(key.clone(), value.clone());
    }
    let inputs = Value::Object(inputs);
    if let Err(error) = runs
        .start(&trigger.org_id, &run_id, &trigger.flow, &inputs)
        .await
    {
        db.execute(
            "DELETE FROM flow_trigger_fires WHERE trigger_id = ? AND fire_key = ?",
            &[trigger.id.as_str().into(), fire_key.into()],
        )
        .await
        .map_err(db_error)?;
        return Err(error);
    }
    db.execute(
        "UPDATE flow_trigger_fires SET status = 'started' WHERE trigger_id = ? AND fire_key = ?",
        &[trigger.id.as_str().into(), fire_key.into()],
    )
    .await
    .map_err(db_error)?;
    db.execute(
        "UPDATE flow_triggers SET last_run_id = ?, last_fired_at_ms = ? WHERE id = ?",
        &[
            run_id.as_str().into(),
            Param::Int(now_ms),
            trigger.id.as_str().into(),
        ],
    )
    .await
    .map_err(db_error)?;
    Ok(Fired::Started(run_id))
}

fn lookup<'a>(context: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(context, |at, key| match at {
        Value::Object(map) => map.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

fn as_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Renders input templates over `context` (see the module docs).
pub fn render(template: &Value, context: &Value) -> Value {
    match template {
        Value::String(text) => render_text(text, context),
        Value::Array(items) => Value::Array(items.iter().map(|v| render(v, context)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), render(value, context)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn render_text(text: &str, context: &Value) -> Value {
    let trimmed = text.trim();
    if let Some(inner) = trimmed
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
        && !inner.contains("{{")
        && !inner.contains("}}")
    {
        return lookup(context, inner.trim())
            .cloned()
            .unwrap_or(Value::Null);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let Some(len) = rest[start + 2..].find("}}") else {
            break;
        };
        out.push_str(&rest[..start]);
        let path = rest[start + 2..start + 2 + len].trim();
        out.push_str(&as_text(lookup(context, path)));
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    Value::String(out)
}

/// What a webhook delivery did, as status and body.
#[allow(clippy::too_many_arguments)]
pub async fn webhook(
    db: &impl Db,
    keys: Option<&Keyring>,
    runs: &impl FlowRuns,
    trigger_id: &str,
    event: Option<&str>,
    delivery: Option<&str>,
    signature: Option<&str>,
    body: &[u8],
    now_ms: i64,
) -> Result<(u16, Value), ApiError> {
    let trigger = load_by_id(db, trigger_id)
        .await?
        .filter(|trigger| trigger.kind == "github")
        .ok_or_else(|| ApiError::not_found("no such webhook"))?;
    let secret = trigger.webhook_secret(need_keys(keys)?)?;
    if !github::signature_ok(&secret, body, signature) {
        return Err(ApiError::unauthorized(
            "X-Hub-Signature-256 does not match this webhook's secret",
        ));
    }
    let event = event
        .filter(|event| !event.is_empty())
        .ok_or_else(|| ApiError::invalid_request("X-GitHub-Event is missing"))?;
    let delivery = delivery
        .filter(|id| (1..=128).contains(&id.len()))
        .ok_or_else(|| ApiError::invalid_request("X-GitHub-Delivery is missing"))?;
    let payload: Value = serde_json::from_slice(body)
        .map_err(|_| ApiError::invalid_request("the delivery is not JSON"))?;
    if !trigger.enabled {
        return Ok((202, json!({ "ignored": "the trigger is turned off" })));
    }
    match github::classify(&github::Filter::from_json(&trigger.config), event, &payload) {
        github::Delivery::Ping => Ok((200, json!({ "ok": true }))),
        github::Delivery::Ignored(why) => Ok((202, json!({ "ignored": why }))),
        github::Delivery::Start(event) => {
            let key = format!("github:{delivery}");
            match fire(db, runs, &trigger, &key, &event, &Map::new(), now_ms).await? {
                Fired::Started(run_id) => Ok((202, json!({ "run_id": run_id }))),
                Fired::Duplicate(run_id) => {
                    Ok((200, json!({ "run_id": run_id, "duplicate": true })))
                }
            }
        }
    }
}

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Swept {
    pub started: usize,
    pub skipped: usize,
    pub failed: usize,
    pub rewrapped: usize,
    pub purged: u64,
}

/// The Cron Trigger's job: starts every due schedule (up to [`SWEEP_BATCH`]), moves each to its
/// next time, re-wraps webhook secrets sealed under an old master key, and purges old fires.
pub async fn sweep(
    db: &impl Db,
    keys: Option<&Keyring>,
    runs: &impl FlowRuns,
    now_ms: i64,
) -> Result<Swept, ApiError> {
    let mut swept = Swept::default();
    let due = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM flow_triggers WHERE kind = 'schedule' AND enabled = 1 \
                 AND next_due_ms <= ? ORDER BY next_due_ms LIMIT ?"
            ),
            &[Param::Int(now_ms), Param::Int(SWEEP_BATCH)],
        )
        .await
        .map_err(db_error)?;
    for row in &due {
        let trigger = Trigger::from_row(row)?;
        let Some(at) = trigger.next_at_ms else {
            continue;
        };
        let key = format!("schedule:{at}");
        let overlap = trigger.config.get("overlap").and_then(Value::as_str) != Some("allow");
        let busy = match (&trigger.last_run_id, overlap) {
            (Some(last), true) => runs.is_active(last).await.unwrap_or(true),
            _ => false,
        };
        if busy {
            db.execute(
                "INSERT OR IGNORE INTO flow_trigger_fires (trigger_id, fire_key, status, \
                 run_id, at_ms) VALUES (?, ?, 'skipped', NULL, ?)",
                &[
                    trigger.id.as_str().into(),
                    key.as_str().into(),
                    Param::Int(now_ms),
                ],
            )
            .await
            .map_err(db_error)?;
            swept.skipped += 1;
        } else {
            let event = json!({ "kind": "schedule", "scheduled_at_ms": at, "cron": trigger.config["cron"] });
            match fire(db, runs, &trigger, &key, &event, &Map::new(), now_ms).await {
                Ok(Fired::Started(_)) => swept.started += 1,
                Ok(Fired::Duplicate(_)) => {}
                Err(_) => swept.failed += 1,
            }
        }
        // The next time counts from now, so a schedule that missed windows fires once.
        let (next_at, next_due) = match next_times(&trigger.id, &trigger.config, now_ms.max(at)) {
            Some((next_at, next_due)) => (Param::Int(next_at), Param::Int(next_due)),
            None => (Param::Null, Param::Null),
        };
        db.execute(
            "UPDATE flow_triggers SET next_at_ms = ?, next_due_ms = ? WHERE id = ? AND \
             next_at_ms = ?",
            &[
                next_at,
                next_due,
                trigger.id.as_str().into(),
                Param::Int(at),
            ],
        )
        .await
        .map_err(db_error)?;
    }
    if let Some(keys) = keys {
        swept.rewrapped = rewrap_secrets(db, keys).await?;
    }
    swept.purged = db
        .execute(
            "DELETE FROM flow_trigger_fires WHERE at_ms < ?",
            &[Param::Int(now_ms - FIRE_RETENTION_MS)],
        )
        .await
        .map_err(db_error)?;
    Ok(swept)
}

async fn rewrap_secrets(db: &impl Db, keys: &Keyring) -> Result<usize, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM flow_triggers WHERE key_id IS NOT NULL AND key_id <> ? \
                 LIMIT ?"
            ),
            &[keys.current.id().into(), Param::Int(SWEEP_BATCH)],
        )
        .await
        .map_err(db_error)?;
    let mut done = 0;
    for row in &rows {
        let trigger = Trigger::from_row(row)?;
        let Some(sealed) = &trigger.sealed else {
            continue;
        };
        let aad = trigger_aad(&trigger.org_id, &trigger.id, trigger.secret_version);
        if let Ok(Some(new)) = rewrap(keys, &aad, sealed) {
            db.execute(
                "UPDATE flow_triggers SET key_id = ?, wrapped_key = ? WHERE id = ? AND \
                 secret_version = ? AND key_id = ?",
                &[
                    new.key_id.as_str().into(),
                    new.wrapped_key.as_str().into(),
                    trigger.id.as_str().into(),
                    Param::Int(trigger.secret_version),
                    sealed.key_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_error)?;
            done += 1;
        }
    }
    Ok(done)
}
