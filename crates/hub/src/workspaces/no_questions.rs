//! M4-014a: a task in a cloud workspace that names no permission mode runs without approval
//! questions (`bypassPermissions`), unless the workspace could push to a repo that is not known
//! to be private and [`ON_PUBLIC_REPOS`] is off: then it asks (`default`), because an agent that
//! asks no one could push the workspace's copied Claude sign-in there. A person's own machine is
//! not a cloud workspace and keeps asking.

use serde_json::Value;

use crate::db::{Db, Row};
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;

/// Whether tasks in a workspace that can push to a public (or unknown) repo also run without
/// questions. On (Jacob, Dec 25: "All repos", "Really whatever is connected"), with the
/// credential check on commits and pushes (M4-014d). Off: only workspaces whose repos are all
/// private, or that have no GitHub credential, do.
pub const ON_PUBLIC_REPOS: bool = true;

/// The mode a cloud workspace's task gets when it names none.
pub fn mode_for(public_repos: bool) -> &'static str {
    if public_repos && !ON_PUBLIC_REPOS {
        "default"
    } else {
        "bypassPermissions"
    }
}

/// The mode a thread on `machine_id` gets when it names none: `None` off a cloud workspace's
/// sandbox machine (the thread's own default applies), else [`mode_for`] that workspace, and
/// `default` for a sandbox machine no workspace of the org has.
pub async fn default_for_machine(
    db: &impl Db,
    org_id: &str,
    machine_id: &str,
) -> Result<Option<&'static str>, ApiError> {
    if !machine_id.starts_with("mch_ws_") {
        return Ok(None);
    }
    let rows = db
        .query(
            "SELECT id, public_repos FROM workspaces WHERE org_id = ? AND kind = 'cloud'",
            &[org_id.into()],
        )
        .await
        .map_err(|error| ApiError::internal(format!("workspaces: {error}")))?;
    for row in &rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if sandbox_machine_id(org_id, id) == machine_id {
            return Ok(Some(mode_for(public_of(row))));
        }
    }
    Ok(Some("default"))
}

/// A workspace row's `public_repos`, true when it is missing.
pub fn public_of(row: &Row) -> bool {
    row.get("public_repos").and_then(Value::as_i64) != Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cloud_workspace_asks_no_questions() {
        assert!(ON_PUBLIC_REPOS);
        assert_eq!(mode_for(true), "bypassPermissions");
        assert_eq!(mode_for(false), "bypassPermissions");
    }
}
