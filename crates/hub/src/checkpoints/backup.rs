//! Turn backups, named checkpoints, pruning and restore (M1A-012), over any [`Db`] and
//! [`WorkspaceControl`], so the native tests drive them with the Workspace DO fake.

use serde_json::{Map, Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, text};
use crate::threads::ApiError;
use crate::workspace_do::credential::{SANDBOX_KIND, sandbox_machine_id};
use crate::workspace_do::{
    BackupHandle, BackupRequest, DeleteBackupRequest, ErrorCode, ExecRequest, FORGET_BATCH,
    ForgetRequest, ForgetResponse, RestoreBackupRequest, WorkspaceControl, WorkspaceError,
};

/// Unnamed (turn) checkpoints kept per workspace; older ones lose their backup and their row.
pub const KEEP: usize = 20;
/// The directory each checkpoint backs up and restores.
pub const WORKSPACE_DIR: &str = "/workspace";
/// Where a restore tells the runner which checkpoint it restored (`<id> <label>`), outside
/// `/workspace` and the runner's state; kept in step with the runner's `RESTORED_MARKER`.
pub const RESTORED_MARKER: &str = "/home/runner/.sm-restored";
/// The script that writes the marker: the id and label come as arguments, never in the script.
const MARKER_SCRIPT: &str = "printf '%s %s\\n' \"$1\" \"$2\" > /home/runner/.sm-restored";

const MAX_LABEL_CHARS: usize = 256;
const MAX_NAME_CHARS: usize = 128;
const MAX_REF_CHARS: usize = 256;
const MAX_COMMITS: usize = 64;
const COLUMNS: &str = "id, workspace_id, thread_id, task_id, turn, label, name, handle, git_ref, \
                       commits, created_at, restored_at";

/// A sandbox runner, by its machine credential: the org and the workspace it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineCaller {
    pub org_id: String,
    pub machine_id: String,
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("checkpoints: {error}"))
}

fn workspace_failure(error: WorkspaceError) -> ApiError {
    ApiError::new(error.code.http_status(), error.code.as_str(), error.message)
}

/// Checks `Authorization: Bearer smm_…` for `workspace_id`: the credential must be the current
/// one of a live sandbox machine (D1 keeps its hash; every start and wake replaces it), and that
/// machine must be the workspace's (`sandbox_machine_id(org, workspace)`).
pub async fn machine_caller(
    db: &impl Db,
    authorization: Option<&str>,
    workspace_id: &str,
) -> Result<MachineCaller, ApiError> {
    let credential = crate::auth::bearer_token(authorization)
        .filter(|token| token.starts_with(crate::machines::credential::CREDENTIAL_PREFIX))
        .ok_or_else(|| ApiError::unauthorized("missing machine credential"))?;
    let rows = db
        .query(
            "SELECT id, org_id FROM machines WHERE credential_hash = ? AND kind = ? \
             AND revoked_at IS NULL",
            &[
                crate::machines::credential::hash(credential).into(),
                SANDBOX_KIND.into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::unauthorized(
            "unknown or revoked machine credential",
        ));
    };
    let machine_id = text(row, "id").map_err(db_failure)?;
    let org_id = text(row, "org_id").map_err(db_failure)?;
    if sandbox_machine_id(&org_id, workspace_id) != machine_id {
        return Err(ApiError::new(
            403,
            "forbidden",
            "this machine does not run that workspace",
        ));
    }
    Ok(MachineCaller { org_id, machine_id })
}

/// The org's cloud workspace `workspace_id` exists and is not archived, or `404`.
async fn check_workspace(db: &impl Db, org_id: &str, workspace_id: &str) -> Result<(), ApiError> {
    let found = db
        .query(
            "SELECT 1 AS found FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud' \
             AND status != 'archived'",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    if found.is_empty() {
        return Err(ApiError::not_found("no such workspace"));
    }
    Ok(())
}

fn short_text(body: &Value, field: &str, max: usize) -> Result<Option<String>, ApiError> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value))
            if !value.trim().is_empty()
                && value.chars().count() <= max
                && !value.chars().any(char::is_control) =>
        {
            Ok(Some(value.clone()))
        }
        Some(_) => Err(ApiError::invalid_request(format!(
            "{field} must be 1 to {max} characters of text"
        ))),
    }
}

fn id_field(body: &Value, field: &str) -> Result<String, ApiError> {
    body.get(field)
        .and_then(Value::as_str)
        .filter(|id| protocol::turn_event::is_valid_id(id))
        .map(str::to_owned)
        .ok_or_else(|| ApiError::invalid_request(format!("{field} must be an id")))
}

/// One turn checkpoint as the runner sends it.
struct TurnAsk {
    thread_id: String,
    task_id: String,
    turn: u64,
    label: String,
    git_ref: Option<String>,
    commits: Option<String>,
}

fn turn_ask(body: &Value) -> Result<TurnAsk, ApiError> {
    let turn = body
        .get("turn")
        .and_then(Value::as_u64)
        .filter(|turn| (1..=i64::MAX as u64).contains(turn))
        .ok_or_else(|| ApiError::invalid_request("turn must be a whole number from 1"))?;
    let label = short_text(body, "label", MAX_LABEL_CHARS)?
        .ok_or_else(|| ApiError::invalid_request("label is missing"))?;
    let git_ref = short_text(body, "git_ref", MAX_REF_CHARS)?;
    let commits = match body.get("commits") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map))
            if map.len() <= MAX_COMMITS
                && map.iter().all(|(dir, commit)| {
                    !dir.is_empty()
                        && dir.len() <= 128
                        && commit.as_str().is_some_and(|sha| {
                            (4..=64).contains(&sha.len())
                                && sha.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                }) =>
        {
            (!map.is_empty()).then(|| Value::Object(map.clone()).to_string())
        }
        Some(_) => {
            return Err(ApiError::invalid_request(
                "commits must map at most 64 directories to commit ids",
            ));
        }
    };
    Ok(TurnAsk {
        thread_id: id_field(body, "thread_id")?,
        task_id: id_field(body, "task_id")?,
        turn,
        label,
        git_ref,
        commits,
    })
}

/// `POST /v1/workspaces/{id}/checkpoints` from the workspace's sandbox runner (machine
/// credential): backs up `/workspace`, records the turn checkpoint, prunes, and answers `201
/// {checkpoint_id, backup_handle, checkpoint}`.
pub async fn record_turn(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    caller: &MachineCaller,
    workspace_id: &str,
    body: &Value,
) -> Result<(u16, Value), ApiError> {
    let ask = turn_ask(body)?;
    let handle = backup(workspace, &ask.label).await?;
    let id = crate::auth::token::new_id("cp")?;
    insert(
        db,
        &caller.org_id,
        workspace_id,
        &id,
        &handle,
        &[
            ask.thread_id.as_str().into(),
            ask.task_id.as_str().into(),
            Param::Int(i64::try_from(ask.turn).unwrap_or(i64::MAX)),
            ask.label.as_str().into(),
            Param::Null,
            Param::opt(ask.git_ref),
            Param::opt(ask.commits),
        ],
    )
    .await?;
    prune(db, workspace, &caller.org_id, workspace_id).await;
    let checkpoint = load(db, &caller.org_id, workspace_id, &id)
        .await?
        .ok_or_else(|| ApiError::internal("the checkpoint was not stored"))?;
    Ok((
        201,
        json!({
            "checkpoint_id": id,
            "backup_handle": handle.id,
            "checkpoint": view(&checkpoint)?,
        }),
    ))
}

/// `POST /v1/workspaces/{id}/checkpoints` `{name}` with a session token: a named checkpoint,
/// never pruned. Admin; audited as `workspace.checkpoint_create`.
pub async fn create_named(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    body: &Value,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    caller.require(Role::Admin)?;
    check_workspace(db, &caller.org_id, workspace_id).await?;
    let name = short_text(body, "name", MAX_NAME_CHARS)?
        .ok_or_else(|| ApiError::invalid_request("name is missing"))?;
    let label = format!("name:{name}");
    let handle = backup(workspace, &label).await?;
    let id = crate::auth::token::new_id("cp")?;
    insert(
        db,
        &caller.org_id,
        workspace_id,
        &id,
        &handle,
        &[
            Param::Null,
            Param::Null,
            Param::Null,
            label.as_str().into(),
            name.as_str().into(),
            Param::Null,
            Param::Null,
        ],
    )
    .await?;
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.checkpoint_create",
            "workspace",
            workspace_id,
            request_id,
            json!({ "checkpoint_id": id, "name": name }),
        ),
    )
    .await?;
    let checkpoint = load(db, &caller.org_id, workspace_id, &id)
        .await?
        .ok_or_else(|| ApiError::internal("the checkpoint was not stored"))?;
    Ok((201, json!({ "checkpoint": view(&checkpoint)? })))
}

/// `GET /v1/workspaces/{id}/checkpoints`: newest first. Viewer.
pub async fn list(db: &impl Db, caller: &Principal, workspace_id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    check_workspace(db, &caller.org_id, workspace_id).await?;
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM checkpoints WHERE org_id = ? AND workspace_id = ? \
                 ORDER BY created_at DESC, rowid DESC"
            ),
            &[caller.org_id.as_str().into(), workspace_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let checkpoints = rows.iter().map(view).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "checkpoints": checkpoints }))
}

/// `POST /v1/workspaces/{id}/checkpoints/{checkpoint_id}/restore`: restores the checkpoint's
/// backup into the running sandbox, marks it restored, and tells the runner (the marker file,
/// through `exec`). Admin; audited as `workspace.checkpoint_restore`. A checkpoint of another
/// workspace or org is `404`.
pub async fn restore(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    checkpoint_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    caller.require(Role::Admin)?;
    check_workspace(db, &caller.org_id, workspace_id).await?;
    let row = load(db, &caller.org_id, workspace_id, checkpoint_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no checkpoint {checkpoint_id}")))?;
    let handle = handle_of(&row)?;
    workspace
        .restore_backup(RestoreBackupRequest {
            handle,
            dir: Some(WORKSPACE_DIR.to_owned()),
        })
        .await
        .map_err(workspace_failure)?;
    db.execute(
        "UPDATE checkpoints SET restored_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
         WHERE org_id = ? AND workspace_id = ? AND id = ?",
        &[
            caller.org_id.as_str().into(),
            workspace_id.into(),
            checkpoint_id.into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    let label = text(&row, "label").map_err(db_failure)?;
    let resync = tell_runner(workspace, checkpoint_id, &label).await;
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.checkpoint_restore",
            "workspace",
            workspace_id,
            request_id,
            json!({ "checkpoint_id": checkpoint_id, "resync": resync }),
        ),
    )
    .await?;
    let row = load(db, &caller.org_id, workspace_id, checkpoint_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no checkpoint {checkpoint_id}")))?;
    Ok(json!({ "restored": true, "resync": resync, "checkpoint": view(&row)? }))
}

/// The re-sync: writes the restored checkpoint to [`RESTORED_MARKER`] in the sandbox, where the
/// runner reads it before its next prompt. `false` (logged) when the exec failed; the restore
/// itself stands.
async fn tell_runner(workspace: &impl WorkspaceControl, checkpoint_id: &str, label: &str) -> bool {
    let request = ExecRequest {
        cmd: vec![
            "sh".to_owned(),
            "-c".to_owned(),
            MARKER_SCRIPT.to_owned(),
            "sh".to_owned(),
            checkpoint_id.to_owned(),
            label.to_owned(),
        ],
        env: None,
        cwd: None,
    };
    match workspace.exec(request).await {
        Ok(done) if done.exit_code == 0 => true,
        Ok(done) => {
            log(&format!(
                "checkpoints: the restore marker exited {}",
                done.exit_code
            ));
            false
        }
        Err(error) => {
            log(&format!("checkpoints: the restore marker failed: {error}"));
            false
        }
    }
}

fn log(message: &str) {
    #[cfg(target_arch = "wasm32")]
    worker::console_log!("{message}");
    #[cfg(not(target_arch = "wasm32"))]
    let _ = message;
}

async fn backup(workspace: &impl WorkspaceControl, label: &str) -> Result<BackupHandle, ApiError> {
    let backed = workspace
        .backup(BackupRequest {
            dir: WORKSPACE_DIR.to_owned(),
            name: Some(label.to_owned()),
        })
        .await
        .map_err(workspace_failure)?;
    Ok(backed.handle)
}

async fn insert(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
    id: &str,
    handle: &BackupHandle,
    rest: &[Param; 7],
) -> Result<(), ApiError> {
    let handle = serde_json::to_string(handle)
        .map_err(|e| ApiError::internal(format!("backup handle: {e}")))?;
    let mut params: Vec<Param> = vec![id.into(), org_id.into(), workspace_id.into()];
    params.extend(rest.iter().cloned());
    params.push(handle.into());
    db.execute(
        "INSERT INTO checkpoints (id, org_id, workspace_id, thread_id, task_id, turn, label, name, \
         git_ref, commits, handle) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &params,
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}

/// Deletes the backups and rows of the workspace's unnamed checkpoints past the newest
/// [`KEEP`]. A backup that cannot be deleted keeps its row, so a later prune tries again; one
/// already gone (`not_found`) counts as deleted.
pub async fn prune(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    org_id: &str,
    workspace_id: &str,
) {
    let old = db
        .query(
            "SELECT id, handle FROM checkpoints WHERE org_id = ? AND workspace_id = ? \
             AND name IS NULL ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET ?",
            &[org_id.into(), workspace_id.into(), Param::Int(KEEP as i64)],
        )
        .await;
    let old = match old {
        Ok(rows) => rows,
        Err(error) => {
            log(&format!("checkpoints: prune: {error}"));
            return;
        }
    };
    for row in &old {
        let (Ok(id), Ok(handle)) = (text(row, "id"), handle_of(row)) else {
            continue;
        };
        match workspace
            .delete_backup(DeleteBackupRequest { handle })
            .await
        {
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::NotFound => {}
            Err(error) => {
                log(&format!(
                    "checkpoints: deleting the backup of {id}: {error}"
                ));
                continue;
            }
        }
        if let Err(error) = db
            .execute(
                "DELETE FROM checkpoints WHERE org_id = ? AND workspace_id = ? AND id = ?",
                &[org_id.into(), workspace_id.into(), id.as_str().into()],
            )
            .await
        {
            log(&format!("checkpoints: forgetting {id}: {error}"));
        }
    }
}

/// Dec 30 (Jacob: "Delete backups too"): the workspace is being deleted. Asks its DO to delete
/// its own sleep backups and every checkpoint backup of it, then forgets the checkpoints' rows.
/// An error leaves the rows, so the workspace is not archived with them left; a backup the DO
/// cannot delete now it keeps and tries again on its own (counted in `waiting`).
pub async fn forget_all(
    db: &impl Db,
    workspace: &impl WorkspaceControl,
    org_id: &str,
    workspace_id: &str,
) -> Result<ForgetResponse, ApiError> {
    let mut total = ForgetResponse::default();
    // A checkpoint whose backup finished as the workspace stopped may land its row after the
    // first look, so look again until none is left (the DO now refuses to start or back up).
    for round in 0..3 {
        let rows = db
            .query(
                "SELECT id, handle FROM checkpoints WHERE org_id = ? AND workspace_id = ? \
                 ORDER BY created_at, rowid",
                &[org_id.into(), workspace_id.into()],
            )
            .await
            .map_err(db_failure)?;
        if rows.is_empty() && round > 0 {
            break;
        }
        let mut found: Vec<(String, Option<BackupHandle>)> = Vec::with_capacity(rows.len());
        for row in &rows {
            let Ok(id) = text(row, "id") else { continue };
            // A row whose handle cannot be read has no backup to delete.
            found.push((id, handle_of(row).ok()));
        }
        let handles: Vec<BackupHandle> = found.iter().filter_map(|(_, h)| h.clone()).collect();
        let mut batches: Vec<&[BackupHandle]> = handles.chunks(FORGET_BATCH).collect();
        if batches.is_empty() {
            batches.push(&[]);
        }
        for batch in batches {
            let done = workspace
                .forget(ForgetRequest {
                    also: batch.to_vec(),
                })
                .await
                .map_err(workspace_failure)?;
            total.deleted += done.deleted;
            // The DO's queue holds every backup still waiting, so its last answer counts them.
            total.waiting = done.waiting;
        }
        for (id, _) in &found {
            db.execute(
                "DELETE FROM checkpoints WHERE org_id = ? AND workspace_id = ? AND id = ?",
                &[org_id.into(), workspace_id.into(), id.as_str().into()],
            )
            .await
            .map_err(db_failure)?;
        }
        if rows.is_empty() {
            break;
        }
    }
    Ok(total)
}

async fn load(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
    id: &str,
) -> Result<Option<Row>, ApiError> {
    Ok(db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM checkpoints WHERE org_id = ? AND workspace_id = ? AND id = ?"
            ),
            &[org_id.into(), workspace_id.into(), id.into()],
        )
        .await
        .map_err(db_failure)?
        .into_iter()
        .next())
}

/// The newest checkpoint of `workspace_id`'s /workspace, named or not (Dec 29): what a wake of a
/// container that stopped on its own restores. `None` when there is none, or it cannot be read.
pub async fn newest(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Option<crate::workspace_do::NewestCheckpoint> {
    let rows = db
        .query(
            "SELECT handle, created_at FROM checkpoints WHERE org_id = ? AND workspace_id = ? \
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            &[org_id.into(), workspace_id.into()],
        )
        .await
        .ok()?;
    let row = rows.first()?;
    let handle = handle_of(row).ok()?;
    let at = text(row, "created_at").ok()?;
    (handle.dir == WORKSPACE_DIR).then_some(crate::workspace_do::NewestCheckpoint { handle, at })
}

fn handle_of(row: &Row) -> Result<BackupHandle, ApiError> {
    let handle = text(row, "handle").map_err(db_failure)?;
    serde_json::from_str(&handle)
        .map_err(|e| ApiError::internal(format!("stored backup handle: {e}")))
}

fn opt(row: &Row, column: &str) -> Value {
    row.get(column).cloned().unwrap_or(Value::Null)
}

/// A checkpoint as the API shows it. The backup shows its id and size, not the whole handle.
fn view(row: &Row) -> Result<Value, ApiError> {
    let handle = handle_of(row)?;
    let commits = match row.get("commits").and_then(Value::as_str) {
        Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        None => Value::Null,
    };
    let turn = match row.get("turn") {
        Some(Value::Null) | None => Value::Null,
        Some(_) => json!(int(row, "turn").map_err(db_failure)?),
    };
    let mut out = Map::new();
    for column in [
        "id",
        "workspace_id",
        "thread_id",
        "task_id",
        "label",
        "name",
        "git_ref",
        "created_at",
        "restored_at",
    ] {
        out.insert(column.to_owned(), opt(row, column));
    }
    out.insert("turn".to_owned(), turn);
    out.insert("commits".to_owned(), commits);
    out.insert(
        "backup".to_owned(),
        json!({ "id": handle.id, "size": handle.size }),
    );
    Ok(Value::Object(out))
}
