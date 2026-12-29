//! IDEA-043: a sketch opens for whoever is signed in, with its link off (client-api.md §5.21).
//!
//! Two passes, one after the other, each a secret whose hash alone is kept, as for an app a task shows
//! (client-api.md §5.22). A press on Open makes a *ticket*: it is in the address the browser is sent
//! to, so it works once and for two minutes. The sketch Worker trades it for a *visit*, a cookie that
//! only that browser has. Every time the sketch is opened with it, all of this is asked again: that the
//! person is still in the org and signed in where they pressed, and that the sketch is still there.

use serde_json::{Value, json};

use super::sketches::{no_such_sketch, page_json};
use super::{failed, get};
use crate::auth::Principal;
use crate::auth::token::{hash_token, new_id};
use crate::db::{Db, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

const TICKET_MS: i64 = 2 * 60 * 1000;
/// How long a sketch stays open in a browser.
pub const VISIT_MS: i64 = 12 * 60 * 60 * 1000;

/// A new pass, whose hash is kept.
async fn pass(
    db: &impl Db,
    kind: &str,
    (sketch_id, user_id, session_id): (&str, &str, Option<&str>),
    until_ms: i64,
) -> Result<String, ApiError> {
    let secret = new_id("p")?.split_off(2);
    let sql = "INSERT INTO sketch_passes (hash, kind, sketch_id, user_id, session_id, expires_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?)";
    let params = [
        hash_token(&secret).into(),
        kind.into(),
        sketch_id.into(),
        user_id.into(),
        Param::opt(session_id),
        until_ms.into(),
    ];
    db.execute(sql, &params).await.map_err(failed)?;
    Ok(secret)
}

/// `POST /v1/ideas/{id}/sketches/{sketch_id}/open` `{version?}`: `{url}`, which opens it once, in the
/// browser of whoever asked: the newest version, or the one that is named.
pub async fn open(
    db: &impl Db,
    caller: &Principal,
    (id, sketch_id): (&str, &str),
    version: Option<i64>,
    address: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    // `404` for an idea of another org.
    get(db, caller, id).await?;
    if address.is_empty() {
        return Err(ApiError::new(
            409,
            "no_sketch_address",
            "this hub has no address to open sketches on",
        ));
    }
    let sql = "SELECT 1 AS n FROM idea_sketches s JOIN idea_sketch_versions v ON v.sketch_id = s.id \
         WHERE s.id = ?1 AND s.idea_id = ?2 AND s.deleted_at_ms IS NULL \
         AND v.number = COALESCE(?3, v.number) LIMIT 1";
    let of = [
        sketch_id.into(),
        id.into(),
        version.map_or(Param::Null, Param::from),
    ];
    let rows = db.query(sql, &of).await.map_err(failed)?;
    rows.first().ok_or_else(no_such_sketch)?;
    let over = "DELETE FROM sketch_passes WHERE expires_at_ms <= ?";
    db.execute(over, &[now_ms.into()]).await.map_err(failed)?;
    let whose = (
        sketch_id,
        caller.user_id.as_str(),
        caller.session_id.as_deref(),
    );
    let ticket = pass(db, "ticket", whose, now_ms + TICKET_MS).await?;
    let address = address.trim_end_matches('/');
    let url = match version {
        Some(number) => format!("{address}/open/{ticket}/{number}"),
        None => format!("{address}/open/{ticket}"),
    };
    Ok(json!({ "url": url }))
}

/// The sketch a pass of `kind` opens, for as long as it is there and its person is in the org and
/// signed in where they pressed.
async fn held(
    db: &impl Db,
    kind: &str,
    secret: &str,
    now_ms: i64,
) -> Result<Option<Row>, ApiError> {
    let sql = "SELECT s.id, p.user_id, p.session_id FROM sketch_passes p \
         JOIN idea_sketches s ON s.id = p.sketch_id AND s.deleted_at_ms IS NULL \
         JOIN ideas i ON i.id = s.idea_id AND i.deleted_at_ms IS NULL \
         JOIN members m ON m.org_id = i.org_id AND m.user_id = p.user_id \
         WHERE p.hash = ? AND p.kind = ? AND p.expires_at_ms > ? \
         AND (p.session_id IS NULL OR EXISTS (SELECT 1 FROM sessions s \
           JOIN devices d ON d.id = s.device_id AND d.revoked_at IS NULL \
           WHERE s.id = p.session_id AND s.revoked_at IS NULL \
           AND s.expires_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))";
    let params = [hash_token(secret).into(), kind.into(), now_ms.into()];
    let mut rows = db.query(sql, &params).await.map_err(failed)?;
    Ok(rows.pop())
}

/// Trades a ticket for a visit: `{sketch, visit, seconds}`. `None` for one that was used, is over, or
/// never was.
pub async fn enter(db: &impl Db, ticket: &str, now_ms: i64) -> Result<Option<Value>, ApiError> {
    let Some(row) = held(db, "ticket", ticket, now_ms).await? else {
        return Ok(None);
    };
    // Of two that come with it at once, one gets in.
    let sql = "DELETE FROM sketch_passes WHERE hash = ? AND kind = 'ticket'";
    let used = db.execute(sql, &[hash_token(ticket).into()]).await;
    if used.map_err(failed)? == 0 {
        return Ok(None);
    }
    let of = |name: &str| text(&row, name).map_err(failed);
    let (sketch, user) = (of("id")?, of("user_id")?);
    let session = opt_text(&row, "session_id").map_err(failed)?;
    let whose = (sketch.as_str(), user.as_str(), session.as_deref());
    let visit = pass(db, "visit", whose, now_ms + VISIT_MS).await?;
    Ok(Some(
        json!({ "sketch": sketch, "visit": visit, "seconds": VISIT_MS / 1000 }),
    ))
}

/// What a visit to `sketch_id` opens now: version `number` of it, 0 being the newest:
/// `{number, title, html, newest}`.
pub async fn visit(
    db: &impl Db,
    sketch_id: &str,
    visit: &str,
    number: i64,
    now_ms: i64,
) -> Result<Option<Value>, ApiError> {
    let row = held(db, "visit", visit, now_ms).await?;
    if row.is_none_or(|row| row["id"] != sketch_id) {
        return Ok(None);
    }
    let sql = "SELECT v.number, v.title, v.html, \
         (SELECT MAX(number) FROM idea_sketch_versions WHERE sketch_id = ?1) AS newest \
         FROM idea_sketch_versions v WHERE v.sketch_id = ?1 \
         AND v.number = CASE ?2 WHEN 0 THEN newest ELSE ?2 END";
    let of = [sketch_id.into(), number.into()];
    let rows = db.query(sql, &of).await.map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let mut page = page_json(row).map_err(failed)?;
    page["newest"] = int(row, "newest").map_err(failed)?.into();
    Ok(Some(page))
}
