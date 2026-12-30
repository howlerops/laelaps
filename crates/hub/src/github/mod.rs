//! M6-001: the pull requests a cloud workspace's runner opens, as links of their task.
//!
//! When a run finishes, the sandbox runner pushes each repo whose tree changed and opens one draft
//! pull request per repo (`sidecar::repo::pr`). For each new one it sends a thread-scoped
//! `Custom{name: "pr_opened", value: {task_id, repo, number, url, draft}}` event up the tunnel.
//! When the Thread DO appends it, [`record`]:
//!
//! - finds the thread's org and machine (`thread_hosts`) and the cloud workspace whose sandbox
//!   machine that is (`workspace_do::credential::sandbox_machine_id`), in one query;
//! - keeps the event only when its repo is one of that workspace's repos (`workspaces.repos`) and
//!   its url is exactly `https://github.com/<repo>/pull/<number>`; anything else is not stored
//!   and notifies nobody;
//! - stores the link in `task_links` (migration 0040) once per thread and url, and returns one
//!   `pr_opened` notification job for each link stored now. A repeat stores and sends nothing.
//!
//! `GET /v1/threads/{id}/links` ([`list`]) returns a thread's links to the members of its org;
//! the route is served by the A2A Worker (`routes`), like the workspace routes, for the hub's
//! bundle size.

use protocol::turn_event::{Custom, Envelope, Event, is_valid_id};
use serde_json::{Value, json};

use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, text};
use crate::notify::job::{Kind, NotifyJob};
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;
use crate::workspaces::repos::{valid_owner, valid_repo_name};

pub mod accounts;
#[cfg(target_arch = "wasm32")]
pub mod accounts_routes;
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod app_worker;
pub mod ci_files;
pub mod new_repo;
pub mod pulls;
#[cfg(test)]
mod pulls_tests;
#[cfg(target_arch = "wasm32")]
pub mod routes;

/// The fields of one `pr_opened` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrOpened<'a> {
    pub task_id: Option<&'a str>,
    pub repo: &'a str,
    pub number: u64,
    pub url: &'a str,
}

/// The `pr_opened` event in `envelope`, if it is one with the fields it needs.
pub fn pr_opened(envelope: &Envelope) -> Option<PrOpened<'_>> {
    let Event::Custom(custom) = &envelope.event else {
        return None;
    };
    if custom.name != Custom::PR_OPENED {
        return None;
    }
    let value = &custom.value;
    Some(PrOpened {
        task_id: value.get("task_id").and_then(Value::as_str),
        repo: value.get("repo")?.as_str()?,
        number: value.get("number")?.as_u64()?,
        url: value.get("url")?.as_str()?,
    })
}

/// Whether `url` is pull request `number` of `repo` (`owner/name`) on github.com, and nothing
/// else.
pub fn pull_url_ok(repo: &str, number: u64, url: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    valid_owner(owner)
        && valid_repo_name(name)
        && number > 0
        && url.eq_ignore_ascii_case(&format!("https://github.com/{repo}/pull/{number}"))
}

/// Records the pull requests in `appended` (events just appended to `thread_id`) as links of
/// their task, and returns one `pr_opened` notification job per link stored now.
pub async fn record(
    db: &impl Db,
    thread_id: &str,
    appended: &[Envelope],
) -> Result<Vec<NotifyJob>, DbError> {
    let pulls: Vec<PrOpened<'_>> = appended
        .iter()
        .filter(|e| e.thread_id == thread_id)
        .filter_map(pr_opened)
        .collect();
    if pulls.is_empty() {
        return Ok(Vec::new());
    }
    // The thread's org and machine, with each cloud workspace of the org that has repos: the one
    // whose sandbox machine hosts the thread is the workspace whose repos count.
    let rows = db
        .query(
            "SELECT h.org_id, h.machine_id, w.id, w.repos FROM thread_hosts h \
             JOIN workspaces w ON w.org_id = h.org_id AND w.kind = 'cloud' AND w.repos IS NOT NULL \
             WHERE h.thread_id = ?",
            &[thread_id.into()],
        )
        .await?;
    let mut workspace = None;
    for row in &rows {
        let org_id = text(row, "org_id")?;
        if sandbox_machine_id(&org_id, &text(row, "id")?) == text(row, "machine_id")? {
            // The stored plan is `RepoPlan`s as serde_json writes them: `"repo":"owner/name"`.
            workspace = Some((org_id, text(row, "repos")?.to_ascii_lowercase()));
            break;
        }
    }
    let Some((org_id, repos)) = workspace else {
        return Ok(Vec::new());
    };
    let mut jobs = Vec::new();
    for pull in pulls {
        let planned = format!("\"repo\":\"{}\"", pull.repo.to_ascii_lowercase());
        if !pull_url_ok(pull.repo, pull.number, pull.url) || !repos.contains(&planned) {
            continue;
        }
        let task_id = pull.task_id.filter(|t| is_valid_id(t));
        let stored = db
            .execute(
                "INSERT OR IGNORE INTO task_links (org_id, thread_id, task_id, kind, url, repo, number) \
                 VALUES (?, ?, ?, 'pull_request', ?, ?, ?)",
                &[
                    org_id.as_str().into(),
                    thread_id.into(),
                    Param::opt(task_id),
                    pull.url.into(),
                    pull.repo.into(),
                    i64::try_from(pull.number).unwrap_or(i64::MAX).into(),
                ],
            )
            .await?;
        if stored > 0 {
            jobs.push(NotifyJob {
                kind: Kind::PrOpened,
                thread_id: thread_id.to_owned(),
                task_id: task_id.map(str::to_owned),
                interrupt_id: None,
                allow_option_id: None,
                deny_option_id: None,
                machine_id: None,
                link: Some(pull.url.to_owned()),
                subscriptions: None,
                attempt: 0,
            });
        }
    }
    Ok(jobs)
}

/// `GET /v1/threads/{id}/links`: the thread's links, oldest first, for a member (viewer or above)
/// of the org that owns it; another org's thread or none at all is `404`.
pub async fn list(db: &impl Db, caller: &Principal, thread_id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let failed = |e: DbError| ApiError::internal(format!("task links: {e}"));
    let owner = crate::db::queries::live_thread_org(db, thread_id)
        .await
        .map_err(failed)?;
    if owner.as_deref() != Some(caller.org_id.as_str()) {
        return Err(ApiError::not_found("no such thread"));
    }
    let links = db
        .query(
            "SELECT kind, url, repo, number, task_id, created_at FROM task_links \
             WHERE org_id = ? AND thread_id = ? ORDER BY created_at, url",
            &[caller.org_id.as_str().into(), thread_id.into()],
        )
        .await
        .map_err(failed)?;
    Ok(json!({ "links": links }))
}
