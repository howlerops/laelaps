//! Whose computer a machine is. A person's own computer (`kind = 'local'`) runs tasks with that
//! person's files, sign-ins and plans, so nobody else in the org starts, steers or answers a task
//! there, whatever their role: reading stays open to the org. Cloud workspaces have the same rule
//! by their owner (`workspaces::login`).

use serde_json::Value;

use crate::auth::Principal;
use crate::db::{Db, DbError, Role};
use crate::threads::ApiError;

const REFUSED: &str = "only the person whose computer this is can do that: tasks there run with \
    that person's files and sign-ins";

fn failed(error: DbError) -> ApiError {
    ApiError::internal(format!("machines: {error}"))
}

/// Whether `caller` is the person behind a local machine: who paired it, or made it with the
/// admin API. One with nobody on record is the org owner's alone.
pub fn is_theirs(caller: &Principal, person: Option<&str>) -> bool {
    match person {
        Some(person) => person == caller.user_id,
        None => caller.role == Role::Owner,
    }
}

/// `403` when `machine_id` is another person's own computer. An unknown machine and a sandbox are
/// left to the checks their callers have.
pub async fn guard(db: &impl Db, caller: &Principal, machine_id: &str) -> Result<(), ApiError> {
    let rows = db
        .query(
            "SELECT approved_by_user_id FROM machines WHERE id = ? AND org_id = ? AND kind = 'local'",
            &[machine_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    if is_theirs(
        caller,
        row.get("approved_by_user_id").and_then(Value::as_str),
    ) {
        return Ok(());
    }
    Err(ApiError::new(403, "forbidden", REFUSED))
}
