//! Push notifications to A2A clients (M1A-008, wasm32 only): the `A2A_PUSH_OUT` producer the
//! Thread DO calls, and the consumer the A2A Worker runs (`a2a::push_out` has the rest).
//!
//! - [`enqueue`]: one message per task whose status changed (ids only). A failed send is logged
//!   and dropped: a missed notification must never fail the append that caused it.
//! - [`consume`]: per task (once per batch), project the task as it is now and POST it to each
//!   enabled config that has not had this status yet, through the SSRF guard (checked again,
//!   the name resolved to a public address), as `application/a2a+json` with the client's token,
//!   with a 15 s timeout and no redirects. A non-2xx answer or a network error counts against
//!   the config; while any config can still be retried, the message is retried with that
//!   config's backoff. Logs carry counts only, never URLs or tokens.

use std::collections::BTreeSet;

use a2a_edge::client::ingest::Transport;
use a2a_edge::client::registry::{NetError, UrlPolicy};
use a2a_edge::server::push::{
    CONTENT_TYPE, TIMEOUT_MS, TOKEN_HEADER, backoff_seconds, delivery_key, notification,
};
use a2a_edge::server::task::project;
use protocol::a2a::TaskState;
use worker::{Env, MessageBatch, MessageExt, QueueRetryOptionsBuilder, Result};

use crate::a2a::Threads;
use crate::a2a::ingest::Guarded;
use crate::a2a::push_out::{self, Job, QUEUE_BINDING};
use crate::a2a::routes::ThreadDo;
use crate::db::d1::D1;
use crate::db::{Db, opt_text, text};
use crate::threads::ApiError;

/// Sends `jobs` to the queue. Never fails the caller; without the binding it does nothing.
pub async fn enqueue(env: &Env, jobs: &[Job]) {
    if jobs.is_empty() {
        return;
    }
    let Ok(queue) = env.queue(QUEUE_BINDING) else {
        return;
    };
    for job in jobs {
        if let Err(error) = queue.send(job).await {
            worker::console_log!("a2a push out: enqueue failed: {error}");
        }
    }
}

/// What one delivery round left: how many were sent, failed, and the delay before a retry.
#[derive(Default)]
struct Round {
    sent: usize,
    failed: usize,
    disabled: usize,
    retry_after: Option<u32>,
}

fn now() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

async fn deliver(env: &Env, db: &impl Db, job: &Job) -> std::result::Result<Round, ApiError> {
    let mut round = Round::default();
    let rows = db
        .query(
            "SELECT thread_id, prev_task_id FROM a2a_tasks WHERE task_id = ?",
            &[job.task_id.as_str().into()],
        )
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // Not an A2A task (most are not).
    let Some(row) = rows.first() else {
        return Ok(round);
    };
    let targets = push_out::targets(db, &job.task_id).await?;
    if targets.is_empty() {
        return Ok(round);
    }
    let thread_id =
        text(row, "thread_id").map_err(|error| ApiError::internal(error.to_string()))?;
    let refs: Vec<String> = opt_text(row, "prev_task_id")
        .map_err(|error| ApiError::internal(error.to_string()))?
        .into_iter()
        .collect();
    let log = ThreadDo(env).task_events(&thread_id, &job.task_id).await?;
    let mut task = project(&job.task_id, &thread_id, &log.events, &refs, Some(0));
    if log.dropped && !task.status.state.is_terminal() {
        task.status.state = TaskState::Canceled;
    }
    let key = delivery_key(&task);
    let body = serde_json::to_string(&notification(&task))
        .map_err(|error| ApiError::internal(error.to_string()))?;
    for target in targets {
        if target.last_key.as_deref() == Some(key.as_str()) {
            continue;
        }
        let urls = UrlPolicy {
            allow_loopback: target.allow_loopback,
            relayed: None,
        };
        let transport = Guarded {
            urls: &urls,
            timeout_ms: TIMEOUT_MS,
        };
        let mut headers = vec![("content-type", CONTENT_TYPE)];
        if let Some(token) = target.token.as_deref() {
            headers.push((TOKEN_HEADER, token));
        }
        let error = match transport.post(&target.url, &headers, body.clone()).await {
            Ok(answer) if (200..300).contains(&answer.status) => None,
            Ok(answer) => Some(format!("status {}", answer.status)),
            Err(NetError::Timeout) => Some("timed out".to_owned()),
            Err(NetError::TooLarge) => Some("answer too large".to_owned()),
            Err(NetError::Other(error)) => Some(error),
        };
        match error {
            None => {
                push_out::delivered(db, &job.task_id, &target.id, &key, now()).await?;
                round.sent += 1;
            }
            Some(error) => {
                round.failed += 1;
                if push_out::failed(db, &job.task_id, &target.id, &error, now()).await? {
                    round.disabled += 1;
                } else {
                    // Configs made in dev runs (loopback webhooks) retry at once, so the live
                    // tests do not wait out the backoff.
                    let delay = if target.allow_loopback {
                        1
                    } else {
                        backoff_seconds(target.failures + 1)
                    };
                    round.retry_after = Some(round.retry_after.map_or(delay, |d| d.max(delay)));
                }
            }
        }
    }
    Ok(round)
}

/// One batch of `sm-hub-a2a-push-out`.
pub async fn consume(batch: MessageBatch<serde_json::Value>, env: &Env) -> Result<()> {
    let messages = batch.messages()?;
    let database = env.d1("DB")?;
    let db = D1::new(&database);
    let mut seen = BTreeSet::new();
    let (mut sent, mut failed, mut disabled, mut retried) = (0, 0, 0, 0);
    for message in &messages {
        let Ok(job) = serde_json::from_value::<Job>(message.body().clone()) else {
            message.ack();
            continue;
        };
        // The task is projected as it is now: one delivery covers the batch.
        if !seen.insert(job.task_id.clone()) {
            message.ack();
            continue;
        }
        match deliver(env, &db, &job).await {
            Ok(round) => {
                sent += round.sent;
                failed += round.failed;
                disabled += round.disabled;
                match round.retry_after {
                    Some(delay) => {
                        retried += 1;
                        message.retry_with_options(
                            &QueueRetryOptionsBuilder::new()
                                .with_delay_seconds(delay)
                                .build(),
                        );
                    }
                    None => message.ack(),
                }
            }
            Err(error) => {
                worker::console_log!("a2a push out {}: {}", job.task_id, error.message);
                retried += 1;
                message.retry();
            }
        }
    }
    worker::console_log!(
        "{{\"queue\":\"{}\",\"messages\":{},\"sent\":{sent},\"failed\":{failed},\"disabled\":{disabled},\"retried\":{retried}}}",
        batch.queue(),
        messages.len()
    );
    Ok(())
}
