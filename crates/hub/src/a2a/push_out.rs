//! Push notifications to A2A clients (M1A-008, A2A §13.2).
//!
//! A client with an A2A key names a webhook for one of its tasks
//! (`CreateTaskPushNotificationConfig`, or `configuration.taskPushNotificationConfig` on
//! `SendMessage`); the config is checked by `a2a_edge::server::push::check` (https, a public
//! address) and kept in `a2a_push_out`, one row per (task, config id).
//!
//! 1. The Thread DO, after an append whose events change a task's status (a run starts, ends,
//!    fails or is answered; a run that asks ends with `RunFinished{interrupt}` right after its
//!    `Interrupt`, so the `Interrupt` itself queues nothing and its append stays as quick as
//!    before), queues `{thread_id, task_id}` on `A2A_PUSH_OUT` ([`jobs_for`]). A thread without
//!    an A2A task costs one D1 lookup in the consumer.
//! 2. The Queue consumer (`queues/a2a_push_out.rs`, in the A2A Worker) projects the task as it
//!    is now and POSTs one `StreamResponse` (`application/a2a+json`, the client's token in
//!    `X-A2A-Notification-Token`) to each enabled config whose last delivered status
//!    ([`delivered`]) is another. Statuses that change faster than the Queue delivers are sent
//!    as the newest one.
//! 3. A failed delivery ([`failed`]) counts against its config and the message is retried with
//!    backoff; after `MAX_FAILURES` in a row the config is disabled. The task's metadata shows
//!    each config's state ([`annotate`]), so a client sees why it hears nothing.

use a2a_edge::server::push::{Checked, MAX_CONFIGS_PER_TASK, MAX_FAILURES};
use protocol::a2a::{Task, TaskPushNotificationConfig};
use protocol::turn_event::{Envelope, Event};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::db_error;
use crate::auth::token::new_id;
use crate::db::{Db, Param, Row, int, opt_text, text};
use crate::threads::ApiError;

/// The Queue the Thread DO sends to (the hub's producer binding).
pub const QUEUE_BINDING: &str = "A2A_PUSH_OUT";
/// The key of the configs' state in a task's metadata.
pub const METADATA_KEY: &str = "pushNotificationConfigs";
/// The longest error kept for a config.
const MAX_ERROR_CHARS: usize = 200;

/// One Queue message: a task whose status may have changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub thread_id: String,
    pub task_id: String,
}

/// The jobs for an append: one per task with an event that changes its status.
pub fn jobs_for(appended: &[Envelope]) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    for envelope in appended {
        let Some(task_id) = envelope.task_id.as_deref() else {
            continue;
        };
        let changes = matches!(
            envelope.event,
            Event::RunStarted(_)
                | Event::RunFinished(_)
                | Event::RunError(_)
                | Event::InterruptResolved(_)
        );
        if changes && !jobs.iter().any(|job| job.task_id == task_id) {
            jobs.push(Job {
                thread_id: envelope.thread_id.clone(),
                task_id: task_id.to_owned(),
            });
        }
    }
    jobs
}

/// Who makes a config: the task's org, agent and the key that asked.
#[derive(Debug, Clone, Copy)]
pub struct Owner<'a> {
    pub org_id: &'a str,
    pub agent_id: &'a str,
    pub key_id: &'a str,
}

/// A config to deliver to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub url: String,
    pub token: Option<String>,
    pub allow_loopback: bool,
    pub last_key: Option<String>,
    pub failures: i64,
}

fn config_of(task_id: &str, row: &Row) -> Result<TaskPushNotificationConfig, ApiError> {
    Ok(TaskPushNotificationConfig {
        tenant: None,
        id: Some(text(row, "id").map_err(db_error)?),
        task_id: Some(task_id.to_owned()),
        url: text(row, "url").map_err(db_error)?,
        token: opt_text(row, "token").map_err(db_error)?,
        authentication: None,
    })
}

/// Makes or replaces config `checked` of `task_id`. A replaced config is enabled again, and
/// forgets what it was sent. `400` past `MAX_CONFIGS_PER_TASK`.
pub async fn upsert(
    db: &impl Db,
    task_id: &str,
    owner: Owner<'_>,
    checked: Checked,
    allow_loopback: bool,
    now_ms: i64,
) -> Result<TaskPushNotificationConfig, ApiError> {
    let id = match checked.id {
        Some(id) => id,
        None => new_id("ppc")?,
    };
    let rows = db
        .query(
            "SELECT COUNT(*) AS n, SUM(CASE WHEN id = ? THEN 1 ELSE 0 END) AS mine \
             FROM a2a_push_out WHERE task_id = ?",
            &[id.as_str().into(), task_id.into()],
        )
        .await
        .map_err(db_error)?;
    let count = rows.first().and_then(|row| int(row, "n").ok()).unwrap_or(0);
    let exists = rows
        .first()
        .and_then(|row| row.get("mine").and_then(Value::as_i64))
        .unwrap_or(0)
        > 0;
    if !exists && count >= MAX_CONFIGS_PER_TASK {
        return Err(ApiError::invalid_request(format!(
            "a task has at most {MAX_CONFIGS_PER_TASK} push configs"
        )));
    }
    db.execute(
        "INSERT INTO a2a_push_out (task_id, id, org_id, agent_id, key_id, url, token, \
         allow_loopback, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (task_id, id) DO UPDATE SET url = excluded.url, token = excluded.token, \
         allow_loopback = excluded.allow_loopback, key_id = excluded.key_id, last_key = NULL, \
         failures = 0, last_error = NULL, disabled_at_ms = NULL, \
         updated_at_ms = excluded.updated_at_ms",
        &[
            task_id.into(),
            id.as_str().into(),
            owner.org_id.into(),
            owner.agent_id.into(),
            owner.key_id.into(),
            checked.url.as_str().into(),
            checked.token.as_deref().map_or(Param::Null, Param::from),
            i64::from(allow_loopback).into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    Ok(TaskPushNotificationConfig {
        tenant: None,
        id: Some(id),
        task_id: Some(task_id.to_owned()),
        url: checked.url,
        token: checked.token,
        authentication: None,
    })
}

/// Config `id` of `task_id` (the caller has checked the task is theirs).
pub async fn get(
    db: &impl Db,
    task_id: &str,
    id: &str,
) -> Result<Option<TaskPushNotificationConfig>, ApiError> {
    let rows = db
        .query(
            "SELECT id, url, token FROM a2a_push_out WHERE task_id = ? AND id = ?",
            &[task_id.into(), id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.first().map(|row| config_of(task_id, row)).transpose()
}

/// Every config of `task_id`, oldest first.
pub async fn list(
    db: &impl Db,
    task_id: &str,
) -> Result<Vec<TaskPushNotificationConfig>, ApiError> {
    let rows = db
        .query(
            "SELECT id, url, token FROM a2a_push_out WHERE task_id = ? \
             ORDER BY created_at_ms, id",
            &[task_id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.iter().map(|row| config_of(task_id, row)).collect()
}

/// Deletes config `id` of `task_id`; `false` when there was none.
pub async fn delete(db: &impl Db, task_id: &str, id: &str) -> Result<bool, ApiError> {
    let deleted = db
        .execute(
            "DELETE FROM a2a_push_out WHERE task_id = ? AND id = ?",
            &[task_id.into(), id.into()],
        )
        .await
        .map_err(db_error)?;
    Ok(deleted > 0)
}

/// The enabled configs of `task_id`.
pub async fn targets(db: &impl Db, task_id: &str) -> Result<Vec<Target>, ApiError> {
    let rows = db
        .query(
            "SELECT id, url, token, allow_loopback, last_key, failures FROM a2a_push_out \
             WHERE task_id = ? AND disabled_at_ms IS NULL ORDER BY created_at_ms, id",
            &[task_id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.iter()
        .map(|row| {
            Ok(Target {
                id: text(row, "id").map_err(db_error)?,
                url: text(row, "url").map_err(db_error)?,
                token: opt_text(row, "token").map_err(db_error)?,
                allow_loopback: int(row, "allow_loopback").map_err(db_error)? == 1,
                last_key: opt_text(row, "last_key").map_err(db_error)?,
                failures: int(row, "failures").map_err(db_error)?,
            })
        })
        .collect()
}

/// Status `key` reached config `id`: it is not sent again, and the failures start over.
pub async fn delivered(
    db: &impl Db,
    task_id: &str,
    id: &str,
    key: &str,
    now_ms: i64,
) -> Result<(), ApiError> {
    db.execute(
        "UPDATE a2a_push_out SET last_key = ?, failures = 0, last_error = NULL, \
         updated_at_ms = ? WHERE task_id = ? AND id = ?",
        &[key.into(), now_ms.into(), task_id.into(), id.into()],
    )
    .await
    .map_err(db_error)?;
    Ok(())
}

/// A delivery to config `id` failed with `error`; `true` when that disabled the config.
pub async fn failed(
    db: &impl Db,
    task_id: &str,
    id: &str,
    error: &str,
    now_ms: i64,
) -> Result<bool, ApiError> {
    let error: String = error.chars().take(MAX_ERROR_CHARS).collect();
    db.execute(
        "UPDATE a2a_push_out SET failures = failures + 1, last_error = ?, updated_at_ms = ?, \
         disabled_at_ms = CASE WHEN failures + 1 >= ? THEN ? ELSE disabled_at_ms END \
         WHERE task_id = ? AND id = ? AND disabled_at_ms IS NULL",
        &[
            error.as_str().into(),
            now_ms.into(),
            MAX_FAILURES.into(),
            now_ms.into(),
            task_id.into(),
            id.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    let rows = db
        .query(
            "SELECT disabled_at_ms FROM a2a_push_out WHERE task_id = ? AND id = ?",
            &[task_id.into(), id.into()],
        )
        .await
        .map_err(db_error)?;
    Ok(rows
        .first()
        .and_then(|row| row.get("disabled_at_ms").and_then(Value::as_i64))
        .is_some())
}

/// Each config's state, for the task's metadata: `id`, `state` (`active` or `disabled`),
/// `failures` and `lastError`.
pub async fn states(db: &impl Db, task_id: &str) -> Result<Vec<Value>, ApiError> {
    let rows = db
        .query(
            "SELECT id, failures, last_error, disabled_at_ms FROM a2a_push_out \
             WHERE task_id = ? ORDER BY created_at_ms, id",
            &[task_id.into()],
        )
        .await
        .map_err(db_error)?;
    rows.iter()
        .map(|row| {
            let disabled = row.get("disabled_at_ms").and_then(Value::as_i64).is_some();
            let mut state = json!({
                "id": text(row, "id").map_err(db_error)?,
                "state": if disabled { "disabled" } else { "active" },
                "failures": int(row, "failures").map_err(db_error)?,
            });
            if let Some(error) = opt_text(row, "last_error").map_err(db_error)? {
                state["lastError"] = json!(error);
            }
            Ok(state)
        })
        .collect()
}

/// Puts the configs' `states` in the task's metadata (nothing when it has none).
pub fn annotate(task: &mut Task, states: Vec<Value>) {
    if states.is_empty() {
        return;
    }
    task.metadata
        .get_or_insert_with(Default::default)
        .insert(METADATA_KEY.to_owned(), Value::Array(states));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::github_tests::{Fake, T0, block_on, seed_org};

    fn owner() -> Owner<'static> {
        Owner {
            org_id: "org_a",
            agent_id: "a2a_x",
            key_id: "a2k_1",
        }
    }

    fn checked(id: Option<&str>, url: &str) -> Checked {
        Checked {
            id: id.map(str::to_owned),
            url: url.to_owned(),
            token: Some("tok".to_owned()),
        }
    }

    fn fake() -> Fake {
        let db = Fake::new();
        seed_org(&db, "org_a", "usr_owner");
        db
    }

    #[test]
    fn jobs_are_one_per_task_with_a_status_event() {
        let envelope = |task: Option<&str>, event: Value| -> Envelope {
            serde_json::from_value(json!({
                "v": 1, "seq": 1, "thread_id": "th_1", "task_id": task, "run_id": "run_1",
                "ts": "2026-12-16T00:00:00.000Z", "event": event,
            }))
            .expect("an envelope")
        };
        let started = json!({ "type": "RunStarted", "reason": "prompt" });
        let text = json!({ "type": "TextMessageContent", "message_id": "m", "delta": "hi" });
        let appended = vec![
            envelope(Some("tk_1"), text.clone()),
            envelope(Some("tk_1"), started.clone()),
            envelope(Some("tk_1"), started.clone()),
            envelope(None, started),
            envelope(Some("tk_2"), text),
        ];
        assert_eq!(
            jobs_for(&appended),
            vec![Job {
                thread_id: "th_1".to_owned(),
                task_id: "tk_1".to_owned(),
            }]
        );
    }

    #[test]
    fn configs_are_made_listed_replaced_and_deleted() {
        let db = fake();
        block_on(async {
            let made = upsert(
                &db,
                "tk_1",
                owner(),
                checked(None, "https://a.example/h"),
                false,
                T0,
            )
            .await
            .expect("made");
            let id = made.id.clone().expect("an id");
            assert!(id.starts_with("ppc_"));
            assert_eq!(made.token.as_deref(), Some("tok"));
            upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("mine"), "https://b.example/h"),
                false,
                T0 + 1,
            )
            .await
            .expect("named");
            assert_eq!(list(&db, "tk_1").await.expect("list").len(), 2);
            let replaced = upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("mine"), "https://c.example/h"),
                false,
                T0 + 2,
            )
            .await
            .expect("replaced");
            assert_eq!(replaced.url, "https://c.example/h");
            assert_eq!(
                get(&db, "tk_1", "mine").await.expect("get").map(|c| c.url),
                Some("https://c.example/h".to_owned())
            );
            assert_eq!(list(&db, "tk_1").await.expect("list").len(), 2);
            assert!(list(&db, "tk_2").await.expect("list").is_empty());
            assert!(delete(&db, "tk_1", "mine").await.expect("delete"));
            assert!(!delete(&db, "tk_1", "mine").await.expect("again"));
            assert!(get(&db, "tk_1", "mine").await.expect("get").is_none());
        });
    }

    #[test]
    fn a_task_has_at_most_ten_configs() {
        let db = fake();
        block_on(async {
            for n in 0..MAX_CONFIGS_PER_TASK {
                let id = format!("c{n}");
                upsert(
                    &db,
                    "tk_1",
                    owner(),
                    checked(Some(&id), "https://a.example/h"),
                    false,
                    T0,
                )
                .await
                .expect("made");
            }
            let error = upsert(
                &db,
                "tk_1",
                owner(),
                checked(None, "https://a.example/h"),
                false,
                T0,
            )
            .await
            .expect_err("one too many");
            assert_eq!(error.status, 400);
            // Replacing one is still allowed.
            upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("c0"), "https://z.example/h"),
                false,
                T0,
            )
            .await
            .expect("replaced");
        });
    }

    #[test]
    fn failures_disable_a_config_and_show_in_the_metadata() {
        let db = fake();
        block_on(async {
            upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("w"), "https://a.example/h"),
                false,
                T0,
            )
            .await
            .expect("made");
            for n in 1..MAX_FAILURES {
                assert!(
                    !failed(&db, "tk_1", "w", "status 500", T0 + n)
                        .await
                        .expect("failed")
                );
            }
            assert_eq!(
                targets(&db, "tk_1").await.expect("targets")[0].failures,
                MAX_FAILURES - 1
            );
            assert!(
                failed(&db, "tk_1", "w", "status 500", T0 + 9)
                    .await
                    .expect("failed")
            );
            assert!(targets(&db, "tk_1").await.expect("targets").is_empty());
            let states = states(&db, "tk_1").await.expect("states");
            assert_eq!(
                states,
                vec![
                    json!({ "id": "w", "state": "disabled", "failures": 5, "lastError": "status 500" })
                ]
            );
            let mut task: Task = serde_json::from_value(json!({
                "id": "tk_1", "status": { "state": "TASK_STATE_WORKING" },
            }))
            .expect("a task");
            annotate(&mut task, states);
            assert_eq!(
                task.metadata.expect("metadata")[METADATA_KEY][0]["state"],
                "disabled"
            );
            // Replacing the config enables it again.
            upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("w"), "https://a.example/h"),
                false,
                T0 + 10,
            )
            .await
            .expect("replaced");
            assert_eq!(targets(&db, "tk_1").await.expect("targets").len(), 1);
        });
    }

    #[test]
    fn a_delivery_resets_the_failures() {
        let db = fake();
        block_on(async {
            upsert(
                &db,
                "tk_1",
                owner(),
                checked(Some("w"), "https://a.example/h"),
                true,
                T0,
            )
            .await
            .expect("made");
            failed(&db, "tk_1", "w", "timeout", T0 + 1)
                .await
                .expect("failed");
            delivered(&db, "tk_1", "w", "TASK_STATE_WORKING@t", T0 + 2)
                .await
                .expect("delivered");
            let target = &targets(&db, "tk_1").await.expect("targets")[0];
            assert_eq!(target.failures, 0);
            assert!(target.allow_loopback);
            assert_eq!(target.last_key.as_deref(), Some("TASK_STATE_WORKING@t"));
            assert_eq!(
                states(&db, "tk_1").await.expect("states"),
                vec![json!({ "id": "w", "state": "active", "failures": 0 })]
            );
        });
    }
}
