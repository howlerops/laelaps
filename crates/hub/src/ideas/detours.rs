//! IDEA-037: detours, side thoughts that go off from an idea (client-api.md §5.21).
//!
//! - A detour is an idea like any other, with a row that says what it went off from. So it has a page,
//!   talks, files and questions of its own, and nothing of it is lost whatever becomes of it.
//! - While what it went off from is there, `GET /v1/ideas` leaves it out: it is on that idea's page.
//!   A detour that became an idea of its own is listed, and so is one whose idea was deleted.
//! - What is brought back goes to the end of the other idea's page as a version of the person who did
//!   it, word for word, with a link to the detour. Everything on that page stays.
//! - There is no rule on what comes back, or when: any of it can be done again or undone later.

use serde_json::{Map, Value, json};

use super::{By, NEWEST, PAGE, Writer, failed, get, no_such_idea, words};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// How often a page is read again when somebody saves it at the same moment.
const TRIES: usize = 4;

/// Leaves out of a list the detours that are on another idea's page.
pub(super) const LISTED: &str = "NOT EXISTS (SELECT 1 FROM idea_detours t \
     JOIN ideas o ON o.id = t.of_id AND o.deleted_at_ms IS NULL \
     WHERE t.idea_id = i.id AND t.state <> 'own')";

const COLUMNS: &str = "t.idea_id, t.of_id, h.words, t.state, t.created_at_ms, t.state_at_ms, \
     t.user_id, u.display_name AS by_name, t.state_by, s.display_name AS state_by_name, v.title, \
     v.created_at_ms AS updated_at_ms \
     FROM idea_detours t JOIN users u ON u.id = t.user_id LEFT JOIN users s ON s.id = t.state_by \
     LEFT JOIN idea_thoughts h ON h.id = t.thought_id AND h.deleted_at_ms IS NULL";

fn detour_json(row: &Row, id: &str) -> Result<Value, DbError> {
    let done = match opt_text(row, "state_by")? {
        Some(by) => json!({
            "by": { "id": by, "name": opt_text(row, "state_by_name")? },
            "at_ms": int(row, "state_at_ms")?,
        }),
        None => Value::Null,
    };
    Ok(json!({
        "id": text(row, id)?,
        "title": text(row, "title")?,
        "thought": opt_text(row, "words")?,
        "state": text(row, "state")?,
        "changed": done,
        "by": { "id": text(row, "user_id")?, "name": text(row, "by_name")? },
        "created_at_ms": int(row, "created_at_ms")?,
        "updated_at_ms": int(row, "updated_at_ms")?,
    }))
}

/// `GET /v1/ideas/{id}/detours`: `{of, detours}`. `of` is what this idea went off from, `null` when it
/// is no detour; `detours` went off from this one, the newest first.
pub async fn list(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let read = async |ours: &str, theirs: &str| {
        let sql = format!(
            "SELECT {COLUMNS} JOIN ideas i ON i.id = t.{theirs} AND i.deleted_at_ms IS NULL \
             JOIN idea_versions v ON v.idea_id = i.id AND {NEWEST} \
             WHERE t.{ours} = ? AND i.org_id = ? ORDER BY t.created_at_ms DESC, t.idea_id LIMIT {PAGE}"
        );
        let params = [id.into(), caller.org_id.as_str().into()];
        let rows = db.query(&sql, &params).await.map_err(failed)?;
        rows.iter()
            .map(|row| detour_json(row, theirs))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    };
    let of = read("idea_id", "of_id").await?.pop();
    let detours = read("of_id", "idea_id").await?;
    Ok(json!({ "of": of, "detours": detours }))
}

fn not_a_detour() -> ApiError {
    ApiError::not_found("this idea is no detour")
}

/// The fence that ends a code block `words` leave open: the link after them would be part of it.
fn open_block(words: &str) -> Option<String> {
    let mut open: Option<(char, usize)> = None;
    for line in words.lines() {
        let line =
            line.trim_start_matches(|c: char| c.is_whitespace() || "-*+>0123456789.)".contains(c));
        let Some(mark) = line.chars().next().filter(|c| "`~".contains(*c)) else {
            continue;
        };
        let length = line.chars().take_while(|c| *c == mark).count();
        let after = &line[length..];
        open = match open {
            Some((fence, long)) if mark == fence && length >= long && after.trim().is_empty() => {
                None
            }
            None if length >= 3 && (mark == '~' || !after.contains('`')) => Some((mark, length)),
            _ => open,
        };
    }
    open.map(|(mark, length)| mark.to_string().repeat(length))
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/detours` (`{title, body, thought?}`): a new idea that goes off from this one.
    /// Retried like a new idea.
    pub async fn go_off(
        &self,
        id: &str,
        key: Option<&str>,
        agent: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        get(self.db, self.caller, id).await?;
        let thought = body.get("thought").and_then(Value::as_str);
        if let Some(thought) = thought {
            let sql = "SELECT 1 AS n FROM idea_thoughts WHERE id = ? AND idea_id = ? \
                 AND deleted_at_ms IS NULL";
            let params = [thought.into(), id.into()];
            let rows = self.db.query(sql, &params).await.map_err(failed)?;
            if rows.is_empty() {
                return Err(ApiError::not_found("no such thought of this idea"));
            }
        }
        // The same key under another idea is another detour, and none is ever a plain idea's retry. A late
        // retry changes nothing that became of it since: this idea may be a detour of it by now, or of
        // one that is, and a ring of them would be on nobody's page.
        let key = key.map(|key| super::derived("detour", &[id, key]));
        let made =
            self.create_as(key.as_deref(), agent, body)
                .await
                .map_err(|error| match error.status {
                    404 => {
                        ApiError::not_found("that detour was deleted; start one with another title")
                    }
                    _ => error,
                })?;
        let sql = "INSERT INTO idea_detours (idea_id, of_id, thought_id, user_id, created_at_ms) \
             SELECT ?1, ?2, ?3, ?4, ?5 WHERE NOT EXISTS \
             (WITH RECURSIVE up (id) AS (SELECT ?2 UNION \
             SELECT d.of_id FROM idea_detours d JOIN up ON d.idea_id = up.id) \
             SELECT 1 FROM up WHERE id = ?1) ON CONFLICT DO NOTHING";
        let params = [
            made["id"].as_str().unwrap_or_default().into(),
            id.into(),
            Param::opt(thought),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        self.db.execute(sql, &params).await.map_err(failed)?;
        Ok(made)
    }

    /// What the detour `id` went off from; `404` for an idea that is none, or whose other idea is
    /// deleted.
    async fn off_from(&self, id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let mut all = list(self.db, self.caller, id).await?;
        Some(all["of"].take())
            .filter(|of| !of.is_null())
            .ok_or_else(not_a_detour)
    }

    /// `POST /v1/ideas/{id}/detour` (`{state}`): what becomes of a detour. `open`, `back`, `dropped`
    /// and `own` can follow each other in any order; `main` swaps the two: the other idea is a detour of
    /// this one from then on.
    pub async fn settle(&self, id: &str, body: &Map<String, Value>) -> Result<Value, ApiError> {
        let of = self.off_from(id).await?;
        let state = body.get("state").and_then(Value::as_str).unwrap_or("");
        let changed = match state {
            "open" | "back" | "dropped" | "own" => {
                let sql = "UPDATE idea_detours SET state = ?2, state_by = ?3, state_at_ms = ?4 \
                     WHERE idea_id = ?1 AND state <> ?2";
                let params = [
                    id.into(),
                    state.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ];
                self.db.execute(sql, &params).await.map_err(failed)?
            }
            "main" => {
                let swapped = self.swap(id, &of).await?;
                if swapped == 0 {
                    return Err(ApiError::new(
                        409,
                        "conflict",
                        "somebody changed one of the two at the same moment; look again",
                    ));
                }
                swapped
            }
            _ => {
                return Err(ApiError::invalid_request(
                    "state must be open, back, dropped, own or main",
                ));
            }
        };
        if changed > 0 {
            let detail = json!({ "state": state, "of": of["id"] });
            self.audit("idea.detour", id, detail).await?;
        }
        list(self.db, self.caller, id).await
    }

    /// Makes `id` what the idea `of` was, and `of` a detour of it. Where `of` went off from a third idea,
    /// `id` takes its place there. One statement either way, and it changes nothing when either row is not
    /// what was read.
    async fn swap(&self, id: &str, of: &Value) -> Result<u64, ApiError> {
        let of = of["id"].as_str().unwrap_or_default();
        let sql = "SELECT of_id, state FROM idea_detours WHERE idea_id = ?";
        let above = self.db.query(sql, &[of.into()]).await.map_err(failed)?;
        let mut params: Vec<Param> = vec![
            id.into(),
            of.into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        let sql = if let Some(above) = above.first() {
            params.push(text(above, "of_id").map_err(failed)?.into());
            params.push(text(above, "state").map_err(failed)?.into());
            "UPDATE idea_detours SET thought_id = NULL, state_by = ?3, state_at_ms = ?4, \
             of_id = CASE idea_id WHEN ?1 THEN ?5 ELSE ?1 END, \
             state = CASE idea_id WHEN ?1 THEN ?6 ELSE 'open' END \
             WHERE idea_id IN (?1, ?2) AND 2 = (SELECT COUNT(*) FROM idea_detours o \
             WHERE (o.idea_id = ?1 AND o.of_id = ?2) OR (o.idea_id = ?2 AND o.of_id = ?5))"
        } else {
            "UPDATE idea_detours SET idea_id = ?2, of_id = ?1, thought_id = NULL, \
             state = 'open', state_by = ?3, state_at_ms = ?4 \
             WHERE idea_id = ?1 AND of_id = ?2 \
             AND NOT EXISTS (SELECT 1 FROM idea_detours o WHERE o.idea_id = ?2)"
        };
        self.db.execute(sql, &params).await.map_err(failed)
    }

    /// `POST /v1/ideas/{id}/detour/back` (`{words, of?}`): puts words of the detour at the end of the page
    /// it went off from, with a link to it, and marks it as brought back. Answers that idea. `of` is the
    /// one the person saw: `409` when it is another by now. The same words again right after change
    /// nothing, so a retry is safe.
    pub async fn bring_back(
        &self,
        id: &str,
        agent: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let of = self.off_from(id).await?;
        let of = of["id"].as_str().unwrap_or_default();
        let seen = body.get("of").and_then(Value::as_str);
        if seen.is_some_and(|seen| seen != of) {
            return Err(ApiError::new(
                409,
                "conflict",
                "this detour is on another page by now; look again",
            ));
        }
        let back = body.get("words").and_then(Value::as_str).unwrap_or("");
        let back = back.trim_matches(['\n', '\r']);
        if back.trim().is_empty() {
            return Err(ApiError::invalid_request(
                "words must say what to bring back",
            ));
        }
        let detour = get(self.db, self.caller, id).await?;
        // Its title is on the link, so nothing in it may end the link.
        let title = detour["title"].as_str().unwrap_or_default();
        let title: String = title.chars().filter(|c| !"[]\\`".contains(*c)).collect();
        let end = open_block(back).map(|fence| format!("\n{fence}"));
        let end = end.unwrap_or_default();
        let more = format!("{back}{end}\n\n[From a side thought: {title}](#{id})\n");
        for _ in 0..TRIES {
            let now = get(self.db, self.caller, of).await?;
            let page = now["body"].as_str().unwrap_or_default();
            let saved = if page.ends_with(&more) {
                Some(now)
            } else {
                let page = page.trim_end_matches(['\n', '\r']);
                let gap = if page.is_empty() { "" } else { "\n\n" };
                let next = json!({ "title": now["title"], "body": format!("{page}{gap}{more}") });
                let (title, page) = words(next.as_object().ok_or_else(no_such_idea)?)?;
                let base = now["version"].as_i64().unwrap_or_default();
                self.next(
                    of,
                    base,
                    &title,
                    &page,
                    By {
                        agent,
                        ..By::default()
                    },
                )
                .await?
            };
            if let Some(saved) = saved {
                self.came_back(id, of).await?;
                return Ok(saved);
            }
        }
        Err(ApiError::new(
            409,
            "conflict",
            "somebody is saving that page right now; try again",
        ))
    }

    /// Marks a detour as brought back. One that is an idea of its own by now stays one, whatever is taken
    /// from it, and one that was moved meanwhile stays as it is.
    async fn came_back(&self, id: &str, of: &str) -> Result<(), ApiError> {
        let sql = "UPDATE idea_detours SET state = 'back', state_by = ?3, state_at_ms = ?4 \
             WHERE idea_id = ?1 AND of_id = ?2 AND state NOT IN ('back', 'own')";
        let params = [
            id.into(),
            of.into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        if self.db.execute(sql, &params).await.map_err(failed)? > 0 {
            let detail = json!({ "state": "back", "of": of });
            self.audit("idea.detour", id, detail).await?;
        }
        Ok(())
    }
}
