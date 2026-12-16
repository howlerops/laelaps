//! Push webhooks from outside (`byo`) agents (M2-006, A2A §13.2).
//!
//! An agent whose card says it pushes but does not stream is asked with a push config
//! (`a2a_edge::client::push::config`): the URL `/a2a/push/{id}` and a token made for that one
//! task. Its later updates come to that URL:
//!
//! 1. [`accept`] (the webhook route, in the A2A Worker) finds the config, refuses a closed one
//!    (**410**), checks the token against its hash in constant time (**401**), reads the body
//!    as one A2A stream item (**400**), and the route queues it (**202**). The route also counts
//!    pushes per agent (`RATE_LIMIT_A2A_PUSH`, **429**).
//! 2. The Queue consumer ([`apply`], `queues/a2a_push_in.rs`) drops an item about another task
//!    than the agent's, reads it with the config's saved [`A2aTurn`] (which drops what it has
//!    already seen, by `ext/seq` or by content), appends the events through the Thread DO's
//!    exact-once append, and saves the reader. When the task ends the config is closed, so its
//!    token stops working.
//!
//! A push that comes before the ask has read the agent's first answer waits (the Queue retries
//! it). Two consumers never write one config's reader over each other: the save is guarded by
//! the config's push count.

use a2a_edge::client::ingest::Sink;
use a2a_edge::client::push;
use protocol::a2a::StreamResponse;
use protocol::mapping::a2a_turn::A2aTurn;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::db_error;
use crate::auth::token::{ct_eq, hash_token, new_id, new_secret};
use crate::db::{Db, Param, int, opt_text, text};
use crate::threads::ApiError;

/// Every push token starts with this.
pub const TOKEN_PREFIX: &str = "smp";
/// The largest push the webhook takes: it has to fit in one Queue message (128 KB).
pub const MAX_PUSH_BYTES: usize = 96 * 1024;
/// The Queue the webhook sends to (the A2A Worker's binding).
pub const QUEUE_BINDING: &str = "A2A_PUSH";

/// The config of a `POST /a2a/push/{id}`, if that is the route.
pub fn push_target<'a>(method: &str, path: &'a str) -> Option<&'a str> {
    let id = path.strip_prefix("/a2a/push/")?;
    (method == "POST" && !id.is_empty() && !id.contains('/')).then_some(id)
}

/// A config just made: its id, and the token, which is sent to the agent and never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConfig {
    pub id: String,
    pub token: String,
}

/// A config as the consumer needs it.
#[derive(Debug, Clone)]
pub struct Config {
    pub id: String,
    pub org_id: String,
    pub agent_id: String,
    pub thread_id: String,
    pub task_id: String,
    pub remote_task_id: Option<String>,
    pub ready: bool,
    pub closed: bool,
    pub pushes: i64,
    pub mapper: A2aTurn,
}

/// What the webhook route queues.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queued {
    pub config_id: String,
    pub item: StreamResponse,
}

/// A push the route took.
#[derive(Debug, Clone)]
pub struct Accepted {
    pub agent_id: String,
    pub queued: Queued,
}

/// What the consumer did with one push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Read; this many events were new. `ended` closes the config.
    Applied { events: usize, ended: bool },
    /// Left out, and why.
    Dropped(&'static str),
    /// Not yet: the ask has not read the first answer, or another push saved first.
    Retry(String),
}

fn save_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::internal(format!("a2a push: {error}"))
}

/// Makes the config of a task about to be asked; it takes pushes once [`ready`] has run.
pub async fn create(
    db: &impl Db,
    org_id: &str,
    agent_id: &str,
    thread_id: &str,
    task_id: &str,
    mapper: &A2aTurn,
    now_ms: i64,
) -> Result<NewConfig, ApiError> {
    let config = NewConfig {
        id: new_id("pcf")?,
        token: new_secret(TOKEN_PREFIX)?,
    };
    let state = serde_json::to_string(mapper).map_err(save_error)?;
    db.execute(
        "INSERT INTO a2a_push_configs (id, org_id, agent_id, thread_id, task_id, token_hash, \
         state_json, created_at_ms, updated_at_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            config.id.as_str().into(),
            org_id.into(),
            agent_id.into(),
            thread_id.into(),
            task_id.into(),
            hash_token(&config.token).into(),
            state.into(),
            now_ms.into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    Ok(config)
}

/// The ask read the agent's first answer: saves the reader and opens the config to pushes, or
/// closes it when the task already ended.
pub async fn ready(
    db: &impl Db,
    config_id: &str,
    mapper: &A2aTurn,
    now_ms: i64,
) -> Result<(), ApiError> {
    let state = serde_json::to_string(mapper).map_err(save_error)?;
    db.execute(
        "UPDATE a2a_push_configs SET state_json = ?, remote_task_id = ?, ready = 1, \
         updated_at_ms = ?, revoked_at_ms = CASE WHEN ? = 1 THEN ? ELSE revoked_at_ms END \
         WHERE id = ?",
        &[
            state.into(),
            Param::opt(mapper.remote_task_id()),
            now_ms.into(),
            mapper.ended().into(),
            now_ms.into(),
            config_id.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Closes a config (the ask failed): its token stops working.
pub async fn close(db: &impl Db, config_id: &str, now_ms: i64) -> Result<(), ApiError> {
    db.execute(
        "UPDATE a2a_push_configs SET revoked_at_ms = ?, updated_at_ms = ? \
         WHERE id = ? AND revoked_at_ms IS NULL",
        &[now_ms.into(), now_ms.into(), config_id.into()],
    )
    .await
    .map_err(db_error)?;
    Ok(())
}

/// One config, if there is one.
pub async fn load(db: &impl Db, config_id: &str) -> Result<Option<Config>, ApiError> {
    let rows = db
        .query(
            "SELECT id, org_id, agent_id, thread_id, task_id, remote_task_id, state_json, ready, \
             pushes, revoked_at_ms FROM a2a_push_configs WHERE id = ?",
            &[config_id.into()],
        )
        .await
        .map_err(db_error)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let state = text(row, "state_json").map_err(db_error)?;
    Ok(Some(Config {
        id: text(row, "id").map_err(db_error)?,
        org_id: text(row, "org_id").map_err(db_error)?,
        agent_id: text(row, "agent_id").map_err(db_error)?,
        thread_id: text(row, "thread_id").map_err(db_error)?,
        task_id: text(row, "task_id").map_err(db_error)?,
        remote_task_id: opt_text(row, "remote_task_id").map_err(db_error)?,
        ready: int(row, "ready").map_err(db_error)? == 1,
        closed: !matches!(
            row.get("revoked_at_ms"),
            None | Some(serde_json::Value::Null)
        ),
        pushes: int(row, "pushes").map_err(db_error)?,
        mapper: serde_json::from_str(&state).map_err(save_error)?,
    }))
}

/// The webhook: checks the config and token and reads the body (the route queues the item).
pub async fn accept(
    db: &impl Db,
    config_id: &str,
    token: Option<&str>,
    body: &[u8],
) -> Result<Accepted, ApiError> {
    let rows = db
        .query(
            "SELECT agent_id, token_hash, revoked_at_ms FROM a2a_push_configs WHERE id = ?",
            &[config_id.into()],
        )
        .await
        .map_err(db_error)?;
    let row = rows
        .first()
        .ok_or_else(|| ApiError::not_found("no such push config"))?;
    if !matches!(
        row.get("revoked_at_ms"),
        None | Some(serde_json::Value::Null)
    ) {
        return Err(ApiError::new(
            410,
            "push_closed",
            "the task ended; this push config is closed",
        ));
    }
    let stored = text(row, "token_hash").map_err(db_error)?;
    // Both sides are SHA-256 hex, so the comparison takes the same time whatever the token.
    let given = hash_token(token.unwrap_or_default());
    if token.is_none() || !ct_eq(given.as_bytes(), stored.as_bytes()) {
        return Err(ApiError::new(
            401,
            "unauthenticated",
            format!("{} is missing or wrong", push::TOKEN_HEADER),
        ));
    }
    if body.len() > MAX_PUSH_BYTES {
        return Err(ApiError::new(
            413,
            "too_large",
            format!("a push is at most {MAX_PUSH_BYTES} bytes"),
        ));
    }
    let item = push::parse(body).map_err(|error| match error {
        push::PushError::TooLarge => ApiError::new(413, "too_large", "the push is too large"),
        push::PushError::Malformed(why) => {
            ApiError::invalid_request(format!("not an A2A stream item: {why}"))
        }
    })?;
    Ok(Accepted {
        agent_id: text(row, "agent_id").map_err(db_error)?,
        queued: Queued {
            config_id: config_id.to_owned(),
            item,
        },
    })
}

/// Reads one queued push into its task (the Queue consumer).
pub async fn apply(
    db: &impl Db,
    config: &Config,
    sink: &mut impl Sink,
    item: &StreamResponse,
    now_ms: i64,
) -> Result<Outcome, ApiError> {
    if config.closed {
        return Ok(Outcome::Dropped("closed"));
    }
    if !config.ready {
        return Ok(Outcome::Retry(
            "the ask has not read the first answer yet".into(),
        ));
    }
    let about = push::task_id(item);
    let remote = config
        .remote_task_id
        .as_deref()
        .or(config.mapper.remote_task_id());
    match (remote, about) {
        (Some(remote), Some(about)) if remote != about => return Ok(Outcome::Dropped("foreign")),
        (_, None) => return Ok(Outcome::Dropped("no task")),
        _ => {}
    }
    let mut mapper = config.mapper.clone();
    let events = mapper.push(item);
    let count = events.len();
    if count > 0 {
        sink.append(events).await.map_err(save_error)?;
    }
    let ended = mapper.ended();
    let state = serde_json::to_string(&mapper).map_err(save_error)?;
    let saved = db
        .execute(
            "UPDATE a2a_push_configs SET state_json = ?, remote_task_id = ?, pushes = pushes + 1, \
             updated_at_ms = ?, revoked_at_ms = CASE WHEN ? = 1 THEN ? ELSE revoked_at_ms END \
             WHERE id = ? AND pushes = ?",
            &[
                state.into(),
                Param::opt(mapper.remote_task_id()),
                now_ms.into(),
                ended.into(),
                now_ms.into(),
                config.id.as_str().into(),
                config.pushes.into(),
            ],
        )
        .await
        .map_err(db_error)?;
    if saved == 0 {
        // Another push saved first; the events above were appended at most once, and this
        // push is read again from the newer reader.
        return Ok(Outcome::Retry("another push saved first".into()));
    }
    Ok(Outcome::Applied {
        events: count,
        ended,
    })
}

/// The webhook's answer.
pub fn accepted_body() -> serde_json::Value {
    json!({ "queued": true })
}

#[cfg(test)]
mod tests;
