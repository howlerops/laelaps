//! CTX-001: shared context, the decisions, plans and ideas people keep per project, and that
//! every new cloud task on the project starts with (client-api.md §5.20).
//!
//! - Agents suggest and people keep. An agent never writes here: at the end of a task the Thread
//!   DO reads the suggestions in its last message ([`suggest`]) and stores them as `suggested`,
//!   and only a person's session turns one into a `kept` entry, edits, replaces or retires it.
//! - A new thread on a cloud workspace made from repos starts with a note of what is kept for
//!   them ([`note`]), in front of its first message. The note is stored with the thread, so a
//!   person can read exactly what the agent was told.
//! - A project is a GitHub repo, `owner/name` in lower case.
//!
//! Off unless [`SWITCH_VAR`] is `1` (or the hub has dev fixtures): the routes are then `404`, no
//! thread gets a note and nothing is suggested.
//!
//! The person's routes (`routes`) are served by the A2A Worker for the hub's bundle
//! size; the hub itself only adds the note (`threads::routes`) and records suggestions
//! (`durable_objects::thread`). Platform neutral but for `routes`.

use serde_json::{Map, Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;
use crate::uiprofile::secrets::looks_secret;
use crate::workspaces::repos::{valid_owner, valid_repo_name};

pub mod home;
#[cfg(test)]
mod home_tests;
pub mod note;
#[cfg(target_arch = "wasm32")]
pub mod routes;
pub mod suggest;
#[cfg(test)]
mod tests;

/// The var that turns shared context on (`1`), on the hub and the A2A Worker.
pub const SWITCH_VAR: &str = "SHARED_CONTEXT";
/// Most characters in an entry's title.
pub const TITLE_MAX_CHARS: usize = 200;
/// Most characters in an entry's body.
pub const BODY_MAX_CHARS: usize = 4_000;
/// Most entries a list answers with.
const LIST_MAX: i64 = 500;
/// A suggestion nobody answers is gone after this long.
pub const SUGGESTION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

const COLUMNS: &str = "e.id, e.project, e.kind, e.state, e.title, e.body, e.user_id, \
     u.display_name AS by_name, e.agent, e.thread_id, e.task_id, e.message_id, e.replaces, \
     e.replaced_by, e.version, e.created_at_ms, e.updated_at_ms, e.remote_rev, e.synced_version, \
     e.theirs, e.sync_error, e.by_name AS from_name, \
     (SELECT o.title FROM context_entries o WHERE o.id = e.replaces AND o.org_id = e.org_id \
     AND o.project = e.project AND o.state = 'kept') AS replaces_title";

/// Whether shared context is on, from the value of [`SWITCH_VAR`] and the dev fixtures.
pub fn enabled(var: Option<&str>, dev_fixtures: bool) -> bool {
    dev_fixtures || var.is_some_and(|value| value.trim() == "1")
}

/// What the machine id of a cloud workspace's sandbox starts with.
pub const SANDBOX_PREFIX: &str = "mch_ws_";

/// Whether shared context is on for this Worker.
#[cfg(target_arch = "wasm32")]
pub fn on(env: &worker::Env, dev_fixtures: bool) -> bool {
    let var = env.var(SWITCH_VAR).ok().map(|v| v.to_string());
    enabled(var.as_deref(), dev_fixtures)
}

pub(crate) fn failed(error: DbError) -> ApiError {
    ApiError::internal(format!("context: {error}"))
}

/// `owner/name` in lower case, or `None` when `text` is not a GitHub repo.
pub fn project_of(text: &str) -> Option<String> {
    let (owner, name) = text.trim().split_once('/')?;
    (valid_owner(owner) && valid_repo_name(name))
        .then(|| format!("{owner}/{name}").to_ascii_lowercase())
}

/// What an entry is: `decision`, `plan` or `idea`.
pub(crate) fn valid_kind(kind: &str) -> bool {
    matches!(kind, "decision" | "plan" | "idea")
}

/// An entry's title and body, trimmed and checked: the lengths, and no text shaped like a key.
/// The error says what to change.
pub(crate) fn checked_words(title: &str, body: &str) -> Result<(String, String), String> {
    // A title is one line of the note.
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = body.trim().to_owned();
    if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
        return Err(format!("title must be 1-{TITLE_MAX_CHARS} characters"));
    }
    if body.chars().count() > BODY_MAX_CHARS {
        return Err(format!("body must be at most {BODY_MAX_CHARS} characters"));
    }
    if let Some(what) = looks_secret(&title).or_else(|| looks_secret(&body)) {
        return Err(format!(
            "this text looks like it holds {what}; take it out, entries are read by every task"
        ));
    }
    Ok((title, body))
}

/// One entry as the routes answer it.
fn entry_json(row: &Row) -> Result<Value, DbError> {
    // The author of an entry that came from knowledge-ops, else the person who kept it here.
    let by = match (opt_text(row, "from_name")?, opt_text(row, "user_id")?) {
        (Some(name), id) => json!({ "id": id, "name": name }),
        (None, Some(id)) => json!({
            "id": id,
            "name": row.get("by_name").cloned().unwrap_or(Value::Null),
        }),
        (None, None) => Value::Null,
    };
    let theirs: Value = opt_text(row, "theirs")?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let sync_error = opt_text(row, "sync_error")?;
    let home = if !theirs.is_null() {
        "both_changed"
    } else if sync_error.is_some() {
        "refused"
    } else if int(row, "version")? > int(row, "synced_version")? {
        "waiting"
    } else {
        "saved"
    };
    Ok(json!({
        "id": text(row, "id")?,
        "project": text(row, "project")?,
        "kind": text(row, "kind")?,
        "state": text(row, "state")?,
        "title": text(row, "title")?,
        "body": text(row, "body")?,
        "by": by,
        "agent": opt_text(row, "agent")?,
        "thread_id": opt_text(row, "thread_id")?,
        "task_id": opt_text(row, "task_id")?,
        "message_id": opt_text(row, "message_id")?,
        "replaces": opt_text(row, "replaces")?,
        "replaces_title": opt_text(row, "replaces_title")?,
        "replaced_by": opt_text(row, "replaced_by")?,
        "version": int(row, "version")?,
        "created_at_ms": int(row, "created_at_ms")?,
        "updated_at_ms": int(row, "updated_at_ms")?,
        "home": home,
        "home_error": sync_error,
        "theirs": theirs,
    }))
}

async fn entries(db: &impl Db, filter: &str, params: &[Param]) -> Result<Vec<Value>, ApiError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM context_entries e LEFT JOIN users u ON u.id = e.user_id \
         WHERE {filter} ORDER BY e.updated_at_ms DESC, e.id LIMIT {LIST_MAX}"
    );
    let rows = db.query(&sql, params).await.map_err(failed)?;
    rows.iter()
        .map(entry_json)
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// `GET /v1/context`: the org's entries, newest change first, of one `project` or all of them.
/// Dismissed suggestions, and those older than [`SUGGESTION_TTL_MS`], are left out.
pub async fn list(
    db: &impl Db,
    caller: &Principal,
    project: Option<&str>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let mut filter = String::from(
        "e.org_id = ? AND e.state <> 'dismissed' AND (e.state <> 'suggested' OR e.created_at_ms > ?)",
    );
    let mut params: Vec<Param> = vec![
        caller.org_id.as_str().into(),
        (now_ms - SUGGESTION_TTL_MS).into(),
    ];
    if let Some(project) = project {
        filter.push_str(" AND e.project = ?");
        params.push(required_project(project)?.into());
    }
    Ok(json!({ "entries": entries(db, &filter, &params).await? }))
}

/// `GET /v1/threads/{id}/context`: the note the thread's first message started with (`null` when
/// it had none) and the entries that came from the thread. Another org's thread is `404`.
pub async fn of_thread(
    db: &impl Db,
    caller: &Principal,
    thread_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    own_thread(db, caller, thread_id).await?;
    let note = note::stored(db, &caller.org_id, thread_id).await?;
    let entries = entries(
        db,
        "e.org_id = ? AND e.thread_id = ? AND e.state <> 'dismissed' \
         AND (e.state <> 'suggested' OR e.created_at_ms > ?)",
        &[
            caller.org_id.as_str().into(),
            thread_id.into(),
            (now_ms - SUGGESTION_TTL_MS).into(),
        ],
    )
    .await?;
    let projects = note
        .as_ref()
        .map(|n| n.projects.clone())
        .unwrap_or_default();
    Ok(json!({
        "note": note.map(|n| n.note),
        "projects": projects,
        "entries": entries,
    }))
}

async fn own_thread(db: &impl Db, caller: &Principal, thread_id: &str) -> Result<(), ApiError> {
    let owner = crate::db::queries::thread_org(db, thread_id)
        .await
        .map_err(failed)?;
    if owner.as_deref() == Some(caller.org_id.as_str()) {
        Ok(())
    } else {
        Err(ApiError::not_found("no such thread"))
    }
}

fn required_project(project: &str) -> Result<String, ApiError> {
    project_of(project)
        .ok_or_else(|| ApiError::invalid_request("project must be a GitHub repo, owner/name"))
}

/// The entry's row, `404` in another org, when dismissed or when there is none.
async fn find(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    entries(
        db,
        "e.id = ? AND e.org_id = ? AND e.state <> 'dismissed'",
        &[id.into(), caller.org_id.as_str().into()],
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| ApiError::not_found("no such entry"))
}

/// A string field of a request body; `null` and missing are `None`, another type is `400`.
fn field<'b>(body: &'b Map<String, Value>, name: &str) -> Result<Option<&'b str>, ApiError> {
    match body.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(ApiError::invalid_request(format!(
            "{name} must be a string"
        ))),
    }
}

fn id_field<'b>(body: &'b Map<String, Value>, name: &str) -> Result<Option<&'b str>, ApiError> {
    let id = field(body, name)?;
    if id.is_some_and(|id| !protocol::turn_event::is_valid_id(id)) {
        return Err(ApiError::invalid_request(format!("{name} is not an id")));
    }
    Ok(id)
}

fn changed_meanwhile() -> ApiError {
    ApiError::new(
        409,
        "conflict",
        "this entry changed since you opened it; read it again",
    )
}

/// `version` in a request body must be the entry's, when it is sent.
fn check_version(body: &Map<String, Value>, entry: &Value) -> Result<(), ApiError> {
    match body.get("version") {
        None | Some(Value::Null) => Ok(()),
        Some(version) if *version == entry["version"] => Ok(()),
        Some(_) => Err(changed_meanwhile()),
    }
}

fn state_of(entry: &Value) -> &str {
    entry["state"].as_str().unwrap_or_default()
}

/// The words of a change: what `body` sends, else what the entry says now.
fn words(body: &Map<String, Value>, entry: &Value) -> Result<(String, String, String), ApiError> {
    let now = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
    let kind = field(body, "kind")?
        .map(str::to_owned)
        .unwrap_or_else(|| now("kind"));
    if !valid_kind(&kind) {
        return Err(ApiError::invalid_request(
            "kind must be decision, plan or idea",
        ));
    }
    let title = field(body, "title")?
        .map(str::to_owned)
        .unwrap_or_else(|| now("title"));
    let text = field(body, "body")?
        .map(str::to_owned)
        .unwrap_or_else(|| now("body"));
    let (title, text) = checked_words(&title, &text).map_err(ApiError::invalid_request)?;
    Ok((kind, title, text))
}

/// One person's change to shared context: who, with which request, when.
pub struct Change<'a, D> {
    pub db: &'a D,
    pub caller: &'a Principal,
    pub request_id: &'a str,
    pub now_ms: i64,
}

impl<D: Db> Change<'_, D> {
    /// The audit row says which entry changed and how, never its words.
    async fn audit(&self, action: &str, id: &str, detail: Value) -> Result<(), ApiError> {
        audit::record(
            self.db,
            &Event::by(self.caller, action, "context", id, self.request_id, detail),
        )
        .await
    }

    /// `POST /v1/context`: a person writes an entry, kept at once: `{project | thread_id, kind,
    /// title, body?, thread_id?, message_id?, replaces?}`. With a `thread_id` and no `project` it
    /// goes to the thread's first repo. `replaces` names a kept entry this one takes the place of.
    pub async fn create(&self, body: &Map<String, Value>) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let thread_id = id_field(body, "thread_id")?;
        let message_id = id_field(body, "message_id")?;
        if let Some(thread_id) = thread_id {
            own_thread(self.db, self.caller, thread_id).await?;
        }
        let project = match (field(body, "project")?, thread_id) {
            (Some(project), _) => required_project(project)?,
            (None, Some(thread_id)) => {
                note::projects_of_thread(self.db, &self.caller.org_id, thread_id)
                    .await?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        ApiError::invalid_request("this thread has no repo; send project")
                    })?
            }
            (None, None) => return Err(ApiError::invalid_request("project is required")),
        };
        let (kind, title, text) = words(body, &json!({ "kind": "decision" }))?;
        let replaces = id_field(body, "replaces")?;
        if let Some(old) = replaces {
            self.replaceable(old, &project).await?;
        }
        let id = new_id("ctx")?;
        self.db
            .execute(
                "INSERT INTO context_entries (id, org_id, project, kind, state, title, body, \
                 user_id, thread_id, message_id, replaces, created_at_ms, updated_at_ms) \
                 VALUES (?, ?, ?, ?, 'kept', ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    id.as_str().into(),
                    self.caller.org_id.as_str().into(),
                    project.as_str().into(),
                    kind.as_str().into(),
                    title.into(),
                    text.into(),
                    self.caller.user_id.as_str().into(),
                    Param::opt(thread_id),
                    Param::opt(message_id),
                    Param::opt(replaces),
                    self.now_ms.into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        self.finish_replace(replaces, &id).await?;
        self.audit(
            "context.create",
            &id,
            json!({ "project": project, "kind": kind, "replaces": replaces }),
        )
        .await?;
        find(self.db, self.caller, &id).await
    }

    /// The entry `old` is kept and on the same project, so another may take its place.
    async fn replaceable(&self, old: &str, project: &str) -> Result<(), ApiError> {
        let entry = find(self.db, self.caller, old).await?;
        if state_of(&entry) == "kept" && entry["project"] == project {
            Ok(())
        } else {
            Err(ApiError::new(
                409,
                "conflict",
                "the entry this would replace is not a kept entry of this project",
            ))
        }
    }

    async fn finish_replace(&self, old: Option<&str>, new: &str) -> Result<(), ApiError> {
        let Some(old) = old else {
            return Ok(());
        };
        self.db
            .execute(
                "UPDATE context_entries SET state = 'replaced', replaced_by = ?, \
                 version = version + 1, updated_at_ms = ? \
                 WHERE id = ? AND org_id = ? AND state = 'kept' \
                 AND project = (SELECT project FROM context_entries WHERE id = ?)",
                &[
                    new.into(),
                    self.now_ms.into(),
                    old.into(),
                    self.caller.org_id.as_str().into(),
                    new.into(),
                ],
            )
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// `PATCH /v1/context/{id}`: changes the words of a suggested or kept entry
    /// (`{kind?, title?, body?, version?}`).
    pub async fn edit(&self, id: &str, body: &Map<String, Value>) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let entry = find(self.db, self.caller, id).await?;
        let state = state_of(&entry).to_owned();
        if !matches!(state.as_str(), "suggested" | "kept") {
            return Err(over(&state));
        }
        check_version(body, &entry)?;
        let words = words(body, &entry)?;
        // One that came from knowledge-ops is sent back as the person who changed it.
        let by = (state == "kept" && entry["by"]["id"].is_null()).then_some(&*self.caller.user_id);
        self.write(id, &entry, &state, words, by).await?;
        self.audit("context.edit", id, json!({ "project": entry["project"] }))
            .await?;
        find(self.db, self.caller, id).await
    }

    /// `POST /v1/context/{id}/keep`: a suggestion becomes a kept entry of the caller's, with any
    /// words they changed first (`{kind?, title?, body?, version?}`). The entry it was suggested
    /// to replace, if that is still kept, is replaced. Keeping a kept entry again changes nothing.
    pub async fn keep(&self, id: &str, body: &Map<String, Value>) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let entry = find(self.db, self.caller, id).await?;
        match state_of(&entry) {
            "suggested" => {}
            "kept" => return Ok(entry),
            other => return Err(over(other)),
        }
        check_version(body, &entry)?;
        let words = words(body, &entry)?;
        self.write(id, &entry, "kept", words, Some(&self.caller.user_id))
            .await?;
        self.finish_replace(entry["replaces"].as_str(), id).await?;
        self.audit(
            "context.keep",
            id,
            json!({ "project": entry["project"], "replaces": entry["replaces"] }),
        )
        .await?;
        find(self.db, self.caller, id).await
    }

    /// Writes an entry's words and state, if nobody changed it since `entry` was read.
    async fn write(
        &self,
        id: &str,
        entry: &Value,
        state: &str,
        (kind, title, text): (String, String, String),
        by: Option<&str>,
    ) -> Result<(), ApiError> {
        let changed = self
            .db
            .execute(
                "UPDATE context_entries SET state = ?, kind = ?, title = ?, body = ?, \
                 user_id = COALESCE(?, user_id), version = version + 1, updated_at_ms = ?, \
                 sync_error = NULL \
                 WHERE id = ? AND org_id = ? AND version = ?",
                &[
                    state.into(),
                    kind.into(),
                    title.into(),
                    text.into(),
                    Param::opt(by),
                    self.now_ms.into(),
                    id.into(),
                    self.caller.org_id.as_str().into(),
                    entry["version"].as_i64().unwrap_or_default().into(),
                ],
            )
            .await
            .map_err(failed)?;
        if changed == 0 {
            return Err(changed_meanwhile());
        }
        Ok(())
    }

    /// `POST /v1/context/{id}/dismiss` (a suggestion) and `/retire` (a kept entry): it leaves the
    /// note for good. A dismissed suggestion is no longer listed.
    pub async fn put_away(&self, id: &str, dismiss: bool) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let (from, to, action) = if dismiss {
            ("suggested", "dismissed", "context.dismiss")
        } else {
            ("kept", "retired", "context.retire")
        };
        let entry = find(self.db, self.caller, id).await?;
        if state_of(&entry) == to {
            return Ok(json!({ "id": id, "state": to }));
        }
        if state_of(&entry) != from {
            return Err(over(state_of(&entry)));
        }
        let changed = self
            .db
            .execute(
                "UPDATE context_entries SET state = ?, version = version + 1, updated_at_ms = ?, \
                 user_id = COALESCE(user_id, ?), sync_error = NULL \
                 WHERE id = ? AND org_id = ? AND state = ?",
                &[
                    to.into(),
                    self.now_ms.into(),
                    Param::opt((!dismiss).then_some(self.caller.user_id.as_str())),
                    id.into(),
                    self.caller.org_id.as_str().into(),
                    from.into(),
                ],
            )
            .await
            .map_err(failed)?;
        if changed == 0 {
            return Err(changed_meanwhile());
        }
        self.audit(action, id, json!({ "project": entry["project"] }))
            .await?;
        Ok(json!({ "id": id, "state": to }))
    }
}

fn over(state: &str) -> ApiError {
    ApiError::new(
        409,
        "conflict",
        format!("this entry is {state}, so it does not change this way"),
    )
}
