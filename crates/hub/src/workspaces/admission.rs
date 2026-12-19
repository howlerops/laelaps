//! Admission against the account's container limits (M4-002, PLAN-v2 §4.3 Limits & cost).
//!
//! Cloudflare caps the vCPU and memory of all live container instances of an account (defaults
//! 1,500 vCPU and 6 TiB, developers.cloudflare.com/containers/platform/limits). The hub keeps
//! its own sum, over the cloud workspaces whose `run_state` is `running`, so a start that would
//! go over waits in a queue instead of failing inside the Workspace DO. Workspaces wait in
//! `queued_at` order: a start is admitted only when it fits and none waits ahead of it.
//!
//! The sum counts a workspace from its start until it is stopped through the hub. A workspace
//! asleep (M0-011) still counts, so the sum errs high; the reaper (M4-009) releases them.

use serde_json::Value;

use crate::db::{Db, DbError};
use crate::threads::ApiError;
use crate::workspace_do::InstanceType;

/// vCPU counts in sixteenths: `lite` has 1/16 of one.
const VCPU_PARTS: u64 = 16;

/// The account limits the hub admits against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// In sixteenths of a vCPU.
    pub vcpu_16ths: u64,
    pub memory_mib: u64,
}

impl Default for Limits {
    /// Cloudflare's defaults: 1,500 vCPU and 6 TiB.
    fn default() -> Self {
        Self {
            vcpu_16ths: 1_500 * VCPU_PARTS,
            memory_mib: 6 * 1024 * 1024,
        }
    }
}

impl Limits {
    /// The limits from the Worker vars `ACCOUNT_VCPU_LIMIT` (whole vCPU) and
    /// `ACCOUNT_MEMORY_MIB_LIMIT`; a var that is unset or not a positive number keeps the default.
    pub fn from_vars(vcpu: Option<&str>, memory_mib: Option<&str>) -> Self {
        let positive = |v: Option<&str>| {
            v.and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|n| *n > 0)
        };
        let default = Self::default();
        Self {
            vcpu_16ths: positive(vcpu).map_or(default.vcpu_16ths, |n| n * VCPU_PARTS),
            memory_mib: positive(memory_mib).unwrap_or(default.memory_mib),
        }
    }
}

/// What one sandbox of `instance` takes: (vCPU in sixteenths, memory in MiB).
pub fn size(instance: InstanceType) -> (u64, u64) {
    match instance {
        InstanceType::Lite => (1, 256),
        InstanceType::Basic => (4, 1024),
        InstanceType::Standard1 => (8, 4 * 1024),
        InstanceType::Standard2 => (16, 6 * 1024),
        InstanceType::Standard3 => (32, 8 * 1024),
        InstanceType::Standard4 => (64, 12 * 1024),
    }
}

/// The vCPU and memory the running cloud workspaces take now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub vcpu_16ths: u64,
    pub memory_mib: u64,
}

impl Usage {
    /// Whether one more sandbox of `instance` fits under `limits`.
    pub fn fits(self, instance: InstanceType, limits: Limits) -> bool {
        let (vcpu, memory) = size(instance);
        self.vcpu_16ths + vcpu <= limits.vcpu_16ths && self.memory_mib + memory <= limits.memory_mib
    }
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("workspace admission: {error}"))
}

/// Parses a stored `instance`; an unknown one counts as the largest, so the sum never errs low.
pub fn parse_instance(text: &str) -> InstanceType {
    serde_json::from_value(Value::String(text.to_owned())).unwrap_or(InstanceType::Standard4)
}

/// The sum over every running cloud workspace of the account (all orgs: the limit is the
/// account's).
pub async fn usage(db: &impl Db) -> Result<Usage, ApiError> {
    let rows = db
        .query(
            "SELECT instance, COUNT(*) AS n FROM workspaces \
             WHERE kind = 'cloud' AND run_state = 'running' GROUP BY instance",
            &[],
        )
        .await
        .map_err(db_failure)?;
    let mut usage = Usage::default();
    for row in rows {
        let instance = parse_instance(
            row.get("instance")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let n = row.get("n").and_then(Value::as_u64).unwrap_or(0);
        let (vcpu, memory) = size(instance);
        usage.vcpu_16ths += vcpu * n;
        usage.memory_mib += memory * n;
    }
    Ok(usage)
}

/// Where `workspace_id` stands in the queue: 1 is next. 0 when it is not queued.
pub async fn position(db: &impl Db, workspace_id: &str) -> Result<u64, ApiError> {
    let rows = db
        .query(
            "SELECT COUNT(*) AS n FROM workspaces AS w, workspaces AS me \
             WHERE me.id = ? AND me.run_state = 'queued' AND w.run_state = 'queued' \
             AND (w.queued_at < me.queued_at OR (w.queued_at = me.queued_at AND w.id <= me.id))",
            &[workspace_id.into()],
        )
        .await
        .map_err(db_failure)?;
    Ok(rows
        .first()
        .and_then(|row| row.get("n"))
        .and_then(Value::as_u64)
        .unwrap_or(0))
}

/// Admits the queued `workspace_id` if it is next in the queue and fits: its `run_state` becomes
/// `running`. Returns `None` when admitted, else its queue position. D1 has no transaction
/// across these reads and the write, so two starts at the same moment can both be admitted;
/// Cloudflare's own limit still holds then, and the start that goes over fails in the DO.
pub async fn admit(
    db: &impl Db,
    workspace_id: &str,
    instance: InstanceType,
    limits: Limits,
) -> Result<Option<u64>, ApiError> {
    let place = position(db, workspace_id).await?;
    if place == 1 && usage(db).await?.fits(instance, limits) {
        db.execute(
            "UPDATE workspaces SET run_state = 'running', queued_at = NULL, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ? AND run_state = 'queued'",
            &[workspace_id.into()],
        )
        .await
        .map_err(db_failure)?;
        return Ok(None);
    }
    Ok(Some(place.max(1)))
}
