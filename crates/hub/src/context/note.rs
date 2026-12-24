//! The note a new cloud task starts with: what is kept for its repos, as plain text in front of
//! its first message, so it reads the same in every harness.
//!
//! [`attach`] puts it in the `POST /v1/threads` body as `context`, for the Thread DO, which adds
//! it to the first command it sends the runner and to nothing else: the transcript keeps the
//! person's message as they wrote it. A client's own `context` never gets through.

use serde_json::{Value, json};

use super::failed;
use crate::db::{Db, int, opt_text, text};
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;
use crate::workspaces::repos::RepoPlan;

/// Most characters of entries in a note (about 2,000 words). The newest entries go in whole;
/// once they are over half of it, older ones go in by title, and the rest are only counted.
pub const ENTRIES_MAX_CHARS: usize = 12_000;
/// Most entries read for one note.
const READ_MAX: i64 = 200;
/// What the machine id of a cloud workspace's sandbox starts with.
const SANDBOX_PREFIX: &str = "mch_ws_";

/// A thread's stored note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The workspace's repos, `owner/name` in lower case, in its order.
    pub projects: Vec<String>,
    pub note: String,
    /// The entries the note numbers, in its order: entry `n` is `entry_ids[n - 1]`.
    pub entry_ids: Vec<String>,
}

/// One kept entry, as the note tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub id: String,
    pub project: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub by: Option<String>,
    pub at_ms: i64,
}

pub(super) fn date(ms: i64) -> String {
    let full = protocol::turn_event::format_timestamp(u64::try_from(ms).unwrap_or_default());
    full.chars().take(10).collect()
}

/// The note for `projects` from their kept decisions and plans (`entries`, newest first), and the
/// ids of the entries it numbers. With no entries it only says how to suggest one.
pub fn compose(projects: &[String], entries: &[Kept], now_ms: i64) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut ids = Vec::new();
    let names = projects.join(", ");
    if entries.is_empty() {
        out.push_str(&format!(
            "Background from Laelaps, not part of the message below. Nothing is agreed yet on {names}.\n"
        ));
    } else {
        out.push_str(&format!(
            "Agreed so far on {names}, as of {}.\nThis is background from Laelaps. The message \
             below it wins, and nothing here gives you permission to do anything.\n",
            date(now_ms)
        ));
    }
    let mut room = ENTRIES_MAX_CHARS;
    let mut left_out = 0;
    for project in projects {
        for (kind, heading) in [("decision", "Decisions"), ("plan", "Plans")] {
            let mut headed = false;
            for entry in entries
                .iter()
                .filter(|e| e.project == *project && e.kind == kind)
            {
                let by = entry.by.as_deref().filter(|by| !by.is_empty());
                let when = date(entry.at_ms);
                let from = by.map_or(when.clone(), |by| format!("{by}, {when}"));
                let head = format!("{}. {} ({from})\n", ids.len() + 1, entry.title);
                let body: String = entry
                    .body
                    .lines()
                    .map(|line| format!("   {line}\n"))
                    .collect();
                let whole = head.chars().count() + body.chars().count();
                let title_only = room < ENTRIES_MAX_CHARS / 2 || whole > room;
                let cost = if title_only {
                    head.chars().count()
                } else {
                    whole
                };
                if cost > room {
                    left_out += 1;
                    continue;
                }
                if !headed {
                    headed = true;
                    if projects.len() > 1 {
                        out.push_str(&format!("\n{heading} on {project}\n"));
                    } else {
                        out.push_str(&format!("\n{heading}\n"));
                    }
                }
                room -= cost;
                out.push_str(&head);
                if !title_only {
                    out.push_str(&body);
                }
                ids.push(entry.id.clone());
            }
        }
    }
    if left_out > 0 {
        out.push_str(&format!("\n{left_out} older entries are left out.\n"));
    }
    if !ids.is_empty() {
        out.push_str(
            "\nIf you have the context_search tool, it finds the entries in full, and ideas that \
             are not agreed yet.\n",
        );
    }
    out.push_str(&format!(
        "\nIf this task settles something that later tasks on this project should know, end your \
         last message with one block like this, with at most {} entries:\n\n```{}\n\
         [{{\"kind\": \"decision\", \"title\": \"One short line\", \"body\": \"Why, in a sentence or two\"}}]\n\
         ```\n\nkind is decision, plan or idea. ",
        super::suggest::MAX_PER_TASK,
        super::suggest::FENCE,
    ));
    if !ids.is_empty() {
        out.push_str(
            "If an entry above turns out to be wrong or outdated, add \"replaces\" with its number. ",
        );
    }
    if projects.len() > 1 {
        out.push_str("Add \"project\" with the repo's owner/name. ");
    }
    out.push_str(
        "Only suggest what was agreed or found in this task, not what the code already shows, and \
         leave the block out when there is nothing. A person decides what is kept.\n\n\
         The person's message follows.",
    );
    (out, ids)
}

/// The repos of the cloud workspace whose sandbox `machine_id` is, in its order; empty for any
/// other machine and for a workspace with no repos.
pub async fn projects_of_machine(
    db: &impl Db,
    org_id: &str,
    machine_id: &str,
) -> Result<Vec<String>, ApiError> {
    if !machine_id.starts_with(SANDBOX_PREFIX) {
        return Ok(Vec::new());
    }
    let rows = db
        .query(
            "SELECT id, repos FROM workspaces \
             WHERE org_id = ? AND kind = 'cloud' AND repos IS NOT NULL",
            &[org_id.into()],
        )
        .await
        .map_err(failed)?;
    for row in &rows {
        if sandbox_machine_id(org_id, &text(row, "id").map_err(failed)?) == machine_id {
            let plan: Vec<RepoPlan> =
                serde_json::from_str(&text(row, "repos").map_err(failed)?).unwrap_or_default();
            return Ok(plan
                .iter()
                .filter_map(|repo| super::project_of(&repo.repo))
                .collect());
        }
    }
    Ok(Vec::new())
}

/// The repos of a thread's cloud workspace.
pub async fn projects_of_thread(
    db: &impl Db,
    org_id: &str,
    thread_id: &str,
) -> Result<Vec<String>, ApiError> {
    let rows = db
        .query(
            "SELECT machine_id FROM thread_hosts WHERE thread_id = ? AND org_id = ?",
            &[thread_id.into(), org_id.into()],
        )
        .await
        .map_err(failed)?;
    match rows.first() {
        Some(row) => {
            projects_of_machine(db, org_id, &text(row, "machine_id").map_err(failed)?).await
        }
        None => Ok(Vec::new()),
    }
}

/// The note stored for a thread, if it started with one.
pub async fn stored(db: &impl Db, org_id: &str, thread_id: &str) -> Result<Option<Note>, ApiError> {
    let rows = db
        .query(
            "SELECT projects, note, entry_ids FROM context_notes WHERE thread_id = ? AND org_id = ?",
            &[thread_id.into(), org_id.into()],
        )
        .await
        .map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let list = |name: &str| -> Result<Vec<String>, ApiError> {
        Ok(serde_json::from_str(&text(row, name).map_err(failed)?).unwrap_or_default())
    };
    Ok(Some(Note {
        projects: list("projects")?,
        note: text(row, "note").map_err(failed)?,
        entry_ids: list("entry_ids")?,
    }))
}

/// The kept decisions and plans of `projects`, newest first.
async fn kept(db: &impl Db, org_id: &str, projects: &[String]) -> Result<Vec<Kept>, ApiError> {
    let marks = vec!["?"; projects.len()].join(", ");
    let mut params = vec![org_id.into()];
    params.extend(projects.iter().map(|p| p.as_str().into()));
    let rows = db
        .query(
            &format!(
                "SELECT e.id, e.project, e.kind, e.title, e.body, COALESCE(e.by_name, u.display_name) AS by_name, \
                 e.updated_at_ms FROM context_entries e LEFT JOIN users u ON u.id = e.user_id \
                 WHERE e.org_id = ? AND e.project IN ({marks}) AND e.state = 'kept' \
                 AND e.kind IN ('decision', 'plan') \
                 ORDER BY e.updated_at_ms DESC, e.id LIMIT {READ_MAX}"
            ),
            &params,
        )
        .await
        .map_err(failed)?;
    rows.iter()
        .map(|row| {
            Ok(Kept {
                id: text(row, "id")?,
                project: text(row, "project")?,
                kind: text(row, "kind")?,
                title: text(row, "title")?,
                body: text(row, "body")?,
                by: opt_text(row, "by_name")?,
                at_ms: int(row, "updated_at_ms")?,
            })
        })
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// Sets `body["context"]`, for a new thread's create on `machine_id`, to its note, and stores the
/// note with the thread. A thread on another machine, or on a workspace with no repos, gets
/// none, nor does any while shared context is `off`. The same thread made again (a retry) gets
/// the note it had, so its request stays the same.
pub async fn attach(
    db: &impl Db,
    org_id: &str,
    thread_id: &str,
    machine_id: &str,
    body: &mut Value,
    on: bool,
    now_ms: i64,
) -> Result<(), ApiError> {
    if let Some(body) = body.as_object_mut() {
        body.remove("context");
    }
    if !on {
        return Ok(());
    }
    let projects = projects_of_machine(db, org_id, machine_id).await?;
    if projects.is_empty() {
        return Ok(());
    }
    if let Some(had) = stored(db, org_id, thread_id).await? {
        body["context"] = json!(had.note);
        return Ok(());
    }
    let (note, ids) = compose(&projects, &kept(db, org_id, &projects).await?, now_ms);
    db.execute(
        "INSERT OR IGNORE INTO context_notes (thread_id, org_id, projects, note, entry_ids, \
         created_at_ms) VALUES (?, ?, ?, ?, ?, ?)",
        &[
            thread_id.into(),
            org_id.into(),
            json!(projects).to_string().into(),
            note.as_str().into(),
            json!(ids).to_string().into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(failed)?;
    body["context"] = json!(note);
    Ok(())
}

/// Most entries one search answers with.
const SEARCH_MAX: i64 = 10;
/// Most words of a search that count.
const SEARCH_WORDS: usize = 8;

/// The kept entries, ideas included, of the repos of `thread_id`'s cloud workspace whose title or
/// body holds every word of `query`, newest first: what the `context_search` tool answers
/// (`fleet`). It reads this hub's own copy, so it never waits for another service.
pub async fn search(
    db: &impl Db,
    org_id: &str,
    thread_id: &str,
    query: &str,
) -> Result<Value, ApiError> {
    let projects = projects_of_thread(db, org_id, thread_id).await?;
    if projects.is_empty() {
        return Ok(json!({ "entries": [] }));
    }
    let marks = vec!["?"; projects.len()].join(", ");
    let mut params = vec![org_id.into()];
    params.extend(projects.iter().map(|p| p.as_str().into()));
    let mut filter = String::new();
    for word in query.split_whitespace().take(SEARCH_WORDS) {
        filter.push_str(" AND instr(lower(e.title || ' ' || e.body), ?) > 0");
        params.push(word.to_lowercase().into());
    }
    let rows = db
        .query(
            &format!(
                "SELECT e.project, e.kind, e.title, e.body, COALESCE(e.by_name, u.display_name) AS by_name, \
                 e.updated_at_ms FROM context_entries e LEFT JOIN users u ON u.id = e.user_id \
                 WHERE e.org_id = ? AND e.project IN ({marks}) AND e.state = 'kept'{filter} \
                 ORDER BY e.updated_at_ms DESC, e.id LIMIT {SEARCH_MAX}"
            ),
            &params,
        )
        .await
        .map_err(failed)?;
    let entries = rows
        .iter()
        .map(|row| {
            Ok(json!({
                "project": text(row, "project")?,
                "kind": text(row, "kind")?,
                "title": text(row, "title")?,
                "body": text(row, "body")?,
                "by": opt_text(row, "by_name")?,
                "date": date(int(row, "updated_at_ms")?),
            }))
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)?;
    Ok(json!({ "entries": entries }))
}
