//! The person's UI profile (docs/ux/standard.md §11, client-api.md §5.17): the declarative files
//! of `~/.config/sprite-machine/ui` (settings, keys, themes, layouts, commands) as one JSON
//! document per user, which `sm ui push` uploads and the web and phone apps load after sign-in.
//!
//! - `GET /v1/ui/profile`: `200 {profile, version, updated_at_ms, etag}` with an `ETag`, `304`
//!   for a matching `If-None-Match`, or `404` (the client uses the defaults).
//! - `PUT /v1/ui/profile` (body: the profile): checked, then stored; `200 {version,
//!   updated_at_ms, etag}`, `422 invalid_profile` with `errors: [{path, message}]`, `413` over
//!   256 KB, `412` when `If-Match` names another version.
//! - `DELETE /v1/ui/profile`: back to the defaults; `200 {deleted}`.
//! - `POST /v1/ui/profile/check` (body: the profile): the same check, nothing stored; `200
//!   {ok: true, errors: []}` or the `422`.
//! - `GET /v1/ui/schema/<file>.json`: the JSON Schemas of `ui/schema/`, public. Static assets
//!   (`scripts/hub-assets.sh` copies them; `wrangler.toml` lets that path skip the Worker), so
//!   the Worker does not carry them.
//!
//! Any signed-in role, its own profile only (the user id comes from the session). PUT and check
//! are limited per caller (`RATE_LIMIT_UI_PROFILE`, [`crate::ratelimit`]). There is no per-user
//! event channel (subscriptions are per thread), so other open clients re-fetch on focus and
//! on an interval, with `If-None-Match`, and get a cheap `304` while nothing changed.
//!
//! The routes run in the A2A Worker (the hub forwards them, `a2a::forward`): the hub has no room
//! left in its 1 MiB gzip budget (docs/spikes/hub-size.md). The check ([`validate`]) is
//! hand-written from the schemas rather than a JSON Schema crate, whose wasm32 builds pull in a
//! regex engine and more; `tests.rs` holds the two to the same answers. To stay small the colour
//! code reads numbers and does its trigonometry by hand, and collections are plain arrays.

use std::sync::OnceLock;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::Principal;
use crate::db::{Db, DbError, int, text};
use crate::threads::ApiError;

pub mod colour;
pub mod secrets;
pub mod validate;

pub use validate::Problem;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

/// The largest profile the hub keeps (§11.2).
pub const MAX_PROFILE_BYTES: usize = 256 * 1024;
/// The built-in theme's name; a profile cannot define its own under it.
pub const DEFAULT_THEME: &str = "default";

/// The built-in theme (`ui/schema/defaults/theme.json`, §4), which a profile's themes override.
pub fn default_theme() -> &'static Value {
    static THEME: OnceLock<Value> = OnceLock::new();
    THEME.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../ui/schema/defaults/theme.json"))
            .unwrap_or(Value::Null)
    })
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("ui profile: {error}"))
}

/// The answer of a profile route: status, JSON body (none for `304`) and the `ETag` to send.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Option<Value>,
    pub etag: Option<String>,
}

impl Reply {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body: Some(body),
            etag: None,
        }
    }
}

/// The answer for a profile with problems: `413 too_large` when the body was over the limit,
/// else `422 invalid_profile`.
pub fn problems_reply(problems: &[Problem], too_large: bool) -> Reply {
    let errors: Vec<Value> = problems
        .iter()
        .map(|p| json!({ "path": p.path, "message": p.message }))
        .collect();
    let (status, code) = if too_large {
        (413, "too_large")
    } else {
        (422, "invalid_profile")
    };
    let count = problems.len();
    Reply::json(
        status,
        json!({
            "error": code,
            "message": format!(
                "the UI profile has {count} problem{}; fix each one (path is a JSON Pointer into the profile) and try again",
                if count == 1 { "" } else { "s" }
            ),
            "errors": errors,
        }),
    )
}

/// The `ETag` value (without quotes) of a stored profile text.
pub fn etag_of(profile: &str) -> String {
    Sha256::digest(profile.as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `true` when an `If-None-Match` / `If-Match` header value names `etag` (or is `*`).
pub fn etag_matches(header: &str, etag: &str) -> bool {
    header.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.trim_start_matches("W/").trim_matches('"') == etag
    })
}

/// `GET /v1/ui/profile`.
pub async fn get(
    db: &impl Db,
    caller: &Principal,
    if_none_match: Option<&str>,
) -> Result<Reply, ApiError> {
    let rows = db
        .query(
            "SELECT profile, version, etag, updated_at_ms FROM ui_profiles WHERE user_id = ?",
            &[caller.user_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(
            "no UI profile is stored for you; use the defaults (ui/schema/defaults)",
        ));
    };
    let etag = text(row, "etag").map_err(db_failure)?;
    if if_none_match.is_some_and(|header| etag_matches(header, &etag)) {
        return Ok(Reply {
            status: 304,
            body: None,
            etag: Some(etag),
        });
    }
    let profile: Value = serde_json::from_str(&text(row, "profile").map_err(db_failure)?)
        .map_err(|error| ApiError::internal(format!("ui profile: stored profile: {error}")))?;
    Ok(Reply {
        status: 200,
        body: Some(json!({
            "profile": profile,
            "version": int(row, "version").map_err(db_failure)?,
            "updated_at_ms": int(row, "updated_at_ms").map_err(db_failure)?,
            "etag": etag,
        })),
        etag: Some(etag),
    })
}

/// `PUT /v1/ui/profile`: check, then store. `if_match` (optional) must name the stored version.
pub async fn put(
    db: &impl Db,
    caller: &Principal,
    body: &[u8],
    if_match: Option<&str>,
    now_ms: i64,
) -> Result<Reply, ApiError> {
    let profile = match validate::check(body) {
        Ok(profile) => profile,
        Err(problems) => {
            return Ok(problems_reply(&problems, body.len() > MAX_PROFILE_BYTES));
        }
    };
    let stored = profile.to_string();
    let etag = etag_of(&stored);
    // One statement either way. With If-Match (one entity tag, or `*`), only over the stored
    // profile it names: no row back (none stored, or another etag) is a 412.
    let (sql, wanted) = match if_match {
        Some(header) => (
            "UPDATE ui_profiles SET profile = ?2, version = version + 1, etag = ?3, \
             updated_at_ms = ?4 WHERE user_id = ?1 AND (?5 = '*' OR etag = ?5) \
             RETURNING version, etag, updated_at_ms",
            header.trim().trim_start_matches("W/").trim_matches('"'),
        ),
        None => (
            "INSERT INTO ui_profiles (user_id, profile, version, etag, updated_at_ms) \
             VALUES (?1, ?2, 1, ?3, ?4) ON CONFLICT (user_id) DO UPDATE SET \
             profile = excluded.profile, version = ui_profiles.version + 1, \
             etag = excluded.etag, updated_at_ms = excluded.updated_at_ms \
             RETURNING version, etag, updated_at_ms",
            "",
        ),
    };
    let mut params = vec![
        caller.user_id.as_str().into(),
        stored.as_str().into(),
        etag.as_str().into(),
        now_ms.into(),
    ];
    if if_match.is_some() {
        params.push(wanted.into());
    }
    let rows = db.query(sql, &params).await.map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::new(
            412,
            "precondition_failed",
            "your UI profile changed since you read it (If-Match): fetch it, merge, and push again",
        ));
    };
    let etag = text(row, "etag").map_err(db_failure)?;
    Ok(Reply {
        status: 200,
        body: Some(json!({
            "version": int(row, "version").map_err(db_failure)?,
            "updated_at_ms": int(row, "updated_at_ms").map_err(db_failure)?,
            "etag": etag,
        })),
        etag: Some(etag),
    })
}

/// `DELETE /v1/ui/profile`: `deleted` says whether there was one.
pub async fn delete(db: &impl Db, caller: &Principal) -> Result<Reply, ApiError> {
    let deleted = db
        .execute(
            "DELETE FROM ui_profiles WHERE user_id = ?",
            &[caller.user_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    Ok(Reply::json(200, json!({ "deleted": deleted > 0 })))
}

/// `POST /v1/ui/profile/check`.
pub fn check(body: &[u8]) -> Reply {
    match validate::check(body) {
        Ok(_) => Reply::json(200, json!({ "ok": true, "errors": [] })),
        Err(problems) => problems_reply(&problems, body.len() > MAX_PROFILE_BYTES),
    }
}
