//! M6-001c: the GitHub accounts a person has connected, and what their own GitHub access reaches.
//!
//! A person connects GitHub accounts through the GitHub sign-in's link (`auth::github`, with
//! `select_account` for GitHub's account picker) or by signing in with GitHub; each is a row of
//! `github_accounts` (migration 0047), several per person. The row keeps the GitHub App's user
//! access token (8 hours) and refresh token (6 months), each sealed with the hub's master key
//! ([`seal_grant`], the associated data naming the person, the account and which token). A token
//! is opened only here, on the A2A Worker, to call GitHub as that person:
//!
//! - `GET /v1/github/accounts` ([`list_accounts`]): the caller's accounts, `connected` when a
//!   usable token is stored, and the app's install address;
//! - `DELETE /v1/github/accounts/{id}` ([`delete_account`]): revokes the token at GitHub and drops
//!   the row (GitHub sign-in by `users.github_id` is unchanged);
//! - `GET /v1/github/repos` ([`list_repos`]): every repo the caller's accounts reach through the
//!   app's installations (`GET /user/installations`, then each installation's repositories), one
//!   entry per repo, with the account that reaches it and whether it can push;
//! - `GET /v1/github/branches?repo=owner/name` ([`branches`]);
//! - at workspace creation with `github: "github_app"`, [`LinkedAccess`] checks that one of the
//!   creator's own accounts can push to each repo (`workspaces::create`), so a person can only put
//!   repos their own GitHub access reaches into a workspace, whatever the app's installations
//!   cover.
//!
//! A token within [`REFRESH_MARGIN_MS`] of its expiry is refreshed first (GitHub rotates the
//! pair; both are sealed again). A token that does not open (the master key changed), a refused
//! refresh or a `401` leaves the row with no token: the account shows as needing a reconnect.
//! Tokens never reach a log, an audit row or an answer.
//!
//! Platform neutral: GitHub is behind [`AccountsHttp`], so all of it runs in the native tests
//! against a fake GitHub. The Worker glue is `accounts_routes` (wasm32 only).

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::github::{Grant, parse_grant, parse_user, pct_encode};
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::github::app::GithubResponse;
use crate::secrets::envelope::{self, Keyring, Sealed};
use crate::threads::ApiError;
use crate::workspaces::repos::{valid_owner, valid_repo_name};

/// A token this close to its expiry is refreshed before it is used.
pub const REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;
/// Pages read per list (100 entries each).
pub const MAX_PAGES: u32 = 10;
const PER_PAGE: usize = 100;
/// The A2A Worker's var naming the app's slug (`github.com/apps/<slug>`), read before `GET /app`.
pub const SLUG_VAR: &str = "GITHUB_APP_SLUG";

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("github accounts: {error}"))
}

pub(super) fn upstream(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "upstream_error", message)
}

// ---- the OAuth client and GitHub --------------------------------------------------------------

/// The GitHub App's OAuth client (Client ID and a client secret), for refreshes and revokes.
/// `Debug` hides the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct OauthClient {
    pub id: String,
    secret: String,
}

impl fmt::Debug for OauthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OauthClient")
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

impl OauthClient {
    /// The client, or `None` when either is missing or empty.
    pub fn new(id: Option<&str>, secret: Option<&str>) -> Option<Self> {
        fn present(v: Option<&str>) -> Option<String> {
            v.map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        }
        Some(Self {
            id: present(id)?,
            secret: present(secret)?,
        })
    }

    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// `Basic base64(client_id:client_secret)`, as GitHub's token revocation takes.
    pub fn basic_auth(&self) -> String {
        format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{}", self.id, self.secret))
        )
    }
}

/// One call to GitHub as a person. `Debug` hides every token and the client secret.
#[derive(Clone, Copy)]
pub enum Call<'a> {
    /// `GET https://api.github.com{path}` with the person's access token.
    Get { path: &'a str, token: &'a str },
    /// `{method} https://api.github.com{path}` with the person's access token and a JSON body
    /// (`pulls`, APP-005).
    Change {
        method: &'static str,
        path: &'a str,
        token: &'a str,
        body: &'a Value,
    },
    /// `POST https://github.com/login/oauth/access_token` (form [`Call::refresh_form`],
    /// `Accept: application/json`).
    Refresh {
        client: &'a OauthClient,
        refresh_token: &'a str,
    },
    /// `DELETE https://api.github.com/applications/{client_id}/token`, basic auth with the client,
    /// JSON body `{access_token}`.
    Revoke {
        client: &'a OauthClient,
        access_token: &'a str,
    },
}

impl fmt::Debug for Call<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Get { path, .. } => f.debug_struct("Get").field("path", path).finish(),
            Self::Change { method, path, .. } => f
                .debug_struct("Change")
                .field("method", method)
                .field("path", path)
                .finish(),
            Self::Refresh { client, .. } => {
                f.debug_struct("Refresh").field("client", client).finish()
            }
            Self::Revoke { client, .. } => {
                f.debug_struct("Revoke").field("client", client).finish()
            }
        }
    }
}

impl Call<'_> {
    /// The form body of a [`Call::Refresh`] (empty for the others).
    pub fn refresh_form(&self) -> String {
        match self {
            Self::Refresh {
                client,
                refresh_token,
            } => format!(
                "client_id={}&client_secret={}&grant_type=refresh_token&refresh_token={}",
                pct_encode(&client.id),
                pct_encode(client.secret()),
                pct_encode(refresh_token),
            ),
            _ => String::new(),
        }
    }
}

/// GitHub as the accounts use it. `Err` is a network failure.
pub trait AccountsHttp {
    fn send(&self, call: Call<'_>) -> impl Future<Output = Result<GithubResponse, String>>;
}

// ---- sealing ----------------------------------------------------------------------------------

/// Which of an account's two tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Access,
    Refresh,
}

impl Which {
    fn name(self) -> &'static str {
        match self {
            Self::Access => "access",
            Self::Refresh => "refresh",
        }
    }
}

/// The associated data of a token: the person, the account and which token, so a sealed token
/// opens only on its own row and place.
pub fn token_aad(user_id: &str, github_id: i64, which: Which) -> Vec<u8> {
    format!(
        "sm-github-account/v1\0{user_id}\0{github_id}\0{}",
        which.name()
    )
    .into_bytes()
}

fn seal_one(
    keys: &Keyring,
    user_id: &str,
    github_id: i64,
    which: Which,
    token: &str,
) -> Option<String> {
    let sealed = envelope::seal(
        keys,
        &token_aad(user_id, github_id, which),
        token.as_bytes(),
    )
    .ok()?;
    Some(
        json!({
            "key_id": sealed.key_id,
            "wrapped_key": sealed.wrapped_key,
            "ciphertext": sealed.ciphertext,
        })
        .to_string(),
    )
}

/// Opens a token sealed by [`seal_grant`]; `None` when it does not open (another key, another
/// row, damaged).
pub fn open_token(
    keys: &Keyring,
    user_id: &str,
    github_id: i64,
    which: Which,
    stored: &str,
) -> Option<String> {
    let value: Value = serde_json::from_str(stored).ok()?;
    let field = |k: &str| value.get(k).and_then(Value::as_str).map(str::to_owned);
    let sealed = Sealed {
        key_id: field("key_id")?,
        wrapped_key: field("wrapped_key")?,
        ciphertext: field("ciphertext")?,
    };
    let bytes = envelope::open(keys, &token_aad(user_id, github_id, which), &sealed).ok()?;
    String::from_utf8(bytes).ok()
}

/// A grant as stored: each token sealed (or `None`), with its expiry. `Debug` shows only which
/// are there.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SealedGrant {
    pub access: Option<String>,
    pub access_expires_ms: Option<i64>,
    pub refresh: Option<String>,
    pub refresh_expires_ms: Option<i64>,
}

impl fmt::Debug for SealedGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedGrant")
            .field("access", &self.access.as_ref().map(|_| "<sealed>"))
            .field("access_expires_ms", &self.access_expires_ms)
            .field("refresh", &self.refresh.as_ref().map(|_| "<sealed>"))
            .field("refresh_expires_ms", &self.refresh_expires_ms)
            .finish()
    }
}

/// Seals a grant for `user_id`'s account `github_id`. With no master key (or no randomness)
/// nothing is sealed: the account is then connected with no token.
pub fn seal_grant(
    keys: Option<&Keyring>,
    user_id: &str,
    github_id: i64,
    grant: &Grant,
) -> SealedGrant {
    let Some(keys) = keys else {
        return SealedGrant::default();
    };
    let Some(access) = seal_one(keys, user_id, github_id, Which::Access, &grant.access) else {
        return SealedGrant::default();
    };
    let refresh = grant
        .refresh
        .as_deref()
        .and_then(|r| seal_one(keys, user_id, github_id, Which::Refresh, r));
    SealedGrant {
        access: Some(access),
        access_expires_ms: grant.access_expires_ms,
        refresh_expires_ms: refresh.as_ref().and(grant.refresh_expires_ms),
        refresh,
    }
}

fn opt_int(row: &Row, column: &str) -> Result<Option<i64>, DbError> {
    match row.get(column) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => int(row, column).map(Some),
    }
}

/// Reads a [`SealedGrant`] from a row's `access_sealed`, `access_expires_ms`, `refresh_sealed`
/// and `refresh_expires_ms`.
pub fn sealed_of(row: &Row) -> Result<SealedGrant, DbError> {
    Ok(SealedGrant {
        access: opt_text(row, "access_sealed")?,
        access_expires_ms: opt_int(row, "access_expires_ms")?,
        refresh: opt_text(row, "refresh_sealed")?,
        refresh_expires_ms: opt_int(row, "refresh_expires_ms")?,
    })
}

// ---- the rows ---------------------------------------------------------------------------------

/// What [`upsert`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upserted {
    /// A new row, with this id.
    Added(String),
    /// The person's row for that account, its login and (when given) tokens renewed.
    Updated(String),
    /// Another person has that account: nothing changed.
    HeldByOther,
}

/// Who holds the GitHub account `github_id` in `github_accounts`, if anyone.
pub async fn holder(db: &impl Db, github_id: i64) -> Result<Option<String>, ApiError> {
    let rows = db
        .query(
            "SELECT user_id FROM github_accounts WHERE github_id = ?",
            &[github_id.into()],
        )
        .await
        .map_err(db_failure)?;
    rows.first()
        .map(|row| text(row, "user_id"))
        .transpose()
        .map_err(db_failure)
}

/// Adds `user_id`'s account `github_id`, or renews its login and (when `sealed` holds a token)
/// its tokens. Another person's account is left alone ([`Upserted::HeldByOther`]).
pub async fn upsert(
    db: &impl Db,
    user_id: &str,
    org_id: Option<&str>,
    github_id: i64,
    login: &str,
    sealed: &SealedGrant,
    now_ms: i64,
) -> Result<Upserted, ApiError> {
    let opt = |v: Option<i64>| v.map_or(Param::Null, Param::Int);
    let rows = db
        .query(
            "SELECT id, user_id FROM github_accounts WHERE github_id = ?",
            &[github_id.into()],
        )
        .await
        .map_err(db_failure)?;
    if let Some(row) = rows.first() {
        if text(row, "user_id").map_err(db_failure)? != user_id {
            return Ok(Upserted::HeldByOther);
        }
        let id = text(row, "id").map_err(db_failure)?;
        if sealed.access.is_some() {
            db.execute(
                "UPDATE github_accounts SET login = ?, access_sealed = ?, access_expires_ms = ?, \
                 refresh_sealed = ?, refresh_expires_ms = ?, updated_at_ms = ? WHERE id = ?",
                &[
                    login.into(),
                    Param::opt(sealed.access.clone()),
                    opt(sealed.access_expires_ms),
                    Param::opt(sealed.refresh.clone()),
                    opt(sealed.refresh_expires_ms),
                    now_ms.into(),
                    id.as_str().into(),
                ],
            )
            .await
        } else {
            db.execute(
                "UPDATE github_accounts SET login = ?, updated_at_ms = ? WHERE id = ?",
                &[login.into(), now_ms.into(), id.as_str().into()],
            )
            .await
        }
        .map_err(db_failure)?;
        return Ok(Upserted::Updated(id));
    }
    let id = new_id("gha")?;
    db.execute(
        "INSERT INTO github_accounts (id, user_id, org_id, github_id, login, access_sealed, \
         access_expires_ms, refresh_sealed, refresh_expires_ms, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            id.as_str().into(),
            user_id.into(),
            Param::opt(org_id),
            github_id.into(),
            login.into(),
            Param::opt(sealed.access.clone()),
            opt(sealed.access_expires_ms),
            Param::opt(sealed.refresh.clone()),
            opt(sealed.refresh_expires_ms),
            now_ms.into(),
            now_ms.into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    Ok(Upserted::Added(id))
}

/// One connected account as stored. `Debug` hides the tokens.
#[derive(Clone)]
pub struct Account {
    pub id: String,
    pub user_id: String,
    pub github_id: i64,
    pub login: String,
    pub sealed: SealedGrant,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("id", &self.id)
            .field("github_id", &self.github_id)
            .field("login", &self.login)
            .field("sealed", &self.sealed)
            .finish_non_exhaustive()
    }
}

fn account_of(row: &Row) -> Result<Account, DbError> {
    Ok(Account {
        id: text(row, "id")?,
        user_id: text(row, "user_id")?,
        github_id: int(row, "github_id")?,
        login: text(row, "login")?,
        sealed: sealed_of(row)?,
    })
}

const ACCOUNT_COLUMNS: &str = "id, user_id, github_id, login, access_sealed, access_expires_ms, \
                               refresh_sealed, refresh_expires_ms";

/// The person's accounts, oldest first.
pub async fn accounts_of(db: &impl Db, user_id: &str) -> Result<Vec<Account>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {ACCOUNT_COLUMNS} FROM github_accounts WHERE user_id = ? \
                 ORDER BY created_at_ms, rowid"
            ),
            &[user_id.into()],
        )
        .await
        .map_err(db_failure)?;
    rows.iter()
        .map(account_of)
        .collect::<Result<_, _>>()
        .map_err(db_failure)
}

/// Clears an account's tokens: it then needs a reconnect.
async fn forget_tokens(db: &impl Db, account: &Account, now_ms: i64) -> Result<(), ApiError> {
    db.execute(
        "UPDATE github_accounts SET access_sealed = NULL, access_expires_ms = NULL, \
         refresh_sealed = NULL, refresh_expires_ms = NULL, updated_at_ms = ? WHERE id = ?",
        &[now_ms.into(), account.id.as_str().into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}

/// Clears an account's tokens after GitHub refused its refresh token, but only while the row still
/// holds the refresh token that was refused. `false` when another request renewed the pair first.
async fn forget_unless_renewed(
    db: &impl Db,
    account: &Account,
    now_ms: i64,
) -> Result<bool, ApiError> {
    let changed = db
        .execute(
            "UPDATE github_accounts SET access_sealed = NULL, access_expires_ms = NULL, \
             refresh_sealed = NULL, refresh_expires_ms = NULL, updated_at_ms = ? \
             WHERE id = ? AND refresh_sealed IS ?",
            &[
                now_ms.into(),
                account.id.as_str().into(),
                Param::opt(account.sealed.refresh.clone()),
            ],
        )
        .await
        .map_err(db_failure)?;
    Ok(changed > 0)
}

/// Whether `account` has a token the hub can use at `now_ms` without calling GitHub: one that
/// opens and has not expired, or a refresh token that has not.
fn connected(keys: Option<&Keyring>, account: &Account, now_ms: i64) -> bool {
    let Some(keys) = keys else {
        return false;
    };
    let opens = |which: Which, stored: &Option<String>| {
        stored
            .as_deref()
            .and_then(|s| open_token(keys, &account.user_id, account.github_id, which, s))
            .is_some()
    };
    if !opens(Which::Access, &account.sealed.access) {
        return false;
    }
    let live = |expires: Option<i64>| expires.is_none_or(|e| e > now_ms);
    live(account.sealed.access_expires_ms)
        || (live(account.sealed.refresh_expires_ms)
            && opens(Which::Refresh, &account.sealed.refresh))
}

/// What a person's GitHub access needs: the database, the master keys, the app's OAuth client
/// (for refreshes and revokes; `None` when the Worker has none) and GitHub.
pub struct Linked<'a, D, H> {
    pub db: &'a D,
    pub keys: Option<&'a Keyring>,
    pub client: Option<&'a OauthClient>,
    pub http: &'a H,
}

impl<D, H> fmt::Debug for Linked<'_, D, H> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Linked")
            .field("keys", &self.keys.map(|_| "<set>"))
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

/// A token for one account, or why there is none.
enum Token {
    Usable(String),
    /// No usable token: the account needs a reconnect.
    Gone,
    /// GitHub could not be reached for a refresh the token needed.
    Unreachable,
}

impl<D: Db, H: AccountsHttp> Linked<'_, D, H> {
    /// A usable access token for `account` at `now_ms`, refreshed first when it is within
    /// [`REFRESH_MARGIN_MS`] of its expiry.
    async fn token(&self, account: &Account, now_ms: i64) -> Result<Token, ApiError> {
        let Some(keys) = self.keys else {
            return Ok(Token::Gone);
        };
        let open = |which: Which, stored: &Option<String>| {
            stored
                .as_deref()
                .and_then(|s| open_token(keys, &account.user_id, account.github_id, which, s))
        };
        let Some(access) = open(Which::Access, &account.sealed.access) else {
            return Ok(Token::Gone);
        };
        let Some(expires) = account.sealed.access_expires_ms else {
            return Ok(Token::Usable(access));
        };
        if expires - now_ms > REFRESH_MARGIN_MS {
            return Ok(Token::Usable(access));
        }
        let still = || {
            if expires > now_ms {
                Token::Usable(access.clone())
            } else {
                Token::Gone
            }
        };
        let refresh = open(Which::Refresh, &account.sealed.refresh)
            .filter(|_| account.sealed.refresh_expires_ms.is_none_or(|e| e > now_ms));
        let (Some(refresh), Some(client)) = (refresh.as_deref(), self.client) else {
            // An expired token with no refresh token left is gone for good.
            if expires <= now_ms && refresh.is_none() {
                forget_tokens(self.db, account, now_ms).await?;
            }
            return Ok(still());
        };
        let answer = self
            .http
            .send(Call::Refresh {
                client,
                refresh_token: refresh,
            })
            .await;
        let Ok(answer) = answer else {
            return Ok(if expires > now_ms {
                Token::Usable(access.clone())
            } else {
                Token::Unreachable
            });
        };
        let Ok(grant) = parse_grant(&answer, now_ms) else {
            // GitHub refused the refresh token (revoked, used, expired): reconnect. Unless another
            // request refreshed it meanwhile (GitHub rotates the pair, so the older refresh token
            // is refused): then the row holds that request's new pair, which this one uses.
            if answer.status < 500 {
                if forget_unless_renewed(self.db, account, now_ms).await? {
                    return Ok(Token::Gone);
                }
                let renewed = accounts_of(self.db, &account.user_id)
                    .await?
                    .into_iter()
                    .find(|a| a.id == account.id)
                    .and_then(|a| {
                        let fresh = a.sealed.access_expires_ms.is_none_or(|e| e > now_ms);
                        let stored = a.sealed.access.as_deref()?;
                        open_token(keys, &a.user_id, a.github_id, Which::Access, stored)
                            .filter(|_| fresh)
                    });
                return Ok(renewed.map_or(Token::Gone, Token::Usable));
            }
            return Ok(still());
        };
        let sealed = seal_grant(Some(keys), &account.user_id, account.github_id, &grant);
        if sealed.access.is_some() {
            db_update_tokens(self.db, account, &sealed, now_ms).await?;
        }
        Ok(Token::Usable(grant.access.clone()))
    }

    /// `GET path` as `account`, with a fresh token; `None` when the account has none (it then
    /// needs a reconnect). A `401` forgets the tokens.
    pub(super) async fn get(
        &self,
        account: &Account,
        path: &str,
        now_ms: i64,
    ) -> Result<Option<GithubResponse>, ApiError> {
        self.call(account, ("GET", path, &Value::Null), now_ms)
            .await
    }

    /// [`Linked::get`], for any method: `(method, path, JSON body)`.
    pub(super) async fn call(
        &self,
        account: &Account,
        (method, path, body): (&'static str, &str, &Value),
        now_ms: i64,
    ) -> Result<Option<GithubResponse>, ApiError> {
        let token = match self.token(account, now_ms).await? {
            Token::Usable(token) => token,
            Token::Gone => return Ok(None),
            Token::Unreachable => return Err(upstream("GitHub could not be reached")),
        };
        let answer = self
            .http
            .send(if method == "GET" {
                Call::Get {
                    path,
                    token: &token,
                }
            } else {
                Call::Change {
                    method,
                    path,
                    token: &token,
                    body,
                }
            })
            .await
            .map_err(|_| upstream("GitHub could not be reached"))?;
        if answer.status == 401 {
            forget_tokens(self.db, account, now_ms).await?;
            return Ok(None);
        }
        Ok(Some(answer))
    }
}

async fn db_update_tokens(
    db: &impl Db,
    account: &Account,
    sealed: &SealedGrant,
    now_ms: i64,
) -> Result<(), ApiError> {
    let opt = |v: Option<i64>| v.map_or(Param::Null, Param::Int);
    db.execute(
        "UPDATE github_accounts SET access_sealed = ?, access_expires_ms = ?, refresh_sealed = ?, \
         refresh_expires_ms = ?, updated_at_ms = ? WHERE id = ?",
        &[
            Param::opt(sealed.access.clone()),
            opt(sealed.access_expires_ms),
            Param::opt(sealed.refresh.clone()),
            opt(sealed.refresh_expires_ms),
            now_ms.into(),
            account.id.as_str().into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}

// ---- addresses --------------------------------------------------------------------------------

/// Whether `slug` is a GitHub App slug: 1-100 of `[a-z0-9-]`.
pub fn valid_slug(slug: &str) -> bool {
    (1..=100).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Where a person installs the app on another account or org.
pub fn install_url(slug: &str) -> Option<String> {
    valid_slug(slug).then(|| format!("https://github.com/apps/{slug}/installations/select_target"))
}

/// Where the app's installation `id` on `owner` is changed (which repos it covers).
pub fn manage_url(owner: &str, owner_type: &str, id: u64) -> Option<String> {
    if !valid_owner(owner) {
        return None;
    }
    Some(if owner_type == "Organization" {
        format!("https://github.com/organizations/{owner}/settings/installations/{id}")
    } else {
        format!("https://github.com/settings/installations/{id}")
    })
}

// ---- the routes -------------------------------------------------------------------------------

fn account_json(account: &Account, connected: bool) -> Value {
    json!({ "id": account.id, "login": account.login, "connected": connected })
}

/// `GET /v1/github/accounts` (any member's session): `{accounts: [{id, login, connected}],
/// install_url}`. `connected` is false where no usable token is stored (reconnect).
pub async fn list_accounts(
    db: &impl Db,
    keys: Option<&Keyring>,
    caller: &Principal,
    install_url: Option<&str>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let accounts = accounts_of(db, &caller.user_id).await?;
    let list: Vec<Value> = accounts
        .iter()
        .map(|a| account_json(a, connected(keys, a, now_ms)))
        .collect();
    Ok(json!({
        "accounts": list,
        "install_url": install_url,
        "master_key": keys.is_some(),
    }))
}

/// `GET /v1/github/users/{login}` (admin): `{id, login, name}` of the account GitHub has by that
/// login now, for an invite: the inviter sees whom they are about to let in, and the invite keeps
/// the id. Asked as the caller's own connected account; `404` when GitHub has no such person,
/// `409 no_account` when the caller has no account to ask with.
pub async fn person<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    login: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Admin)?;
    if !crate::members::is_valid_login(login) {
        return Err(ApiError::invalid_request("that is not a GitHub login"));
    }
    for account in accounts_of(linked.db, &caller.user_id).await? {
        let path = format!("/users/{login}");
        let Some(answer) = linked.get(&account, &path, now_ms).await? else {
            continue;
        };
        return match answer.status {
            200 if answer.body["type"] == "User" => {
                let user = parse_user(&answer)?;
                Ok(json!({ "id": user.id, "login": user.login, "name": user.name }))
            }
            200 | 404 => Err(ApiError::not_found("GitHub has no person by that login")),
            _ => Err(upstream("GitHub did not answer")),
        };
    }
    Err(ApiError::new(
        409,
        "no_account",
        "connect your GitHub account in Settings to look people up",
    ))
}

/// `DELETE /v1/github/accounts/{id}` (the person's own rows only): revokes the token at GitHub
/// (a failure there is ignored) and drops the row. Audited.
pub async fn delete_account<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    account_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let rows = linked
        .db
        .query(
            &format!("SELECT {ACCOUNT_COLUMNS} FROM github_accounts WHERE id = ? AND user_id = ?"),
            &[account_id.into(), caller.user_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(account) = rows
        .first()
        .map(account_of)
        .transpose()
        .map_err(db_failure)?
    else {
        return Err(ApiError::not_found("no such GitHub account of yours"));
    };
    if let (Some(keys), Some(client), Some(stored)) =
        (linked.keys, linked.client, account.sealed.access.as_deref())
        && let Some(access) = open_token(
            keys,
            &account.user_id,
            account.github_id,
            Which::Access,
            stored,
        )
    {
        let _ = linked
            .http
            .send(Call::Revoke {
                client,
                access_token: &access,
            })
            .await;
    }
    linked
        .db
        .execute(
            "DELETE FROM github_accounts WHERE id = ? AND user_id = ?",
            &[account.id.as_str().into(), caller.user_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    audit::record(
        linked.db,
        &Event::by(
            caller,
            "github.account.remove",
            "github_account",
            &account.id,
            request_id,
            json!({ "github_login": account.login }),
        ),
    )
    .await?;
    Ok(json!({ "removed": true, "id": account.id }))
}

/// The list under `key` in an answer, or the answer itself when `key` is empty.
fn list_of<'v>(body: &'v Value, key: &str) -> &'v [Value] {
    let list = if key.is_empty() {
        Some(body)
    } else {
        body.get(key)
    };
    list.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// One installation the person's accounts can see.
#[derive(Debug, Clone)]
struct Installation {
    id: u64,
    owner: String,
    owner_type: String,
    selection: String,
    /// Whether the app may make a repo there (`new_repo`).
    can_create: bool,
}

fn installation_of(entry: &Value) -> Option<Installation> {
    let id = entry.get("id")?.as_u64()?;
    let account = entry.get("account")?;
    let owner = account.get("login")?.as_str()?.to_owned();
    if !valid_owner(&owner) {
        return None;
    }
    Some(Installation {
        id,
        owner,
        owner_type: account
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("User")
            .to_owned(),
        selection: entry
            .get("repository_selection")
            .and_then(Value::as_str)
            .unwrap_or("selected")
            .to_owned(),
        // An app makes repos in organizations alone.
        can_create: account.get("type").and_then(Value::as_str) == Some("Organization")
            && entry.pointer("/permissions/repository_creation") == Some(&json!("write")),
    })
}

/// A repo from an installation's list: `(owner, name, private, default_branch, push)`.
fn repo_of(entry: &Value) -> Option<(String, String, bool, Option<String>, bool)> {
    let full = entry.get("full_name")?.as_str()?;
    let (owner, name) = full.split_once('/')?;
    if !valid_owner(owner) || !valid_repo_name(name) {
        return None;
    }
    Some((
        owner.to_owned(),
        name.to_owned(),
        entry
            .get("private")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        entry
            .get("default_branch")
            .and_then(Value::as_str)
            .map(str::to_owned),
        entry
            .pointer("/permissions/push")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    ))
}

/// Reads every page of a list (`key` in each answer) as `account`, up to [`MAX_PAGES`]. `Ok(None)`
/// when the account has no usable token; `Err` with GitHub's status otherwise.
async fn pages<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    account: &Account,
    path: &str,
    key: &str,
    now_ms: i64,
) -> Result<Option<(Vec<Value>, bool)>, ApiError> {
    let mut out = Vec::new();
    for page in 1..=MAX_PAGES {
        let joiner = if path.contains('?') { '&' } else { '?' };
        let url = format!("{path}{joiner}per_page={PER_PAGE}&page={page}");
        let Some(answer) = linked.get(account, &url, now_ms).await? else {
            return Ok(None);
        };
        if answer.status != 200 {
            return Err(upstream(format!(
                "GitHub answered {} for {}",
                answer.status,
                path.split('?').next().unwrap_or(path)
            )));
        }
        let entries = list_of(&answer.body, key);
        let full = entries.len() >= PER_PAGE;
        out.extend(entries.iter().cloned());
        if !full {
            return Ok(Some((out, false)));
        }
    }
    Ok(Some((out, true)))
}

/// `GET /v1/github/repos` (any member's session): every repo the caller's connected accounts
/// reach through the app, `{accounts, installations: [{id, account_login, owner, owner_type,
/// repository_selection, manage_url}], repos: [{repo, owner, name, account_login, private,
/// default_branch, push}], install_url, truncated}`. A repo two accounts reach is listed once,
/// with an account that can push to it where one can.
pub async fn list_repos<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    install_url: Option<&str>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let accounts = accounts_of(linked.db, &caller.user_id).await?;
    let mut account_list = Vec::new();
    let mut installations: Vec<(Installation, String)> = Vec::new();
    // (lowercase full name) -> the entry.
    let mut repos: Vec<(String, Value)> = Vec::new();
    let mut truncated = false;
    for account in &accounts {
        let mut problem: Option<String> = None;
        let mut gone = false;
        match pages(
            linked,
            account,
            "/user/installations",
            "installations",
            now_ms,
        )
        .await
        {
            Ok(None) => gone = true,
            Err(error) => problem = Some(error.message),
            Ok(Some((found, cut))) => {
                truncated |= cut;
                let mine: Vec<Installation> = found.iter().filter_map(installation_of).collect();
                for installation in &mine {
                    if !installations.iter().any(|(i, _)| i.id == installation.id) {
                        installations.push((installation.clone(), account.login.clone()));
                    }
                }
                for installation in &mine {
                    let path = format!("/user/installations/{}/repositories", installation.id);
                    match pages(linked, account, &path, "repositories", now_ms).await {
                        Ok(None) => {
                            gone = true;
                            break;
                        }
                        Err(error) => {
                            problem.get_or_insert(error.message);
                        }
                        Ok(Some((found, cut))) => {
                            truncated |= cut;
                            for (owner, name, private, default_branch, push) in
                                found.iter().filter_map(repo_of)
                            {
                                let repo = format!("{owner}/{name}");
                                let key = repo.to_ascii_lowercase();
                                let entry = json!({
                                    "repo": repo,
                                    "owner": owner,
                                    "name": name,
                                    "account_login": account.login,
                                    "installation_id": installation.id,
                                    "private": private,
                                    "default_branch": default_branch,
                                    "push": push,
                                });
                                match repos.iter_mut().find(|(k, _)| *k == key) {
                                    Some((_, held)) => {
                                        if push && held["push"] != json!(true) {
                                            *held = entry;
                                        }
                                    }
                                    None => repos.push((key, entry)),
                                }
                            }
                        }
                    }
                }
            }
        }
        let connected = !gone && connected(linked.keys, account, now_ms);
        let mut entry = account_json(account, connected);
        if let Some(problem) = problem {
            entry["problem"] = json!(problem);
        }
        account_list.push(entry);
    }
    repos.sort_by(|(a, _), (b, _)| a.cmp(b));
    let installations: Vec<Value> = installations
        .iter()
        .map(|(i, login)| {
            json!({
                "id": i.id,
                "account_login": login,
                "owner": i.owner,
                "owner_type": i.owner_type,
                "repository_selection": i.selection,
                "can_create": i.can_create,
                "manage_url": manage_url(&i.owner, &i.owner_type, i.id),
            })
        })
        .collect();
    Ok(json!({
        "accounts": account_list,
        "installations": installations,
        "repos": repos.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "install_url": install_url,
        "master_key": linked.keys.is_some(),
        "truncated": truncated,
    }))
}

/// The app's installation on the organization `owner`, when one of `user_id`'s own accounts sees it and the
/// app may make repos there.
pub(super) async fn makes_repos_in<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    user_id: &str,
    owner: &str,
    now_ms: i64,
) -> Result<Option<u64>, ApiError> {
    let mut problem = None;
    for account in accounts_of(linked.db, user_id).await? {
        let path = "/user/installations";
        match pages(linked, &account, path, "installations", now_ms).await {
            Ok(found) => {
                let found = found.map(|(all, _)| all).unwrap_or_default();
                let mut all = found.iter().filter_map(installation_of);
                let it = all.find(|i| i.can_create && i.owner.eq_ignore_ascii_case(owner));
                if let Some(it) = it {
                    return Ok(Some(it.id));
                }
            }
            Err(error) => problem = Some(error),
        }
    }
    problem.map_or(Ok(None), Err)
}

/// Splits `owner/name`, both valid GitHub names; `None` otherwise.
pub fn split_repo(repo: &str) -> Option<(&str, &str)> {
    let (owner, name) = repo.split_once('/')?;
    (valid_owner(owner) && valid_repo_name(name)).then_some((owner, name))
}

/// `GET /v1/github/branches?repo=owner/name` (any member's session): `{repo, account_login,
/// default_branch, branches: [names], truncated}`, read with the first of the caller's accounts
/// that reaches the repo. `404` when none does.
pub async fn branches<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    caller: &Principal,
    repo: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let Some((owner, name)) = split_repo(repo) else {
        return Err(ApiError::invalid_request("repo must be owner/name"));
    };
    let mut unreachable = None;
    for account in accounts_of(linked.db, &caller.user_id).await? {
        let found = match linked
            .get(&account, &format!("/repos/{owner}/{name}"), now_ms)
            .await
        {
            Ok(Some(answer)) if answer.status == 200 => answer,
            Ok(_) => continue,
            Err(error) => {
                unreachable = Some(error);
                continue;
            }
        };
        let default_branch = found
            .body
            .get("default_branch")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let path = format!("/repos/{owner}/{name}/branches");
        let Some((list, truncated)) = pages(linked, &account, &path, "", now_ms).await? else {
            continue;
        };
        let names: Vec<&str> = list
            .iter()
            .filter_map(|b| b.get("name").and_then(Value::as_str))
            .collect();
        return Ok(json!({
            "repo": format!("{owner}/{name}"),
            "account_login": account.login,
            "default_branch": default_branch,
            "branches": names,
            "truncated": truncated,
        }));
    }
    Err(unreachable.unwrap_or_else(|| {
        ApiError::not_found(format!(
            "none of your connected GitHub accounts reaches {owner}/{name} through the Laelaps \
             GitHub App"
        ))
    }))
}

/// Whether one of `user_id`'s own connected accounts can push to `repo` (`owner/name`): `GET
/// /repos/{owner}/{repo}` answers `200` with `permissions.push`. With a user token, GitHub
/// answers only for repos both the person and the app can reach.
pub async fn can_push<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    user_id: &str,
    repo: &str,
    now_ms: i64,
) -> Result<bool, ApiError> {
    Ok(push_check(linked, user_id, repo, now_ms).await?.is_some())
}

/// [`can_push`], with what the same answer says of the repo (M4-014a): `None` when no account can
/// push, else whether the repo is private (`None` inside when GitHub did not say).
pub async fn push_check<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    user_id: &str,
    repo: &str,
    now_ms: i64,
) -> Result<Option<Option<bool>>, ApiError> {
    let Some((owner, name)) = split_repo(repo) else {
        return Ok(None);
    };
    let mut unreachable = None;
    for account in accounts_of(linked.db, user_id).await? {
        match linked
            .get(&account, &format!("/repos/{owner}/{name}"), now_ms)
            .await
        {
            Ok(Some(answer))
                if answer.status == 200
                    && answer.body.pointer("/permissions/push") == Some(&json!(true)) =>
            {
                return Ok(Some(answer.body.get("private").and_then(Value::as_bool)));
            }
            Ok(_) => {}
            Err(error) => unreachable = Some(error),
        }
    }
    match unreachable {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

// ---- the check at workspace creation ----------------------------------------------------------

/// What workspace creation asks before it gives a workspace GitHub App access to a repo: can the
/// creator's own GitHub access push to it? Object safe, so `credentials::Sources` can carry it.
/// Whether one of `user_id`'s connected GitHub accounts is an admin of `repo` (M1A-017e: the CI
/// file switch follows the repository's own admins). An account GitHub can't be reached for is
/// skipped; the error is returned only when no account answered.
pub async fn admin_check<D: Db, H: AccountsHttp>(
    linked: &Linked<'_, D, H>,
    user_id: &str,
    repo: &str,
    now_ms: i64,
) -> Result<bool, ApiError> {
    let Some((owner, name)) = split_repo(repo) else {
        return Ok(false);
    };
    let mut unreachable = None;
    for account in accounts_of(linked.db, user_id).await? {
        match linked
            .get(&account, &format!("/repos/{owner}/{name}"), now_ms)
            .await
        {
            Ok(Some(answer))
                if answer.status == 200
                    && answer.body.pointer("/permissions/admin") == Some(&json!(true)) =>
            {
                return Ok(true);
            }
            Ok(_) => {}
            Err(error) => unreachable = Some(error),
        }
    }
    match unreachable {
        Some(error) => Err(error),
        None => Ok(false),
    }
}

/// What [`RepoAccess::push_check`] answers: see [`push_check`].
pub type PushCheck<'a> = Pin<Box<dyn Future<Output = Result<Option<Option<bool>>, ApiError>> + 'a>>;

pub trait RepoAccess {
    fn can_push<'a>(
        &'a self,
        user_id: &'a str,
        repo: &'a str,
        now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>>;

    /// [`push_check`]: `None` when the creator cannot push, else whether the repo is private
    /// (M4-014a; `None` inside, counted as public, when this cannot tell).
    fn push_check<'a>(&'a self, user_id: &'a str, repo: &'a str, now_ms: i64) -> PushCheck<'a> {
        Box::pin(async move { Ok(self.can_push(user_id, repo, now_ms).await?.then_some(None)) })
    }

    /// [`admin_check`]: whether one of the person's GitHub accounts is an admin of `repo`. None
    /// is, unless an implementation says otherwise.
    fn is_admin<'a>(
        &'a self,
        user_id: &'a str,
        repo: &'a str,
        now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        let _ = (user_id, repo, now_ms);
        Box::pin(std::future::ready(Ok(false)))
    }
}

impl<D: Db, H: AccountsHttp> RepoAccess for Linked<'_, D, H> {
    fn can_push<'a>(
        &'a self,
        user_id: &'a str,
        repo: &'a str,
        now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(can_push(self, user_id, repo, now_ms))
    }

    fn push_check<'a>(&'a self, user_id: &'a str, repo: &'a str, now_ms: i64) -> PushCheck<'a> {
        Box::pin(push_check(self, user_id, repo, now_ms))
    }

    fn is_admin<'a>(
        &'a self,
        user_id: &'a str,
        repo: &'a str,
        now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(admin_check(self, user_id, repo, now_ms))
    }
}

/// The refusal when the creator's accounts cannot push to `repo`.
pub fn refused(repo: &str) -> ApiError {
    ApiError::new(
        403,
        "forbidden",
        format!(
            "none of your connected GitHub accounts can push to {repo}: connect a GitHub account \
             that can push to it (New workspace, Connect GitHub), or install the Laelaps GitHub \
             App on it"
        ),
    )
}
