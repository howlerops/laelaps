//! Sign in with GitHub through the Laelaps GitHub App (M2-003i), beside the email sign-in.
//!
//! The same GitHub App that gives cloud workspaces their repo tokens (`github::app`, M6-001b) has
//! a user sign-in of its own: GitHub's OAuth web flow with the app's Client ID and a client
//! secret. The hub's side is the flow M2-003b had (two PKCE legs, S256 only, RFC 7636), served by
//! the A2A Worker and forwarded by the hub (`a2a::forward`):
//!
//! ```text
//! app --GET /v1/auth/github/authorize?redirect_uri&code_challenge&state--> hub
//! hub --302--> github.com/login/oauth/authorize (the hub's own state + PKCE challenge)
//! GitHub --302--> hub /auth/github/callback?code&state
//! hub: consumes the state, trades the code (client id + secret + the hub's verifier), reads
//!      the GitHub user, decides who that is (below)
//! hub --302--> <hub>/#/auth/github?code=<hub code>&state=<the app's state>
//! app --POST /v1/auth/github/token {code, code_verifier, redirect_uri}--> hub: a session
//! ```
//!
//! Who may sign in (nothing is ever created for anyone else):
//!
//! 1. the member whose `users.github_id` is the GitHub account's numeric id, or who connected that
//!    account (`github_accounts`, M6-001c). Their login is refreshed (a renamed account keeps its
//!    member; whoever held the login before loses it);
//! 2. a member an admin made with this login and no GitHub id yet, while younger than
//!    [`LINK_BY_LOGIN_MAX_AGE_MS`] (an older login may have been renamed and re-registered by
//!    someone else). A member whose stored id differs is never taken by login;
//! 3. somebody an admin invited (`members::accept`, AUTH-010): they and their membership are made
//!    now. Looked for before 2, so that whoever was invited joins the org they were invited to;
//! 4. the owner on first use: when the account's primary email, verified by GitHub (`GET
//!    /user/emails`, the app's "Email addresses: read-only" permission), is the hub's
//!    `SIGNIN_EMAIL`, the account is linked to whoever the email sign-in would sign in
//!    (`email::find_account`: the user with that email, the org and owner the bootstrap claim
//!    makes on an empty hub, or the sole email-less owner), unless that user already has another
//!    GitHub account.
//!
//! A signed-in member can also link their GitHub account (`POST /v1/auth/github/link`, the same
//! legs; `select_account` asks GitHub for its account picker). The callback only notes which
//! account came back; the link is made when the app that started it trades the code with its
//! verifier and its session, so a callback that someone else completes links nothing. A person may
//! link several GitHub accounts (M6-001c, `github::accounts`): each link, and each GitHub sign-in,
//! adds or renews a `github_accounts` row. The GitHub App's user access and refresh tokens from
//! the trade are sealed with the master key at the callback, carried on the hub's code and moved
//! to that row when the app trades the code (and dropped from the code whatever happens then);
//! without a master key the account is linked with no token.
//!
//! Hardening kept from M2-003e: the starts are limited per IP (`devices::limits`), every start
//! purges expired requests and codes, the `state` and the hub's code are random, single use,
//! short lived and stored only as SHA-256, the `redirect_uri` is checked against an allowlist
//! (the hub's own web page, or the Laelaps app's own address) before anything is stored or redirected to, and tokens, codes,
//! verifiers and the client secret never reach a log, an audit row or an answer.
//!
//! This file is platform neutral: GitHub is behind [`SigninHttp`], so the whole flow runs in the
//! native tests against a fake GitHub. The Worker glue is `github_routes` (wasm32 only).

use std::fmt;
use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::email::{self, Account};
use super::service::{BROWSER_SESSION_TTL_SECONDS, discard_member_session, issue_member_session};
use super::token::{ct_eq, hash_token, new_id, new_secret};
use super::{DEV_ORG_ID, Principal};
use crate::audit::{self, Event};
use crate::db::{Db, DbError, Param, Role, int, opt_text, text};
use crate::devices::limits;
use crate::github::accounts::{self, SealedGrant, Upserted};
use crate::github::app::GithubResponse;
use crate::secrets::envelope::Keyring;
use crate::threads::ApiError;

/// The A2A Worker's var or secret holding the GitHub App's Client ID (its settings page).
pub const CLIENT_ID_VAR: &str = "GITHUB_APP_CLIENT_ID";
/// The A2A Worker's secret holding a client secret generated on the app's settings page.
pub const CLIENT_SECRET_VAR: &str = "GITHUB_APP_CLIENT_SECRET";
/// The hub's `SIGNIN_EMAIL`, handed to the A2A Worker by the hub's forward of the sign-in routes
/// (the A2A Worker cannot read the hub's secrets). A client's own copy is always dropped first.
pub const SIGNIN_EMAIL_HEADER: &str = "x-sm-signin-email";
/// The `state` sent to GitHub lives this long.
pub const STATE_TTL_MS: i64 = 10 * 60 * 1000;
/// The hub's code lives this long.
pub const CODE_TTL_MS: i64 = 2 * 60 * 1000;
/// A member made with a login and no GitHub id is linked by that login only while this young.
pub const LINK_BY_LOGIN_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The longest name taken from a GitHub profile.
const MAX_NAME_CHARS: usize = 80;
/// GitHub sends the browser back here; it is also the web page's `redirect_uri`.
pub const CALLBACK_PATH: &str = "/auth/github/callback";
/// The device name of a GitHub sign-in session.
pub const DEVICE_NAME: &str = "web";
const OAUTH_BASE: &str = "https://github.com";
const STATE_PREFIX: &str = "ost";
const CODE_PREFIX: &str = "oac";
/// What a link code carries in `oauth_codes.invite_ids` (a sign-in code carries `@` and how the
/// account was found).
const LINK_MARKER: &str = "@link";

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("github sign-in: {error}"))
}

fn invalid_grant(message: &str) -> ApiError {
    ApiError::new(400, "invalid_grant", message)
}

/// `503 not_configured`: the A2A Worker has no GitHub App client id or secret.
pub fn not_configured() -> ApiError {
    ApiError::new(
        503,
        "not_configured",
        format!(
            "GitHub sign-in is not configured on this hub ({CLIENT_ID_VAR} and \
             {CLIENT_SECRET_VAR} on the A2A Worker; see docs/ops/github-app.md)"
        ),
    )
}

// ---- configuration ----------------------------------------------------------------------------

/// What the flow needs, read from the A2A Worker's env by the routes. `Debug` hides the secret.
#[derive(Clone)]
pub struct GithubConfig {
    pub client_id: String,
    client_secret: String,
    /// The hub's public origin (`https://host`, no trailing slash): `HUB_PUBLIC_URL`, else the
    /// request's own.
    pub hub_origin: String,
    /// The hub's `SIGNIN_EMAIL`, normalized; `None` when the hub has none.
    pub signin_email: Option<String>,
    /// The master keys the GitHub tokens of a connected account are sealed with
    /// (`github::accounts`); `None`: accounts are connected with no token.
    keys: Option<Keyring>,
}

impl fmt::Debug for GithubConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GithubConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("hub_origin", &self.hub_origin)
            .field("signin_email", &self.signin_email.as_ref().map(|_| "<set>"))
            .field("keys", &self.keys.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl GithubConfig {
    /// The configuration, or `503 not_configured` when the client id or secret is missing.
    pub fn new(
        client_id: Option<&str>,
        client_secret: Option<&str>,
        hub_origin: &str,
        signin_email: Option<&str>,
    ) -> Result<Self, ApiError> {
        let present = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let (Some(client_id), Some(client_secret)) = (present(client_id), present(client_secret))
        else {
            return Err(not_configured());
        };
        Ok(Self {
            client_id,
            client_secret,
            hub_origin: hub_origin.trim_end_matches('/').to_owned(),
            signin_email: signin_email.map(email::normalize).filter(|e| !e.is_empty()),
            keys: None,
        })
    }

    /// The same, sealing connected accounts' GitHub tokens with `keys` (M6-001c).
    pub fn with_keys(mut self, keys: Option<Keyring>) -> Self {
        self.keys = keys;
        self
    }

    /// The URL GitHub sends the browser back to (a Callback URL of the GitHub App).
    pub fn callback_url(&self) -> String {
        format!("{}{CALLBACK_PATH}", self.hub_origin)
    }
}

/// Why GitHub sign-in is not offered on the page that asked (`github_off` in the options).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GithubOff {
    /// The A2A Worker has no GitHub App client id or secret ([`CLIENT_ID_VAR`], [`CLIENT_SECRET_VAR`]).
    NotConfigured,
    /// A client id or secret is saved on the A2A Worker but empty (or only whitespace).
    SecretBlank,
    /// The page is not the hub's public origin, the one address GitHub returns to.
    OtherAddress,
}

impl GithubOff {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::SecretBlank => "secret_blank",
            Self::OtherAddress => "other_address",
        }
    }
}

/// `GET /v1/auth/options`: which sign-ins the app should offer here. `github` is on only when the
/// app is configured and the page is the hub's public origin (the one place GitHub can return
/// to). Otherwise `github_off` says why, so the page can say so instead of hiding the button
/// silently, and on another address `github_url` is the public origin, where it is on.
pub fn options(signin_email: Option<&str>, github: Result<(), (GithubOff, Option<&str>)>) -> Value {
    let mut body = json!({
        "email": signin_email.is_some_and(|e| !e.trim().is_empty()),
        "github": github.is_ok(),
    });
    if let Err((off, url)) = github {
        body["github_off"] = json!(off.code());
        if off == GithubOff::OtherAddress
            && let Some(url) = url
        {
            body["github_url"] = json!(url);
        }
    }
    body
}

// ---- GitHub ------------------------------------------------------------------------------------

/// The code-for-token trade (`POST https://github.com/login/oauth/access_token`). `Debug` hides
/// the secret, the code and the verifier.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenExchange {
    pub client_id: String,
    pub client_secret: String,
    pub code: String,
    pub redirect_uri: String,
    pub code_verifier: String,
}

impl fmt::Debug for TokenExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenExchange")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

impl TokenExchange {
    /// The form body GitHub takes.
    pub fn form(&self) -> String {
        format!(
            "client_id={}&client_secret={}&code={}&redirect_uri={}&code_verifier={}",
            pct_encode(&self.client_id),
            pct_encode(&self.client_secret),
            pct_encode(&self.code),
            pct_encode(&self.redirect_uri),
            pct_encode(&self.code_verifier),
        )
    }
}

/// GitHub as the sign-in uses it. `Err` is a network failure.
pub trait SigninHttp {
    /// `POST https://github.com/login/oauth/access_token` (form, `Accept: application/json`).
    fn exchange(
        &self,
        request: &TokenExchange,
    ) -> impl Future<Output = Result<GithubResponse, String>>;
    /// `GET https://api.github.com{path}` with the user's access token.
    fn get(
        &self,
        path: &str,
        access_token: &str,
    ) -> impl Future<Output = Result<GithubResponse, String>>;
}

/// The account GitHub vouches for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubUser {
    pub id: i64,
    pub login: String,
    /// The name on their profile, if they gave one.
    pub name: Option<String>,
}

impl GithubUser {
    /// What people here see them as until they say otherwise.
    pub fn shown_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.login)
    }
}

/// A GitHub login: 1-39 characters of `[A-Za-z0-9-]`, no leading or trailing hyphen.
pub use crate::members::is_valid_login;

fn bad_gateway(message: &str) -> ApiError {
    ApiError::new(502, "bad_gateway", message.to_owned())
}

/// What GitHub's token answer grants: the user access token and, when the app's "Expire user
/// authorization tokens" is on, when it expires (8 hours) and the refresh token with its expiry
/// (6 months). Times are ms since the epoch. `Debug` hides both tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    pub access: String,
    pub access_expires_ms: Option<i64>,
    pub refresh: Option<String>,
    pub refresh_expires_ms: Option<i64>,
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("access_expires_ms", &self.access_expires_ms)
            .field("refresh", &self.refresh.as_ref().map(|_| "<redacted>"))
            .field("refresh_expires_ms", &self.refresh_expires_ms)
            .finish_non_exhaustive()
    }
}

fn usable_token(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty() && t.len() <= 1024 && !t.contains(['\r', '\n', '\0']))
        .map(str::to_owned)
}

/// GitHub's token answer at `now_ms` (GitHub answers `200` with `{error}` on a bad code or a
/// refused refresh token).
pub fn parse_grant(response: &GithubResponse, now_ms: i64) -> Result<Grant, ApiError> {
    let body = &response.body;
    let Some(access) = usable_token(body.get("access_token")).filter(|_| response.status == 200)
    else {
        return Err(bad_gateway("GitHub did not grant an access token"));
    };
    let after = |key: &str| {
        body.get(key)
            .and_then(Value::as_i64)
            .filter(|secs| *secs > 0)
            .map(|secs| now_ms.saturating_add(secs.saturating_mul(1000)))
    };
    let refresh = usable_token(body.get("refresh_token"));
    Ok(Grant {
        access,
        access_expires_ms: after("expires_in"),
        refresh_expires_ms: refresh.as_ref().and(after("refresh_token_expires_in")),
        refresh,
    })
}

/// The `access_token` of GitHub's token answer (GitHub answers `200` with `{error}` on a bad code).
pub fn parse_token(response: &GithubResponse) -> Result<String, ApiError> {
    parse_grant(response, 0).map(|grant| grant.access)
}

/// `GET /user`: the numeric id and the login.
pub fn parse_user(response: &GithubResponse) -> Result<GithubUser, ApiError> {
    let bad = || bad_gateway("GitHub's user answer is not usable");
    if response.status != 200 {
        return Err(bad());
    }
    let id = response
        .body
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(bad)?;
    let login = response
        .body
        .get("login")
        .and_then(Value::as_str)
        .filter(|login| is_valid_login(login))
        .ok_or_else(bad)?;
    let name = response.body.get("name").and_then(Value::as_str);
    let name: String = name
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let name = name.trim();
    Ok(GithubUser {
        id,
        login: login.to_owned(),
        name: (!name.is_empty()).then(|| name.to_owned()),
    })
}

/// `GET /user/emails`: the primary address when GitHub has verified it, normalized. Any other
/// answer (no permission, unverified, none primary) is `None`.
pub fn verified_primary_email(response: &GithubResponse) -> Option<String> {
    if response.status != 200 {
        return None;
    }
    response
        .body
        .as_array()?
        .iter()
        .find(|entry| entry.get("primary").and_then(Value::as_bool) == Some(true))
        .filter(|entry| entry.get("verified").and_then(Value::as_bool) == Some(true))
        .and_then(|entry| entry.get("email").and_then(Value::as_str))
        .map(email::normalize)
        .filter(|e| !e.is_empty())
}

// ---- PKCE and encodings ------------------------------------------------------------------------

/// The S256 challenge of a verifier: `BASE64URL(SHA256(verifier))` without padding.
pub fn s256_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// A verifier is 43-128 characters of `[A-Za-z0-9-._~]` (RFC 7636 §4.1).
pub fn is_valid_verifier(value: &str) -> bool {
    (43..=128).contains(&value.len()) && value.bytes().all(is_unreserved)
}

fn is_valid_challenge(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_valid_app_state(value: &str) -> bool {
    (8..=128).contains(&value.len()) && value.bytes().all(is_unreserved)
}

/// Percent-encodes everything but the unreserved characters.
pub fn pct_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if is_unreserved(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn pct_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                out.push(u8::from_str_radix(value.get(i + 1..i + 3)?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The decoded `key=value` pairs of a query string (a pair with a bad escape is dropped).
pub fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((pct_decode(key)?, pct_decode(value)?))
        })
        .collect()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

// ---- step 1: the start -------------------------------------------------------------------------

/// The app's half of a start.
struct Start<'a> {
    redirect_uri: &'a str,
    challenge: &'a str,
    app_state: &'a str,
}

fn read_start<'a>(
    config: &GithubConfig,
    get: impl Fn(&str) -> Option<&'a str>,
) -> Result<Start<'a>, ApiError> {
    let bad = |message: &str| ApiError::invalid_request(message.to_owned());
    let redirect_uri = get("redirect_uri").ok_or_else(|| bad("redirect_uri is required"))?;
    if redirect_uri != config.callback_url() && redirect_uri != APP_CALLBACK {
        return Err(bad(
            "redirect_uri is not allowed: GitHub sign-in returns only to the hub's own page or \
             the Laelaps app",
        ));
    }
    if get("code_challenge_method") != Some("S256") {
        return Err(bad("code_challenge_method must be S256"));
    }
    let challenge = get("code_challenge").ok_or_else(|| bad("code_challenge is required"))?;
    if !is_valid_challenge(challenge) {
        return Err(bad("code_challenge must be a 43 character S256 challenge"));
    }
    let app_state = get("state").ok_or_else(|| bad("state is required"))?;
    if !is_valid_app_state(app_state) {
        return Err(bad("state must be 8-128 characters of [A-Za-z0-9-._~]"));
    }
    Ok(Start {
        redirect_uri,
        challenge,
        app_state,
    })
}

/// Drops expired requests and codes; returns `(requests, codes)` deleted.
pub async fn purge(db: &impl Db, now_ms: i64) -> Result<(u64, u64), DbError> {
    let requests = db
        .execute(
            "DELETE FROM oauth_requests WHERE expires_at_ms < ?",
            &[now_ms.into()],
        )
        .await?;
    let codes = db
        .execute(
            "DELETE FROM oauth_codes WHERE expires_at_ms < ?",
            &[now_ms.into()],
        )
        .await?;
    Ok((requests, codes))
}

/// Stores a start and returns the GitHub URL to send the browser to.
async fn begin(
    db: &impl Db,
    config: &GithubConfig,
    start: &Start<'_>,
    link: Option<&Principal>,
    select_account: bool,
    client_ip: Option<&str>,
    now_ms: i64,
) -> Result<String, ApiError> {
    if let Some(limited) = limits::check_github_start(db, client_ip, now_ms).await? {
        return Err(limited.into_api());
    }
    purge(db, now_ms).await.map_err(db_failure)?;
    let state = new_secret(STATE_PREFIX)?;
    let verifier = new_secret("v")?;
    db.execute(
        "INSERT INTO oauth_requests (id, state_hash, github_verifier, app_redirect_uri, \
         app_challenge, app_state, org_id, link_user_id, created_at_ms, expires_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            new_id("oar")?.into(),
            hash_token(&state).into(),
            verifier.as_str().into(),
            start.redirect_uri.into(),
            start.challenge.into(),
            start.app_state.into(),
            Param::opt(link.map(|p| p.org_id.as_str())),
            Param::opt(link.map(|p| p.user_id.as_str())),
            now_ms.into(),
            (now_ms + STATE_TTL_MS).into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    Ok(format!(
        "{OAUTH_BASE}/login/oauth/authorize?client_id={}&redirect_uri={}&state={}\
         &allow_signup=false&code_challenge={}&code_challenge_method=S256{}",
        pct_encode(&config.client_id),
        pct_encode(&config.callback_url()),
        pct_encode(&state),
        s256_challenge(&verifier),
        // GitHub's account picker, to connect another of the person's accounts (M6-001c).
        if select_account {
            "&prompt=select_account"
        } else {
            ""
        },
    ))
}

/// `GET /v1/auth/github/authorize?redirect_uri&code_challenge&code_challenge_method=S256&state`
/// (no auth): the GitHub URL to redirect the browser to. Limited per `client_ip`.
pub async fn authorize(
    db: &impl Db,
    config: &GithubConfig,
    query: &[(String, String)],
    client_ip: Option<&str>,
    now_ms: i64,
) -> Result<String, ApiError> {
    let start = read_start(config, |key| param(query, key))?;
    begin(db, config, &start, None, false, client_ip, now_ms).await
}

/// `POST /v1/auth/github/link {redirect_uri, code_challenge, code_challenge_method, state,
/// select_account?}` (any member's session): `{url}`, the GitHub URL to open to link the caller's
/// GitHub account. With `select_account: true` GitHub shows its account picker first, so another
/// of the person's GitHub accounts can be connected (M6-001c); a person may connect several.
pub async fn link_start(
    db: &impl Db,
    config: &GithubConfig,
    caller: &Principal,
    body: &Value,
    client_ip: Option<&str>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    if caller.org_id == DEV_ORG_ID {
        return Err(ApiError::invalid_request(
            "the dev fixtures' user cannot link a GitHub account",
        ));
    }
    let start = read_start(config, |key| body.get(key).and_then(Value::as_str))?;
    let select_account = body.get("select_account").and_then(Value::as_bool) == Some(true);
    let url = begin(
        db,
        config,
        &start,
        Some(caller),
        select_account,
        client_ip,
        now_ms,
    )
    .await?;
    Ok(json!({ "url": url }))
}

// ---- step 2: the callback ----------------------------------------------------------------------

/// A consumed start.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
    github_verifier: String,
    redirect_uri: String,
    challenge: String,
    app_state: String,
    org_id: Option<String>,
    link_user_id: Option<String>,
}

/// Consumes `state` (single use, before expiry). `None` when unknown, used or expired.
async fn consume(db: &impl Db, state: &str, now_ms: i64) -> Result<Option<Pending>, ApiError> {
    if state.len() > 128 || !state.starts_with("ost_") {
        return Ok(None);
    }
    let state_hash = hash_token(state);
    let changed = db
        .execute(
            "UPDATE oauth_requests SET consumed_at_ms = ? \
             WHERE state_hash = ? AND consumed_at_ms IS NULL AND expires_at_ms > ?",
            &[now_ms.into(), state_hash.as_str().into(), now_ms.into()],
        )
        .await
        .map_err(db_failure)?;
    if changed != 1 {
        return Ok(None);
    }
    let rows = db
        .query(
            "SELECT github_verifier, app_redirect_uri, app_challenge, app_state, org_id, \
             link_user_id FROM oauth_requests WHERE state_hash = ?",
            &[state_hash.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let read = || -> Result<Pending, DbError> {
        Ok(Pending {
            github_verifier: text(row, "github_verifier")?,
            redirect_uri: text(row, "app_redirect_uri")?,
            challenge: text(row, "app_challenge")?,
            app_state: text(row, "app_state")?,
            org_id: opt_text(row, "org_id")?,
            link_user_id: opt_text(row, "link_user_id")?,
        })
    };
    read().map(Some).map_err(db_failure)
}

/// Where a sign-in started in the Mac or phone app returns to. Another app on the device could claim
/// the same scheme, so the code alone is worth nothing: its trade needs the verifier, which never
/// left the app that started it (RFC 8252 §8.1).
pub const APP_CALLBACK: &str = "dev.howlerops.laelaps://auth/github";

/// Where the browser goes at the end: the hub's web page, the result in the fragment (never sent
/// to a server or logged), or the app that started it.
fn app_location(config: &GithubConfig, pending: &Pending, params: &[(&str, &str)]) -> String {
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={}", pct_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    if pending.redirect_uri == APP_CALLBACK {
        return format!("{APP_CALLBACK}?{query}");
    }
    format!("{}/#/auth/github?{query}", config.hub_origin)
}

fn error_location(config: &GithubConfig, pending: &Pending, error: &str) -> String {
    app_location(
        config,
        pending,
        &[("error", error), ("state", &pending.app_state)],
    )
}

/// `GET /auth/github/callback?code&state` (GitHub's redirect): the app location to `302` to.
/// An unknown, used or expired `state` is a `400` (no trusted place to redirect to). A refused
/// account, a decline at GitHub or GitHub failing are redirects with `error=` (`access_denied`,
/// `already_linked`, `server_error`) and change nothing.
pub async fn callback(
    db: &impl Db,
    config: &GithubConfig,
    http: &impl SigninHttp,
    query: &[(String, String)],
    now_ms: i64,
) -> Result<String, ApiError> {
    let state = param(query, "state").unwrap_or_default();
    let Some(pending) = consume(db, state, now_ms).await? else {
        return Err(ApiError::invalid_request(
            "this sign-in is unknown, used or expired; start again",
        ));
    };
    if let Some(error) = param(query, "error") {
        let reason = if error == "access_denied" {
            "access_denied"
        } else {
            "server_error"
        };
        return Ok(error_location(config, &pending, reason));
    }
    let Some(code) = param(query, "code").filter(|c| !c.is_empty() && c.len() <= 512) else {
        return Err(ApiError::invalid_request("code is required"));
    };
    let exchange = TokenExchange {
        client_id: config.client_id.clone(),
        client_secret: config.client_secret.clone(),
        code: code.to_owned(),
        redirect_uri: config.callback_url(),
        code_verifier: pending.github_verifier.clone(),
    };
    let fetched = async {
        let reply = http.exchange(&exchange).await.map_err(|_| ())?;
        let grant = parse_grant(&reply, now_ms).map_err(|_| ())?;
        let user = http.get("/user", &grant.access).await.map_err(|_| ())?;
        let user = parse_user(&user).map_err(|_| ())?;
        Ok::<_, ()>((grant, user))
    }
    .await;
    let Ok((grant, user)) = fetched else {
        return Ok(error_location(config, &pending, "server_error"));
    };
    let access_token = grant.access.as_str();

    let (user_id, org_id, how) = match &pending.link_user_id {
        Some(link_user) => {
            if let Some(holder) = user_by_github_id(db, user.id).await?
                && holder != *link_user
            {
                return Ok(error_location(config, &pending, "already_linked"));
            }
            let org_id = pending.org_id.clone().unwrap_or_default();
            (link_user.clone(), org_id, LINK_MARKER.to_owned())
        }
        None => match sign_in_account(db, config, http, access_token, &user, now_ms).await? {
            Some((user_id, org_id, how)) => (user_id, org_id, format!("@{how}")),
            None => return Ok(error_location(config, &pending, "access_denied")),
        },
    };

    let code = new_secret(CODE_PREFIX)?;
    let link = pending.link_user_id.is_some();
    // The tokens, sealed for the person and account, ride on the code to its trade (M6-001c).
    let sealed = accounts::seal_grant(config.keys.as_ref(), &user_id, user.id, &grant);
    let opt = |v: Option<i64>| v.map_or(Param::Null, Param::Int);
    db.execute(
        "INSERT INTO oauth_codes (id, code_hash, user_id, org_id, redirect_uri, challenge, \
         invite_ids, github_id, github_login, access_sealed, access_expires_ms, refresh_sealed, \
         refresh_expires_ms, created_at_ms, expires_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            new_id("oac")?.into(),
            hash_token(&code).into(),
            user_id.as_str().into(),
            org_id.as_str().into(),
            pending.redirect_uri.as_str().into(),
            pending.challenge.as_str().into(),
            how.as_str().into(),
            user.id.into(),
            user.login.as_str().into(),
            Param::opt(sealed.access.clone()),
            opt(sealed.access_expires_ms),
            Param::opt(sealed.refresh.clone()),
            opt(sealed.refresh_expires_ms),
            now_ms.into(),
            (now_ms + CODE_TTL_MS).into(),
        ],
    )
    .await
    .map_err(db_failure)?;
    let mut params = vec![("code", code.as_str()), ("state", &pending.app_state)];
    if link {
        params.push(("intent", "link"));
    }
    Ok(app_location(config, &pending, &params))
}

/// The member who has the GitHub account `github_id`: the one who signs in with it
/// (`users.github_id`), else the one who connected it (`github_accounts`, M6-001c).
async fn user_by_github_id(db: &impl Db, github_id: i64) -> Result<Option<String>, ApiError> {
    let rows = db
        .query(
            "SELECT id FROM users WHERE github_id = ?",
            &[github_id.into()],
        )
        .await
        .map_err(db_failure)?;
    if let Some(row) = rows.first() {
        return text(row, "id").map(Some).map_err(db_failure);
    }
    accounts::holder(db, github_id).await
}

/// The org the user signs in to: where their role is highest (as the email sign-in picks).
async fn best_org(db: &impl Db, user_id: &str) -> Result<Option<String>, ApiError> {
    let rows = db
        .query(
            "SELECT org_id FROM members WHERE user_id = ? AND org_id != ? \
             ORDER BY CASE role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 \
             WHEN 'member' THEN 2 ELSE 3 END, org_id LIMIT 1",
            &[user_id.into(), DEV_ORG_ID.into()],
        )
        .await
        .map_err(db_failure)?;
    rows.first()
        .map(|row| text(row, "org_id"))
        .transpose()
        .map_err(db_failure)
}

/// Sets the user's GitHub id and login, only while they have no GitHub id or this one; whoever
/// held the login before loses it (a login moves with its account). `false`, with nothing
/// changed, when the user has another GitHub account.
async fn set_github(
    db: &impl Db,
    user_id: &str,
    github_id: i64,
    login: &str,
) -> Result<bool, ApiError> {
    let rows = db
        .query(
            "SELECT github_id FROM users WHERE id = ?",
            &[user_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    if !matches!(row.get("github_id"), None | Some(Value::Null))
        && int(row, "github_id").map_err(db_failure)? != github_id
    {
        return Ok(false);
    }
    db.execute(
        "UPDATE users SET github_login = NULL WHERE lower(github_login) = lower(?) AND id <> ?",
        &[login.into(), user_id.into()],
    )
    .await
    .map_err(db_failure)?;
    let changed = db
        .execute(
            "UPDATE users SET github_id = ?, github_login = ?, \
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
             WHERE id = ? AND (github_id IS NULL OR github_id = ?)",
            &[
                github_id.into(),
                login.into(),
                user_id.into(),
                github_id.into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    Ok(changed == 1)
}

/// Who `user` signs in as, by the rules in the module docs: `(user, org, how)`, or `None` for an
/// account this hub does not know (nothing is created or changed for it).
async fn sign_in_account(
    db: &impl Db,
    config: &GithubConfig,
    http: &impl SigninHttp,
    access_token: &str,
    user: &GithubUser,
    now_ms: i64,
) -> Result<Option<(String, String, &'static str)>, ApiError> {
    let known = user_by_github_id(db, user.id).await?;
    // 3. Somebody an admin invited, for the first time or again.
    if let Some((user_id, org)) =
        crate::members::accept::accept(db, user, known.as_deref(), now_ms).await?
    {
        if known.is_some() {
            set_github(db, &user_id, user.id, &user.login).await?;
        }
        return Ok(Some((user_id, org, "invite")));
    }
    // 1. By the numeric id: a renamed account keeps its member.
    if let Some(user_id) = known {
        let Some(org) = best_org(db, &user_id).await? else {
            return Ok(None);
        };
        set_github(db, &user_id, user.id, &user.login).await?;
        return Ok(Some((user_id, org, "github_id")));
    }
    // 2. By the login, only for a young member with no GitHub id yet.
    let oldest_secs = (now_ms - LINK_BY_LOGIN_MAX_AGE_MS).div_euclid(1000);
    let rows = db
        .query(
            "SELECT id FROM users WHERE github_id IS NULL AND lower(github_login) = lower(?) \
             AND created_at >= strftime('%Y-%m-%dT%H:%M:%fZ', ?, 'unixepoch')",
            &[user.login.as_str().into(), oldest_secs.into()],
        )
        .await
        .map_err(db_failure)?;
    if let Some(row) = rows.first() {
        let user_id = text(row, "id").map_err(db_failure)?;
        if let Some(org) = best_org(db, &user_id).await?
            && set_github(db, &user_id, user.id, &user.login).await?
        {
            return Ok(Some((user_id, org, "login")));
        }
    }
    // 4. The owner on first use: GitHub's verified primary email is the hub's SIGNIN_EMAIL.
    let Some(allowed) = config.signin_email.as_deref() else {
        return Ok(None);
    };
    let Ok(emails) = http.get("/user/emails", access_token).await else {
        return Ok(None);
    };
    if verified_primary_email(&emails).as_deref() != Some(allowed) {
        return Ok(None);
    }
    let Some(account) = email::find_account(db, allowed).await? else {
        return Ok(None);
    };
    let (user_id, org_id) = account.ids();
    let (user_id, org_id) = (user_id.to_owned(), org_id.to_owned());
    match set_github(db, &user_id, user.id, &user.login).await {
        Ok(true) => {}
        Ok(false) => {
            email::undo_created(db, &account).await;
            return Ok(None);
        }
        Err(error) => {
            email::undo_created(db, &account).await;
            return Err(error);
        }
    }
    let how = match account {
        Account::Created(_) => "email_created",
        _ => "email",
    };
    Ok(Some((user_id, org_id, how)))
}

// ---- step 3: the token -------------------------------------------------------------------------

/// A stored code, read before the claim.
struct CodeRow {
    user_id: String,
    org_id: String,
    redirect_uri: String,
    challenge: String,
    how: String,
    github_id: Option<i64>,
    github_login: Option<String>,
    sealed: SealedGrant,
}

async fn find_code(db: &impl Db, code_hash: &str) -> Result<Option<CodeRow>, ApiError> {
    let rows = db
        .query(
            "SELECT user_id, org_id, redirect_uri, challenge, invite_ids, github_id, github_login, \
             access_sealed, access_expires_ms, refresh_sealed, refresh_expires_ms \
             FROM oauth_codes WHERE code_hash = ?",
            &[code_hash.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let read = || -> Result<CodeRow, DbError> {
        Ok(CodeRow {
            user_id: text(row, "user_id")?,
            org_id: text(row, "org_id")?,
            redirect_uri: text(row, "redirect_uri")?,
            challenge: text(row, "challenge")?,
            how: text(row, "invite_ids")?,
            github_id: match row.get("github_id") {
                Some(Value::Null) | None => None,
                Some(_) => Some(int(row, "github_id")?),
            },
            github_login: opt_text(row, "github_login")?,
            sealed: accounts::sealed_of(row)?,
        })
    };
    read().map(Some).map_err(db_failure)
}

/// `POST /v1/auth/github/token {code, code_verifier, redirect_uri}`. A sign-in code needs no auth
/// and answers `201` with the session (`{token, expires_at, user, org, role}`, as the email
/// sign-in). A link code (`intent=link` on the return) also needs the session of the member who
/// started it, and answers `200 {linked: true, github_login}`. Any failure burns the code.
pub async fn redeem(
    db: &impl Db,
    body: &Value,
    caller: Option<&Principal>,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let field = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 256)
            .ok_or_else(|| ApiError::invalid_request(format!("{key} is required")))
    };
    let code = field("code")?;
    let verifier = field("code_verifier")?;
    let redirect_uri = field("redirect_uri")?;
    if !is_valid_verifier(verifier) {
        return Err(invalid_grant("code_verifier is not valid"));
    }
    let used = || invalid_grant("this code is used, expired or unknown");
    let hash = hash_token(code);
    let Some(row) = find_code(db, &hash).await? else {
        return Err(used());
    };
    // Single use: one caller wins the claim; a wrong verifier, redirect or session burns it too.
    let claimed = db
        .execute(
            "UPDATE oauth_codes SET used_at_ms = ? \
             WHERE code_hash = ? AND used_at_ms IS NULL AND expires_at_ms > ?",
            &[now_ms.into(), hash.as_str().into(), now_ms.into()],
        )
        .await
        .map_err(db_failure)?;
    if claimed != 1 {
        return Err(used());
    }
    // The sealed tokens leave the code at its trade, whatever comes next.
    db.execute(
        "UPDATE oauth_codes SET access_sealed = NULL, access_expires_ms = NULL, \
         refresh_sealed = NULL, refresh_expires_ms = NULL WHERE code_hash = ?",
        &[hash.as_str().into()],
    )
    .await
    .map_err(db_failure)?;
    if redirect_uri != row.redirect_uri
        || !ct_eq(
            s256_challenge(verifier).as_bytes(),
            row.challenge.as_bytes(),
        )
    {
        return Err(invalid_grant(
            "redirect_uri or code_verifier does not match",
        ));
    }
    if row.how == LINK_MARKER {
        return link(db, &row, caller, now_ms, request_id).await;
    }

    let Some(session) = issue_member_session(
        db,
        &row.user_id,
        &row.org_id,
        Role::Owner,
        DEVICE_NAME,
        BROWSER_SESSION_TTL_SECONDS,
    )
    .await?
    else {
        return Err(invalid_grant(
            "this account is no longer a member of the org",
        ));
    };
    let login = github_login_of(db, &row.user_id).await?;
    let how = row.how.trim_start_matches('@');
    let mut events = vec![(
        "auth.github.signin",
        "session",
        session.session_id.clone(),
        json!({ "github_login": login, "by": how, "role": session.role.as_str() }),
    )];
    if how != "github_id" {
        events.push((
            "auth.github.link",
            "user",
            row.user_id.clone(),
            json!({ "github_login": login, "by": how }),
        ));
    }
    // The account the member signed in with is one of their connected accounts (M6-001c); one
    // another member connected stays theirs.
    if let (Some(github_id), Some(login)) = (row.github_id, row.github_login.as_deref())
        && let Err(error) = accounts::upsert(
            db,
            &row.user_id,
            Some(&row.org_id),
            github_id,
            login,
            &row.sealed,
            now_ms,
        )
        .await
    {
        discard_member_session(db, &session).await;
        return Err(error);
    }
    for (action, kind, target, detail) in &events {
        let event = Event {
            org_id: &row.org_id,
            actor_user_id: &row.user_id,
            actor_device_id: &session.device_id,
            action,
            target_kind: kind,
            target_id: target,
            request_id,
            detail: detail.clone(),
        };
        if let Err(error) = audit::record(db, &event).await {
            discard_member_session(db, &session).await;
            return Err(error);
        }
    }
    Ok((201, session.to_json()))
}

/// The end of a link: the caller must be the member who started it. The account joins the
/// caller's connected accounts (`github_accounts`, M6-001c; a person may have several); it also
/// becomes the one they sign in with when they have none yet.
async fn link(
    db: &impl Db,
    row: &CodeRow,
    caller: Option<&Principal>,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let Some(caller) = caller.filter(|c| c.user_id == row.user_id) else {
        return Err(invalid_grant(
            "a link code needs the session of the member who started it",
        ));
    };
    let (Some(github_id), Some(login)) = (row.github_id, row.github_login.as_deref()) else {
        return Err(invalid_grant("this code is used, expired or unknown"));
    };
    let conflict = || {
        ApiError::new(
            409,
            "conflict",
            "this GitHub account is linked to another member",
        )
    };
    // Either table: the member who signs in with it, or who connected it.
    if user_by_github_id(db, github_id)
        .await?
        .is_some_and(|holder| holder != caller.user_id)
        || accounts::holder(db, github_id)
            .await?
            .is_some_and(|holder| holder != caller.user_id)
    {
        return Err(conflict());
    }
    let event = Event::by(
        caller,
        "auth.github.link",
        "user",
        &caller.user_id,
        request_id,
        json!({ "github_login": login, "by": "settings" }),
    );
    audit::record(db, &event).await?;
    if accounts::upsert(
        db,
        &caller.user_id,
        Some(&caller.org_id),
        github_id,
        login,
        &row.sealed,
        now_ms,
    )
    .await?
        == Upserted::HeldByOther
    {
        return Err(conflict());
    }
    // The sign-in account too, while they have none (`false`: they sign in with another).
    set_github(db, &caller.user_id, github_id, login).await?;
    Ok((200, json!({ "linked": true, "github_login": login })))
}

async fn github_login_of(db: &impl Db, user_id: &str) -> Result<String, ApiError> {
    let rows = db
        .query(
            "SELECT github_login FROM users WHERE id = ?",
            &[user_id.into()],
        )
        .await
        .map_err(db_failure)?;
    Ok(rows
        .first()
        .map(|row| opt_text(row, "github_login"))
        .transpose()
        .map_err(db_failure)?
        .flatten()
        .unwrap_or_default())
}
