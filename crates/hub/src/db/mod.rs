//! The hub's D1 layer (plan §4.2): org-wide metadata behind a small async `Db` trait.
//!
//! - [`Db`] is the only thing the typed helpers ([`queries`]) talk to. It has two methods, both
//!   returning futures without a runtime: `execute` (writes, returns the changed row count) and
//!   `query` (rows as JSON objects). No tokio, no `Send` bounds (Workers are single-threaded).
//! - The Worker implements it over the `DB` binding ([`d1`], wasm32 only).
//! - Tests implement it over an in-memory SQLite that runs the same migration files
//!   ([`MIGRATIONS`]), so the unit and integration tests exercise the real schema.
//!
//! Migrations live in `crates/hub/migrations/` and are applied by
//! `wrangler d1 migrations apply DB` (wrangler.toml `migrations_dir`). Keep [`MIGRATIONS`] in
//! step with that directory: `tests/d1_schema.rs` fails if a file is missing from it.

use std::fmt;
use std::future::Future;

use serde_json::{Map, Value};

pub mod queries;
mod roles;

#[cfg(target_arch = "wasm32")]
pub mod d1;

pub use roles::{Role, UnknownRole};

/// The migration files, in apply order, embedded for the native fake and for checks. wrangler
/// applies the same files from `migrations/` on the real database.
pub const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_init.sql",
        include_str!("../../migrations/0001_init.sql"),
    ),
    (
        "0002_org_metadata.sql",
        include_str!("../../migrations/0002_org_metadata.sql"),
    ),
    (
        "0003_auth_sessions.sql",
        include_str!("../../migrations/0003_auth_sessions.sql"),
    ),
    (
        "0004_machines.sql",
        include_str!("../../migrations/0004_machines.sql"),
    ),
    (
        "0005_devices.sql",
        include_str!("../../migrations/0005_devices.sql"),
    ),
    (
        "0006_thread_hosts.sql",
        include_str!("../../migrations/0006_thread_hosts.sql"),
    ),
    (
        "0007_device_limits.sql",
        include_str!("../../migrations/0007_device_limits.sql"),
    ),
    (
        "0008_tasks_index.sql",
        include_str!("../../migrations/0008_tasks_index.sql"),
    ),
    (
        "0010_push_subscriptions.sql",
        include_str!("../../migrations/0010_push_subscriptions.sql"),
    ),
    (
        "0011_signin_links.sql",
        include_str!("../../migrations/0011_signin_links.sql"),
    ),
    (
        "0012_machine_capabilities.sql",
        include_str!("../../migrations/0012_machine_capabilities.sql"),
    ),
    (
        "0013_subscribe_tickets.sql",
        include_str!("../../migrations/0013_subscribe_tickets.sql"),
    ),
    (
        "0014_github_oauth.sql",
        include_str!("../../migrations/0014_github_oauth.sql"),
    ),
    (
        "0015_task_pending_interrupts.sql",
        include_str!("../../migrations/0015_task_pending_interrupts.sql"),
    ),
    (
        "0016_notify_settled.sql",
        include_str!("../../migrations/0016_notify_settled.sql"),
    ),
    (
        "0017_thread_hosts_reconciled.sql",
        include_str!("../../migrations/0017_thread_hosts_reconciled.sql"),
    ),
    (
        "0018_thread_hosts_cleanup.sql",
        include_str!("../../migrations/0018_thread_hosts_cleanup.sql"),
    ),
    (
        "0019_attachments.sql",
        include_str!("../../migrations/0019_attachments.sql"),
    ),
    (
        "0020_tasks_detached.sql",
        include_str!("../../migrations/0020_tasks_detached.sql"),
    ),
    (
        "0021_approval_presets.sql",
        include_str!("../../migrations/0021_approval_presets.sql"),
    ),
    (
        "0022_backups.sql",
        include_str!("../../migrations/0022_backups.sql"),
    ),
    (
        "0023_org_secrets.sql",
        include_str!("../../migrations/0023_org_secrets.sql"),
    ),
    (
        "0024_retention_sweep.sql",
        include_str!("../../migrations/0024_retention_sweep.sql"),
    ),
    (
        "0025_flow_triggers.sql",
        include_str!("../../migrations/0025_flow_triggers.sql"),
    ),
    (
        "0026_a2a.sql",
        include_str!("../../migrations/0026_a2a.sql"),
    ),
    (
        "0027_agent_cards.sql",
        include_str!("../../migrations/0027_agent_cards.sql"),
    ),
    (
        "0028_a2a_push_in.sql",
        include_str!("../../migrations/0028_a2a_push_in.sql"),
    ),
    (
        "0029_a2a_push_out.sql",
        include_str!("../../migrations/0029_a2a_push_out.sql"),
    ),
    (
        "0030_a2a_flows.sql",
        include_str!("../../migrations/0030_a2a_flows.sql"),
    ),
    (
        "0031_relayed_agents.sql",
        include_str!("../../migrations/0031_relayed_agents.sql"),
    ),
    (
        "0032_flow_schemas.sql",
        include_str!("../../migrations/0032_flow_schemas.sql"),
    ),
    (
        "0033_image_versions.sql",
        include_str!("../../migrations/0033_image_versions.sql"),
    ),
    (
        "0034_email_signin.sql",
        include_str!("../../migrations/0034_email_signin.sql"),
    ),
    (
        "0035_device_pairing_origin.sql",
        include_str!("../../migrations/0035_device_pairing_origin.sql"),
    ),
    (
        "0036_ui_profiles.sql",
        include_str!("../../migrations/0036_ui_profiles.sql"),
    ),
    (
        "0037_workspace_sandboxes.sql",
        include_str!("../../migrations/0037_workspace_sandboxes.sql"),
    ),
    (
        "0038_workspace_credentials.sql",
        include_str!("../../migrations/0038_workspace_credentials.sql"),
    ),
    (
        "0039_workspace_repos.sql",
        include_str!("../../migrations/0039_workspace_repos.sql"),
    ),
    (
        "0040_task_links.sql",
        include_str!("../../migrations/0040_task_links.sql"),
    ),
    (
        "0041_workspace_launch.sql",
        include_str!("../../migrations/0041_workspace_launch.sql"),
    ),
    (
        "0042_checkpoints.sql",
        include_str!("../../migrations/0042_checkpoints.sql"),
    ),
    (
        "0043_github_app_source.sql",
        include_str!("../../migrations/0043_github_app_source.sql"),
    ),
    (
        "0044_github_signin.sql",
        include_str!("../../migrations/0044_github_signin.sql"),
    ),
    (
        "0045_workspace_login_from.sql",
        include_str!("../../migrations/0045_workspace_login_from.sql"),
    ),
    (
        "0046_workspace_borrows_chatgpt.sql",
        include_str!("../../migrations/0046_workspace_borrows_chatgpt.sql"),
    ),
    (
        "0047_github_accounts.sql",
        include_str!("../../migrations/0047_github_accounts.sql"),
    ),
    (
        "0048_workspace_copies_setup.sql",
        include_str!("../../migrations/0048_workspace_copies_setup.sql"),
    ),
    (
        "0052_workspace_public_repos.sql",
        include_str!("../../migrations/0052_workspace_public_repos.sql"),
    ),
    (
        "0053_ideas.sql",
        include_str!("../../migrations/0053_ideas.sql"),
    ),
    (
        "0054_idea_talks.sql",
        include_str!("../../migrations/0054_idea_talks.sql"),
    ),
    (
        "0055_idea_threads.sql",
        include_str!("../../migrations/0055_idea_threads.sql"),
    ),
    (
        "0056_idea_agent.sql",
        include_str!("../../migrations/0056_idea_agent.sql"),
    ),
    (
        "0057_idea_thoughts.sql",
        include_str!("../../migrations/0057_idea_thoughts.sql"),
    ),
    (
        "0058_workspace_test_model.sql",
        include_str!("../../migrations/0058_workspace_test_model.sql"),
    ),
    (
        "0060_idea_sketches.sql",
        include_str!("../../migrations/0060_idea_sketches.sql"),
    ),
    (
        "0061_idea_files.sql",
        include_str!("../../migrations/0061_idea_files.sql"),
    ),
    (
        "0062_idea_trash.sql",
        include_str!("../../migrations/0062_idea_trash.sql"),
    ),
    (
        "0063_idea_readings.sql",
        include_str!("../../migrations/0063_idea_readings.sql"),
    ),
    (
        "0064_idea_uploads.sql",
        include_str!("../../migrations/0064_idea_uploads.sql"),
    ),
    (
        "0065_workspace_credential_check.sql",
        include_str!("../../migrations/0065_workspace_credential_check.sql"),
    ),
    (
        "0066_idea_detours.sql",
        include_str!("../../migrations/0066_idea_detours.sql"),
    ),
    (
        "0067_repo_ci_files.sql",
        include_str!("../../migrations/0067_repo_ci_files.sql"),
    ),
    (
        "0068_ci_file_grants.sql",
        include_str!("../../migrations/0068_ci_file_grants.sql"),
    ),
    (
        "0069_idea_clouds.sql",
        include_str!("../../migrations/0069_idea_clouds.sql"),
    ),
    (
        "0070_context.sql",
        include_str!("../../migrations/0070_context.sql"),
    ),
    (
        "0071_context_home.sql",
        include_str!("../../migrations/0071_context_home.sql"),
    ),
    (
        "0072_workspace_fork_from.sql",
        include_str!("../../migrations/0072_workspace_fork_from.sql"),
    ),
    (
        "0073_idea_builds.sql",
        include_str!("../../migrations/0073_idea_builds.sql"),
    ),
    (
        "0074_app_views.sql",
        include_str!("../../migrations/0074_app_views.sql"),
    ),
    (
        "0075_live_apps.sql",
        include_str!("../../migrations/0075_live_apps.sql"),
    ),
    (
        "0076_live_asks.sql",
        include_str!("../../migrations/0076_live_asks.sql"),
    ),
    (
        "0077_sketch_passes.sql",
        include_str!("../../migrations/0077_sketch_passes.sql"),
    ),
    (
        "0078_context_words.sql",
        include_str!("../../migrations/0078_context_words.sql"),
    ),
    (
        "0079_invite_github_id.sql",
        include_str!("../../migrations/0079_invite_github_id.sql"),
    ),
    (
        "0080_written_together.sql",
        include_str!("../../migrations/0080_written_together.sql"),
    ),
    (
        "0081_app_servers.sql",
        include_str!("../../migrations/0081_app_servers.sql"),
    ),
    (
        "0082_workspace_early.sql",
        include_str!("../../migrations/0082_workspace_early.sql"),
    ),
    (
        "0083_sketch_link_version.sql",
        include_str!("../../migrations/0083_sketch_link_version.sql"),
    ),
    (
        "0084_live_servers.sql",
        include_str!("../../migrations/0084_live_servers.sql"),
    ),
    (
        "0085_who_opens_apps.sql",
        include_str!("../../migrations/0085_who_opens_apps.sql"),
    ),
    (
        "0086_idea_comments.sql",
        include_str!("../../migrations/0086_idea_comments.sql"),
    ),
];

/// One result row: column name to JSON value (what D1 returns for an object row).
pub type Row = Map<String, Value>;

/// A bound statement parameter. D1 and SQLite both take these four storage classes.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
}

impl Param {
    /// `Some(text)` binds as text, `None` as NULL.
    pub fn opt<S: Into<String>>(value: Option<S>) -> Self {
        value.map_or(Param::Null, |text| Param::Text(text.into()))
    }
}

impl From<&str> for Param {
    fn from(value: &str) -> Self {
        Param::Text(value.to_owned())
    }
}

impl From<String> for Param {
    fn from(value: String) -> Self {
        Param::Text(value)
    }
}

impl From<i64> for Param {
    fn from(value: i64) -> Self {
        Param::Int(value)
    }
}

impl From<bool> for Param {
    fn from(value: bool) -> Self {
        Param::Int(i64::from(value))
    }
}

/// A failed statement or an unreadable row. Carries the backend's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// The database rejected the statement (constraint, syntax, trigger abort, ...).
    Backend(String),
    /// A row came back with a missing or wrong-typed column.
    Decode(String),
    /// A value stored in the database is not one this code knows (e.g. an unknown role).
    Invalid(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Backend(message) => write!(f, "database error: {message}"),
            DbError::Decode(message) => write!(f, "cannot read row: {message}"),
            DbError::Invalid(message) => write!(f, "invalid stored value: {message}"),
        }
    }
}

impl std::error::Error for DbError {}

/// Async access to one database. Implementations own their connection or binding.
pub trait Db {
    /// Run one write statement. Returns the number of rows it changed.
    fn execute(&self, sql: &str, params: &[Param]) -> impl Future<Output = Result<u64, DbError>>;

    /// Run one read statement. Each row is a JSON object keyed by column name.
    fn query(&self, sql: &str, params: &[Param])
    -> impl Future<Output = Result<Vec<Row>, DbError>>;
}

/// Read a text column; a NULL or missing column is a decode error.
pub(crate) fn text(row: &Row, column: &str) -> Result<String, DbError> {
    match row.get(column) {
        Some(Value::String(text)) => Ok(text.clone()),
        other => Err(DbError::Decode(format!(
            "column {column} is {other:?}, expected text"
        ))),
    }
}

/// Read a nullable text column.
pub(crate) fn opt_text(row: &Row, column: &str) -> Result<Option<String>, DbError> {
    match row.get(column) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        other => Err(DbError::Decode(format!(
            "column {column} is {other:?}, expected text or null"
        ))),
    }
}

/// Read an integer column.
pub(crate) fn int(row: &Row, column: &str) -> Result<i64, DbError> {
    row.get(column)
        .and_then(Value::as_i64)
        .ok_or_else(|| DbError::Decode(format!("column {column} is not an integer")))
}
