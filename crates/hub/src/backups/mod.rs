//! M2-015b: org backups of the Thread DO event logs to R2, and their restore (docs/ops/dr.md,
//! client-api.md §5.11).
//!
//! Durable Object SQLite storage has no point-in-time restore, so the hub copies each thread's
//! log out: `POST /v1/backups` starts a backup of the caller's org and writes one page of
//! threads (`thread_hosts` order), `POST /v1/backups/{id}/continue` writes the next page, and
//! `POST /v1/backups/{id}/restore` rebuilds threads from it through the Thread DO's import
//! (`ThreadCore::import`). Owner only, every write audited (`backup.create`, `backup.continue`,
//! `backup.restore`).
//!
//! In R2 (`BACKUPS`): `dr/{org}/{backup}/threads/{thread}.jsonl` is the export of one thread
//! (`GET /v1/threads/{id}/export`) and `dr/{org}/{backup}/manifest.json` lists the threads
//! written so far with their host machine and thread info. D1 `backups` keeps the progress.
//!
//! The logic is generic over the database, the bucket and the [`Threads`] access, so the native
//! tests run it against the real migrations, an in-memory bucket and real `ThreadCore`s.
//! `routes` (wasm32 only) binds D1, R2 and the Thread DO.

use serde_json::{Map, Value, json};

use crate::attachments::store::{BlobError, Blobs};
use crate::audit::{self, Event};
use crate::auth::policy::OrgPolicy;
use crate::auth::token::new_id;
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Role, Row, int, text};
use crate::threads::ApiError;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

/// The R2 binding the backups are written to (wrangler.toml `[[r2_buckets]]`).
pub const BACKUPS_BINDING: &str = "BACKUPS";

/// Threads one backup or restore call handles. Each thread costs a few subrequests (two Thread
/// DO calls and an R2 write to back up; an R2 read, a DO call and a D1 write to restore), so a
/// page stays well inside a Worker request's subrequest limit.
pub const PAGE_THREADS: usize = 25;

/// The routes, their role and audit action. Every backup route is owner only: a backup holds
/// every thread of the org.
pub fn backup_policy(method: &str, path: &str) -> Option<OrgPolicy> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let make = |action, target: Option<&str>| {
        Some(OrgPolicy {
            role: Role::Owner,
            action,
            target: target.map(str::to_owned),
        })
    };
    match (method, segments.as_slice()) {
        ("GET", ["v1", "backups"]) => make(None, None),
        ("POST", ["v1", "backups"]) => make(Some("backup.create"), None),
        ("GET", ["v1", "backups", id]) => make(None, Some(id)),
        ("POST", ["v1", "backups", id, "continue"]) => make(Some("backup.continue"), Some(id)),
        ("POST", ["v1", "backups", id, "restore"]) => make(Some("backup.restore"), Some(id)),
        _ => None,
    }
}

/// Authenticates the caller and checks the route's role.
pub async fn gate(
    db: &impl Db,
    authorization: Option<&str>,
    dev_fixtures: bool,
    method: &str,
    path: &str,
) -> Result<(Principal, OrgPolicy), ApiError> {
    let principal = authenticate(db, authorization, dev_fixtures).await?;
    let policy = backup_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// What a backup needs of the Thread DOs.
pub trait Threads {
    /// The thread's info (`GET /v1/threads/{id}`); `None` when the DO answers 404.
    fn info(&self, thread_id: &str) -> impl Future<Output = Result<Option<Value>, ApiError>>;

    /// The thread's JSONL export; `None` when the DO answers 404 (unknown or deleted).
    fn export(&self, thread_id: &str) -> impl Future<Output = Result<Option<String>, ApiError>>;

    /// The retention floor (`GET /internal/threads/{id}/floor`: `{seq, states, carry}`);
    /// `None` when the DO answers 404.
    fn floor(&self, thread_id: &str) -> impl Future<Output = Result<Option<Value>, ApiError>>;

    /// `POST /internal/threads/{id}/import` with `body`: the DO's status and JSON answer.
    fn import(
        &self,
        thread_id: &str,
        body: &Value,
    ) -> impl Future<Output = Result<(u16, Value), ApiError>>;
}

/// Everything a route call needs besides the request itself.
pub struct Ctx<'a, D, B, T> {
    pub db: &'a D,
    pub blobs: &'a B,
    pub threads: &'a T,
    pub now_ms: i64,
    pub request_id: &'a str,
}

/// Runs one gated route. Returns status and body.
pub async fn handle<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<(u16, Value), ApiError> {
    let target = policy.target.as_deref().unwrap_or_default();
    match (method, policy.action, path.rsplit('/').next()) {
        ("GET", None, _) if target.is_empty() => Ok((200, list(ctx.db, caller).await?)),
        ("GET", None, _) => {
            let row = load(ctx.db, caller, target).await?;
            Ok((200, json!({ "backup": view(&row)? })))
        }
        ("POST", Some("backup.create"), _) => create(ctx, caller).await,
        ("POST", Some("backup.continue"), _) => {
            let row = load(ctx.db, caller, target).await?;
            let page = write_page(ctx, caller, &row).await?;
            audit_page(ctx, caller, "backup.continue", target, &page).await?;
            Ok((200, page))
        }
        ("POST", Some("backup.restore"), _) => restore(ctx, caller, target, body).await,
        _ => Err(ApiError::not_found(format!("no route for {method} {path}"))),
    }
}

/// The R2 key of one thread's export.
pub fn thread_key(org_id: &str, backup_id: &str, thread_id: &str) -> String {
    format!("dr/{org_id}/{backup_id}/threads/{thread_id}.jsonl")
}

/// The R2 key of a backup's manifest.
pub fn manifest_key(org_id: &str, backup_id: &str) -> String {
    format!("dr/{org_id}/{backup_id}/manifest.json")
}

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("backups: {error}"))
}

fn blob_error(error: BlobError) -> ApiError {
    ApiError::internal(format!("backups bucket: {}", error.0))
}

async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    let rows = db
        .query(
            "SELECT * FROM backups WHERE org_id = ? ORDER BY created_at_ms DESC, id LIMIT 100",
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let backups = rows.iter().map(view).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "backups": backups }))
}

async fn load(db: &impl Db, caller: &Principal, backup_id: &str) -> Result<Row, ApiError> {
    db.query(
        "SELECT * FROM backups WHERE id = ? AND org_id = ?",
        &[backup_id.into(), caller.org_id.as_str().into()],
    )
    .await
    .map_err(db_error)?
    .into_iter()
    .next()
    .ok_or_else(|| ApiError::not_found(format!("no backup {backup_id}")))
}

fn view(row: &Row) -> Result<Value, ApiError> {
    Ok(json!({
        "id": text(row, "id").map_err(db_error)?,
        "status": text(row, "status").map_err(db_error)?,
        "created_at_ms": int(row, "created_at_ms").map_err(db_error)?,
        "updated_at_ms": int(row, "updated_at_ms").map_err(db_error)?,
        "thread_count": int(row, "thread_count").map_err(db_error)?,
        "skipped_count": int(row, "skipped_count").map_err(db_error)?,
        "bytes": int(row, "bytes").map_err(db_error)?,
    }))
}

async fn create<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    caller: &Principal,
) -> Result<(u16, Value), ApiError> {
    let id = new_id("bak")?;
    ctx.db
        .execute(
            "INSERT INTO backups (id, org_id, created_by_user_id, created_at_ms, updated_at_ms) \
             VALUES (?, ?, (SELECT id FROM users WHERE id = ?), ?, ?)",
            &[
                id.as_str().into(),
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
                Param::Int(ctx.now_ms),
                Param::Int(ctx.now_ms),
            ],
        )
        .await
        .map_err(db_error)?;
    let row = load(ctx.db, caller, &id).await?;
    let page = write_page(ctx, caller, &row).await?;
    audit_page(ctx, caller, "backup.create", &id, &page).await?;
    Ok((201, page))
}

async fn audit_page<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    caller: &Principal,
    action: &str,
    backup_id: &str,
    page: &Value,
) -> Result<(), ApiError> {
    audit::record(
        ctx.db,
        &Event::by(
            caller,
            action,
            "backup",
            backup_id,
            ctx.request_id,
            json!({ "page": page["page"] }),
        ),
    )
    .await
}

/// Writes the next page of the backup in `row`: each thread's export to R2, then the manifest,
/// then the progress row. A complete backup writes nothing more (an empty page).
async fn write_page<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    caller: &Principal,
    row: &Row,
) -> Result<Value, ApiError> {
    let backup_id = text(row, "id").map_err(db_error)?;
    let org = caller.org_id.as_str();
    let mut exported = 0_i64;
    let mut skipped = 0_i64;
    let mut bytes = 0_i64;
    if text(row, "status").map_err(db_error)? == "running" {
        let after = text(row, "next_after").map_err(db_error)?;
        let hosts = ctx
            .db
            .query(
                "SELECT thread_id, machine_id, created_at FROM thread_hosts \
                 WHERE org_id = ? AND thread_id > ? ORDER BY thread_id LIMIT ?",
                &[
                    org.into(),
                    after.as_str().into(),
                    Param::Int(i64::try_from(PAGE_THREADS + 1).unwrap_or(i64::MAX)),
                ],
            )
            .await
            .map_err(db_error)?;
        let done = hosts.len() <= PAGE_THREADS;
        let mut manifest = read_manifest(ctx.blobs, org, &backup_id).await?;
        let mut last = after;
        for host in hosts.iter().take(PAGE_THREADS) {
            let thread_id = text(host, "thread_id").map_err(db_error)?;
            last.clone_from(&thread_id);
            let (Some(info), Some(log)) = (
                ctx.threads.info(&thread_id).await?,
                ctx.threads.export(&thread_id).await?,
            ) else {
                skipped += 1;
                continue;
            };
            // A log retention pruned starts above 1; the restore needs the floor it stands on.
            let Some(floor) = floor_for(ctx.threads, &thread_id, &log).await? else {
                skipped += 1;
                continue;
            };
            let size = i64::try_from(log.len()).unwrap_or(i64::MAX);
            ctx.blobs
                .put(
                    &thread_key(org, &backup_id, &thread_id),
                    log.into_bytes(),
                    "application/x-ndjson",
                )
                .await
                .map_err(blob_error)?;
            manifest.push(json!({
                "thread_id": thread_id,
                "machine_id": text(host, "machine_id").map_err(db_error)?,
                "created_at": text(host, "created_at").map_err(db_error)?,
                "head_seq": info.get("head_seq").cloned().unwrap_or(Value::Null),
                "bytes": size,
                "info": restorable_info(&info),
                "floor": floor,
            }));
            exported += 1;
            bytes = bytes.saturating_add(size);
        }
        let document = json!({ "backup_id": backup_id, "org_id": org, "threads": manifest });
        ctx.blobs
            .put(
                &manifest_key(org, &backup_id),
                document.to_string().into_bytes(),
                "application/json",
            )
            .await
            .map_err(blob_error)?;
        ctx.db
            .execute(
                "UPDATE backups SET status = ?, next_after = ?, thread_count = thread_count + ?, \
                 skipped_count = skipped_count + ?, bytes = bytes + ?, updated_at_ms = ? \
                 WHERE id = ?",
                &[
                    if done { "complete" } else { "running" }.into(),
                    last.as_str().into(),
                    Param::Int(exported),
                    Param::Int(skipped),
                    Param::Int(bytes),
                    Param::Int(ctx.now_ms),
                    backup_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_error)?;
    }
    let row = load(ctx.db, caller, &backup_id).await?;
    Ok(json!({
        "backup": view(&row)?,
        "page": { "exported": exported, "skipped": skipped, "bytes": bytes },
    }))
}

/// The floor the exported `log` starts on: `Value::Null` when it starts at seq 1, else the
/// thread's `{seq, states, carry}`. A prune between the export and the read moves the floor, so
/// a mismatch reads it once more; `None` when it still does not match (the thread is skipped).
async fn floor_for(
    threads: &impl Threads,
    thread_id: &str,
    log: &str,
) -> Result<Option<Value>, ApiError> {
    let first = log
        .lines()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .and_then(|envelope| envelope.get("seq").and_then(Value::as_u64))
        .unwrap_or(1);
    if first <= 1 {
        return Ok(Some(Value::Null));
    }
    for _ in 0..2 {
        let Some(floor) = threads.floor(thread_id).await? else {
            return Ok(None);
        };
        if floor.get("seq").and_then(Value::as_u64) == Some(first - 1) {
            return Ok(Some(floor));
        }
    }
    Ok(None)
}

/// The thread info keys `ThreadCore::import` restores.
fn restorable_info(info: &Value) -> Value {
    let mut kept = Map::new();
    for key in [
        "machine_id",
        "agent",
        "workspace",
        "permission_mode",
        "title",
    ] {
        if let Some(value) = info.get(key).filter(|value| !value.is_null()) {
            kept.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(kept)
}

async fn read_manifest(
    blobs: &impl Blobs,
    org_id: &str,
    backup_id: &str,
) -> Result<Vec<Value>, ApiError> {
    let Some(stored) = blobs
        .get(&manifest_key(org_id, backup_id))
        .await
        .map_err(blob_error)?
    else {
        return Ok(Vec::new());
    };
    let document: Value = serde_json::from_slice(&stored.bytes)
        .map_err(|error| ApiError::internal(format!("backup manifest: {error}")))?;
    Ok(document["threads"].as_array().cloned().unwrap_or_default())
}

/// `POST /v1/backups/{id}/restore`, body `{"thread_id"?, "after"?}`: rebuilds one thread, or
/// the next page of the manifest after `after`. A thread that has events now, or that another
/// org hosts, is skipped with its reason; nothing is overwritten.
async fn restore<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    caller: &Principal,
    backup_id: &str,
    body: &Value,
) -> Result<(u16, Value), ApiError> {
    load(ctx.db, caller, backup_id).await?;
    let org = caller.org_id.as_str();
    let field = |name: &str| match body.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ApiError::invalid_request(format!(
            "{name} must be a string"
        ))),
    };
    let only = field("thread_id")?;
    let after = field("after")?.unwrap_or_default();
    let manifest = read_manifest(ctx.blobs, org, backup_id).await?;
    let id_of = |entry: &Value| entry["thread_id"].as_str().unwrap_or_default().to_owned();
    let mut entries: Vec<&Value> = match &only {
        Some(thread_id) => manifest
            .iter()
            .filter(|entry| id_of(entry) == *thread_id)
            .collect(),
        None => manifest
            .iter()
            .filter(|entry| id_of(entry).as_str() > after.as_str())
            .collect(),
    };
    if let Some(thread_id) = &only
        && entries.is_empty()
    {
        return Err(ApiError::not_found(format!(
            "backup {backup_id} has no thread {thread_id}"
        )));
    }
    entries.sort_by_key(|entry| id_of(entry));
    let more = entries.len() > PAGE_THREADS;
    entries.truncate(PAGE_THREADS);

    let mut restored = Vec::new();
    let mut skipped = Vec::new();
    for entry in &entries {
        let thread_id = id_of(entry);
        match restore_one(ctx, org, backup_id, &thread_id, entry).await? {
            None => restored.push(Value::String(thread_id)),
            Some(reason) => skipped.push(json!({ "thread_id": thread_id, "reason": reason })),
        }
    }
    let next_after = match (more, entries.last()) {
        (true, Some(entry)) => Value::String(id_of(entry)),
        _ => Value::Null,
    };
    let page = json!({ "restored": restored, "skipped": skipped, "next_after": next_after });
    audit::record(
        ctx.db,
        &Event::by(
            caller,
            "backup.restore",
            "backup",
            backup_id,
            ctx.request_id,
            json!({ "restored": restored.len(), "skipped": skipped.len() }),
        ),
    )
    .await?;
    Ok((200, page))
}

/// Restores one thread. `Ok(None)` when it was rebuilt, `Ok(Some(reason))` when it was skipped.
async fn restore_one<D: Db, B: Blobs, T: Threads>(
    ctx: &Ctx<'_, D, B, T>,
    org: &str,
    backup_id: &str,
    thread_id: &str,
    entry: &Value,
) -> Result<Option<&'static str>, ApiError> {
    let hosts = ctx
        .db
        .query(
            "SELECT org_id FROM thread_hosts WHERE thread_id = ?",
            &[thread_id.into()],
        )
        .await
        .map_err(db_error)?;
    if let Some(host) = hosts.first()
        && text(host, "org_id").map_err(db_error)? != org
    {
        return Ok(Some("other_org"));
    }
    let Some(stored) = ctx
        .blobs
        .get(&thread_key(org, backup_id, thread_id))
        .await
        .map_err(blob_error)?
    else {
        return Ok(Some("missing_object"));
    };
    let text_log = String::from_utf8(stored.bytes)
        .map_err(|_| ApiError::internal(format!("backup of {thread_id} is not UTF-8")))?;
    let events = text_log
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ApiError::internal(format!("backup of {thread_id}: {error}")))?;
    let body = match entry.get("floor").filter(|floor| !floor.is_null()) {
        Some(floor) => json!({ "info": entry["info"], "floor": floor, "events": events }),
        None => json!({ "info": entry["info"], "events": events }),
    };
    match ctx.threads.import(thread_id, &body).await? {
        (201, _) => {}
        (409, _) => return Ok(Some("exists")),
        (status, answer) => {
            return Err(ApiError::internal(format!(
                "import of {thread_id} answered {status}: {answer}"
            )));
        }
    }
    let machine_id = entry["machine_id"].as_str().unwrap_or_default();
    let created_at = entry["created_at"].as_str().unwrap_or_default();
    ctx.db
        .execute(
            "INSERT OR IGNORE INTO thread_hosts (thread_id, org_id, machine_id, created_at) \
             VALUES (?, ?, ?, ?)",
            &[
                thread_id.into(),
                org.into(),
                machine_id.into(),
                created_at.into(),
            ],
        )
        .await
        .map_err(db_error)?;
    // The task index keeps a delete for good (`tasks::store`); a restore is the one way back.
    // The Thread DO already rewrote the row during the import, so only the mark is left.
    ctx.db
        .execute(
            "UPDATE tasks SET deleted_at = NULL WHERE org_id = ? AND thread_id = ?",
            &[org.into(), thread_id.into()],
        )
        .await
        .map_err(db_error)?;
    Ok(None)
}
