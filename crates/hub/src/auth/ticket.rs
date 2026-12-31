//! Subscribe tickets (SPEC-006, client-api.md §5.2, M2-008h): how a browser, which cannot set an
//! `Authorization` header on a WebSocket, opens `GET /v1/threads/{id}/subscribe`.
//!
//! - [`mint`] (after `authorize_thread` has checked the role and the org): a ticket is `sst_` plus
//!   64 hex characters (256 random bits), bound to the session, user, org and thread, valid for
//!   [`TICKET_TTL_MS`], single use. Only its SHA-256 is stored.
//! - [`consume`] (the subscribe upgrade, no `Authorization` header): claims the ticket with one
//!   conditional `UPDATE`, so exactly one caller wins even when two upgrades race, then rebuilds
//!   the principal from the live session, so a revoked session, device or demoted member loses
//!   the ticket too. Every failure is the same `401`.
//!
//! - [`purge`] (the hourly cron, M2-008j): deletes tickets past their expiry and spent tickets
//!   older than [`USED_GRACE_MS`].
//!
//! The ticket is never logged, audited or put in an error. The clock is passed in.

use serde_json::{Value, json};

use super::token::{TOKEN_PREFIX, hash_token, new_id, new_token};
use super::{Principal, store};
use crate::db::{Db, DbError, Param, Role, opt_text, queries, text};
use crate::threads::ApiError;

/// A ticket is valid for 60 seconds.
pub const TICKET_TTL_MS: i64 = 60 * 1000;
/// Every ticket starts with this.
pub const TICKET_PREFIX: &str = "sst_";
/// A spent ticket is kept this long after it was used, then purged (M2-008j).
pub const USED_GRACE_MS: i64 = TICKET_TTL_MS;

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("subscribe ticket: {error}"))
}

/// The one answer for a missing, malformed, reused, expired, other-thread or revoked ticket.
fn refused() -> ApiError {
    ApiError::unauthorized("missing or invalid access token")
}

/// Whether `value` has the shape of a ticket (checked before any database work).
pub fn looks_like_ticket(value: &str) -> bool {
    value
        .strip_prefix(TICKET_PREFIX)
        .is_some_and(|rest| rest.len() == 64 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A query key as a server decodes it: `%XX` escapes and `+` (a space). A key with a broken
/// escape is compared as written.
fn decoded_key(pair: &str) -> std::borrow::Cow<'_, str> {
    let key = pair.split_once('=').map_or(pair, |(key, _)| key);
    if !key.contains(['%', '+']) {
        return key.into();
    }
    let bytes = key.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = bytes
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                let Some(byte) = hex else {
                    return key.into();
                };
                out.push(byte);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_or_else(|_| key.into(), Into::into)
}

/// Whether a query pair is a ticket pair: its decoded key is `ticket` (M2-008l), so
/// `%74icket=` is one too.
fn is_ticket_pair(pair: &str) -> bool {
    pair.contains('=') && decoded_key(pair) == "ticket"
}

/// The ticket of a query string (`after=1&ticket=sst_...`), if there is one: the value of the
/// first pair whose decoded key is `ticket`.
pub fn ticket_in_query(query: Option<&str>) -> Option<&str> {
    query?
        .split('&')
        .find(|pair| is_ticket_pair(pair))
        .and_then(|pair| pair.split_once('=').map(|(_, value)| value))
}

/// `query` without its ticket pairs (any whose decoded key is `ticket`), so the ticket never
/// travels past the Worker.
pub fn strip_ticket(query: &str) -> String {
    query
        .split('&')
        .filter(|pair| !pair.is_empty() && !is_ticket_pair(pair))
        .collect::<Vec<_>>()
        .join("&")
}

/// `POST /v1/threads/{id}/subscribe-ticket`: stores a fresh ticket for `principal` and `thread_id`
/// and returns `{ticket, expires_at}` (the only time the ticket is shown). The caller has passed
/// `authorize_thread` for the route.
pub async fn mint(
    db: &impl Db,
    principal: &Principal,
    thread_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let ticket = new_token()?.replacen(TOKEN_PREFIX, TICKET_PREFIX, 1);
    let expires_at_ms = now_ms + TICKET_TTL_MS;
    // Spent and expired tickets are garbage; sweep them with every mint.
    db.execute(
        "DELETE FROM subscribe_tickets WHERE expires_at_ms < ?",
        &[(now_ms - TICKET_TTL_MS).into()],
    )
    .await
    .map_err(db_failure)?;
    db.execute(
        "INSERT INTO subscribe_tickets \
         (id, ticket_hash, session_id, user_id, org_id, thread_id, created_at_ms, expires_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            new_id("stk")?.into(),
            hash_token(&ticket).into(),
            Param::opt(principal.session_id.as_deref()),
            principal.user_id.as_str().into(),
            principal.org_id.as_str().into(),
            thread_id.into(),
            now_ms.into(),
            expires_at_ms.into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    let expires_at = u64::try_from(expires_at_ms)
        .map(protocol::turn_event::format_timestamp)
        .map_err(|_| ApiError::internal("clock is before 1970"))?;
    Ok(json!({ "ticket": ticket, "expires_at": expires_at }))
}

/// Deletes the tickets past their expiry (never usable again) and the spent ones used more than
/// [`USED_GRACE_MS`] ago. Returns how many were deleted.
pub async fn purge(db: &impl Db, now_ms: i64) -> Result<u64, ApiError> {
    db.execute(
        "DELETE FROM subscribe_tickets WHERE expires_at_ms <= ? \
         OR (used_at_ms IS NOT NULL AND used_at_ms < ?)",
        &[now_ms.into(), (now_ms - USED_GRACE_MS).into()],
    )
    .await
    .map_err(db_failure)
}

/// Trades a ticket for the principal it was minted for, consuming it. `401` (always the same
/// answer) unless the ticket is well formed, unused, unexpired, minted for `thread_id`, its
/// session is still live, the member still has the viewer role, and the thread still belongs to
/// the member's org.
pub async fn consume(
    db: &impl Db,
    dev_fixtures: bool,
    ticket: &str,
    thread_id: &str,
    now_ms: i64,
) -> Result<Principal, ApiError> {
    let principal = claim(db, dev_fixtures, ticket, thread_id, now_ms).await?;
    let owner = queries::live_thread_org(db, thread_id)
        .await
        .map_err(db_failure)?;
    if owner.as_deref() != Some(principal.org_id.as_str()) {
        return Err(refused());
    }
    Ok(principal)
}

/// What a workspace terminal ticket (M4-008b) is bound to, in place of a thread id: it opens
/// `GET /v1/workspaces/{id}/terminal` from a browser, which cannot set `Authorization` on a
/// WebSocket either. Thread ids never start with `terminal:`.
pub fn terminal_scope(workspace_id: &str) -> String {
    format!("terminal:{workspace_id}")
}

/// [`consume`] for a workspace terminal ticket: the same single-use claim and live-session
/// checks; the caller then checks the workspace (`workspaces::terminal::authorize`).
pub async fn consume_terminal(
    db: &impl Db,
    dev_fixtures: bool,
    ticket: &str,
    workspace_id: &str,
    now_ms: i64,
) -> Result<Principal, ApiError> {
    claim(
        db,
        dev_fixtures,
        ticket,
        &terminal_scope(workspace_id),
        now_ms,
    )
    .await
}

/// What the ticket of an idea's room (IDEA-044) is bound to, in place of a thread id.
pub fn page_scope(idea_id: &str) -> String {
    format!("page:{idea_id}")
}

/// [`consume`] for a ticket of an idea's room; the caller then reads the idea as that person.
pub async fn consume_page(
    db: &impl Db,
    dev_fixtures: bool,
    ticket: &str,
    idea_id: &str,
    now_ms: i64,
) -> Result<Principal, ApiError> {
    claim(db, dev_fixtures, ticket, &page_scope(idea_id), now_ms).await
}

/// Who a session is now, for a socket that stays open past its ticket: `None` once they signed out, lost
/// the device or left the org.
pub async fn still(db: &impl Db, session_id: &str) -> Result<Option<Principal>, ApiError> {
    store::find_by_session_id(db, session_id)
        .await
        .map_err(db_failure)
}

/// The ticket's single-use claim and the principal it was minted for, still live and a viewer.
async fn claim(
    db: &impl Db,
    dev_fixtures: bool,
    ticket: &str,
    thread_id: &str,
    now_ms: i64,
) -> Result<Principal, ApiError> {
    if !looks_like_ticket(ticket) {
        return Err(refused());
    }
    let ticket_hash = hash_token(ticket);
    // The single-use claim: one conditional UPDATE, so exactly one of two racing upgrades
    // changes the row.
    let claimed = db
        .execute(
            "UPDATE subscribe_tickets SET used_at_ms = ? \
             WHERE ticket_hash = ? AND thread_id = ? AND used_at_ms IS NULL AND expires_at_ms > ?",
            &[
                now_ms.into(),
                ticket_hash.as_str().into(),
                thread_id.into(),
                now_ms.into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    if claimed != 1 {
        return Err(refused());
    }
    let rows = db
        .query(
            "SELECT session_id, user_id, org_id FROM subscribe_tickets WHERE ticket_hash = ?",
            &[ticket_hash.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let row = rows.first().ok_or_else(refused)?;
    let user_id = text(row, "user_id").map_err(db_failure)?;
    let org_id = text(row, "org_id").map_err(db_failure)?;
    let principal = match opt_text(row, "session_id").map_err(db_failure)? {
        Some(session_id) => store::find_by_session_id(db, &session_id)
            .await
            .map_err(db_failure)?
            .ok_or_else(refused)?,
        // A dev ticket (no session) is honoured only while the dev fixtures are on.
        None if dev_fixtures && user_id == super::DEV_USER_ID => {
            store::ensure_dev_principal(db).await.map_err(db_failure)?;
            super::dev_principal()
        }
        None => return Err(refused()),
    };
    if principal.user_id != user_id
        || principal.org_id != org_id
        || !principal.role.allows(Role::Viewer)
    {
        return Err(refused());
    }
    Ok(principal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::test_db::{Fake, block_on, seed_org};

    const T0: i64 = 1_700_000_000_000;

    fn mint_at(db: &Fake, principal: &Principal, now: i64) {
        block_on(mint(db, principal, "t1", now)).expect("mint");
    }

    fn count(db: &Fake) -> usize {
        db.rows("SELECT id FROM subscribe_tickets").len()
    }

    #[test]
    fn the_hourly_purge_drops_expired_tickets_and_spent_ones_past_the_grace() {
        let db = Fake::new();
        let owner = seed_org(&db, "org_t", "usr_t");
        // A: unused, expires at T0 + 60s. B: used at T0 + 1s, expires at T0 + 60s.
        // C: unused, expires at T0 + 90s.
        mint_at(&db, &owner, T0);
        mint_at(&db, &owner, T0);
        db.exec(&format!(
            "UPDATE subscribe_tickets SET used_at_ms = {} WHERE rowid = 2",
            T0 + 1_000
        ));
        mint_at(&db, &owner, T0 + 30_000);
        assert_eq!(count(&db), 3);

        // Nothing is past expiry, and B's grace has not run out.
        assert_eq!(block_on(purge(&db, T0 + 30_000)).expect("purge"), 0);
        assert_eq!(count(&db), 3);

        // A has expired (at T0 + 60s); B was used at T0 + 1s, so its grace ends before T0 + 62s.
        assert_eq!(block_on(purge(&db, T0 + 62_000)).expect("purge"), 2);
        assert_eq!(count(&db), 1);
        assert_eq!(block_on(purge(&db, T0 + 62_000)).expect("again"), 0);

        // C expires at T0 + 90s.
        assert_eq!(block_on(purge(&db, T0 + 90_000)).expect("purge"), 1);
        assert_eq!(count(&db), 0);
    }

    #[test]
    fn a_ticket_for_an_ideas_page_opens_that_page_once_and_nothing_else() {
        let db = Fake::new();
        let owner = seed_org(&db, "org_t", "usr_t");
        let made = block_on(mint(&db, &owner, &page_scope("ide_1"), T0)).expect("mint");
        let ticket = made["ticket"].as_str().expect("ticket");
        for (idea, now) in [("ide_2", T0), ("ide_1", T0 + TICKET_TTL_MS)] {
            assert!(block_on(consume_page(&db, false, ticket, idea, now)).is_err());
        }
        assert!(block_on(claim(&db, false, ticket, "ide_1", T0)).is_err());
        // Without a session, only the dev person of a dev hub gets in.
        assert!(block_on(consume_page(&db, false, ticket, "ide_1", T0)).is_err());
        assert!(block_on(consume_page(&db, false, ticket, "ide_1", T0)).is_err());
    }

    #[test]
    fn strip_ticket_keeps_every_other_pair_in_order() {
        assert_eq!(strip_ticket("after=3&ticket=sst_a&x=1"), "after=3&x=1");
        assert_eq!(strip_ticket("ticket=sst_a&after=3"), "after=3");
        assert_eq!(strip_ticket("after=3&ticket=sst_a"), "after=3");
        assert_eq!(strip_ticket("ticket=sst_a"), "");
        assert_eq!(strip_ticket("ticket=sst_a&after=1&ticket=sst_b"), "after=1");
        assert_eq!(strip_ticket("ticket=&after=3"), "after=3");
        assert_eq!(
            strip_ticket("myticket=1&ticket=sst_a&xticket=2"),
            "myticket=1&xticket=2"
        );
        assert_eq!(strip_ticket("after=1&ticket=sst%5Fabc"), "after=1");
        assert_eq!(strip_ticket("after=3"), "after=3");
        assert_eq!(strip_ticket(""), "");
        // A percent-encoded key decodes to `ticket`, so it goes too (M2-008l).
        assert_eq!(strip_ticket("%74icket=sst_a&after=3"), "after=3");
        assert_eq!(
            strip_ticket("after=3&TICKET=1&%74%69%63%6b%65%74=sst_b"),
            "after=3&TICKET=1"
        );
        // A broken escape is compared as written, and a bare key with no `=` is no pair.
        assert_eq!(strip_ticket("%7=1&ticket"), "%7=1&ticket");
    }

    #[test]
    fn ticket_in_query_reads_the_first_literal_ticket_pair() {
        assert_eq!(
            ticket_in_query(Some("ticket=sst_a&ticket=sst_b")),
            Some("sst_a")
        );
        assert_eq!(
            ticket_in_query(Some("myticket=1&ticket=sst_a")),
            Some("sst_a")
        );
        assert_eq!(ticket_in_query(Some("after=3")), None);
        assert_eq!(ticket_in_query(None), None);
        // The key is decoded before matching (M2-008l); the value is returned as written.
        assert_eq!(
            ticket_in_query(Some("after=1&%74icket=sst_c")),
            Some("sst_c")
        );
        assert_eq!(ticket_in_query(Some("ticket")), None);
    }
}
