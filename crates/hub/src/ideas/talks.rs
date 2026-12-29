//! IDEA-002: the talks of an idea (client-api.md §5.21): what somebody said, pasted in as text. A
//! talk is kept to the letter and never changes; a person can delete its words for good, as with a
//! version of the page. Adding one leaves the idea's page as it is.

use serde_json::{Map, Value, json};

use super::{TITLE_MAX_CHARS, Writer, failed, get, one_line};
use crate::auth::Principal;
use crate::auth::token::hash_token;
use crate::db::{Db, DbError, Param, Role, Row, int, text};
use crate::threads::{ApiError, valid_idempotency_key};

/// Most bytes in a talk: several hours of speech.
pub const TALK_MAX_BYTES: usize = 512 * 1024;
/// Most talks on one idea.
pub const TALKS_MAX: i64 = 200;
/// The title of a talk that was given none.
const UNTITLED: &str = "Talk";

const COLUMNS: &str = "t.id, t.idea_id, t.title, length(t.body) AS chars, t.user_id, \
     u.display_name AS by_name, t.created_at_ms";
/// Nothing of a deleted talk, or of a deleted idea's, is ever read.
const TABLES: &str = "idea_talks t \
     JOIN ideas i ON i.id = t.idea_id AND i.deleted_at_ms IS NULL AND i.org_id = ? \
     JOIN users u ON u.id = t.user_id \
     WHERE t.idea_id = ? AND t.deleted_at_ms IS NULL";

fn no_such_talk() -> ApiError {
    ApiError::not_found("no such talk on this idea")
}

fn talk_json(row: &Row) -> Result<Value, DbError> {
    let mut out = json!({
        "id": text(row, "id")?,
        "idea_id": text(row, "idea_id")?,
        "title": text(row, "title")?,
        "chars": int(row, "chars")?,
        "by": { "id": text(row, "user_id")?, "name": text(row, "by_name")? },
        "created_at_ms": int(row, "created_at_ms")?,
    });
    if row.contains_key("body") {
        out["body"] = text(row, "body")?.into();
    }
    Ok(out)
}

async fn row(db: &impl Db, org_id: &str, id: &str, talk_id: &str) -> Result<Option<Row>, ApiError> {
    let sql = format!("SELECT {COLUMNS}, t.body FROM {TABLES} AND t.id = ?");
    let params: [Param; 3] = [org_id.into(), id.into(), talk_id.into()];
    let rows = db.query(&sql, &params).await.map_err(failed)?;
    Ok(rows.into_iter().next())
}

/// The talks of an idea of `org_id`, newest first, without their words.
pub(super) async fn of_idea(db: &impl Db, org_id: &str, id: &str) -> Result<Vec<Value>, ApiError> {
    let sql = format!("SELECT {COLUMNS} FROM {TABLES} ORDER BY t.seq DESC LIMIT {TALKS_MAX}");
    let rows = db
        .query(&sql, &[org_id.into(), id.into()])
        .await
        .map_err(failed)?;
    rows.iter()
        .map(talk_json)
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// `GET /v1/ideas/{id}/talks`: `{talks}`, newest first, without `body`.
pub async fn list(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    // `404` for an idea of another org, rather than an empty list.
    get(db, caller, id).await?;
    Ok(json!({ "talks": of_idea(db, &caller.org_id, id).await? }))
}

/// `GET /v1/ideas/{id}/talks/{talk_id}`: a talk with its words.
pub async fn talk(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    talk_id: &str,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let row = row(db, &caller.org_id, id, talk_id)
        .await?
        .ok_or_else(no_such_talk)?;
    talk_json(&row).map_err(failed)
}

/// `413` for a talk over [`TALK_MAX_BYTES`].
pub fn too_large() -> ApiError {
    ApiError::new(
        413,
        "too_large",
        format!("a talk is at most {TALK_MAX_BYTES} bytes (512 KB); paste it in parts"),
    )
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/talks` (`{title?, body}`): adds a talk. Its id comes from the
    /// `Idempotency-Key`, so a retry finds the talk it added and never adds a second.
    pub async fn add_talk(
        &self,
        id: &str,
        key: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let key = key
            .filter(|key| valid_idempotency_key(key))
            .ok_or_else(super::no_key)?;
        let title = match body.get("title") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(title)) => one_line(title),
            Some(_) => return Err(ApiError::invalid_request("title must be a string")),
        };
        if title.chars().count() > TITLE_MAX_CHARS {
            return Err(ApiError::invalid_request(format!(
                "title must be at most {TITLE_MAX_CHARS} characters"
            )));
        }
        let title = if title.is_empty() {
            UNTITLED.to_owned()
        } else {
            title
        };
        let words = body
            .get("body")
            .and_then(Value::as_str)
            .filter(|words| !words.trim().is_empty())
            .ok_or_else(|| ApiError::invalid_request("body must be the words of the talk"))?;
        if words.len() > TALK_MAX_BYTES {
            return Err(too_large());
        }
        let (org, user) = (&self.caller.org_id, &self.caller.user_id);
        let talk_id = format!(
            "idt_{}",
            &hash_token(&format!("talk\0{org}\0{user}\0{id}\0{key}"))[..32]
        );
        let added = self
            .db
            .execute(
                "INSERT INTO idea_talks (id, idea_id, title, body, user_id, created_at_ms) \
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6 \
                 WHERE EXISTS (SELECT 1 FROM ideas WHERE id = ?2 AND deleted_at_ms IS NULL) \
                 AND (SELECT COUNT(*) FROM idea_talks \
                      WHERE idea_id = ?2 AND deleted_at_ms IS NULL) < ?7 \
                 ON CONFLICT DO NOTHING",
                &[
                    talk_id.as_str().into(),
                    id.into(),
                    title.as_str().into(),
                    words.into(),
                    user.as_str().into(),
                    self.now_ms.into(),
                    TALKS_MAX.into(),
                ],
            )
            .await
            .map_err(failed)?;
        let kept = row(self.db, org, id, &talk_id).await?;
        let Some(kept) = kept else {
            // The idea or the talk was deleted meanwhile, or the idea is full.
            get(self.db, self.caller, id).await?;
            return Err(ApiError::new(
                409,
                "talk_not_added",
                format!(
                    "an idea holds at most {TALKS_MAX} recordings and notes, and a deleted one stays deleted"
                ),
            ));
        };
        let kept = talk_json(&kept).map_err(failed)?;
        if added > 0 {
            let detail = json!({ "talk_id": talk_id, "chars": kept["chars"] });
            self.audit("idea.talk_add", id, detail).await?;
        } else if kept["title"] != title || kept["body"] != words {
            return Err(super::other_words());
        }
        Ok(kept)
    }

    /// `DELETE /v1/ideas/{id}/talks/{talk_id}`: deletes the words of a talk for good
    /// (`{id, deleted}`). Deleting it again changes nothing.
    pub async fn delete_talk(&self, id: &str, talk_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let wiped = self
            .db
            .execute(
                "UPDATE idea_talks SET title = '', body = '', deleted_by = ?3, deleted_at_ms = ?4 \
                 WHERE id = ?1 AND idea_id = ?2 AND deleted_at_ms IS NULL",
                &[
                    talk_id.into(),
                    id.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        let known = self
            .db
            .query(
                "SELECT 1 AS n FROM idea_talks WHERE id = ? AND idea_id = ?",
                &[talk_id.into(), id.into()],
            )
            .await
            .map_err(failed)?;
        if known.is_empty() {
            return Err(no_such_talk());
        }
        if wiped > 0 {
            self.audit("idea.talk_delete", id, json!({ "talk_id": talk_id }))
                .await?;
        }
        Ok(json!({ "id": talk_id, "deleted": true }))
    }
}
