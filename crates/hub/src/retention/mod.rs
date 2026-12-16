//! Retention of thread events (M2-012c, plan §4.2 "Retention and privacy").
//!
//! - `GET /v1/retention` (viewer): `{event_retention_days, terminal_retention_days}` of the
//!   caller's org (defaults 90 and 30, D1 `orgs`).
//! - `PUT /v1/retention {event_retention_days?, terminal_retention_days?}` (admin): each 1 to
//!   3650; audited as `org.retention.set` with the old and new values.
//! - [`sweep_page`]: the hourly cron's step. It walks `thread_hosts` in `thread_id` order,
//!   [`SWEEP_PAGE`] threads a run from the cursor in D1 `retention_sweep`, and asks each
//!   thread's DO to prune with its org's periods (`ThreadCore::prune`): events older than the
//!   event period go as a prefix cut at a task boundary, terminal output older than the
//!   terminal period is cleared in place. At the end of the table the cursor starts over.
//!
//! `routes` (wasm32 only) is the axum glue and the Thread DO calls.

use std::future::Future;

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::policy::OrgPolicy;
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Role, int, text};
use crate::threads::{ApiError, DAY_MS};

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

/// Threads per cron run.
pub const SWEEP_PAGE: usize = 50;
/// The longest period an org may set, in days (ten years).
pub const MAX_DAYS: i64 = 3650;

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("retention: {error}"))
}

/// The routes and their role.
pub fn retention_policy(method: &str, path: &str) -> Option<OrgPolicy> {
    match (method, path.trim_end_matches('/')) {
        ("GET", "/v1/retention") => Some(OrgPolicy {
            role: Role::Viewer,
            action: None,
            target: None,
        }),
        ("PUT", "/v1/retention") => Some(OrgPolicy {
            role: Role::Admin,
            action: Some("org.retention.set"),
            target: None,
        }),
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
    let policy = retention_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated route: status and body.
pub async fn handle(
    db: &impl Db,
    caller: &Principal,
    method: &str,
    body: &Value,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    match method {
        "GET" => Ok((200, periods(db, &caller.org_id).await?)),
        "PUT" => Ok((200, set(db, caller, body, request_id).await?)),
        _ => Err(ApiError::not_found(format!("no route for {method}"))),
    }
}

async fn periods(db: &impl Db, org_id: &str) -> Result<Value, ApiError> {
    let rows = db
        .query(
            "SELECT event_retention_days, terminal_retention_days FROM orgs WHERE id = ?",
            &[org_id.into()],
        )
        .await
        .map_err(db_error)?;
    let row = rows
        .first()
        .ok_or_else(|| ApiError::not_found(format!("no org {org_id}")))?;
    Ok(json!({
        "event_retention_days": int(row, "event_retention_days").map_err(db_error)?,
        "terminal_retention_days": int(row, "terminal_retention_days").map_err(db_error)?,
    }))
}

fn days(body: &Value, field: &str) -> Result<Option<i64>, ApiError> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_i64() {
            Some(days) if (1..=MAX_DAYS).contains(&days) => Ok(Some(days)),
            _ => Err(ApiError::invalid_request(format!(
                "{field} is a whole number of days from 1 to {MAX_DAYS}"
            ))),
        },
    }
}

async fn set(
    db: &impl Db,
    caller: &Principal,
    body: &Value,
    request_id: &str,
) -> Result<Value, ApiError> {
    let object = body
        .as_object()
        .ok_or_else(|| ApiError::invalid_request("the body is a JSON object"))?;
    if let Some(field) = object
        .keys()
        .find(|key| !["event_retention_days", "terminal_retention_days"].contains(&key.as_str()))
    {
        return Err(ApiError::invalid_request(format!("unknown field {field}")));
    }
    let events = days(body, "event_retention_days")?;
    let terminal = days(body, "terminal_retention_days")?;
    if events.is_none() && terminal.is_none() {
        return Err(ApiError::invalid_request(
            "set event_retention_days, terminal_retention_days or both",
        ));
    }
    let before = periods(db, &caller.org_id).await?;
    db.execute(
        "UPDATE orgs SET \
         event_retention_days = COALESCE(?, event_retention_days), \
         terminal_retention_days = COALESCE(?, terminal_retention_days), \
         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
         WHERE id = ?",
        &[
            events.map_or(Param::Null, Param::Int),
            terminal.map_or(Param::Null, Param::Int),
            caller.org_id.as_str().into(),
        ],
    )
    .await
    .map_err(db_error)?;
    let after = periods(db, &caller.org_id).await?;
    audit::record(
        db,
        &Event::by(
            caller,
            "org.retention.set",
            "org",
            &caller.org_id,
            request_id,
            json!({ "before": before, "after": after }),
        ),
    )
    .await?;
    Ok(after)
}

/// What the sweep needs of the Thread DOs.
pub trait Pruner {
    /// `POST /internal/threads/{id}/prune`: the DO's status and answer.
    fn prune(
        &self,
        thread_id: &str,
        events_ttl_ms: u64,
        terminal_ttl_ms: u64,
    ) -> impl Future<Output = Result<(u16, Value), ApiError>>;
}

/// One cron run's totals.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub threads: usize,
    pub pruned_events: u64,
    pub cleared_terminal: u64,
    pub failed: usize,
    /// The sweep reached the end of `thread_hosts`; the next run starts over.
    pub wrapped: bool,
}

fn ttl_ms(days: i64) -> u64 {
    u64::try_from(days)
        .unwrap_or(1)
        .max(1)
        .saturating_mul(DAY_MS)
}

/// One page of the sweep (module docs). A thread whose DO fails is counted and passed over;
/// the next lap tries it again.
pub async fn sweep_page(
    db: &impl Db,
    pruner: &impl Pruner,
    now_ms: i64,
) -> Result<SweepReport, ApiError> {
    let cursor = db
        .query(
            "SELECT after_thread_id FROM retention_sweep WHERE id = 1",
            &[],
        )
        .await
        .map_err(db_error)?;
    let after = match cursor.first() {
        Some(row) => text(row, "after_thread_id").map_err(db_error)?,
        None => String::new(),
    };
    let limit = i64::try_from(SWEEP_PAGE).unwrap_or(50);
    let hosts = db
        .query(
            "SELECT h.thread_id AS thread_id, o.event_retention_days AS events, \
             o.terminal_retention_days AS terminal \
             FROM thread_hosts h JOIN orgs o ON o.id = h.org_id \
             WHERE h.thread_id > ? ORDER BY h.thread_id LIMIT ?",
            &[after.as_str().into(), Param::Int(limit)],
        )
        .await
        .map_err(db_error)?;
    let mut report = SweepReport::default();
    let mut last = after;
    for host in &hosts {
        let thread_id = text(host, "thread_id").map_err(db_error)?;
        let events = int(host, "events").map_err(db_error)?;
        let terminal = int(host, "terminal").map_err(db_error)?;
        report.threads += 1;
        match pruner
            .prune(&thread_id, ttl_ms(events), ttl_ms(terminal))
            .await
        {
            Ok((200, answer)) => {
                report.pruned_events += answer["pruned_events"].as_u64().unwrap_or(0);
                report.cleared_terminal += answer["cleared_terminal"].as_u64().unwrap_or(0);
            }
            // A thread the DO no longer knows has nothing to prune.
            Ok((404, _)) => {}
            Ok(_) | Err(_) => report.failed += 1,
        }
        last = thread_id;
    }
    report.wrapped = hosts.len() < SWEEP_PAGE;
    let next = if report.wrapped { String::new() } else { last };
    db.execute(
        "UPDATE retention_sweep SET after_thread_id = ?, updated_at_ms = ? WHERE id = 1",
        &[next.as_str().into(), Param::Int(now_ms)],
    )
    .await
    .map_err(db_error)?;
    Ok(report)
}
