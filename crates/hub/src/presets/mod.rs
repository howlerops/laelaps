//! Workspace approval presets (M3-011b, client-api.md §5.10).
//!
//! A preset allows, without asking, the approvals in one workspace (a path, on one machine or
//! on any) of one ACP tool kind, one tool call title, or both. A client makes one when someone
//! answers an approval with an `allow_always` option ([`crate::presets`] is the store; the
//! runner's auto-allow, M4-008, reads them). Presets only ever allow: a refusal is never
//! remembered for the agent.
//!
//! - `GET /v1/presets?workspace=&machine_id=` (viewer): the org's presets, filtered.
//! - `POST /v1/presets {workspace, machine_id?, tool_kind?, title?}` (member): `201` with the new
//!   preset, or `200` with the one that already says the same.
//! - `DELETE /v1/presets/{id}` (member): `200 {deleted: id}`; another org's id is `404`.
//!
//! Each mutation writes its audit row (`preset.create`, `preset.delete`). `routes` (wasm32 only)
//! is the axum glue.

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::policy::{OrgPolicy, preset_policy};
use crate::auth::token::new_id;
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Row, int, opt_text, text};
use crate::tasks::query::decode;
use crate::threads::ApiError;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

/// The ACP `ToolKind` values a preset may name.
pub const TOOL_KINDS: &[&str] = &[
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
    "other",
];

const MAX_WORKSPACE: usize = 1024;
const MAX_TITLE: usize = 512;
const MAX_MACHINE_ID: usize = 128;
/// The most presets an org keeps; one more is `409`.
pub const MAX_PRESETS_PER_ORG: i64 = 1000;

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("presets: {error}"))
}

/// Authenticates and applies the route's role gate (an unknown route is `404`).
pub async fn gate(
    db: &impl Db,
    authorization: Option<&str>,
    dev_fixtures: bool,
    method: &str,
    path: &str,
) -> Result<(Principal, OrgPolicy), ApiError> {
    let principal = authenticate(db, authorization, dev_fixtures).await?;
    let policy = preset_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated preset route; `query` is the GET's query string. Returns status and body.
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    query: Option<&str>,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    match (method, policy.action) {
        ("GET", None) => Ok((200, list(db, caller, &Filter::parse(query)?).await?)),
        ("POST", Some(_)) => create(db, caller, body, now_ms, request_id).await,
        ("DELETE", Some(_)) => Ok((
            200,
            delete(
                db,
                caller,
                policy.target.as_deref().unwrap_or_default(),
                request_id,
            )
            .await?,
        )),
        _ => Err(ApiError::not_found(format!("no route for {method}"))),
    }
}

/// The GET filter: both optional.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub workspace: Option<String>,
    pub machine_id: Option<String>,
}

impl Filter {
    pub fn parse(query: Option<&str>) -> Result<Self, ApiError> {
        let mut filter = Filter::default();
        for pair in query
            .unwrap_or("")
            .split('&')
            .filter(|pair| !pair.is_empty())
        {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = decode(key)?;
            let value = decode(value)?;
            match key.as_str() {
                "workspace" if !value.is_empty() => filter.workspace = Some(value),
                "machine_id" if !value.is_empty() => filter.machine_id = Some(value),
                "workspace" | "machine_id" => {}
                other => {
                    return Err(ApiError::invalid_request(format!(
                        "unknown query parameter {other:?}"
                    )));
                }
            }
        }
        Ok(filter)
    }
}

/// A preset as the API shows it (absent fields are `null`).
fn preset_json(row: &Row) -> Result<Value, DbError> {
    let blank = |value: String| if value.is_empty() { None } else { Some(value) };
    Ok(json!({
        "id": text(row, "id")?,
        "workspace": text(row, "workspace")?,
        "machine_id": blank(text(row, "machine_id")?),
        "tool_kind": blank(text(row, "tool_kind")?),
        "title": blank(text(row, "title")?),
        "decision": text(row, "decision")?,
        "created_by": opt_text(row, "created_by_user_id")?,
        "created_at_ms": int(row, "created_at_ms")?,
    }))
}

const COLUMNS: &str =
    "id, workspace, machine_id, tool_kind, title, decision, created_by_user_id, created_at_ms";

/// `GET /v1/presets`. With `machine_id`, a machine's own presets and those for any machine.
pub async fn list(db: &impl Db, caller: &Principal, filter: &Filter) -> Result<Value, ApiError> {
    let mut sql = format!("SELECT {COLUMNS} FROM approval_presets WHERE org_id = ?");
    let mut params = vec![caller.org_id.as_str().into()];
    if let Some(workspace) = &filter.workspace {
        sql.push_str(" AND workspace = ?");
        params.push(workspace.as_str().into());
    }
    if let Some(machine_id) = &filter.machine_id {
        sql.push_str(" AND machine_id IN ('', ?)");
        params.push(machine_id.as_str().into());
    }
    sql.push_str(" ORDER BY created_at_ms, id");
    let rows = db.query(&sql, &params).await.map_err(db_failure)?;
    let presets = rows
        .iter()
        .map(preset_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_failure)?;
    Ok(json!({ "presets": presets }))
}

/// The validated fields of a new preset (`""` for an absent one).
#[derive(Debug, PartialEq, Eq)]
pub struct NewPreset {
    pub workspace: String,
    pub machine_id: String,
    pub tool_kind: String,
    pub title: String,
}

impl NewPreset {
    pub fn parse(body: &Value) -> Result<Self, ApiError> {
        let Some(object) = body.as_object() else {
            return Err(ApiError::invalid_request("the body must be a JSON object"));
        };
        for key in object.keys() {
            if !["workspace", "machine_id", "tool_kind", "title"].contains(&key.as_str()) {
                return Err(ApiError::invalid_request(format!("unknown field {key:?}")));
            }
        }
        let field = |name: &str, max: usize| -> Result<String, ApiError> {
            match object.get(name) {
                None | Some(Value::Null) => Ok(String::new()),
                Some(Value::String(value)) if value.chars().count() <= max => {
                    Ok(value.trim().to_owned())
                }
                Some(Value::String(_)) => Err(ApiError::invalid_request(format!(
                    "{name} is longer than {max} characters"
                ))),
                Some(_) => Err(ApiError::invalid_request(format!(
                    "{name} must be a string"
                ))),
            }
        };
        let workspace = field("workspace", MAX_WORKSPACE)?;
        if workspace.is_empty() {
            return Err(ApiError::invalid_request("workspace is required"));
        }
        let tool_kind = field("tool_kind", 32)?;
        if !tool_kind.is_empty() && !TOOL_KINDS.contains(&tool_kind.as_str()) {
            return Err(ApiError::invalid_request(format!(
                "tool_kind {tool_kind:?} is not one of {}",
                TOOL_KINDS.join(", ")
            )));
        }
        let title = field("title", MAX_TITLE)?;
        if tool_kind.is_empty() && title.is_empty() {
            return Err(ApiError::invalid_request(
                "a preset names a tool_kind, a title or both",
            ));
        }
        Ok(Self {
            workspace,
            machine_id: field("machine_id", MAX_MACHINE_ID)?,
            tool_kind,
            title,
        })
    }
}

async fn find(db: &impl Db, org_id: &str, new: &NewPreset) -> Result<Option<Value>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM approval_presets WHERE org_id = ? AND workspace = ? \
                 AND machine_id = ? AND tool_kind = ? AND title = ?"
            ),
            &[
                org_id.into(),
                new.workspace.as_str().into(),
                new.machine_id.as_str().into(),
                new.tool_kind.as_str().into(),
                new.title.as_str().into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    rows.first()
        .map(preset_json)
        .transpose()
        .map_err(db_failure)
}

/// `POST /v1/presets`: `201` new, `200` when the same preset exists already.
pub async fn create(
    db: &impl Db,
    caller: &Principal,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let new = NewPreset::parse(body)?;
    if let Some(existing) = find(db, &caller.org_id, &new).await? {
        return Ok((200, json!({ "preset": existing })));
    }
    let count = db
        .query(
            "SELECT COUNT(*) AS n FROM approval_presets WHERE org_id = ?",
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    if count
        .first()
        .and_then(|row| int(row, "n").ok())
        .unwrap_or(0)
        >= MAX_PRESETS_PER_ORG
    {
        return Err(ApiError::new(
            409,
            "conflict",
            format!("the org has {MAX_PRESETS_PER_ORG} presets, the most it keeps"),
        ));
    }
    let id = new_id("prs")?;
    audit::record(
        db,
        &Event::by(
            caller,
            "preset.create",
            "preset",
            &id,
            request_id,
            json!({
                "workspace": new.workspace,
                "machine_id": new.machine_id,
                "tool_kind": new.tool_kind,
                "title": new.title,
            }),
        ),
    )
    .await?;
    let inserted = db
        .execute(
            "INSERT INTO approval_presets (id, org_id, workspace, machine_id, tool_kind, title, \
             created_by_user_id, created_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (org_id, workspace, machine_id, tool_kind, title) DO NOTHING",
            &[
                id.as_str().into(),
                caller.org_id.as_str().into(),
                new.workspace.as_str().into(),
                new.machine_id.as_str().into(),
                new.tool_kind.as_str().into(),
                new.title.as_str().into(),
                caller.user_id.as_str().into(),
                now_ms.into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    let preset = find(db, &caller.org_id, &new)
        .await?
        .ok_or_else(|| ApiError::internal("presets: the new preset is not there"))?;
    // A concurrent create of the same preset won: theirs is the one.
    Ok((
        if inserted == 1 { 201 } else { 200 },
        json!({ "preset": preset }),
    ))
}

/// `DELETE /v1/presets/{id}`.
pub async fn delete(
    db: &impl Db,
    caller: &Principal,
    preset_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM approval_presets WHERE id = ? AND org_id = ?"),
            &[preset_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(format!("no preset {preset_id}")));
    };
    let preset = preset_json(row).map_err(db_failure)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "preset.delete",
            "preset",
            preset_id,
            request_id,
            json!({ "workspace": preset["workspace"] }),
        ),
    )
    .await?;
    db.execute(
        "DELETE FROM approval_presets WHERE id = ? AND org_id = ?",
        &[preset_id.into(), caller.org_id.as_str().into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(json!({ "deleted": preset_id }))
}
