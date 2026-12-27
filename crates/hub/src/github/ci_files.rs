//! The per-repository switch that lets agents change CI files (M1A-017e).
//!
//! GitHub refuses a push that adds or changes a file under `.github/workflows/` unless the token
//! has the `workflows` permission. A repository's switch is on unless an owner or admin turned
//! it off ([`put`]): then its tokens ask GitHub for `workflows: write`
//! ([`crate::github::app::token_request_body_ci`]). Repositories that are off get tokens
//! without it, minted apart. An installation that was never given the permission still gives a
//! token, without it ([`crate::github::app::GithubApp::mint_ci`]), and [`list`] says which
//! owners lack it.
//!
//! A CI file runs on GitHub with that repository's saved keys (Actions secrets) in reach, so the
//! settings page says so next to the switch.
//!
//! | Route                                | Auth                                       |
//! | ------------------------------------ | ------------------------------------------ |
//! | `GET /v1/github/repo-settings`       | viewer: the repos turned off, the gaps     |
//! | `PUT /v1/github/repo-settings/{owner}/{name}` | owner or admin, and a GitHub admin of the repo: `{"ci_files": bool}` |

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, text};
use crate::github::accounts::RepoAccess;
use crate::threads::ApiError;

/// The permission a CI file change needs.
pub const WORKFLOWS: &str = "workflows";

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("repository settings: {error}"))
}

/// `owner/name`, lowercase, when both parts are GitHub names (letters, digits, `-`, `_`, `.`).
pub fn repo_key(owner: &str, name: &str) -> Option<String> {
    let ok = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}").to_ascii_lowercase())
}

/// The org's repositories with the switch turned off (`owner/name`, lowercase).
pub async fn off_repos(db: &impl Db, org_id: &str) -> Result<Vec<String>, ApiError> {
    let rows = db
        .query(
            "SELECT repo FROM repo_settings WHERE org_id = ? AND ci_files = 0 ORDER BY repo",
            &[org_id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.iter()
        .map(|row| text(row, "repo").map_err(db_error))
        .collect()
}

/// Whether `owner/name` may have CI files changed: on unless it is in `off`.
pub fn allowed(off: &[String], owner: &str, name: &str) -> bool {
    let key = format!("{owner}/{name}").to_ascii_lowercase();
    !off.contains(&key)
}

/// Notes what the last tokens showed: `owners` asked for the permission, `missing` of them were
/// refused it. A refusal is kept; a grant clears it.
pub async fn note_grants(
    db: &impl Db,
    org_id: &str,
    owners: &[(String, bool)],
    now_ms: u64,
) -> Result<(), ApiError> {
    for (owner, granted) in owners {
        let owner = owner.to_ascii_lowercase();
        if *granted {
            db.execute(
                "DELETE FROM github_app_gaps WHERE org_id = ? AND owner = ? AND permission = ?",
                &[org_id.into(), owner.as_str().into(), WORKFLOWS.into()],
            )
            .await
            .map_err(db_error)?;
        } else {
            db.execute(
                "INSERT INTO github_app_gaps (org_id, owner, permission, seen_at_ms) \
                 VALUES (?, ?, ?, ?) ON CONFLICT (org_id, owner, permission) \
                 DO UPDATE SET seen_at_ms = excluded.seen_at_ms",
                &[
                    org_id.into(),
                    owner.as_str().into(),
                    WORKFLOWS.into(),
                    Param::Int(i64::try_from(now_ms).unwrap_or(i64::MAX)),
                ],
            )
            .await
            .map_err(db_error)?;
        }
    }
    Ok(())
}

/// `GET /v1/github/repo-settings`: the repos turned off, the owners whose GitHub App lacks the
/// permission, and whether the caller may change the switch. Viewer.
pub async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let org_id = caller.org_id.as_str();
    let off = off_repos(db, org_id).await?;
    let gaps = db
        .query(
            "SELECT owner, seen_at_ms FROM github_app_gaps WHERE org_id = ? AND permission = ? \
             ORDER BY owner",
            &[org_id.into(), WORKFLOWS.into()],
        )
        .await
        .map_err(db_error)?;
    let missing: Vec<Value> = gaps
        .iter()
        .map(|row: &Row| -> Result<Value, ApiError> {
            Ok(json!({
                "owner": text(row, "owner").map_err(db_error)?,
                "permission": WORKFLOWS,
                "seen_at_ms": int(row, "seen_at_ms").map_err(db_error)?,
            }))
        })
        .collect::<Result<_, _>>()?;
    Ok(json!({
        "ci_files_default": true,
        "ci_files_off": off,
        "app_missing": missing,
        // Also needs GitHub admin of the repository, checked on the change.
        "can_change": caller.role.allows(Role::Admin),
    }))
}

/// `PUT /v1/github/repo-settings/{owner}/{name}` `{"ci_files": bool}`: turns the switch on or off for
/// that repository. A Laelaps owner or admin who is also an admin of the repository on GitHub
/// (through one of their connected GitHub accounts, `access`); audited as `repo.ci_files`.
#[allow(clippy::too_many_arguments)]
pub async fn put(
    db: &impl Db,
    access: &dyn RepoAccess,
    caller: &Principal,
    owner: &str,
    name: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<Value, ApiError> {
    caller.require(Role::Admin)?;
    let repo = repo_key(owner, name)
        .ok_or_else(|| ApiError::invalid_request("the repository must be owner/name"))?;
    let Some(on) = body.get("ci_files").and_then(Value::as_bool) else {
        return Err(ApiError::invalid_request("ci_files must be true or false"));
    };
    if !access.is_admin(&caller.user_id, &repo, now_ms).await? {
        return Err(ApiError::new(
            403,
            "forbidden",
            format!(
                "only an admin of {repo} on GitHub can change this; connect a GitHub account that \
                 is one"
            ),
        ));
    }
    db.execute(
        "INSERT INTO repo_settings (org_id, repo, ci_files, updated_by, updated_at_ms) \
         VALUES (?, ?, ?, ?, ?) ON CONFLICT (org_id, repo) DO UPDATE SET \
         ci_files = excluded.ci_files, updated_by = excluded.updated_by, \
         updated_at_ms = excluded.updated_at_ms",
        &[
            caller.org_id.as_str().into(),
            repo.as_str().into(),
            Param::Int(i64::from(on)),
            caller.user_id.as_str().into(),
            Param::Int(now_ms),
        ],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "repo.ci_files",
            "repo",
            &repo,
            request_id,
            json!({ "ci_files": on }),
        ),
    )
    .await?;
    Ok(json!({ "repo": repo, "ci_files": on }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repo_key_is_lowercase_owner_and_name() {
        assert_eq!(
            repo_key("HowlerOps", "Laelaps").as_deref(),
            Some("howlerops/laelaps")
        );
        assert_eq!(
            repo_key("o", "my.repo_1-x").as_deref(),
            Some("o/my.repo_1-x")
        );
        assert_eq!(repo_key("o", ""), None);
        assert_eq!(repo_key("o", ".."), None);
        assert_eq!(repo_key("o/x", "r"), None);
        assert_eq!(repo_key("o", "r%2F"), None);
    }

    #[test]
    fn every_repo_is_on_unless_turned_off() {
        let off = vec!["howlerops/teumi".to_owned()];
        assert!(allowed(&off, "howlerops", "laelaps"));
        assert!(!allowed(&off, "HowlerOps", "Teumi"));
        assert!(allowed(&[], "anyone", "anything"));
    }
}
