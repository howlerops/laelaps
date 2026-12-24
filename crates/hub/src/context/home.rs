//! CTX-003: knowledge-ops as the permanent home of shared context.
//!
//! Each person connects their own knowledge-ops token ([`connect`]); it is stored sealed and is
//! opened only here, on the A2A Worker, never near a workspace. [`sync`] then works in the
//! background, for one org at a time:
//!
//! - **send**: entries kept, edited, replaced or retired here since knowledge-ops last had them,
//!   each with the token of the person who kept it. The id is ours and stays the same, so a save
//!   that is repeated is one save.
//! - **read**: every change since the org's cursor, whoever made it, into this copy.
//!
//! An entry changed on both sides is not overwritten: `theirs` keeps knowledge-ops's copy until a
//! person picks one ([`resolve`]). knowledge-ops sleeps when idle and can take two minutes to
//! wake, so nothing a person or a task waits for calls it: a change is sent after the answer, and
//! the hub's five-minute cron sends what is still waiting ([`due`]), further apart each time it
//! gets no answer. With nothing waiting, the cron leaves knowledge-ops asleep.
//!
//! Platform neutral: knowledge-ops is behind [`HomeHttp`].

use std::future::Future;

use serde_json::{Map, Value, json};

use super::{Change, changed_meanwhile, failed, field, find};
use crate::auth::Principal;
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::secrets::envelope::{self, Keyring, Sealed};
use crate::threads::ApiError;

/// The var naming knowledge-ops's address, on the A2A Worker.
pub const URL_VAR: &str = "KNOWLEDGE_OPS_URL";
/// Its address when the var is not set.
pub const DEFAULT_URL: &str = "https://knowledge-ops.fly.dev";
/// What a personal token starts with; 43 more characters follow.
const TOKEN_PREFIX: &str = "ko_mcp_";
const TOKEN_REST: usize = 43;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// How long a token lasts from the day it is made. Its real end can be sooner than this counted
/// from the day it was pasted here.
const TOKEN_LIFE_MS: i64 = 90 * DAY_MS;
/// How long a sync may hold the org before another takes over (a sync that was cut off never
/// gives it back; two at once only repeat calls that are safe to repeat).
const LEASE_MS: i64 = 4 * 60 * 1000;
/// The first wait after no answer; it doubles up to [`RETRY_MAX_MS`].
const RETRY_MS: i64 = 5 * 60 * 1000;
const RETRY_MAX_MS: i64 = 6 * 60 * 60 * 1000;
/// A read is started for a page or a new task only when the last one is older than this.
pub const PULL_AFTER_MS: i64 = 10 * 60 * 1000;
/// Most entries sent, and most pages of changes read, by one sync.
const SEND_MAX: i64 = 50;
const PAGES_MAX: usize = 20;

/// One call to knowledge-ops.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: &'static str,
    /// From `/v1/entries` on.
    pub path: String,
    pub body: Option<Value>,
}

/// knowledge-ops, as a person's token opens it. `Err`: no answer (asleep, down, unreachable).
pub trait HomeHttp {
    fn send(&self, token: &str, call: &Call) -> impl Future<Output = Result<(u16, Value), String>>;
}

// ---- tokens ------------------------------------------------------------------------------------

fn token_aad(org_id: &str, user_id: &str) -> Vec<u8> {
    format!("sm-context-token/v1\0{org_id}\0{user_id}").into_bytes()
}

fn token_ok(token: &str) -> bool {
    token.strip_prefix(TOKEN_PREFIX).is_some_and(|rest| {
        rest.len() == TOKEN_REST
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn open_token(keys: &Keyring, org_id: &str, user_id: &str, stored: &str) -> Option<String> {
    let value: Value = serde_json::from_str(stored).ok()?;
    let part = |k: &str| value.get(k).and_then(Value::as_str).map(str::to_owned);
    let sealed = Sealed {
        key_id: part("key_id")?,
        wrapped_key: part("wrapped_key")?,
        ciphertext: part("ciphertext")?,
    };
    let bytes = envelope::open(keys, &token_aad(org_id, user_id), &sealed).ok()?;
    String::from_utf8(bytes).ok()
}

/// `PUT /v1/context/home` `{token}`: stores the caller's knowledge-ops token, sealed. It is
/// `checking` until the sync that follows gets its first answer.
pub async fn connect(
    change: &Change<'_, impl Db>,
    keys: Option<&Keyring>,
    body: &Map<String, Value>,
) -> Result<(), ApiError> {
    let caller = change.caller;
    caller.require(Role::Member)?;
    let token = field(body, "token")?.map(str::trim).unwrap_or_default();
    if !token_ok(token) {
        return Err(ApiError::invalid_request(
            "this is not a knowledge-ops token; make one in knowledge-ops under Settings and \
             paste it whole",
        ));
    }
    let keys = keys.ok_or_else(|| {
        ApiError::new(
            503,
            "not_configured",
            "the hub has no master key, so it cannot keep a token",
        )
    })?;
    let sealed = envelope::seal(
        keys,
        &token_aad(&caller.org_id, &caller.user_id),
        token.as_bytes(),
    )
    .map_err(|_| ApiError::internal("the token could not be sealed"))?;
    let stored = json!({
        "key_id": sealed.key_id,
        "wrapped_key": sealed.wrapped_key,
        "ciphertext": sealed.ciphertext,
    });
    change
        .db
        .execute(
            "INSERT INTO context_tokens (org_id, user_id, token_sealed, added_at_ms, expires_at_ms) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT (org_id, user_id) DO UPDATE SET \
             token_sealed = excluded.token_sealed, state = 'checking', person = NULL, \
             added_at_ms = excluded.added_at_ms, expires_at_ms = excluded.expires_at_ms",
            &[
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
                stored.to_string().into(),
                change.now_ms.into(),
                (change.now_ms + TOKEN_LIFE_MS).into(),
            ],
        )
        .await
        .map_err(failed)?;
    retry_now(change.db, &caller.org_id).await?;
    change
        .audit("context.home.connect", &caller.user_id, json!({}))
        .await
}

/// `DELETE /v1/context/home`: forgets the caller's token. Entries stay in both places; the ones
/// not sent yet wait for a new token.
pub async fn disconnect(change: &Change<'_, impl Db>) -> Result<(), ApiError> {
    let caller = change.caller;
    change
        .db
        .execute(
            "DELETE FROM context_tokens WHERE org_id = ? AND user_id = ?",
            &[
                caller.org_id.as_str().into(),
                caller.user_id.as_str().into(),
            ],
        )
        .await
        .map_err(failed)?;
    change
        .audit("context.home.disconnect", &caller.user_id, json!({}))
        .await
}

/// Lets the next sync of the org run at once, after a person did something about it.
async fn retry_now(db: &impl Db, org_id: &str) -> Result<(), ApiError> {
    db.execute(
        "INSERT INTO context_homes (org_id) VALUES (?) \
         ON CONFLICT (org_id) DO UPDATE SET next_try_ms = 0, failures = 0",
        &[org_id.into()],
    )
    .await
    .map_err(failed)?;
    Ok(())
}

const WAITING: &str = "e.version > e.synced_version AND e.theirs IS NULL AND e.sync_error IS NULL \
     AND e.state IN ('kept', 'replaced', 'retired')";

/// `GET /v1/context/home`: how the caller's connection stands: `{available, state, person,
/// expires_at_ms, workspace, waiting, conflicts, refused, pulled_at_ms, retrying}`. `state` is
/// `none`, `checking`, `ok`, `refused` or `elsewhere`; `available` is false when the hub cannot
/// keep a token; `retrying` says that knowledge-ops did not answer last time.
pub async fn status(db: &impl Db, caller: &Principal, keys: bool) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let org: Param = caller.org_id.as_str().into();
    let token = db
        .query(
            "SELECT state, person, expires_at_ms FROM context_tokens \
             WHERE org_id = ? AND user_id = ?",
            &[org.clone(), caller.user_id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let home = db
        .query(
            "SELECT slug, name, pulled_at_ms, failures FROM context_homes WHERE org_id = ?",
            std::slice::from_ref(&org),
        )
        .await
        .map_err(failed)?;
    let counts = db
        .query(
            &format!(
                "SELECT COALESCE(SUM({WAITING}), 0) AS waiting, \
                 COALESCE(SUM(e.theirs IS NOT NULL), 0) AS conflicts, \
                 COALESCE(SUM(e.sync_error IS NOT NULL), 0) AS refused \
                 FROM context_entries e WHERE e.org_id = ?"
            ),
            &[org],
        )
        .await
        .map_err(failed)?;
    let of = |rows: &[Row], name: &str| {
        rows.first()
            .and_then(|row| row.get(name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let slug = of(&home, "slug");
    let state = of(&token, "state");
    Ok(json!({
        "available": keys,
        "state": if state.is_null() { json!("none") } else { state },
        "person": of(&token, "person"),
        "expires_at_ms": of(&token, "expires_at_ms"),
        "workspace": if slug.is_null() { Value::Null } else {
            json!({ "slug": slug, "name": of(&home, "name") })
        },
        "waiting": of(&counts, "waiting"),
        "conflicts": of(&counts, "conflicts"),
        "refused": of(&counts, "refused"),
        "pulled_at_ms": of(&home, "pulled_at_ms"),
        "retrying": of(&home, "failures").as_i64().unwrap_or_default() > 0,
    }))
}

/// `POST /v1/context/{id}/resolve` `{use: "mine" | "theirs"}`: an entry changed on both sides
/// keeps the copy the person picks. `mine` is sent to knowledge-ops over the other one, which its
/// history keeps.
pub async fn resolve(
    change: &Change<'_, impl Db>,
    id: &str,
    body: &Map<String, Value>,
) -> Result<Value, ApiError> {
    let caller = change.caller;
    caller.require(Role::Member)?;
    let entry = find(change.db, caller, id).await?;
    let theirs = &entry["theirs"];
    if theirs.is_null() {
        return Err(changed_meanwhile());
    }
    match field(body, "use")? {
        Some("mine") => {
            let keep = "UPDATE context_entries SET theirs = NULL, remote_rev = ? \
                        WHERE id = ? AND org_id = ?";
            // One that is over there no longer changes: ours goes back as a new entry.
            let anew = "UPDATE context_entries SET theirs = NULL, remote_rev = NULL, \
                        remote_id = NULL, synced_version = 0 WHERE id = ? AND org_id = ?";
            let mine: [Param; 2] = [id.into(), caller.org_id.as_str().into()];
            if theirs["state"] == "active" {
                let mut params = vec![theirs["rev"].as_i64().unwrap_or_default().into()];
                params.extend(mine);
                change.db.execute(keep, &params).await
            } else {
                change.db.execute(anew, &mine).await
            }
            .map_err(failed)?;
        }
        Some("theirs") => {
            take(change.db, &caller.org_id, id, theirs, change.now_ms).await?;
        }
        _ => {
            return Err(ApiError::invalid_request("use must be mine or theirs"));
        }
    }
    change
        .audit("context.resolve", id, json!({ "use": body.get("use") }))
        .await?;
    find(change.db, caller, id).await
}

// ---- the sync ----------------------------------------------------------------------------------

/// The orgs whose waiting entries the cron should send now: something is waiting, its person has
/// a token that may work, and the last failure is long enough ago.
pub async fn due(db: &impl Db, now_ms: i64) -> Result<Vec<String>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT DISTINCT e.org_id FROM context_entries e \
                 JOIN context_tokens t ON t.org_id = e.org_id AND t.user_id = e.user_id \
                 AND t.state IN ('checking', 'ok') \
                 LEFT JOIN context_homes h ON h.org_id = e.org_id \
                 WHERE {WAITING} AND COALESCE(h.next_try_ms, 0) <= ? \
                 AND COALESCE(h.running_until_ms, 0) <= ? LIMIT 20"
            ),
            &[now_ms.into(), now_ms.into()],
        )
        .await
        .map_err(failed)?;
    rows.iter()
        .map(|row| text(row, "org_id"))
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// Whether a page or a new task should have the org's changes read again: someone is connected,
/// and the last read is older than [`PULL_AFTER_MS`].
pub async fn stale(db: &impl Db, org_id: &str, now_ms: i64) -> Result<bool, ApiError> {
    let rows = db
        .query(
            "SELECT 1 AS n FROM context_tokens t LEFT JOIN context_homes h ON h.org_id = t.org_id \
             WHERE t.org_id = ? AND t.state IN ('checking', 'ok') \
             AND COALESCE(h.pulled_at_ms, 0) <= ? AND COALESCE(h.next_try_ms, 0) <= ? LIMIT 1",
            &[
                org_id.into(),
                (now_ms - PULL_AFTER_MS).into(),
                now_ms.into(),
            ],
        )
        .await
        .map_err(failed)?;
    Ok(!rows.is_empty())
}

/// Why a sync stopped before its end.
#[derive(Debug)]
enum Stop {
    /// No answer, or "not now": the same calls are tried again later.
    Later,
    /// knowledge-ops refused this person's token.
    Token,
    Failed(ApiError),
}

impl From<ApiError> for Stop {
    fn from(error: ApiError) -> Self {
        Stop::Failed(error)
    }
}

impl From<DbError> for Stop {
    fn from(error: DbError) -> Self {
        Stop::Failed(failed(error))
    }
}

/// One org's sync, with what it needs.
pub struct Sync<'a, D, H> {
    pub db: &'a D,
    pub http: &'a H,
    pub keys: &'a Keyring,
    pub org_id: &'a str,
    /// The hub's public address, for the link back to the task an entry came from.
    pub public_url: Option<&'a str>,
    pub now_ms: i64,
}

impl<D: Db, H: HomeHttp> Sync<'_, D, H> {
    /// Sends what waits, then reads what changed. `Ok(false)`: another sync has the org, or
    /// nobody is connected.
    pub async fn run(&self) -> Result<bool, ApiError> {
        let tokens = self.tokens().await?;
        if tokens.is_empty() || !self.lease().await? {
            return Ok(false);
        }
        let result = self.work(&tokens).await;
        let later = matches!(result, Err(Stop::Later));
        self.release(later).await?;
        match result {
            Err(Stop::Failed(error)) => Err(error),
            _ => Ok(true),
        }
    }

    /// The people whose token may work, with the token.
    async fn tokens(&self) -> Result<Vec<(String, String)>, ApiError> {
        let rows = self
            .db
            .query(
                "SELECT user_id, token_sealed FROM context_tokens \
                 WHERE org_id = ? AND state IN ('checking', 'ok') ORDER BY added_at_ms, user_id",
                &[self.org_id.into()],
            )
            .await
            .map_err(failed)?;
        let mut out = Vec::new();
        for row in &rows {
            let user = text(row, "user_id").map_err(failed)?;
            let sealed = text(row, "token_sealed").map_err(failed)?;
            match open_token(self.keys, self.org_id, &user, &sealed) {
                Some(token) => out.push((user, token)),
                // The master key changed: the person connects again.
                None => self.token_state(&user, "refused").await?,
            }
        }
        Ok(out)
    }

    async fn token_state(&self, user_id: &str, state: &str) -> Result<(), ApiError> {
        self.db
            .execute(
                "UPDATE context_tokens SET state = ? WHERE org_id = ? AND user_id = ?",
                &[state.into(), self.org_id.into(), user_id.into()],
            )
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn lease(&self) -> Result<bool, ApiError> {
        self.db
            .execute(
                "INSERT OR IGNORE INTO context_homes (org_id) VALUES (?)",
                &[self.org_id.into()],
            )
            .await
            .map_err(failed)?;
        let taken = self
            .db
            .execute(
                "UPDATE context_homes SET running_until_ms = ? \
                 WHERE org_id = ? AND running_until_ms <= ?",
                &[
                    (self.now_ms + LEASE_MS).into(),
                    self.org_id.into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        Ok(taken > 0)
    }

    async fn release(&self, later: bool) -> Result<(), ApiError> {
        let sql = if later {
            "UPDATE context_homes SET running_until_ms = 0, \
             next_try_ms = ? + MIN(?, ? * (1 << MIN(failures, 10))), failures = failures + 1 \
             WHERE org_id = ?"
        } else {
            "UPDATE context_homes SET running_until_ms = 0, next_try_ms = 0, failures = 0 \
             WHERE org_id = ?"
        };
        let mut params: Vec<Param> = Vec::new();
        if later {
            params.extend([self.now_ms.into(), RETRY_MAX_MS.into(), RETRY_MS.into()]);
        }
        params.push(self.org_id.into());
        self.db.execute(sql, &params).await.map_err(failed)?;
        Ok(())
    }

    async fn work(&self, tokens: &[(String, String)]) -> Result<(), Stop> {
        let mut usable = Vec::new();
        for (user, token) in tokens {
            match self.greet(user, token).await {
                Ok(true) => usable.push((user, token)),
                Ok(false) => {}
                Err(Stop::Token) => self.token_state(user, "refused").await?,
                Err(stop) => return Err(stop),
            }
        }
        for (user, token) in &usable {
            match self.send_waiting(user, token).await {
                Err(Stop::Token) => self.token_state(user, "refused").await?,
                other => other?,
            }
        }
        let Some((user, token)) = usable.first() else {
            return Ok(());
        };
        match self.read_changes(token).await {
            Err(Stop::Token) => Ok(self.token_state(user, "refused").await?),
            other => other,
        }
    }

    async fn call(
        &self,
        token: &str,
        method: &'static str,
        path: String,
        body: Option<Value>,
    ) -> Result<(u16, Value), Stop> {
        let call = Call { method, path, body };
        match self.http.send(token, &call).await {
            Ok((401, _)) => Err(Stop::Token),
            Ok((429 | 500..=599, _)) | Err(_) => Err(Stop::Later),
            Ok(answer) => Ok(answer),
        }
    }

    /// Whose token it is and of which workspace, before anything is sent with it. `false`: it is
    /// of another workspace than the org's entries live in. The first person to connect sets the
    /// org's workspace; the only one connected can move it, and then everything is sent again.
    async fn greet(&self, user_id: &str, token: &str) -> Result<bool, Stop> {
        let rows = self
            .db
            .query(
                "SELECT t.state, h.slug FROM context_tokens t \
                 JOIN context_homes h ON h.org_id = t.org_id \
                 WHERE t.org_id = ? AND t.user_id = ?",
                &[self.org_id.into(), user_id.into()],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(false);
        };
        if text(row, "state")? == "ok" {
            return Ok(true);
        }
        let path = "/v1/entries/changes?since=0&limit=1".to_owned();
        let (status, answer) = self.call(token, "GET", path, None).await?;
        let slug = answer.pointer("/workspace/slug").and_then(Value::as_str);
        let (200, Some(slug)) = (status, slug) else {
            return Err(Stop::Later);
        };
        let had = opt_text(row, "slug")?;
        if had.as_deref() != Some(slug) {
            let others = self
                .db
                .query(
                    "SELECT 1 AS n FROM context_tokens \
                     WHERE org_id = ? AND user_id <> ? AND state = 'ok' LIMIT 1",
                    &[self.org_id.into(), user_id.into()],
                )
                .await?;
            if had.is_some() && !others.is_empty() {
                self.token_state(user_id, "elsewhere").await?;
                return Ok(false);
            }
            self.move_to(slug).await?;
        }
        let name = |at: &str| Param::opt(answer.pointer(at).and_then(Value::as_str));
        self.db
            .execute(
                "UPDATE context_homes SET name = ? WHERE org_id = ?",
                &[name("/workspace/name"), self.org_id.into()],
            )
            .await?;
        self.db
            .execute(
                "UPDATE context_tokens SET state = 'ok', person = ? \
                 WHERE org_id = ? AND user_id = ?",
                &[name("/me/name"), self.org_id.into(), user_id.into()],
            )
            .await?;
        Ok(true)
    }

    async fn move_to(&self, slug: &str) -> Result<(), Stop> {
        self.db
            .execute(
                "UPDATE context_homes SET slug = ?, cursor = 0, pulled_at_ms = NULL \
                 WHERE org_id = ?",
                &[slug.into(), self.org_id.into()],
            )
            .await?;
        self.db
            .execute(
                "UPDATE context_entries SET remote_id = NULL, remote_rev = NULL, \
                 synced_version = 0, theirs = NULL, sync_error = NULL WHERE org_id = ?",
                &[self.org_id.into()],
            )
            .await?;
        Ok(())
    }

    // ---- sending ---------------------------------------------------------------------------

    async fn send_waiting(&self, user_id: &str, token: &str) -> Result<(), Stop> {
        // The oldest first, so an entry is there before the one that replaces it.
        let rows = self
            .db
            .query(
                &format!(
                    "SELECT e.*, old.remote_id AS old_remote_id, old.state AS old_state, \
                     new.remote_rev AS new_remote_rev \
                     FROM context_entries e \
                     LEFT JOIN context_entries old ON old.id = e.replaces AND old.org_id = e.org_id \
                     AND old.remote_rev IS NOT NULL \
                     LEFT JOIN context_entries new ON new.id = e.replaced_by AND new.org_id = e.org_id \
                     WHERE {WAITING} AND e.org_id = ? AND e.user_id = ? \
                     ORDER BY e.created_at_ms, e.id LIMIT {SEND_MAX}"
                ),
                &[self.org_id.into(), user_id.into()],
            )
            .await?;
        for row in &rows {
            self.send_one(token, row).await?;
        }
        Ok(())
    }

    async fn send_one(&self, token: &str, row: &Row) -> Result<(), Stop> {
        let id = text(row, "id")?;
        let version = int(row, "version")?;
        let state = text(row, "state")?;
        let rev = row.get("remote_rev").and_then(Value::as_i64);
        let remote_id = opt_text(row, "remote_id")?;
        let title = text(row, "title")?;
        let body = text(row, "body")?;
        let mut words = json!({
            "kind": text(row, "kind")?,
            "project": text(row, "project")?,
            "title": title,
            // knowledge-ops wants a text; `body_of` reads this back as no body.
            "text": if body.is_empty() { &title } else { &body },
        });
        let (status, answer) = match (rev, remote_id) {
            // Over before knowledge-ops ever had it: there is nothing to send.
            (None, _) if state != "kept" => {
                return Ok(self.synced(&id, version, None).await?);
            }
            (None, had) => {
                let remote = match had {
                    Some(had) => had,
                    None => {
                        let new = uuid()?;
                        self.db
                            .execute(
                                "UPDATE context_entries SET remote_id = ? \
                                 WHERE id = ? AND org_id = ?",
                                &[new.as_str().into(), id.as_str().into(), self.org_id.into()],
                            )
                            .await?;
                        new
                    }
                };
                words["id"] = json!(remote);
                words["date"] = json!(super::note::date(int(row, "created_at_ms")?));
                if let (Some(url), Some(thread)) = (self.public_url, opt_text(row, "thread_id")?) {
                    words["source_url"] =
                        json!(format!("{}/#/t/{thread}", url.trim_end_matches('/')));
                }
                if let Some(old) = opt_text(row, "old_remote_id")? {
                    words["replaces"] = json!(old);
                }
                let saved = self
                    .call(token, "POST", "/v1/entries".into(), Some(words.clone()))
                    .await?;
                // The entry it replaces is already over there: this one stands by itself.
                if saved.0 == 409
                    && words.get("replaces").is_some()
                    && code(&saved.1) == "entry_not_active"
                {
                    words.as_object_mut().map(|w| w.remove("replaces"));
                    self.call(token, "POST", "/v1/entries".into(), Some(words.clone()))
                        .await?
                } else {
                    saved
                }
            }
            (Some(rev), Some(remote)) => match state.as_str() {
                "kept" => {
                    words["base_rev"] = json!(rev);
                    let path = format!("/v1/entries/{remote}");
                    self.call(token, "PATCH", path, Some(words.clone())).await?
                }
                // The save of the entry that took its place says it; wait for that one.
                "replaced" if row.get("new_remote_rev").is_none_or(Value::is_null) => {
                    return Ok(());
                }
                "replaced" => return Ok(self.synced(&id, version, None).await?),
                _ => {
                    let path = format!("/v1/entries/{remote}/retire");
                    self.call(token, "POST", path, Some(json!({ "base_rev": rev })))
                        .await?
                }
            },
            (Some(_), None) => return Ok(()),
        };
        match (status, code(&answer)) {
            (200 | 201, _) => {
                self.synced(&id, version, answer.get("rev").and_then(Value::as_i64))
                    .await?;
            }
            (409, "id_taken") => {
                // A new id at the next sync.
                self.db
                    .execute(
                        "UPDATE context_entries SET remote_id = NULL WHERE id = ? AND org_id = ?",
                        &[id.as_str().into(), self.org_id.into()],
                    )
                    .await?;
            }
            (409, _) if answer.get("current").is_some_and(Value::is_object) => {
                let theirs = &answer["current"];
                let theirs_rev = theirs.get("rev").and_then(Value::as_i64);
                let same = theirs["state"] == active(&state)
                    && ["kind", "project", "title", "text"]
                        .iter()
                        .all(|name| theirs[*name] == words[*name]);
                // Both retired it, or the answer to our own change was lost.
                if same || (state == "retired" && theirs["state"] != "active") {
                    self.synced(&id, version, theirs_rev).await?;
                } else {
                    self.both_changed(&id, theirs).await?;
                }
            }
            (_, code) => {
                let why = match code {
                    "not_uploader" => {
                        "only the person who wrote it in knowledge-ops, or an admin there, can change it"
                    }
                    "not_found" => "it is no longer in knowledge-ops",
                    _ => answer
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("knowledge-ops did not take it"),
                };
                let why: String = why.chars().take(300).collect();
                self.db
                    .execute(
                        "UPDATE context_entries SET sync_error = ? WHERE id = ? AND org_id = ?",
                        &[why.into(), id.as_str().into(), self.org_id.into()],
                    )
                    .await?;
            }
        }
        Ok(())
    }

    /// knowledge-ops has this version (a later edit still waits).
    async fn synced(&self, id: &str, version: i64, rev: Option<i64>) -> Result<(), ApiError> {
        self.db
            .execute(
                "UPDATE context_entries SET synced_version = ?, \
                 remote_rev = COALESCE(?, remote_rev) WHERE id = ? AND org_id = ?",
                &[
                    version.into(),
                    rev.map_or(Param::Null, Param::Int),
                    id.into(),
                    self.org_id.into(),
                ],
            )
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn both_changed(&self, id: &str, theirs: &Value) -> Result<(), ApiError> {
        self.db
            .execute(
                "UPDATE context_entries SET theirs = ? WHERE id = ? AND org_id = ?",
                &[theirs.to_string().into(), id.into(), self.org_id.into()],
            )
            .await
            .map_err(failed)?;
        Ok(())
    }

    // ---- reading ---------------------------------------------------------------------------

    async fn read_changes(&self, token: &str) -> Result<(), Stop> {
        let rows = self
            .db
            .query(
                "SELECT cursor FROM context_homes WHERE org_id = ?",
                &[self.org_id.into()],
            )
            .await?;
        let mut cursor = rows.first().map_or(Ok(0), |row| int(row, "cursor"))?;
        for _ in 0..PAGES_MAX {
            let path = format!("/v1/entries/changes?since={cursor}&limit=100");
            let (status, answer) = self.call(token, "GET", path, None).await?;
            if status == 409 && cursor > 0 {
                // It was set back there: read it all again.
                cursor = 0;
                continue;
            }
            let (200, Some(entries)) = (status, answer.get("entries").and_then(Value::as_array))
            else {
                return Err(Stop::Later);
            };
            for theirs in entries {
                self.read_one(theirs).await?;
            }
            cursor = answer.get("next").and_then(Value::as_i64).unwrap_or(cursor);
            self.db
                .execute(
                    "UPDATE context_homes SET cursor = ?, pulled_at_ms = ? WHERE org_id = ?",
                    &[cursor.into(), self.now_ms.into(), self.org_id.into()],
                )
                .await?;
            if answer.get("more") != Some(&Value::Bool(true)) {
                break;
            }
        }
        Ok(())
    }

    async fn read_one(&self, theirs: &Value) -> Result<(), Stop> {
        let (Some(remote_id), Some(rev)) = (
            theirs.get("id").and_then(Value::as_str),
            theirs.get("rev").and_then(Value::as_i64),
        ) else {
            return Ok(());
        };
        let rows = self
            .db
            .query(
                "SELECT id, remote_rev, version, synced_version, project, kind, state, title, body \
                 FROM context_entries \
                 WHERE org_id = ? AND remote_id = ?",
                &[self.org_id.into(), remote_id.into()],
            )
            .await?;
        let ours = rows.first();
        if theirs["state"] == "erased" {
            if let Some(row) = ours {
                self.erase(&text(row, "id")?).await?;
            }
            return Ok(());
        }
        let Some(row) = ours else {
            return Ok(self.add(remote_id, rev, theirs).await?);
        };
        let id = text(row, "id")?;
        if row.get("remote_rev").and_then(Value::as_i64) >= Some(rev) {
            return Ok(());
        }
        let version = int(row, "version")?;
        if Words::of(theirs).is_some_and(|words| words.same_as(row)) {
            // Our own change coming back, or both made the same one.
            self.synced(&id, version, Some(rev)).await?;
        } else if version > int(row, "synced_version")? {
            self.both_changed(&id, theirs).await?;
        } else {
            take(self.db, self.org_id, &id, theirs, self.now_ms).await?;
        }
        Ok(())
    }

    /// An entry someone made in knowledge-ops. One whose project is not a repo has no task to
    /// start, so it stays there only.
    async fn add(&self, remote_id: &str, rev: i64, theirs: &Value) -> Result<(), ApiError> {
        let Some(words) = Words::of(theirs) else {
            return Ok(());
        };
        let replaces = self.local_id(theirs.get("replaces")).await?;
        let replaced_by = self.local_id(theirs.get("replaced_by")).await?;
        self.db
            .execute(
                "INSERT OR IGNORE INTO context_entries (id, org_id, project, kind, state, title, \
                 body, by_name, replaces, replaced_by, remote_id, remote_rev, synced_version, \
                 created_at_ms, updated_at_ms) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)",
                &[
                    new_id("ctx")?.into(),
                    self.org_id.into(),
                    words.project.into(),
                    words.kind.into(),
                    words.state.into(),
                    words.title.into(),
                    words.body.into(),
                    Param::opt(theirs.pointer("/author/name").and_then(Value::as_str)),
                    Param::opt(replaces.as_deref()),
                    Param::opt(replaced_by.as_deref()),
                    remote_id.into(),
                    rev.into(),
                    words.created_at_ms.unwrap_or(self.now_ms).into(),
                    words.updated_at_ms.unwrap_or(self.now_ms).into(),
                ],
            )
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn local_id(&self, remote_id: Option<&Value>) -> Result<Option<String>, ApiError> {
        let Some(remote_id) = remote_id.and_then(Value::as_str) else {
            return Ok(None);
        };
        local_id(self.db, self.org_id, remote_id).await
    }

    /// Erased in knowledge-ops: the entry goes, and so do the stored notes that held it.
    async fn erase(&self, id: &str) -> Result<(), ApiError> {
        for sql in [
            "DELETE FROM context_entries WHERE org_id = ? AND id = ?",
            "DELETE FROM context_notes WHERE org_id = ? AND instr(entry_ids, ?) > 0",
        ] {
            self.db
                .execute(sql, &[self.org_id.into(), id.into()])
                .await
                .map_err(failed)?;
        }
        Ok(())
    }
}

async fn local_id(db: &impl Db, org_id: &str, remote_id: &str) -> Result<Option<String>, ApiError> {
    let rows = db
        .query(
            "SELECT id FROM context_entries WHERE org_id = ? AND remote_id = ?",
            &[org_id.into(), remote_id.into()],
        )
        .await
        .map_err(failed)?;
    rows.first()
        .map(|row| text(row, "id"))
        .transpose()
        .map_err(failed)
}

/// What an entry of knowledge-ops says, in this copy's terms.
struct Words {
    project: String,
    kind: String,
    state: &'static str,
    title: String,
    body: String,
    created_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
}

impl Words {
    /// Whether the local entry already says this; one that is over on both sides does, whatever
    /// its words.
    fn same_as(&self, row: &Row) -> bool {
        let is = |name: &str, value: &str| row.get(name).and_then(Value::as_str) == Some(value);
        is("state", self.state)
            && (self.state != "kept"
                || (is("title", &self.title)
                    && is("body", &self.body)
                    && is("kind", &self.kind)
                    && is("project", &self.project)))
    }

    fn of(theirs: &Value) -> Option<Self> {
        let field = |name: &str| theirs.get(name).and_then(Value::as_str);
        let kind = field("kind").filter(|kind| super::valid_kind(kind))?;
        let title = field("title")?;
        let at = |name: &str| {
            field(name)
                .and_then(crate::threads::parse_timestamp)
                .and_then(|ms| i64::try_from(ms).ok())
        };
        Some(Self {
            project: super::project_of(field("project")?)?,
            kind: kind.to_owned(),
            state: match field("state")? {
                "active" => "kept",
                "replaced" => "replaced",
                _ => "retired",
            },
            title: title.to_owned(),
            body: field("text")
                .filter(|text| *text != title)
                .unwrap_or_default()
                .to_owned(),
            created_at_ms: at("created_at"),
            updated_at_ms: at("updated_at"),
        })
    }
}

/// The local entry `id` becomes what knowledge-ops says.
async fn take(
    db: &impl Db,
    org_id: &str,
    id: &str,
    theirs: &Value,
    now_ms: i64,
) -> Result<(), ApiError> {
    let Some(words) = Words::of(theirs) else {
        // Moved to a project that is not a repo: no task here starts with it any more.
        db.execute(
            "DELETE FROM context_entries WHERE org_id = ? AND id = ?",
            &[org_id.into(), id.into()],
        )
        .await
        .map_err(failed)?;
        return Ok(());
    };
    let replaced_by = match theirs.get("replaced_by").and_then(Value::as_str) {
        Some(remote) => local_id(db, org_id, remote).await?,
        None => None,
    };
    db.execute(
        "UPDATE context_entries SET project = ?, kind = ?, state = ?, title = ?, body = ?, \
         replaced_by = COALESCE(?, replaced_by), remote_rev = ?, theirs = NULL, \
         sync_error = NULL, version = version + 1, synced_version = version + 1, \
         updated_at_ms = ? WHERE org_id = ? AND id = ?",
        &[
            words.project.into(),
            words.kind.into(),
            words.state.into(),
            words.title.into(),
            words.body.into(),
            Param::opt(replaced_by.as_deref()),
            theirs["rev"].as_i64().unwrap_or_default().into(),
            words.updated_at_ms.unwrap_or(now_ms).into(),
            org_id.into(),
            id.into(),
        ],
    )
    .await
    .map_err(failed)?;
    Ok(())
}

fn code(answer: &Value) -> &str {
    answer
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// knowledge-ops's word for a local state.
fn active(state: &str) -> &str {
    if state == "kept" { "active" } else { state }
}

/// A random (version 4) UUID.
fn uuid() -> Result<String, ApiError> {
    let id = new_id("u")?;
    let mut hex: Vec<u8> = id.trim_start_matches("u_").bytes().collect();
    hex[12] = b'4';
    hex[16] = match hex[16] {
        b'0'..=b'3' => b'8',
        b'4'..=b'7' => b'9',
        b'8'..=b'9' | b'a'..=b'b' => b'a',
        _ => b'b',
    };
    let hex = String::from_utf8_lossy(&hex);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}
