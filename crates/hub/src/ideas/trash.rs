//! IDEA-011: deleting an idea, with time to change your mind (client-api.md §5.21).
//!
//! - Deleting hides the idea at once: nothing in this module's siblings reads one whose
//!   `deleted_at_ms` is set, and no agent reaches it. Bringing it back clears that one column, so
//!   every wording, talk, thought and file is there again as it was.
//! - After [`KEEP_MS`] the hub's hourly cron ([`sweep`]) deletes it for good, or a person does so at
//!   once. That is `purged_at_ms`: the triggers of migration 0062 wipe the words with it, and refuse
//!   to take it back. The bytes of the files follow (`files::sweep`).
//! - One wording, one talk and one thought are still deleted for good, there and then: that is how
//!   somebody takes out words that must not stay.

use serde_json::{Value, json};

use super::{NEWEST, PAGE, Writer, failed, get, no_such_idea};
use crate::auth::Principal;
use crate::db::{Db, DbError, Role, Row, int, text};
use crate::threads::ApiError;

/// How long a deleted idea or file can be brought back.
pub const KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Most ideas one [`sweep`] deletes for good: each takes all its words with it.
const SWEEP_BATCH: i64 = 20;

/// Who deleted a thing and when, and until when it can be brought back: `{by, at_ms, gone_at_ms}`.
pub(super) fn deleted_json(row: &Row) -> Result<Value, DbError> {
    let at_ms = int(row, "deleted_at_ms")?;
    Ok(json!({
        "by": { "id": text(row, "deleted_by")?, "name": text(row, "deleted_by_name")? },
        "at_ms": at_ms,
        "gone_at_ms": at_ms + KEEP_MS,
    }))
}

/// `GET /v1/ideas?deleted=1`: `{ideas}`, the ones that can still be brought back, the last deleted
/// first: `{id, title, deleted}`.
pub async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let sql = format!(
        "SELECT i.id, v.title, i.deleted_by, i.deleted_at_ms, d.display_name AS deleted_by_name \
         FROM ideas i JOIN idea_versions v ON v.idea_id = i.id AND {NEWEST} \
         JOIN users d ON d.id = i.deleted_by \
         WHERE i.org_id = ? AND i.deleted_at_ms IS NOT NULL AND i.purged_at_ms IS NULL \
         ORDER BY i.deleted_at_ms DESC, i.id LIMIT {PAGE}"
    );
    let rows = db
        .query(&sql, &[caller.org_id.as_str().into()])
        .await
        .map_err(failed)?;
    let one = |row: &Row| -> Result<Value, DbError> {
        Ok(json!({
            "id": text(row, "id")?,
            "title": text(row, "title")?,
            "deleted": deleted_json(row)?,
        }))
    };
    let ideas: Vec<Value> = rows
        .iter()
        .map(one)
        .collect::<Result<_, _>>()
        .map_err(failed)?;
    Ok(json!({ "ideas": ideas }))
}

/// `409`: only what is deleted already can go for good.
pub(super) fn not_deleted(what: &str) -> ApiError {
    let why = format!("this {what} is not deleted, so it cannot go for good; delete it first");
    ApiError::new(409, "not_deleted", why)
}

impl<D: Db> Writer<'_, D> {
    /// `404` unless the idea is one of the caller's org, deleted or not.
    async fn known(&self, id: &str) -> Result<(), ApiError> {
        let sql = "SELECT 1 AS n FROM ideas WHERE id = ? AND org_id = ?";
        let params = [id.into(), self.caller.org_id.as_str().into()];
        let rows = self.db.query(sql, &params).await.map_err(failed)?;
        rows.first().map(|_| ()).ok_or_else(no_such_idea)
    }

    /// Runs `sql` with the idea, the caller's org, the caller and the time as `?1` to `?4`, and
    /// audits `action` if it changed something. The rows a trigger changes may count too, so only
    /// "none" says something.
    async fn change(&self, action: &str, id: &str, sql: &str) -> Result<(), ApiError> {
        self.caller.require(Role::Member)?;
        let params = [
            id.into(),
            self.caller.org_id.as_str().into(),
            self.caller.user_id.as_str().into(),
            self.now_ms.into(),
        ];
        let changed = self.db.execute(sql, &params).await.map_err(failed)?;
        self.known(id).await?;
        if changed > 0 {
            self.audit(action, id, json!({})).await?;
        }
        Ok(())
    }

    /// `DELETE /v1/ideas/{id}`: hides the idea with all that is in it (`{id, deleted}`), for
    /// [`KEEP_MS`]. Deleting a deleted idea again changes nothing, its time neither.
    pub async fn delete(&self, id: &str) -> Result<Value, ApiError> {
        let sql = "UPDATE ideas SET deleted_by = ?3, deleted_at_ms = ?4 \
             WHERE id = ?1 AND org_id = ?2 AND deleted_at_ms IS NULL";
        self.change("idea.delete", id, sql).await?;
        Ok(json!({ "id": id, "deleted": true }))
    }

    /// `DELETE /v1/ideas/{id}?for_good=1`: the words of a deleted idea are gone now, and nothing brings
    /// them back. `409` for one that is not deleted: somebody brought it back since the person looked.
    pub async fn delete_for_good(&self, id: &str) -> Result<Value, ApiError> {
        let sql = "UPDATE ideas SET purged_at_ms = ?4 WHERE id = ?1 AND org_id = ?2 \
             AND deleted_at_ms IS NOT NULL AND purged_at_ms IS NULL AND ?3 <> ''";
        self.change("idea.purge", id, sql).await?;
        if get(self.db, self.caller, id).await.is_ok() {
            return Err(not_deleted("idea"));
        }
        Ok(json!({ "id": id, "deleted": true }))
    }

    /// `POST /v1/ideas/{id}/restore`: brings a deleted idea back and answers it. One that is there
    /// already stays as it is; one whose words are gone is `404`.
    pub async fn restore(&self, id: &str) -> Result<Value, ApiError> {
        let sql = "UPDATE ideas SET deleted_by = NULL, deleted_at_ms = NULL \
             WHERE id = ?1 AND org_id = ?2 AND deleted_at_ms IS NOT NULL \
             AND purged_at_ms IS NULL AND ?3 <> '' AND ?4 > 0";
        self.change("idea.restore", id, sql).await?;
        get(self.db, self.caller, id).await
    }
}

/// The cron's step: deletes for good what was deleted [`KEEP_MS`] ago. One statement, so an idea that
/// somebody brings back at that moment either stays whole or was gone before.
pub async fn sweep(db: &impl Db, now_ms: i64) -> Result<(), ApiError> {
    let sql = "UPDATE ideas SET purged_at_ms = ?1 WHERE id IN (SELECT id FROM ideas \
         WHERE purged_at_ms IS NULL AND deleted_at_ms <= ?2 ORDER BY deleted_at_ms LIMIT ?3)";
    let params = [now_ms.into(), (now_ms - KEEP_MS).into(), SWEEP_BATCH.into()];
    db.execute(sql, &params).await.map_err(failed)?;
    Ok(())
}
