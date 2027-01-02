//! IDEA-001: ideas, each a page of words, with every version of it kept (client-api.md §5.21).
//!
//! - A save names the version it was written from (`base`). It becomes the next version only while
//!   that one is still the newest. A save that comes second is refused, and its words are kept as
//!   a version without a number, so both wordings can still be read.
//! - One `INSERT` decides which of two saves at once is first: D1 has no transaction across our
//!   statements, so nothing here reads the newest version and then trusts it.
//! - A version never changes (the triggers of migration 0053). Words are stored as they were
//!   written, never trimmed or reworded.
//! - A person can delete the words of one version for good: the text leaves the tables, and who
//!   deleted it and when stays. A whole idea can be brought back for a time ([`trash`]). No agent
//!   deletes: the routes take a person's session.
//! - What somebody said about an idea is pasted in beside its page as a talk ([`talks`]).
//! - Files are kept under the idea, in R2 ([`files`]). A large one arrives in pieces ([`uploads`]).
//! - A recording among them is turned into a talk by a reader of its own ([`readings`]), and what was
//!   said in it can be heard again ([`moments`]).
//! - A task about an idea has tools of its own to work on that one idea ([`agent`]).
//! - An agent shows it as clickable web pages, on an address of their own ([`sketches`]).
//! - Building one starts a task from a numbered brief of it ([`builds`]).
//! - Several people write on a page at once in its room ([`live`]), which saves here like anybody.
//! - People comment on the words of a page, and a suggested change waits for somebody's yes
//!   ([`comments`]).
//! - A side thought is an idea of its own that belongs to the one it went off from ([`detours`]).
//! - An idea belongs to an org: `viewer` reads, `member` and up write, each with the same rights
//!   over every idea. Another org's idea is `404`.
//!
//! Off unless [`SWITCH_VAR`] is `1` (or the hub has dev fixtures): the routes are then `404`.
//!
//! Served by the A2A Worker, for the hub's bundle size. Platform neutral but for `routes`.

use serde_json::{Map, Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::{hash_token, new_id};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::{ApiError, valid_idempotency_key};

pub mod agent;
#[cfg(target_arch = "wasm32")]
pub mod agent_routes;
pub mod ask;
pub mod builds;
#[cfg(test)]
mod builds_tests;
pub mod cloud;
#[cfg(test)]
mod cloud_tests;
pub mod comments;
#[cfg(test)]
mod comments_tests;
pub mod detours;
#[cfg(test)]
mod detours_tests;
pub mod files;
#[cfg(test)]
mod files_tests;
pub mod live;
pub mod moments;
pub mod readings;
#[cfg(target_arch = "wasm32")]
pub mod readings_net;
#[cfg(test)]
mod readings_tests;
#[cfg(target_arch = "wasm32")]
pub mod routes;
pub mod sketch_passes;
#[cfg(target_arch = "wasm32")]
pub mod sketch_routes;
pub mod sketches;
mod speech;
pub mod talks;
#[cfg(test)]
mod tests;
pub mod thoughts;
pub mod trash;
#[cfg(test)]
mod trash_tests;
pub mod uploads;
#[cfg(test)]
mod uploads_tests;

/// The var that turns ideas on (`1`), on the A2A Worker.
pub const SWITCH_VAR: &str = "IDEAS";
/// Most characters in an idea's title.
pub const TITLE_MAX_CHARS: usize = 200;
/// Most bytes in an idea's page, about 40,000 words.
pub const BODY_MAX_BYTES: usize = 256 * 1024;
/// Rows in one answer of a list; `next` in the answer is the cursor of the rest.
pub const PAGE: usize = 200;

/// The cursor of a list's first page: past every `seq`, and whole as a JavaScript number.
const FROM_NEWEST: i64 = 1 << 53;

/// A version's columns but its body, which the lists leave out.
const COLUMNS: &str = "v.seq, v.id, v.idea_id, v.number, v.base, v.title, v.user_id, v.agent, v.others, \
     u.display_name AS by_name, v.created_at_ms, v.deleted_by, v.deleted_at_ms, \
     d.display_name AS deleted_by_name, i.created_by, i.created_at_ms AS idea_created_at_ms, \
     s.user_id AS offered_by, o.display_name AS offered_by_name, s.agent AS offered_agent, \
     (SELECT COUNT(*) FROM idea_comments c WHERE c.idea_id = i.id AND c.state = 'open' \
      AND c.deleted_at_ms IS NULL AND (c.on_id IS NULL OR c.change IS NOT NULL)) AS comments";
/// Nothing of a deleted idea is ever read.
const TABLES: &str = "idea_versions v \
     JOIN ideas i ON i.id = v.idea_id AND i.deleted_at_ms IS NULL \
     JOIN users u ON u.id = v.user_id LEFT JOIN users d ON d.id = v.deleted_by \
     LEFT JOIN idea_comments s ON s.id = v.suggestion_id LEFT JOIN users o ON o.id = s.user_id";
/// Only the version each idea reads as: the newest numbered one that nobody deleted.
const NEWEST: &str = "v.number = (SELECT MAX(number) FROM idea_versions \
     WHERE idea_id = i.id AND deleted_at_ms IS NULL)";

/// Whether ideas are on, from the value of [`SWITCH_VAR`] and the dev fixtures.
pub fn enabled(var: Option<&str>, dev_fixtures: bool) -> bool {
    dev_fixtures || var.is_some_and(|value| value.trim() == "1")
}

fn failed(error: DbError) -> ApiError {
    ApiError::internal(format!("ideas: {error}"))
}

/// An id that is always the same for the same parts: a retry finds what the first try made.
fn derived(prefix: &str, parts: &[&str]) -> String {
    format!("{prefix}_{}", &hash_token(&parts.join("\0"))[..32])
}

fn no_such_idea() -> ApiError {
    ApiError::not_found("no such idea")
}

/// A row's fields that both answers share; `body` is there when the query read it.
fn words_json(row: &Row) -> Result<Map<String, Value>, DbError> {
    let mut out = Map::new();
    out.insert("title".into(), text(row, "title")?.into());
    if row.contains_key("body") {
        out.insert("body".into(), text(row, "body")?.into());
    }
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "by_name")? });
    // An agent wrote it, for that person.
    if let Some(agent) = opt_text(row, "agent")? {
        by["agent"] = agent.into();
    }
    // Others wrote it with them, in its room.
    if let Some(others) = opt_text(row, "others")?
        && let Ok(others) = serde_json::from_str::<Value>(&others)
    {
        by["with"] = others;
    }
    // They accepted a change that somebody suggested.
    if let Some(offered_by) = opt_text(row, "offered_by")? {
        by["accepted"] = comments::person(row, "offered", Some(offered_by))?;
    }
    out.insert("by".into(), by);
    Ok(out)
}

/// An idea, from the row of its newest version.
fn idea_json(row: &Row) -> Result<Value, DbError> {
    let mut out = words_json(row)?;
    out.insert("id".into(), text(row, "idea_id")?.into());
    out.insert("version".into(), int(row, "number")?.into());
    out.insert("version_id".into(), text(row, "id")?.into());
    out.insert("created_by".into(), text(row, "created_by")?.into());
    out.insert(
        "created_at_ms".into(),
        int(row, "idea_created_at_ms")?.into(),
    );
    out.insert("updated_at_ms".into(), int(row, "created_at_ms")?.into());
    out.insert("comments".into(), int(row, "comments")?.into());
    Ok(Value::Object(out))
}

/// A version. `number` is `null` for a save that was refused; `deleted` says who deleted its words
/// and when, and `title` and `body` are then empty.
fn version_json(row: &Row) -> Result<Value, DbError> {
    let number = match row.get("number") {
        None | Some(Value::Null) => Value::Null,
        Some(_) => int(row, "number")?.into(),
    };
    let mut out = words_json(row)?;
    out.insert("id".into(), text(row, "id")?.into());
    out.insert("idea_id".into(), text(row, "idea_id")?.into());
    out.insert("number".into(), number);
    out.insert("base".into(), int(row, "base")?.into());
    out.insert("created_at_ms".into(), int(row, "created_at_ms")?.into());
    let deleted = match opt_text(row, "deleted_by")? {
        Some(id) => json!({
            "by": { "id": id, "name": opt_text(row, "deleted_by_name")? },
            "at_ms": int(row, "deleted_at_ms")?,
        }),
        None => Value::Null,
    };
    out.insert("deleted".into(), deleted);
    Ok(Value::Object(out))
}

/// Up to [`PAGE`] rows, newest first, without bodies: `{<name>: [...], next}`.
async fn page(
    db: &impl Db,
    name: &str,
    filter: &str,
    mut params: Vec<Param>,
    before: Option<i64>,
    json_of: fn(&Row) -> Result<Value, DbError>,
) -> Result<Value, ApiError> {
    params.push(before.unwrap_or(FROM_NEWEST).into());
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE {filter} AND v.seq < ? \
         ORDER BY v.seq DESC LIMIT {PAGE}"
    );
    let rows = db.query(&sql, &params).await.map_err(failed)?;
    let next = match rows.last() {
        Some(last) if rows.len() == PAGE => int(last, "seq").map_err(failed)?.into(),
        _ => Value::Null,
    };
    let items: Vec<Value> = rows
        .iter()
        .map(json_of)
        .collect::<Result<_, _>>()
        .map_err(failed)?;
    Ok(json!({ name: items, "next": next }))
}

/// One whole row, body included.
async fn one(db: &impl Db, filter: &str, params: &[Param]) -> Result<Option<Row>, ApiError> {
    let sql = format!("SELECT {COLUMNS}, v.body FROM {TABLES} WHERE {filter} LIMIT 1");
    let rows = db.query(&sql, params).await.map_err(failed)?;
    Ok(rows.into_iter().next())
}

/// `GET /v1/ideas`: the org's ideas, newest change first, without their pages. A detour is on the page
/// of its idea instead ([`detours::LISTED`]).
pub async fn list(
    db: &impl Db,
    caller: &Principal,
    before: Option<i64>,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let filter = format!("i.org_id = ? AND {NEWEST} AND {}", detours::LISTED);
    let params = vec![caller.org_id.as_str().into()];
    page(db, "ideas", &filter, params, before, idea_json).await
}

/// `GET /v1/ideas/{id}`: the idea as it reads now.
pub async fn get(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let row = one(
        db,
        &format!("i.id = ? AND i.org_id = ? AND {NEWEST}"),
        &[id.into(), caller.org_id.as_str().into()],
    )
    .await?
    .ok_or_else(no_such_idea)?;
    idea_json(&row).map_err(failed)
}

/// `GET /v1/ideas/{id}/versions`: every version, refused saves too, newest first, without pages.
pub async fn versions(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    before: Option<i64>,
) -> Result<Value, ApiError> {
    // `404` for an idea of another org, rather than an empty list.
    get(db, caller, id).await?;
    let params = vec![id.into(), caller.org_id.as_str().into()];
    let filter = "i.id = ? AND i.org_id = ?";
    page(db, "versions", filter, params, before, version_json).await
}

/// `GET /v1/ideas/{id}/versions/{version_id}`: one version with its words.
pub async fn version(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    version_id: &str,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let row = one(
        db,
        "v.id = ? AND i.id = ? AND i.org_id = ?",
        &[version_id.into(), id.into(), caller.org_id.as_str().into()],
    )
    .await?
    .ok_or_else(|| ApiError::not_found("no such version of this idea"))?;
    version_json(&row).map_err(failed)
}

/// A title as one line.
fn one_line(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn no_key() -> ApiError {
    ApiError::new(
        400,
        "idempotency_key_required",
        "send an Idempotency-Key header (1-128 characters of [A-Za-z0-9_:.-])",
    )
}

/// A repeated `Idempotency-Key` with other words than the first time.
fn other_words() -> ApiError {
    ApiError::new(
        422,
        "idempotency_mismatch",
        "this Idempotency-Key was already used, with other words",
    )
}

/// The title and page a request sends, checked. A title is one line; the page is kept to the letter.
fn words(body: &Map<String, Value>) -> Result<(String, String), ApiError> {
    let field = |name: &str| match body.get(name) {
        Some(Value::String(text)) => Ok(text.as_str()),
        _ => Err(ApiError::invalid_request(format!(
            "{name} must be a string"
        ))),
    };
    let title = one_line(field("title")?);
    if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
        return Err(ApiError::invalid_request(format!(
            "title must be 1-{TITLE_MAX_CHARS} characters"
        )));
    }
    let page = field("body")?;
    if page.len() > BODY_MAX_BYTES {
        return Err(too_large());
    }
    Ok((title, page.to_owned()))
}

/// `413` for a page over [`BODY_MAX_BYTES`].
pub fn too_large() -> ApiError {
    ApiError::new(
        413,
        "too_large",
        format!("an idea's page is at most {BODY_MAX_BYTES} bytes (256 KB)"),
    )
}

/// What became of a save.
#[derive(Debug, PartialEq)]
pub enum Saved {
    /// The idea says these words now.
    Kept(Value),
    /// Someone else saved first: the `409` body, with where these words were kept (`kept`) and
    /// the idea as it reads now (`idea`).
    Refused(Value),
}

/// Who else a version is by, beside its person.
#[derive(Clone, Copy, Default)]
struct By<'a> {
    /// The agent that wrote it for them.
    agent: Option<&'a str>,
    /// The people who wrote it with them: a JSON list of `{id, name}`.
    others: Option<&'a str>,
    /// The suggested change that it is ([`comments`]).
    suggestion: Option<&'a str>,
}

/// One person's writing: who, with which request, when.
pub struct Writer<'a, D> {
    pub db: &'a D,
    pub caller: &'a Principal,
    pub request_id: &'a str,
    pub now_ms: i64,
}

impl<D: Db> Writer<'_, D> {
    /// The audit row says which idea and version, never the words.
    async fn audit(&self, action: &str, id: &str, detail: Value) -> Result<(), ApiError> {
        audit::record(
            self.db,
            &Event::by(self.caller, action, "idea", id, self.request_id, detail),
        )
        .await
    }

    /// Adds the next version if `base` is the newest one left (0: none yet), nobody deleted the
    /// idea, and the suggested change that it is, if it is one, is still open; answers its id, or `None`. One statement, so of two saves at once one gets the number.
    async fn add(
        &self,
        id: &str,
        base: i64,
        title: &str,
        body: &str,
        by: By<'_>,
    ) -> Result<Option<String>, ApiError> {
        let version_id = new_id("idv")?;
        let added = self
            .db
            .execute(
                "INSERT INTO idea_versions \
                 (id, idea_id, number, base, title, body, user_id, created_at_ms, agent, others, \
                 suggestion_id) SELECT ?1, ?2, \
                 (SELECT COALESCE(MAX(number), 0) + 1 FROM idea_versions WHERE idea_id = ?2), \
                 ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 WHERE ?3 = \
                 (SELECT COALESCE(MAX(number), 0) FROM idea_versions \
                 WHERE idea_id = ?2 AND deleted_at_ms IS NULL) \
                 AND EXISTS (SELECT 1 FROM ideas WHERE id = ?2 AND deleted_at_ms IS NULL) \
                 AND (?10 IS NULL OR EXISTS (SELECT 1 FROM idea_comments WHERE id = ?10 \
                 AND state = 'open' AND deleted_at_ms IS NULL)) \
                 ON CONFLICT DO NOTHING",
                &[
                    version_id.as_str().into(),
                    id.into(),
                    base.into(),
                    title.into(),
                    body.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                    Param::opt(by.agent),
                    Param::opt(by.others),
                    Param::opt(by.suggestion),
                ],
            )
            .await
            .map_err(failed)?;
        Ok((added > 0).then_some(version_id))
    }

    /// `POST /v1/ideas` (`{title, body}`): a new idea, at version 1. Its id comes from the
    /// `Idempotency-Key`, so a retry finds the idea it made and never makes a second.
    pub async fn create(
        &self,
        key: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.create_as(key, None, body).await
    }

    /// [`Self::create`], by `agent` for the caller when one is named.
    async fn create_as(
        &self,
        key: Option<&str>,
        agent: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let key = key
            .filter(|key| valid_idempotency_key(key))
            .ok_or_else(no_key)?;
        let (title, page) = words(body)?;
        let (org, user) = (&self.caller.org_id, &self.caller.user_id);
        let id = format!(
            "idea_{}",
            &hash_token(&format!("idea\0{org}\0{user}\0{key}"))[..32]
        );
        self.db
            .execute(
                "INSERT INTO ideas (id, org_id, created_by, created_at_ms) \
                 VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
                &[
                    id.as_str().into(),
                    org.as_str().into(),
                    user.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        if self
            .add(
                &id,
                0,
                &title,
                &page,
                By {
                    agent,
                    ..By::default()
                },
            )
            .await?
            .is_some()
        {
            self.audit("idea.create", &id, json!({ "version": 1 }))
                .await?;
        }
        let first = numbered(self.db, self.caller, &id, 1)
            .await?
            .ok_or_else(no_such_idea)?;
        let first = idea_json(&first).map_err(failed)?;
        if !says(&first, &title, &page) {
            return Err(other_words());
        }
        Ok(first)
    }

    /// `POST /v1/ideas/{id}/versions` (`{base, title, body}`): saves what a person wrote over
    /// version `base`. Words the idea already says change nothing, so a retry after a lost
    /// answer is safe. When someone else saved since, the save is refused and its words are kept.
    pub async fn save(&self, id: &str, body: &Map<String, Value>) -> Result<Saved, ApiError> {
        self.save_with(id, None, body).await
    }

    /// [`Self::save`], of words that `others` (a JSON list of `{id, name}`) wrote with the caller.
    pub async fn save_with(
        &self,
        id: &str,
        others: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Saved, ApiError> {
        self.caller.require(Role::Member)?;
        let now = get(self.db, self.caller, id).await?;
        let no_base =
            || ApiError::invalid_request("base must be the number of the version you changed");
        let base = body
            .get("base")
            .and_then(Value::as_i64)
            .ok_or_else(no_base)?;
        // A deleted version counts: someone may still have had it open.
        if now["version"] != base && numbered(self.db, self.caller, id, base).await?.is_none() {
            return Err(no_base());
        }
        let (title, page) = words(body)?;
        if says(&now, &title, &page) {
            return Ok(Saved::Kept(now));
        }
        if let Some(saved) = self
            .next(
                id,
                base,
                &title,
                &page,
                By {
                    others,
                    ..By::default()
                },
            )
            .await?
        {
            return Ok(Saved::Kept(saved));
        }
        // Read again: the save that came first may be newer than `now`.
        let now = get(self.db, self.caller, id).await?;
        if says(&now, &title, &page) {
            return Ok(Saved::Kept(now));
        }
        let kept = self.set_aside(id, base, &title, &page).await?;
        Ok(Saved::Refused(json!({
            "error": "conflict",
            "message": "this idea changed after you opened it; your words are kept as a version of their own",
            "kept": kept,
            "idea": now,
        })))
    }

    /// [`Self::add`], and the idea as the new version left it.
    async fn next(
        &self,
        id: &str,
        base: i64,
        title: &str,
        page: &str,
        by: By<'_>,
    ) -> Result<Option<Value>, ApiError> {
        let Some(version_id) = self.add(id, base, title, page, by).await? else {
            return Ok(None);
        };
        // Its own words, never what someone saved right after: a client that took their version
        // number for its own would then save over words it never showed.
        let saved = one(self.db, "v.id = ?", &[version_id.as_str().into()])
            .await?
            .ok_or_else(no_such_idea)?;
        let saved = idea_json(&saved).map_err(failed)?;
        let mut detail = json!({ "version": saved["version"] });
        if let Some(agent) = by.agent {
            detail["agent"] = agent.into();
        }
        if let Some(suggestion) = by.suggestion {
            detail["suggestion"] = suggestion.into();
        }
        if let Some(Ok(others)) = by.others.map(serde_json::from_str::<Value>) {
            detail["with"] = others
                .as_array()
                .into_iter()
                .flatten()
                .map(|o| o["id"].clone())
                .collect();
        }
        self.audit("idea.save", id, detail).await?;
        Ok(Some(saved))
    }

    /// Saves what `agent` wrote for the caller over version `base` (IDEA-004), marked as its work.
    /// Where people wrote on since, its words go in beside theirs, unless both reworded the same lines:
    /// then it is refused and nothing is kept, for the agent reads the page again and has not lost a
    /// thing. It never empties a page.
    pub async fn save_as(
        &self,
        id: &str,
        agent: &str,
        read: Option<i64>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let now = get(self.db, self.caller, id).await?;
        let mut body = body.clone();
        body.entry("title").or_insert_with(|| now["title"].clone());
        let base = body.get("base").and_then(Value::as_i64).ok_or_else(|| {
            ApiError::invalid_request("base is the version of the page you changed, from idea_read")
        })?;
        let (title, page) = words(&body)?;
        if page.trim().is_empty() {
            return Err(ApiError::invalid_request(
                "body is the whole page, and it is empty",
            ));
        }
        if says(&now, &title, &page) {
            return Ok(now);
        }
        // Only over words the agent was given: a version it merely knows the number of may hold
        // what somebody wrote since.
        let by = By {
            agent: Some(agent),
            ..By::default()
        };
        let saved = match read == Some(base) {
            true => match self.next(id, base, &title, &page, by).await? {
                None => self.beside(id, base, &title, &page, by).await?,
                saved => saved,
            },
            false => None,
        };
        saved.ok_or_else(|| {
            ApiError::new(
                409,
                "conflict",
                "the page changed since the version you read, so nothing was saved; read the idea \
                 again, work your changes into what it says now, and save over that version",
            )
        })
    }

    /// Saves words written over version `base` over the newest one, with what others wrote since; `None`
    /// where both reworded the same lines, or somebody deleted the words it was written over.
    async fn beside(
        &self,
        id: &str,
        base: i64,
        title: &str,
        page: &str,
        by: By<'_>,
    ) -> Result<Option<Value>, ApiError> {
        let Some(from) = numbered(self.db, self.caller, id, base).await? else {
            return Ok(None);
        };
        if opt_text(&from, "deleted_by").map_err(failed)?.is_some() {
            return Ok(None);
        }
        let (was, was_title) = (
            text(&from, "body").map_err(failed)?,
            text(&from, "title").map_err(failed)?,
        );
        let now = get(self.db, self.caller, id).await?;
        let theirs = now["body"].as_str().unwrap_or_default();
        let Some(both) = shared_text::three_way(&was, page, theirs) else {
            return Ok(None);
        };
        // The title is one line: whoever changed it keeps it, and the page's newest one wins.
        let now_title = now["title"].as_str().unwrap_or_default();
        let title = if now_title == was_title {
            title
        } else {
            now_title
        };
        if both.len() > BODY_MAX_BYTES {
            return Ok(None);
        }
        let version = now["version"].as_i64().unwrap_or_default();
        self.next(id, version, title, &both, by).await
    }

    /// Keeps the words of a refused save as a version without a number, once however often the
    /// same save is retried. Answers the version that holds them, without the page.
    async fn set_aside(
        &self,
        id: &str,
        base: i64,
        title: &str,
        page: &str,
    ) -> Result<Value, ApiError> {
        let version_id = new_id("idv")?;
        let user = self.caller.user_id.as_str();
        let added = self
            .db
            .execute(
                "INSERT INTO idea_versions \
                 (id, idea_id, number, base, title, body, user_id, created_at_ms) \
                 SELECT ?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7 WHERE NOT EXISTS \
                 (SELECT 1 FROM idea_versions WHERE idea_id = ?2 AND base = ?3 AND user_id = ?6 \
                 AND title = ?4 AND body = ?5) \
                 AND EXISTS (SELECT 1 FROM ideas WHERE id = ?2 AND deleted_at_ms IS NULL)",
                &[
                    version_id.as_str().into(),
                    id.into(),
                    base.into(),
                    title.into(),
                    page.into(),
                    user.into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        if added > 0 {
            let detail = json!({ "base": base, "version_id": version_id });
            self.audit("idea.save_refused", id, detail).await?;
        }
        let row = one(
            self.db,
            "v.idea_id = ? AND v.base = ? AND v.user_id = ? AND v.title = ? AND v.body = ?",
            &[
                id.into(),
                base.into(),
                user.into(),
                title.into(),
                page.into(),
            ],
        )
        .await?
        .ok_or_else(no_such_idea)?;
        let mut kept = version_json(&row).map_err(failed)?;
        if let Some(kept) = kept.as_object_mut() {
            kept.remove("body");
        }
        Ok(kept)
    }

    /// `DELETE /v1/ideas/{id}/versions/{version_id}`: deletes the words of one version for good.
    /// Answers what is left of it. An idea never loses its last wording this way (`409`): deleting
    /// the idea says so. Deleting a deleted version again changes nothing.
    pub async fn delete_version(&self, id: &str, version_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        // `404` for one of another org or another idea.
        version(self.db, self.caller, id, version_id).await?;
        let wiped = self
            .db
            .execute(
                "UPDATE idea_versions SET title = '', body = '', deleted_by = ?2, \
                 deleted_at_ms = ?3 WHERE id = ?1 AND deleted_at_ms IS NULL \
                 AND (number IS NULL OR EXISTS (SELECT 1 FROM idea_versions o \
                 WHERE o.idea_id = idea_versions.idea_id AND o.number IS NOT NULL \
                 AND o.id <> ?1 AND o.deleted_at_ms IS NULL))",
                &[
                    version_id.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        let left = version(self.db, self.caller, id, version_id).await?;
        if left["deleted"].is_null() {
            return Err(ApiError::new(
                409,
                "last_version",
                "this is the only wording the idea has left; delete the idea instead",
            ));
        }
        if wiped > 0 {
            let detail = json!({ "version_id": version_id, "version": left["number"] });
            self.audit("idea.version_delete", id, detail).await?;
        }
        Ok(left)
    }
}

/// Version `number` of an idea of the caller's org, deleted or not.
async fn numbered(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    number: i64,
) -> Result<Option<Row>, ApiError> {
    one(
        db,
        "i.id = ? AND i.org_id = ? AND v.number = ?",
        &[id.into(), caller.org_id.as_str().into(), number.into()],
    )
    .await
}

/// Whether `idea` has exactly these words.
fn says(idea: &Value, title: &str, page: &str) -> bool {
    idea["title"] == title && idea["body"] == page
}
