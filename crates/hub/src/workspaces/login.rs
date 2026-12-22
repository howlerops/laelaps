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

use serde_json::Value;

use crate::auth::Principal;
use crate::db::Db;
use crate::threads::ApiError;
use crate::workspace_do::WorkspaceControl;
use crate::workspace_do::credential::sandbox_machine_id;

/// The harness that runs Claude Code on its owner's login (the runner's `harness::CLAUDE_CODE`).
pub const CLAUDE_CODE_AGENT: &str = "claude-code";

/// The agents that can run on sign-ins kept in a workspace (Claude Code's Claude login; Codex's,
/// oh-my-pi's and Teumi's ChatGPT sign-ins, M4-009a). Their threads on a cloud workspace are the
/// owner's alone, since each sign-in is that person's own.
pub const SIGNED_IN_AGENTS: &[&str] = &[CLAUDE_CODE_AGENT, "codex", "omp", "teumi"];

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
    match source.login_present().await {
        Ok(true) => Ok(()),
        Ok(false) => Err(ApiError::new(
            409,
            "invalid_state",
            "login_from: that workspace has no Claude token to copy. Open its terminal, sign in \
             (program=login), then run program=setup-token, and keep it running or asleep",
        )),
        Err(error) => Err(ApiError::new(
            502,
            "sandbox_error",
            format!("login_from: {}", error.message),
        )),
    }
}

/// Checks that `principal` may start a thread with `body` on `machine_id`. On a cloud workspace's
/// sandbox machine, a thread with an agent that can use the workspace's own sign-ins
/// ([`SIGNED_IN_AGENTS`]: Claude Code's Claude login, and the ChatGPT sign-ins of Codex,
/// oh-my-pi and Teumi, M4-009a), or any thread on a workspace that holds a copied login, is the
/// workspace owner's alone (`403`). Other machines,
/// and other threads, are not checked here.
pub async fn guard_thread(
    db: &impl Db,
    principal: &Principal,
    machine_id: &str,
    body: &Value,
) -> Result<(), ApiError> {
    if !machine_id.starts_with("mch_ws_") {
        return Ok(());
    }
    let signed_in = body
        .get("agent")
        .and_then(Value::as_str)
        // No agent named: the runner's default (omp) can use the sign-ins too.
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
