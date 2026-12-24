//! Claude models on a Claude API key (M4-009d, docs/ops/agents-in-workspaces.md): oh-my-pi and
//! Teumi can run Claude models in a cloud workspace on a Claude API key its owner added
//! (`PUT /v1/secrets/{name}`, kind `agent_api_key`), bound on `api.anthropic.com` (M4-004), billed
//! per use by Anthropic. The Claude plan's sign-in stays Claude Code's only.
//!
//! The outbound handler injects a binding by host: on `api.anthropic.com` it drops the request's
//! own `authorization` and `x-api-key` and sets the bound key. So a key bound there in a workspace
//! that also holds, or copies, a Claude plan sign-in would turn Claude Code's plan requests into
//! API-key requests without a word. The rule, checked here: **a workspace runs on the Claude plan
//! or on a Claude API key, never both.**
//!
//! - `POST /v1/workspaces` refuses (`400`) a key binding on [`ANTHROPIC_HOST`] together with
//!   `login_from` (the plan sign-in's copy, and the ChatGPT borrow that comes with it), and
//!   beside a `claude-code` task ([`plan_or_key`]). The A2A route checks it before it asks the
//!   source's Workspace DO anything ([`body_binds_key`]).
//! - `PUT /v1/workspaces/{id}/credentials/{binding}` on [`ANTHROPIC_HOST`] refuses a workspace
//!   that copies a sign-in or waits to launch a `claude-code` task ([`check_binding_add`]), and
//!   one whose Workspace DO holds a saved Claude sign-in of its own ([`require_no_plan_sign_in`]).
//! - The terminal of a workspace with such a binding refuses Claude Code's programs
//!   ([`check_terminal`]), so no plan sign-in is made there afterwards.
//! - Every start and wake names the keys at the edge for the runner ([`EDGE_KEYS_ENV`]), which then
//!   gives omp and Teumi the placeholder key and Anthropic as their provider.

use serde_json::Value;

use crate::db::{Db, Role};
use crate::threads::ApiError;
use crate::workspace_do::{CredentialRule, WorkspaceControl};

/// The Claude API's host: a binding here is a Claude API key.
pub const ANTHROPIC_HOST: &str = "api.anthropic.com";

/// The variable a start or wake names the model keys at the edge in for the runner
/// (`harness::EDGE_KEYS_ENV`): a list of providers, never a key.
pub const EDGE_KEYS_ENV: &str = "SM_EDGE_KEYS";

/// The Claude Code terminal programs refused on a workspace with a Claude API key: each signs in
/// to, or runs on, the Claude plan.
pub const PLAN_PROGRAMS: [&str; 4] = ["login", "setup-token", "claude", "continue"];

const BOTH: &str = "a workspace runs Claude on your Claude plan sign-in or on a Claude API key, \
    never both: login_from copies the plan sign-in (and borrows the ChatGPT one), so leave \
    login_from out to bind a Claude API key on api.anthropic.com, or drop the key to copy the \
    sign-ins (docs/ops/agents-in-workspaces.md)";
const CLAUDE_CODE_ON_KEY: &str = "Claude Code runs on your Claude plan sign-in (login_from), \
    not on a Claude API key bound on api.anthropic.com: pick omp or teumi to run Claude models on \
    the key, or leave the key out (docs/ops/agents-in-workspaces.md)";

/// Checks the plan-or-key rule for a new workspace: `login_from` given, the task's agent (none
/// for no task) and whether its credentials bind a key on [`ANTHROPIC_HOST`]. `400` when both.
pub fn plan_or_key(login_from: bool, agent: Option<&str>, binds_key: bool) -> Result<(), ApiError> {
    if !binds_key {
        return Ok(());
    }
    if login_from {
        return Err(ApiError::invalid_request(BOTH));
    }
    if agent == Some(super::login::CLAUDE_CODE_AGENT) {
        return Err(ApiError::invalid_request(CLAUDE_CODE_ON_KEY));
    }
    Ok(())
}

/// Whether a `POST /v1/workspaces` body's `credentials` name [`ANTHROPIC_HOST`], read before they
/// are checked (the create checks them all again).
pub fn body_binds_key(body: &Value) -> bool {
    body.get("credentials")
        .and_then(Value::as_object)
        .is_some_and(|bindings| bindings.values().any(names_key_host))
}

/// Whether a binding body names [`ANTHROPIC_HOST`].
pub fn names_key_host(binding: &Value) -> bool {
    binding.get("host").and_then(Value::as_str) == Some(ANTHROPIC_HOST)
}

fn failed(error: crate::db::DbError) -> ApiError {
    ApiError::internal(format!("workspaces: {error}"))
}

/// For a binding added later on [`ANTHROPIC_HOST`]: `400` when the workspace copies a sign-in
/// (`login_from`) or waits to launch a `claude-code` task. A missing workspace is left to the
/// caller's own check.
pub async fn check_binding_add(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<(), ApiError> {
    let rows = db
        .query(
            "SELECT login_from, pending_task FROM workspaces WHERE id = ? AND org_id = ? \
             AND kind = 'cloud'",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let copies = row.get("login_from").is_some_and(|v| !v.is_null());
    let agent = row
        .get("pending_task")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<super::launch::Task>(text).ok())
        .map(|task| task.agent);
    plan_or_key(copies, agent.as_deref(), true)
}

/// For a binding added later on [`ANTHROPIC_HOST`]: `409` when the workspace's own Workspace DO
/// holds a saved Claude sign-in (setup-token), `502` when it cannot say. Admin first.
pub async fn require_no_plan_sign_in(
    caller: &crate::auth::Principal,
    workspace: &impl WorkspaceControl,
) -> Result<(), ApiError> {
    caller.require(Role::Admin)?;
    let kinds = workspace.logins().await.map_err(|error| {
        ApiError::new(
            502,
            "sandbox_error",
            format!(
                "could not check whether this workspace holds a Claude plan sign-in: {}",
                error.message
            ),
        )
    })?;
    if kinds.claude {
        return Err(ApiError::new(
            409,
            "invalid_state",
            "this workspace holds your saved Claude plan sign-in, so it cannot also have a Claude \
             API key on api.anthropic.com: make a new workspace for the key \
             (docs/ops/agents-in-workspaces.md)",
        ));
    }
    Ok(())
}

/// Whether the workspace has a credential binding on [`ANTHROPIC_HOST`].
pub async fn bound(db: &impl Db, org_id: &str, workspace_id: &str) -> Result<bool, ApiError> {
    let rows = db
        .query(
            "SELECT 1 AS found FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? \
             AND host = ? LIMIT 1",
            &[org_id.into(), workspace_id.into(), ANTHROPIC_HOST.into()],
        )
        .await
        .map_err(failed)?;
    Ok(!rows.is_empty())
}

/// The terminal of a workspace with a Claude API key: `400` for Claude Code's programs
/// ([`PLAN_PROGRAMS`]), which would sign in to, or run on, the Claude plan there.
pub async fn check_terminal(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
    program: &str,
) -> Result<(), ApiError> {
    if !PLAN_PROGRAMS.contains(&program) || !bound(db, org_id, workspace_id).await? {
        return Ok(());
    }
    Err(ApiError::invalid_request(format!(
        "this workspace runs Claude models on your Claude API key, so Claude Code's {program} is \
         off here: the Claude plan sign-in and a key never share a workspace. Sign in to Claude in \
         a workspace without the key (docs/ops/agents-in-workspaces.md)"
    )))
}

/// The keys at the edge a start or wake names for the runner ([`EDGE_KEYS_ENV`]): `anthropic`
/// when a rule injects on [`ANTHROPIC_HOST`], else none.
pub fn edge_keys(rules: &[CredentialRule]) -> Option<&'static str> {
    rules
        .iter()
        .any(|rule| rule.host == ANTHROPIC_HOST)
        .then_some("anthropic")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_plan_or_the_key_never_both() {
        assert!(plan_or_key(true, Some("claude-code"), false).is_ok());
        assert!(plan_or_key(false, Some("omp"), true).is_ok());
        assert!(plan_or_key(false, Some("teumi"), true).is_ok());
        assert!(plan_or_key(false, Some("claude"), true).is_ok());
        assert!(plan_or_key(false, None, true).is_ok());
        for (login, agent) in [
            (true, None),
            (true, Some("omp")),
            (false, Some("claude-code")),
        ] {
            let error = plan_or_key(login, agent, true).unwrap_err();
            assert_eq!((error.status, error.code), (400, "invalid_request"));
        }
    }

    #[test]
    fn a_body_binds_a_key_only_on_the_claude_api_host() {
        let with = |host: &str| {
            json!({ "credentials": { "k": { "host": host, "paths": ["/*"], "header": "x-api-key",
                "source": "org_credential:anthropic-key" } } })
        };
        assert!(body_binds_key(&with("api.anthropic.com")));
        assert!(!body_binds_key(&with("api.openai.com")));
        assert!(!body_binds_key(&json!({ "name": "x" })));
        assert!(!body_binds_key(&json!({ "credentials": "nope" })));
    }
}
