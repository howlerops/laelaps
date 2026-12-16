//! Who may open an `sm connect` pipe (docs/specs/connect.md §2, check 2 and 3), over `Db` so it
//! is native-tested. The route (`routes.rs`) forwards the upgrade to the target's Machine DO
//! only after [`authorize`] said yes; the DO then relays frames (`do/machine.rs`).

use protocol::tunnel::ConnectFrom;
use serde_json::json;

use crate::audit::{self, Event};
use crate::db::{Db, DbError, text};
use crate::machines::credential::hash;
use crate::threads::ApiError;

/// A pipe the hub allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed {
    /// The target machine's id (the Machine DO to forward to).
    pub target_id: String,
    pub org_id: String,
    /// The caller, as the runner is told (`exec_open.from`).
    pub from: ConnectFrom,
    /// The device that approved the caller's pairing (the audit actor's device).
    pub device_id: String,
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("connect: {error}"))
}

fn refused() -> ApiError {
    ApiError::new(
        403,
        "forbidden",
        "this machine may not connect to that one: both must be paired by the same person in the same org",
    )
}

/// Check 2 of §2: the caller's credential names a live paired device machine, and `target` (an
/// id or a name) is another live paired device machine of the same org approved by the same
/// user. A target of another user or another org reads as missing, so nothing leaks.
pub async fn authorize(
    db: &impl Db,
    authorization: Option<&str>,
    target: &str,
) -> Result<Allowed, ApiError> {
    let credential = crate::auth::bearer_token(authorization)
        .ok_or_else(|| ApiError::unauthorized("missing machine credential"))?;
    let callers = db
        .query(
            "SELECT m.id AS id, m.org_id AS org_id, m.name AS name, \
             p.approved_by_user_id AS user_id, p.approved_by_device_id AS device_id \
             FROM machines m JOIN device_pairings p ON p.machine_id = m.id \
             WHERE m.credential_hash = ? AND m.origin = 'device' AND m.revoked_at IS NULL",
            &[hash(credential).into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(caller) = callers.first() else {
        // A machine made with the admin API (CI, sandboxes) has no person behind it.
        return Err(refused());
    };
    let caller_id = text(caller, "id").map_err(db_failure)?;
    let org_id = text(caller, "org_id").map_err(db_failure)?;
    let user_id = text(caller, "user_id").map_err(db_failure)?;
    let targets = db
        .query(
            "SELECT m.id AS id FROM machines m JOIN device_pairings p ON p.machine_id = m.id \
             WHERE m.org_id = ? AND (m.id = ? OR m.name = ?) AND m.origin = 'device' \
             AND m.revoked_at IS NULL AND p.approved_by_user_id = ? ORDER BY m.id",
            &[
                org_id.as_str().into(),
                target.into(),
                target.into(),
                user_id.as_str().into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    let target_id = match targets.as_slice() {
        [] => return Err(ApiError::not_found(format!("no machine {target} of yours"))),
        [one] => text(one, "id").map_err(db_failure)?,
        _ => {
            return Err(ApiError::new(
                409,
                "ambiguous",
                format!("more than one of your machines is named {target}; use its id"),
            ));
        }
    };
    if target_id == caller_id {
        return Err(ApiError::invalid_request(
            "a machine cannot connect to itself",
        ));
    }
    Ok(Allowed {
        target_id,
        org_id,
        from: ConnectFrom {
            machine_id: caller_id,
            machine_name: text(caller, "name").map_err(db_failure)?,
            user_id,
        },
        device_id: text(caller, "device_id").map_err(db_failure)?,
    })
}

/// Check 3 of §2: the audit row of an allowed pipe. Written before the upgrade is forwarded.
/// The line comes later, in the socket's first frame, so the runner's own audit log keeps it.
pub async fn record(db: &impl Db, allowed: &Allowed, request_id: &str) -> Result<(), ApiError> {
    let detail = json!({
        "from_machine_id": allowed.from.machine_id,
        "from_machine_name": allowed.from.machine_name,
    });
    audit::record(
        db,
        &Event {
            org_id: &allowed.org_id,
            actor_user_id: &allowed.from.user_id,
            actor_device_id: &allowed.device_id,
            action: "machine.connect",
            target_kind: "machine",
            target_id: &allowed.target_id,
            request_id,
            detail,
        },
    )
    .await
}
