//! Sprite-style Claude logins (M4-008c, docs/ops/harness-login.md): a new cloud workspace can start
//! with a copy of its owner's Claude Code login from another of their workspaces
//! (`POST /v1/workspaces` with `login_from`), and tasks run the unmodified Claude Code on it.
//!
//! The hub never reads, stores, forwards or injects the login. It stores only which workspace a
//! copy came from (`workspaces.login_from`), checks who may ask, and names the source's Workspace
//! DO in the start request; the Workspace Worker moves the token file between the two containers
//! through its own R2 bucket.
//!
//! Anthropic's terms allow this only as one person's own use of their own Claude account. So a
//! login is its owner's alone, here enforced with `owner_user_id`:
//! - only the source's owner may copy it, into a workspace they own in the same org
//!   ([`owned_source`]);
//! - a workspace that holds a copy, and any task that runs Claude Code on a login, is its owner's
//!   alone: nobody else may start a thread on its sandbox machine ([`guard_thread`]); the terminal
//!   is the owner's only already (`terminal::authorize`).
//!
//! M4-009b: a copy also borrows the source's ChatGPT session (its Codex sign-in) when the source
//! has one (`workspaces.borrows_chatgpt`), for Codex, oh-my-pi and Teumi. The copy never holds the
//! real refresh token: its refreshes go to the source's Workspace DO, which asks
//! `POST /internal/workspaces/{source}/borrow` ([`borrow_check`]) at every refresh whether the copy
//! may still borrow, and to wake the source if it is asleep.

use serde_json::Value;

use crate::auth::Principal;
use crate::db::Db;
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;
use crate::workspace_do::{LoginKinds, WorkspaceControl};

/// The harness that runs Claude Code on its owner's login (the runner's `harness::CLAUDE_CODE`).
pub const CLAUDE_CODE_AGENT: &str = "claude-code";

/// The agents that can run on sign-ins kept in a workspace (Claude Code's Claude login; Codex's,
/// oh-my-pi's and Teumi's ChatGPT sign-ins, M4-009a). Their threads on a cloud workspace are the
/// owner's alone, since each sign-in is that person's own.
pub const SIGNED_IN_AGENTS: &[&str] = &[CLAUDE_CODE_AGENT, "codex", "omp", "teumi"];

/// The agents that run on a ChatGPT sign-in (M4-009a), and so on a borrowed one (M4-009b).
pub const CHATGPT_AGENTS: &[&str] = &["codex", "omp", "teumi"];

fn failed(error: crate::db::DbError) -> ApiError {
    ApiError::internal(format!("workspaces: {error}"))
}

/// Reads `login_from`: missing or `null` is none, else a workspace id.
pub fn parse(value: Option<&Value>) -> Result<Option<String>, ApiError> {
    match value.filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(id)) if protocol::turn_event::is_valid_id(id) => Ok(Some(id.clone())),
        Some(_) => Err(ApiError::invalid_request(
            "login_from must be the id of a cloud workspace of yours",
        )),
    }
}

/// Reads `fork_from` (M4-013a): missing or `null` is none, else a workspace id.
pub fn parse_fork(value: Option<&Value>) -> Result<Option<String>, ApiError> {
    match value.filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(id)) if protocol::turn_event::is_valid_id(id) => Ok(Some(id.clone())),
        Some(_) => Err(ApiError::invalid_request(
            "fork_from must be the id of a cloud workspace of yours",
        )),
    }
}

/// Checks that the caller owns `source_id`, a cloud workspace of their org that is not archived,
/// for a fork of it (M4-013a): its files are that person's own, like its login.
pub async fn owned_fork_source(
    db: &impl Db,
    caller: &Principal,
    source_id: &str,
) -> Result<(), ApiError> {
    let rows = db
        .query(
            "SELECT owner_user_id, status FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud'",
            &[source_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let row = rows
        .first()
        .filter(|row| row.get("status").and_then(Value::as_str) != Some("archived"))
        .ok_or_else(|| ApiError::new(404, "not_found", "fork_from: no such workspace"))?;
    if row.get("owner_user_id").and_then(Value::as_str) != Some(caller.user_id.as_str()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "fork_from: only the workspace's owner may fork it: its files are that person's own",
        ));
    }
    Ok(())
}

/// Reads `copy_setup` (M4-008d): whether a workspace made with `login_from` also copies its
/// source's settings files at each start. Missing or `null` is yes with `login_from` and no
/// without; `true` without `login_from` is `400` (there is nothing to copy from), and so is
/// anything but a boolean.
pub fn parse_copy_setup(value: Option<&Value>, login_from: bool) -> Result<bool, ApiError> {
    match value.filter(|v| !v.is_null()) {
        None => Ok(login_from),
        Some(Value::Bool(true)) if !login_from => Err(ApiError::invalid_request(
            "copy_setup copies the settings files of login_from's workspace: give login_from too, \
             or leave copy_setup out",
        )),
        Some(Value::Bool(copy)) => Ok(*copy),
        Some(_) => Err(ApiError::invalid_request(
            "copy_setup must be true or false",
        )),
    }
}

/// Checks that `caller` may copy the login of `source_id`: a cloud workspace of the caller's org,
/// not archived (`404` otherwise), that the caller owns (`403`).
pub async fn owned_source(
    db: &impl Db,
    caller: &Principal,
    source_id: &str,
) -> Result<(), ApiError> {
    let rows = db
        .query(
            "SELECT owner_user_id, status FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud'",
            &[source_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let row = rows
        .first()
        .filter(|row| row.get("status").and_then(Value::as_str) != Some("archived"))
        .ok_or_else(|| ApiError::new(404, "not_found", "login_from: no such workspace"))?;
    if row.get("owner_user_id").and_then(Value::as_str) != Some(caller.user_id.as_str()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "login_from: only the workspace's owner may copy its Claude login, which is that person's own",
        ));
    }
    Ok(())
}

/// Checks that the source's Workspace DO holds a login to copy (the setup token file): `409`
/// with what to do otherwise. Only a yes or no comes back.
pub async fn require_login(source: &impl WorkspaceControl) -> Result<(), ApiError> {
    require_logins(source, Some(CLAUDE_CODE_AGENT))
        .await
        .map(|_| ())
}

const NO_CLAUDE_TOKEN: &str = "login_from: that workspace has no Claude token to copy. Open its \
    terminal, sign in (program=login), then run program=setup-token, and keep it running or asleep";
const NO_CHATGPT: &str = "login_from: that workspace has no ChatGPT sign-in of its own to lend. \
    Open its terminal, run program=codex-login, and keep it running or asleep";
const NO_OMP_LOGIN: &str = "login_from: that workspace has neither a Claude token nor a ChatGPT \
    sign-in. Open its terminal, run program=setup-token or program=codex-login, and keep it \
    running or asleep";
const NO_TEUMI_LOGIN: &str = "login_from: Teumi needs your Claude or ChatGPT sign-in, and that \
    workspace has neither. Sign in to Claude (program=setup-token) or to ChatGPT \
    (program=codex-login) in its terminal, or on New workspace, and keep it running or asleep";

/// What the source's Workspace DO holds for a new workspace (M4-008c, M4-009b), checked against
/// the agent the new workspace's task runs (`agent`, none for no task): `claude-code` needs the
/// Claude token, Codex a ChatGPT sign-in to borrow, oh-my-pi and Teumi either the Claude token
/// (they run Claude models on it, M4-009e) or a ChatGPT sign-in, and with no task either will do.
/// `409` with what to do otherwise, `502` when the DO cannot say. Only yes or no comes back from
/// the DO.
pub async fn require_logins(
    source: &impl WorkspaceControl,
    agent: Option<&str>,
) -> Result<LoginKinds, ApiError> {
    let kinds = source.logins().await.map_err(|error| {
        ApiError::new(
            502,
            "sandbox_error",
            format!("login_from: {}", error.message),
        )
    })?;
    let missing = match agent {
        Some(CLAUDE_CODE_AGENT) if !kinds.claude => Some(NO_CLAUDE_TOKEN),
        Some("codex") if !kinds.chatgpt => Some(NO_CHATGPT),
        Some("teumi") if !kinds.chatgpt && !kinds.claude => Some(NO_TEUMI_LOGIN),
        Some("omp") if !kinds.chatgpt && !kinds.claude => Some(NO_OMP_LOGIN),
        None if !kinds.claude && !kinds.chatgpt => Some(
            "login_from: that workspace has nothing to copy: neither a Claude token \
             (program=setup-token) nor a ChatGPT sign-in (program=codex-login)",
        ),
        _ => None,
    };
    match missing {
        Some(message) => Err(ApiError::new(409, "invalid_state", message)),
        None => Ok(kinds),
    }
}

/// A 0/1 column as D1 gives it (an integer, or a float in JSON), as a yes or no.
pub fn flag(value: Option<&Value>) -> bool {
    value.is_some_and(|v| {
        v.as_i64() == Some(1) || v.as_f64() == Some(1.0) || v.as_bool() == Some(true)
    })
}

/// `POST /internal/workspaces/{source}/borrow` (M4-009b): whether the cloud workspace `copy` may
/// borrow `source`'s ChatGPT session now. The copy must not be archived, made from the source
/// (`login_from`), borrowing (`borrows_chatgpt`) and owned by the source's owner (`403`
/// otherwise); the source must be the org's and not archived (`409`). Checked at every refresh, so
/// archiving the source or anything else that breaks the pair stops the copy's refreshes. Only the
/// Workspace Worker's DOs ask (its `A2A` binding); ids only, and only yes or no comes back.
pub async fn borrow_check(
    db: &impl Db,
    org_id: &str,
    source: &str,
    copy: &str,
) -> Result<(), ApiError> {
    let rows = db
        .query(
            "SELECT id, owner_user_id, status, login_from, borrows_chatgpt FROM workspaces \
             WHERE org_id = ? AND kind = 'cloud' AND id IN (?, ?)",
            &[org_id.into(), source.into(), copy.into()],
        )
        .await
        .map_err(failed)?;
    let find = |id: &str| {
        rows.iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
    };
    let text =
        |row: &crate::db::Row, key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    let refused = |message: &str| ApiError::new(403, "forbidden", message.to_owned());
    let copy_row = find(copy)
        .filter(|row| text(row, "status").as_deref() != Some("archived"))
        .ok_or_else(|| refused("that workspace may not borrow a ChatGPT sign-in"))?;
    if text(copy_row, "login_from").as_deref() != Some(source)
        || !flag(copy_row.get("borrows_chatgpt"))
    {
        return Err(refused(
            "that workspace does not borrow this workspace's ChatGPT sign-in",
        ));
    }
    let source_row = find(source)
        .filter(|row| text(row, "status").as_deref() != Some("archived"))
        .ok_or_else(|| {
            ApiError::new(
                409,
                "invalid_state",
                "the workspace this one borrows its ChatGPT sign-in from is archived",
            )
        })?;
    let owner = text(source_row, "owner_user_id");
    if owner.is_none() || text(copy_row, "owner_user_id") != owner {
        return Err(refused(
            "only the workspace's owner may borrow its ChatGPT sign-in, which is that person's own",
        ));
    }
    Ok(())
}

/// Checks that `principal` may start a thread with `body` on `machine_id`. On a cloud workspace's
/// sandbox machine, a thread with an agent that can use the workspace's own sign-ins
/// ([`SIGNED_IN_AGENTS`]: Claude Code's Claude login, and the ChatGPT sign-ins of Codex,
/// oh-my-pi and Teumi, M4-009a), or any thread on a workspace that holds a copied login, is the
/// workspace owner's alone (`403`). A person's own computer is theirs alone, for any agent
/// (`machines::owner`). Other machines, and other threads, are not checked here.
pub async fn guard_thread(
    db: &impl Db,
    principal: &Principal,
    machine_id: &str,
    body: &Value,
) -> Result<(), ApiError> {
    if !machine_id.starts_with("mch_ws_") {
        return crate::machines::owner::guard(db, principal, machine_id).await;
    }
    let signed_in = body
        .get("agent")
        .and_then(Value::as_str)
        // No agent named (threads must name one; kept strict): the default, Teumi, can use the
        // sign-ins too.
        .is_none_or(|agent| SIGNED_IN_AGENTS.contains(&agent));
    let rows = db
        .query(
            "SELECT id, owner_user_id, login_from FROM workspaces WHERE org_id = ? AND kind = 'cloud'",
            &[principal.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let Some(row) = rows.iter().find(|row| {
        row.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| sandbox_machine_id(&principal.org_id, id) == machine_id)
    }) else {
        return Ok(());
    };
    let copied = row.get("login_from").is_some_and(|v| !v.is_null());
    if (signed_in || copied)
        && row.get("owner_user_id").and_then(Value::as_str) != Some(principal.user_id.as_str())
    {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner may run tasks there: Claude Code, Codex, oh-my-pi and Teumi run on that person's own sign-ins",
        ));
    }
    Ok(())
}

/// `GET /v1/workspaces/{id}/signins` (M7-012c): which sign-ins the workspace holds, for the New
/// workspace page's "Sign-ins" rows: `{claude, chatgpt, checked_at}`. `claude` is the saved
/// setup-token sign-in that tasks and copies use (`loginStatus.present`), `chatgpt` its own Codex
/// ChatGPT sign-in, `checked_at` when the Workspace DO last looked (ms) or `null`. The workspace's
/// owner only (`403` for anyone else in the org, `404` for another org's or an archived one), as
/// its terminal: whether someone is signed in is theirs to know. Yes or no only, nothing secret,
/// not audited. `502` when the Workspace DO cannot say.
pub async fn signins(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    workspace: &impl WorkspaceControl,
) -> Result<Value, ApiError> {
    crate::workspaces::terminal::owned(
        db,
        caller,
        workspace_id,
        "only the workspace's owner may see its sign-ins, which are that person's own",
    )
    .await?;
    let kinds = workspace.logins().await.map_err(|error| {
        ApiError::new(502, "sandbox_error", format!("signins: {}", error.message))
    })?;
    Ok(serde_json::json!({
        "claude": kinds.claude,
        "chatgpt": kinds.chatgpt,
        "checked_at": kinds.checked_at,
    }))
}

/// The thread actions that steer a task (a prompt, a run, an approval, cancel, the session, a
/// queued task's removal, a rename). On a cloud workspace only its owner takes them: the
/// workspace pushes with the owner's GitHub access and runs on the owner's sign-ins, so another
/// member of the org must not drive it (Jacob 2026-12-27: follow the repositories' own rules). A
/// person's own computer is the same, and theirs. Reading, exporting and an admin's delete stay open to the org.
pub const STEERING: &[&str] = &[
    "thread.prompt",
    "thread.cancel",
    "thread.session",
    "thread.approval.resolve",
    "thread.pending.delete",
    "thread.update",
];

/// Whose the cloud workspace is that `machine_id` is the machine of; `None` when there is none
/// (any more).
async fn owner_at(
    db: &impl Db,
    org_id: &str,
    machine_id: &str,
) -> Result<Option<Option<String>>, ApiError> {
    let rows = db
        .query(
            "SELECT id, owner_user_id FROM workspaces WHERE org_id = ? AND kind = 'cloud'",
            &[org_id.into()],
        )
        .await
        .map_err(failed)?;
    let here = |row: &&crate::db::Row| {
        row.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| sandbox_machine_id(org_id, id) == machine_id)
    };
    Ok(rows.iter().find(here).map(|row| {
        let owner = row.get("owner_user_id").and_then(Value::as_str);
        owner.map(str::to_owned)
    }))
}

/// The person who steers `thread_id`: whose cloud workspace or computer it runs on, as far as that
/// is on record. They are the one its notifications are for.
pub async fn person_of(
    db: &impl Db,
    org_id: &str,
    thread_id: &str,
) -> Result<Option<String>, ApiError> {
    let host = db
        .query(
            "SELECT h.machine_id, m.approved_by_user_id FROM thread_hosts h \
             LEFT JOIN machines m ON m.id = h.machine_id AND m.kind = 'local' \
             WHERE h.thread_id = ? AND h.org_id = ?",
            &[thread_id.into(), org_id.into()],
        )
        .await
        .map_err(failed)?;
    let Some(row) = host.first() else {
        return Ok(None);
    };
    let field = |key: &str| row.get(key).and_then(Value::as_str);
    match field("machine_id") {
        Some(machine) if machine.starts_with("mch_ws_") => {
            Ok(owner_at(db, org_id, machine).await?.flatten())
        }
        _ => Ok(field("approved_by_user_id").map(str::to_owned)),
    }
}

/// Refuses `action` on `thread_id` when its host is a cloud workspace that `principal` does not
/// own, or another person's own computer ([`STEERING`]). A thread whose workspace is gone is left
/// to the checks it had.
pub async fn guard_steer(
    db: &impl Db,
    principal: &Principal,
    thread_id: &str,
    action: &str,
) -> Result<(), ApiError> {
    if !STEERING.contains(&action) {
        return Ok(());
    }
    let host = db
        .query(
            "SELECT machine_id FROM thread_hosts WHERE thread_id = ? AND org_id = ?",
            &[thread_id.into(), principal.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let Some(machine_id) = host
        .first()
        .and_then(|row| row.get("machine_id"))
        .and_then(Value::as_str)
    else {
        return Ok(());
    };
    if !machine_id.starts_with("mch_ws_") {
        return crate::machines::owner::guard(db, principal, machine_id).await;
    }
    let Some(owner) = owner_at(db, &principal.org_id, machine_id).await? else {
        return Ok(());
    };
    if owner.as_deref() != Some(principal.user_id.as_str()) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner can do this: the workspace works with that person's GitHub access and sign-ins",
        ));
    }
    Ok(())
}
