//! What an agent suggests keeping: the block at the end of its last message, as the note asked
//! for it ([`super::note`]). The Thread DO records it when a run ends well.
//!
//! Everything in the block is the agent's words and nothing more: the thread, the task, the
//! message and the harness come from the hub, and the entry stays `suggested`, which no task ever
//! sees, until a person keeps it. A block that does not parse, an entry with bad fields or one
//! that looks like it holds a key is dropped.

use serde::Deserialize;

use super::{SUGGESTION_TTL_MS, checked_words, failed, note, project_of, valid_kind};
use crate::auth::token::new_id;
use crate::db::{Db, Param};
use crate::threads::ApiError;

/// The language of the fenced block.
pub const FENCE: &str = "laelaps-context";
/// Most suggestions taken from one message.
pub const MAX_PER_TASK: usize = 3;

/// One suggestion as the agent writes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Suggestion {
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// The number of the note's entry it would take the place of.
    #[serde(default)]
    pub replaces: Option<usize>,
    #[serde(default)]
    pub project: Option<String>,
}

/// A run that ended well: the last message of its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastMessage {
    pub task_id: String,
    pub message_id: String,
    pub agent: Option<String>,
    pub text: String,
}

/// The suggestions in the last [`FENCE`] block of `text`, at most [`MAX_PER_TASK`].
pub fn parse(text: &str) -> Vec<Suggestion> {
    let Some(at) = text.rfind(&format!("```{FENCE}")) else {
        return Vec::new();
    };
    let after = &text[at + "```".len() + FENCE.len()..];
    let Some((_, block)) = after.split_once('\n') else {
        return Vec::new();
    };
    let block = block.split("\n```").next().unwrap_or_default();
    let values: Vec<serde_json::Value> = match serde_json::from_str(block.trim()) {
        Ok(serde_json::Value::Array(items)) => items,
        Ok(one @ serde_json::Value::Object(_)) => vec![one],
        _ => return Vec::new(),
    };
    values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .take(MAX_PER_TASK)
        .collect()
}

/// Stores the suggestions of `last`, a message of `thread_id`, and returns how many. A thread
/// that started with no note suggests nothing. One already suggested, kept or dismissed under the
/// same title on the project is not stored again.
pub async fn record(
    db: &impl Db,
    thread_id: &str,
    last: &LastMessage,
    now_ms: i64,
) -> Result<usize, ApiError> {
    let found = parse(&last.text);
    if found.is_empty() {
        return Ok(0);
    }
    let Some(org_id) = crate::db::queries::thread_org(db, thread_id)
        .await
        .map_err(failed)?
    else {
        return Ok(0);
    };
    let Some(note) = note::stored(db, &org_id, thread_id).await? else {
        return Ok(0);
    };
    let mut stored = 0;
    for item in found {
        // The workspace's own repos only: the named one, else its first.
        let project = match item.project.as_deref() {
            Some(named) => project_of(named).filter(|p| note.projects.contains(p)),
            None => note.projects.first().cloned(),
        };
        let (Some(project), true) = (project, valid_kind(&item.kind)) else {
            continue;
        };
        let Ok((title, body)) = checked_words(&item.title, &item.body) else {
            continue;
        };
        let replaces = item
            .replaces
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| note.entry_ids.get(n));
        stored += db
            .execute(
                "INSERT INTO context_entries (id, org_id, project, kind, state, title, body, \
                 agent, thread_id, task_id, message_id, replaces, created_at_ms, updated_at_ms) \
                 SELECT ?, ?, ?, ?, 'suggested', ?, ?, ?, ?, ?, ?, \
                 (SELECT id FROM context_entries WHERE id = ? AND org_id = ? AND project = ?), ?, ? \
                 WHERE NOT EXISTS (SELECT 1 FROM context_entries WHERE org_id = ? AND project = ? \
                 AND lower(title) = lower(?) AND state IN ('suggested', 'kept', 'dismissed') \
                 AND (state = 'kept' OR created_at_ms > ?))",
                &[
                    new_id("ctx")?.into(),
                    org_id.as_str().into(),
                    project.as_str().into(),
                    item.kind.as_str().into(),
                    title.as_str().into(),
                    body.into(),
                    Param::opt(last.agent.as_deref()),
                    thread_id.into(),
                    last.task_id.as_str().into(),
                    last.message_id.as_str().into(),
                    // Only an entry of the same repo.
                    Param::opt(replaces.map(String::as_str)),
                    org_id.as_str().into(),
                    project.as_str().into(),
                    now_ms.into(),
                    now_ms.into(),
                    org_id.as_str().into(),
                    project.as_str().into(),
                    title.as_str().into(),
                    (now_ms - SUGGESTION_TTL_MS).into(),
                ],
            )
            .await
            .map_err(failed)? as usize;
    }
    Ok(stored)
}
