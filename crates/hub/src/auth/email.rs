//! Email sign-in (a magic link), the only browser and app sign-in. One address may sign in: the
//! Worker secret `SIGNIN_EMAIL`. Machines still pair with device codes (`devices`), and
//! `POST /v1/auth/bootstrap` stays as the operator's fallback.
//!
//! - [`start`] (`POST /v1/auth/email/start {email}`, no auth): when the address is the allowed
//!   one (trimmed, case-insensitive), a single-use token is made (`sml_` + 256 random bits; only
//!   its SHA-256 is stored, 15 minutes) and the route mails `<hub>/signin#token=<token>`. Any
//!   address gets the same `202`, so the answer never says which address is allowed. Without
//!   `SIGNIN_EMAIL` the route is `503 not_configured`.
//! - [`redeem`] (`POST /v1/auth/email/redeem {token}`, no auth): an unused, unexpired token is
//!   marked used (one caller wins) and traded for a session: the user with that email; else, on
//!   a hub nobody has bootstrapped, a new org and its owner; else the sole owner, when that owner
//!   has no email yet (a bootstrap without `user_email`), who gets it. The body is the session,
//!   `{token, expires_at, user, org, role}`.
//!
//! Rate limits: every start counts against the caller's IP, or its /64 for IPv6
//! (`devices::limits`, `429` with `Retry-After` when over). For the allowed address, at most one
//! mail per [`SEND_COOLDOWN_MS`] and [`SENDS_PER_HOUR`] an hour ([`issue`]); a start inside the
//! cooldown is answered `202` like any other but sends nothing (a `429` there would tell which
//! address is allowed). A new link ends the earlier unused ones. With dev fixtures (a local hub)
//! the limits are off.
//!
//! The answer does the same work for every address: the token write and the mail run after it
//! (`waitUntil`), so its timing does not tell which address is allowed.
//!
//! The token travels in the link's fragment (`#token=`), which a browser never sends to a server:
//! it is not in an access log, a `Referer` or a proxy's log. It never reaches an audit row, an
//! error or a log, and neither does the address. The clock is passed in.

use serde_json::{Value, json};

use super::service::{
    BROWSER_SESSION_TTL_SECONDS, FirstOrg, discard_member_session, found_first_org,
    issue_member_session,
};
use super::store;
use super::token::{hash_token, new_id, new_secret};
use super::{DEV_ORG_ID, Principal};
use crate::audit::{self, Event};
use crate::db::{Db, DbError, Role, opt_text, text};
use crate::devices::limits;
use crate::threads::ApiError;

/// A sign-in link works for 15 minutes.
pub const TOKEN_TTL_MS: i64 = 15 * 60 * 1000;
/// At most one sign-in mail per address in this window.
pub const SEND_COOLDOWN_MS: i64 = 90 * 1000;
/// A ceiling on sign-in mails per address per hour. The cooldown alone allows 40 an hour, so a
/// requester who waits out the cooldown never meets it; it bounds a misbehaving clock or a bug.
pub const SENDS_PER_HOUR: i64 = 40;
const HOUR_MS: i64 = 60 * 60 * 1000;
/// The prefix of a sign-in token.
pub const TOKEN_PREFIX: &str = "sml";
/// The org a first sign-in on an empty hub creates.
pub const FIRST_ORG_NAME: &str = "Howlerops";
/// The device name of an email sign-in session.
pub const WEB_DEVICE_NAME: &str = "web";
/// The path the link opens (the app reads the token from the fragment).
pub const SIGNIN_PATH: &str = "/signin";
/// The sender of the sign-in mail.
pub const FROM_NAME: &str = "Laelaps";
pub const FROM_ADDRESS: &str = "laelaps@howlerops.com";
const MAX_EMAIL_CHARS: usize = 320;

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("email sign-in: {error}"))
}

fn expired() -> ApiError {
    ApiError::new(
        410,
        "expired",
        "this sign-in link is used, expired or unknown",
    )
}

/// `503 not_configured`: the hub has no `SIGNIN_EMAIL`.
pub fn not_configured() -> ApiError {
    ApiError::new(
        503,
        "not_configured",
        "email sign-in is not configured on this hub (no SIGNIN_EMAIL)",
    )
}

/// The comparable form of an address: trimmed, lowercase.
pub fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The allowed address, if one is configured (an empty value is none).
fn allowed(configured: Option<&str>) -> Option<String> {
    configured.map(normalize).filter(|email| !email.is_empty())
}

/// What [`start`] decided: whether the address is the allowed one. The route answers the same
/// `202` either way, and only then (off the response path) calls [`issue`] for the allowed one.
#[derive(Debug, PartialEq, Eq)]
pub struct Started {
    /// The normalized allowed address, when the request named it; `None` for any other address.
    pub allowed: Option<String>,
}

/// The `202` body of `POST /v1/auth/email/start`, the same for every address.
pub fn started_body() -> Value {
    json!({ "status": "sent", "expires_in": TOKEN_TTL_MS / 1000 })
}

/// `POST /v1/auth/email/start {email}`, the part done before the answer: the body is checked and
/// the per-IP limit is taken, the same work for every address. `configured` is `SIGNIN_EMAIL`.
/// `limited` applies the per-IP limit; the route turns it off only with dev fixtures (a local hub,
/// whose mail goes to a file), so the app's tests can sign in as often as they need.
pub async fn start(
    db: &impl Db,
    configured: Option<&str>,
    body: &Value,
    client_ip: Option<&str>,
    now_ms: i64,
    limited: bool,
) -> Result<Started, ApiError> {
    let allowed = allowed(configured).ok_or_else(not_configured)?;
    let email = match body.get("email") {
        Some(Value::String(email))
            if !email.trim().is_empty()
                && email.chars().count() <= MAX_EMAIL_CHARS
                && email.contains('@') =>
        {
            normalize(email)
        }
        _ => return Err(ApiError::invalid_request("email must be an email address")),
    };
    if limited && let Some(over) = limits::check_email_start(db, client_ip, now_ms).await? {
        return Err(over.into_api());
    }
    Ok(Started {
        allowed: (email == allowed).then_some(email),
    })
}

/// Makes a sign-in token for `email` (the allowed address), unless one was made less than
/// [`SEND_COOLDOWN_MS`] ago or [`SENDS_PER_HOUR`] were made in the last hour (`limited` only).
/// The check and the insert are one statement, so two racing starts cannot both pass. A new token
/// ends every earlier unused one for the address, so only the newest mail works. `None`: nothing
/// to send. Someone who knows the address can at most make the owner's newest link replace the
/// last one every [`SEND_COOLDOWN_MS`]; the owner can always get a working link within that time.
pub async fn issue(
    db: &impl Db,
    email: &str,
    now_ms: i64,
    limited: bool,
) -> Result<Option<String>, ApiError> {
    let token = new_secret(TOKEN_PREFIX)?;
    let id = new_id("est")?;
    let (cooldown_since, hour_since, per_hour) = if limited {
        (now_ms - SEND_COOLDOWN_MS, now_ms - HOUR_MS, SENDS_PER_HOUR)
    } else {
        (i64::MAX, i64::MAX, i64::MAX)
    };
    let inserted = db
        .execute(
            "INSERT INTO email_signin_tokens (id, token_hash, email, created_at_ms, expires_at_ms) \
             SELECT ?, ?, ?, ?, ? \
             WHERE NOT EXISTS (SELECT 1 FROM email_signin_tokens WHERE email = ? AND created_at_ms > ?) \
             AND (SELECT COUNT(*) FROM email_signin_tokens WHERE email = ? AND created_at_ms > ?) < ?",
            &[
                id.as_str().into(),
                hash_token(&token).into(),
                email.into(),
                now_ms.into(),
                (now_ms + TOKEN_TTL_MS).into(),
                email.into(),
                cooldown_since.into(),
                email.into(),
                hour_since.into(),
                per_hour.into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    if inserted == 0 {
        return Ok(None);
    }
    db.execute(
        "UPDATE email_signin_tokens SET expires_at_ms = ? \
         WHERE email = ? AND id != ? AND used_at_ms IS NULL AND expires_at_ms > ?",
        &[
            now_ms.into(),
            email.into(),
            id.as_str().into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    Ok(Some(token))
}

/// The link a mail carries: `<hub>/signin#token=<token>`.
pub fn link(hub_origin: &str, token: &str) -> String {
    format!(
        "{}{SIGNIN_PATH}#token={token}",
        hub_origin.trim_end_matches('/')
    )
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The sign-in mail: `(subject, text, html)`.
pub fn message(link: &str) -> (String, String, String) {
    let subject = "Your Laelaps sign-in link".to_owned();
    let text = format!(
        "Sign in to Laelaps:\n\n{link}\n\nThe link works once and expires in 15 minutes.\n\n\
         If you didn't ask to sign in, ignore this email.\n"
    );
    let href = escape_html(link);
    let html = format!(
        "<p>Sign in to Laelaps:</p>\
         <p><a href=\"{href}\">Sign in</a></p>\
         <p>The link works once and expires in 15 minutes.</p>\
         <p>If you didn't ask to sign in, ignore this email.</p>"
    );
    (subject, text, html)
}

/// Whether `token` has the shape of a sign-in token (a cheap filter before the lookup).
fn looks_like_token(token: &str) -> bool {
    token
        .strip_prefix(TOKEN_PREFIX)
        .and_then(|rest| rest.strip_prefix('_'))
        .is_some_and(|rest| rest.len() == 64 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The display name of a new owner: the address's local part.
fn name_of(email: &str) -> String {
    let local: String = email
        .split('@')
        .next()
        .unwrap_or_default()
        .chars()
        .take(64)
        .collect();
    if local.trim().is_empty() {
        "Owner".to_owned()
    } else {
        local
    }
}

/// Who a redeemed token signs in (also the GitHub sign-in's first link, `auth::github`).
pub(crate) enum Account {
    /// A user with this email already.
    Existing { user_id: String, org_id: String },
    /// The sole owner, who had no email; it is now theirs.
    Linked { user_id: String, org_id: String },
    /// A hub nobody bootstrapped: the org and owner were just made.
    Created(FirstOrg),
}

impl Account {
    pub(crate) fn ids(&self) -> (&str, &str) {
        match self {
            Self::Existing { user_id, org_id } | Self::Linked { user_id, org_id } => {
                (user_id, org_id)
            }
            Self::Created(first) => (&first.user_id, &first.org_id),
        }
    }

    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Existing { .. } => "existing",
            Self::Linked { .. } => "linked",
            Self::Created(_) => "created",
        }
    }
}

pub(crate) async fn find_account(db: &impl Db, email: &str) -> Result<Option<Account>, ApiError> {
    // The user with this address, in the org where their role is highest.
    let rows = db
        .query(
            "SELECT u.id AS user_id, m.org_id AS org_id FROM users u \
             JOIN members m ON m.user_id = u.id \
             WHERE lower(trim(u.email)) = ? AND m.org_id != ? \
             ORDER BY CASE m.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 \
             WHEN 'member' THEN 2 ELSE 3 END, m.org_id LIMIT 1",
            &[email.into(), DEV_ORG_ID.into()],
        )
        .await
        .map_err(db_failure)?;
    if let Some(row) = rows.first() {
        return Ok(Some(Account::Existing {
            user_id: text(row, "user_id").map_err(db_failure)?,
            org_id: text(row, "org_id").map_err(db_failure)?,
        }));
    }
    if !store::bootstrap_claimed(db).await.map_err(db_failure)? {
        let first = found_first_org(db, FIRST_ORG_NAME, &name_of(email), Some(email)).await?;
        return Ok(Some(Account::Created(first)));
    }
    // The owner a bootstrap made without an email: only when there is exactly one owner.
    let owners = db
        .query(
            "SELECT m.user_id AS user_id, m.org_id AS org_id, u.email AS email FROM members m \
             JOIN users u ON u.id = m.user_id WHERE m.role = 'owner' AND m.org_id != ?",
            &[DEV_ORG_ID.into()],
        )
        .await
        .map_err(db_failure)?;
    let [owner] = owners.as_slice() else {
        return Ok(None);
    };
    if opt_text(owner, "email")
        .map_err(db_failure)?
        .is_some_and(|email| !email.trim().is_empty())
    {
        return Ok(None);
    }
    let user_id = text(owner, "user_id").map_err(db_failure)?;
    let changed = db
        .execute(
            "UPDATE users SET email = ?, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ? AND (email IS NULL OR trim(email) = '')",
            &[email.into(), user_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    if changed == 0 {
        return Ok(None);
    }
    Ok(Some(Account::Linked {
        user_id,
        org_id: text(owner, "org_id").map_err(db_failure)?,
    }))
}

/// Undo of a first sign-in that made the org, when what follows fails: the next try starts over.
pub(crate) async fn undo_created(db: &impl Db, account: &Account) {
    if let Account::Created(first) = account {
        let _ = store::release_bootstrap(db, &first.org_id, &first.user_id).await;
    }
}

/// `POST /v1/auth/email/redeem {token}`. `configured` is `SIGNIN_EMAIL`: a token for an address
/// that is no longer the allowed one is refused like a spent one. `201` body is the session.
pub async fn redeem(
    db: &impl Db,
    configured: Option<&str>,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<Value, ApiError> {
    let allowed = allowed(configured).ok_or_else(not_configured)?;
    let token = body
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid_request("token is required"))?
        .trim();
    if !looks_like_token(token) {
        return Err(expired());
    }
    let token_hash = hash_token(token);
    // The single-use claim: exactly one caller changes the row.
    let claimed = db
        .execute(
            "UPDATE email_signin_tokens SET used_at_ms = ? \
             WHERE token_hash = ? AND used_at_ms IS NULL AND expires_at_ms > ?",
            &[now_ms.into(), token_hash.as_str().into(), now_ms.into()],
        )
        .await
        .map_err(db_failure)?;
    if claimed == 0 {
        return Err(expired());
    }
    let rows = db
        .query(
            "SELECT id, email FROM email_signin_tokens WHERE token_hash = ?",
            &[token_hash.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let row = rows.first().ok_or_else(expired)?;
    let token_id = text(row, "id").map_err(db_failure)?;
    let email = text(row, "email").map_err(db_failure)?;
    if email != allowed {
        return Err(expired());
    }

    let no_account = || {
        ApiError::new(
            403,
            "forbidden",
            "no user of this hub has this email address",
        )
    };
    let account = find_account(db, &email).await?.ok_or_else(no_account)?;
    let (user_id, org_id) = account.ids();
    let issued = issue_member_session(
        db,
        user_id,
        org_id,
        Role::Owner,
        WEB_DEVICE_NAME,
        BROWSER_SESSION_TTL_SECONDS,
    )
    .await;
    let session = match issued {
        Ok(Some(session)) => session,
        Ok(None) => {
            undo_created(db, &account).await;
            return Err(no_account());
        }
        Err(error) => {
            undo_created(db, &account).await;
            return Err(error);
        }
    };
    let actor = Principal {
        user_id: user_id.to_owned(),
        device_id: session.device_id.clone(),
        org_id: org_id.to_owned(),
        role: session.role,
        display_name: String::new(),
        session_id: Some(session.session_id.clone()),
    };
    let event = Event::by(
        &actor,
        "auth.email.signin",
        "session",
        &session.session_id,
        request_id,
        json!({ "token_id": token_id, "account": account.kind(), "role": session.role.as_str() }),
    );
    if let Err(error) = audit::record(db, &event).await {
        discard_member_session(db, &session).await;
        undo_created(db, &account).await;
        return Err(error);
    }
    Ok(session.to_json())
}

/// Deletes tokens that expired more than `grace_ms` ago; returns how many.
pub async fn purge(db: &impl Db, now_ms: i64, grace_ms: i64) -> Result<u64, DbError> {
    db.execute(
        "DELETE FROM email_signin_tokens WHERE expires_at_ms <= ?",
        &[(now_ms - grace_ms).into()],
    )
    .await
}
