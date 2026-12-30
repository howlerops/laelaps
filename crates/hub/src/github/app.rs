//! M6-001b: GitHub App access for cloud workspaces.
//!
//! A workspace made with `"github": "github_app"` (client-api.md §5.18) gets credential bindings
//! whose source is [`SOURCE`] (`credentials::GITHUB_APP`), one pair per chosen repo, as M4-003
//! writes them. At every start and wake the A2A Worker resolves them (`credentials::resolve`):
//! for each repo owner it
//!
//! 1. makes an app JWT ([`GithubApp::jwt`]: RS256, `iat` now - 60 s, `exp` now + 9 min, `iss` the
//!    app id),
//! 2. finds the app's installation for that owner (`GET /repos/{owner}/{repo}/installation`),
//! 3. asks for an installation token for exactly that owner's chosen repos with
//!    [`TOKEN_PERMISSIONS`] (`POST /app/installations/{id}/access_tokens`).
//!
//! Each token goes to the outbound handler for exactly that owner's repo paths. Tokens last an
//! hour; the outbound handler asks for fresh ones before they run out over the refresh route
//! (`credentials::refresh`), authenticated by a refresh grant ([`refresh_grant`]) only the
//! outbound handler holds. No token is stored in D1, logged, audited or put in an API answer;
//! [`AppToken`] and [`AppKey`] never show their secret in `Debug`.
//!
//! The app is configured on the A2A Worker: [`PRIVATE_KEY_SECRET`] (the `.pem` GitHub gives,
//! PKCS#1 `BEGIN RSA PRIVATE KEY` or PKCS#8 `BEGIN PRIVATE KEY`) and [`APP_ID_VAR`] (the numeric
//! app id). See docs/ops/github-app.md.
//!
//! Signing and HTTP are behind [`Rs256`] and [`GithubHttp`], so the whole flow runs natively in
//! tests against a fake GitHub; the Worker uses WebCrypto and `fetch` (`app_worker`).

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::threads::ApiError;

/// The credential source of a binding whose value is a GitHub App installation token.
pub const SOURCE: &str = "github_app";
/// The A2A Worker's secret holding the app's private key (the `.pem` file, as is).
pub const PRIVATE_KEY_SECRET: &str = "GITHUB_APP_PRIVATE_KEY";
/// The A2A Worker's var (or secret) holding the app's numeric id.
pub const APP_ID_VAR: &str = "GITHUB_APP_ID";
/// The GitHub REST API the token flow calls.
pub const API_BASE: &str = "https://api.github.com";
/// The permissions every installation token asks for: what a workspace needs to clone, push,
/// open pull requests and read issues, and nothing more.
pub const TOKEN_PERMISSIONS: [(&str, &str); 4] = [
    ("contents", "write"),
    ("pull_requests", "write"),
    ("issues", "read"),
    ("metadata", "read"),
];
/// The read permissions that let an agent see its pull request's CI results (check runs,
/// Actions runs and logs, commit statuses), M1A-017g. Each is asked for only when the
/// installation has it, so an app without them still gives the rest.
pub const CI_READ_PERMISSIONS: [&str; 3] = ["checks", "actions", "statuses"];
/// The app JWT's `iat` is set this far back, for clock drift (GitHub's advice).
pub const JWT_BACKDATE_SECS: u64 = 60;
/// The app JWT lives this long (GitHub allows at most 10 minutes).
pub const JWT_LIFETIME_SECS: u64 = 9 * 60;
/// When GitHub's answer has no readable `expires_at`, a token counts as good for this long
/// (GitHub's tokens last an hour).
const FALLBACK_TOKEN_MS: u64 = 55 * 60 * 1000;

fn not_configured(message: impl Into<String>) -> ApiError {
    ApiError::new(503, "not_configured", message)
}

fn upstream(message: impl Into<String>) -> ApiError {
    ApiError::new(502, "upstream_error", message)
}

// ---- the key ----------------------------------------------------------------------------------

/// The app's id and private key (PKCS#8 DER). Its `Debug` shows the id only.
#[derive(Clone)]
pub struct AppKey {
    app_id: u64,
    pkcs8: Vec<u8>,
}

impl fmt::Debug for AppKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppKey")
            .field("app_id", &self.app_id)
            .field("pkcs8", &"<redacted>")
            .finish()
    }
}

impl AppKey {
    /// Reads the configured app id and private key. Either missing or empty, or a key that is
    /// not an unencrypted RSA private key in PEM, is `503 not_configured` naming what to set.
    pub fn parse(app_id: Option<&str>, pem: Option<&str>) -> Result<Self, ApiError> {
        let pem = pem.map(str::trim).filter(|p| !p.is_empty()).ok_or_else(|| {
            not_configured(format!(
                "the GitHub App's private key ({PRIVATE_KEY_SECRET}) is not set on this Worker; \
                 see docs/ops/github-app.md"
            ))
        })?;
        let app_id = app_id
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                not_configured(format!(
                    "the GitHub App's id ({APP_ID_VAR}) is not set on this Worker; see \
                 docs/ops/github-app.md"
                ))
            })?;
        let app_id = app_id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0 && app_id.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| {
                not_configured(format!(
                    "{APP_ID_VAR} must be the GitHub App's numeric id (App ID on its settings page); \
                     see docs/ops/github-app.md"
                ))
            })?;
        let pkcs8 = pem_to_pkcs8(pem).map_err(|problem| {
            not_configured(format!(
                "{PRIVATE_KEY_SECRET} {problem}; see docs/ops/github-app.md"
            ))
        })?;
        Ok(Self { app_id, pkcs8 })
    }

    pub fn app_id(&self) -> u64 {
        self.app_id
    }

    /// The private key as PKCS#8 DER, for WebCrypto's `importKey("pkcs8", …)`.
    pub fn pkcs8_der(&self) -> &[u8] {
        &self.pkcs8
    }

    /// The key refresh grants are signed with: SHA-256 of a fixed label and the private key, so
    /// it is as secret as the key and changes when the key is rotated.
    pub fn grant_key(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"laelaps github-app refresh grant v1\0");
        digest.update(&self.pkcs8);
        digest.finalize().into()
    }
}

const PKCS1_LABEL: &str = "RSA PRIVATE KEY";
const PKCS8_LABEL: &str = "PRIVATE KEY";

/// The PKCS#8 DER of a PEM RSA private key: PKCS#1 (`BEGIN RSA PRIVATE KEY`, what GitHub's
/// download holds) is wrapped into PKCS#8; PKCS#8 (`BEGIN PRIVATE KEY`) is taken as is. A key
/// pasted with literal `\n` for its line breaks is read too. Encrypted keys are refused.
pub fn pem_to_pkcs8(pem: &str) -> Result<Vec<u8>, &'static str> {
    let pem = pem.replace("\\n", "\n");
    let block = |label: &str| {
        let begin = format!("-----BEGIN {label}-----");
        let end = format!("-----END {label}-----");
        let start = pem.find(&begin)? + begin.len();
        let stop = start + pem[start..].find(&end)?;
        Some(pem[start..stop].to_owned())
    };
    let (body, pkcs1) = match (block(PKCS1_LABEL), block(PKCS8_LABEL)) {
        (Some(body), _) => (body, true),
        (None, Some(body)) => (body, false),
        (None, None) => {
            return Err(
                "must be the .pem file GitHub gives (BEGIN RSA PRIVATE KEY or BEGIN PRIVATE KEY)",
            );
        }
    };
    if body.contains(':') {
        return Err("is encrypted; give the key GitHub generated, unencrypted");
    }
    let text: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = STANDARD
        .decode(text.as_bytes())
        .map_err(|_| "is not valid base64 between its BEGIN and END lines")?;
    if der.first() != Some(&0x30) || der.len() < 64 {
        return Err("is not a DER private key");
    }
    Ok(if pkcs1 { pkcs1_to_pkcs8(&der) } else { der })
}

fn der_length(len: usize, out: &mut Vec<u8>) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend_from_slice(&bytes);
    }
}

fn der_tlv(tag: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    der_length(body.len(), out);
    out.extend_from_slice(body);
}

/// Wraps a PKCS#1 `RSAPrivateKey` (DER) into a PKCS#8 `PrivateKeyInfo`: version 0, algorithm
/// rsaEncryption (1.2.840.113549.1.1.1) with NULL parameters, the PKCS#1 key as an OCTET STRING.
pub fn pkcs1_to_pkcs8(pkcs1: &[u8]) -> Vec<u8> {
    // INTEGER 0, then SEQUENCE { OID rsaEncryption, NULL }.
    const HEAD: [u8; 18] = [
        0x02, 0x01, 0x00, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01,
        0x01, 0x05, 0x00,
    ];
    let mut body = HEAD.to_vec();
    der_tlv(0x04, pkcs1, &mut body);
    let mut out = Vec::with_capacity(body.len() + 4);
    der_tlv(0x30, &body, &mut out);
    out
}

// ---- signing and HTTP -------------------------------------------------------------------------

/// Signs with RS256 (RSASSA-PKCS1-v1_5 over SHA-256). The Worker's is WebCrypto's
/// (`app_worker::WebCrypto`); tests use their own.
pub trait Rs256 {
    fn sign(
        &self,
        pkcs8_der: &[u8],
        message: &[u8],
    ) -> impl Future<Output = Result<Vec<u8>, String>>;
}

/// One call to the GitHub API. Its `Debug` hides the bearer.
#[derive(Clone, PartialEq)]
pub struct GithubRequest {
    pub method: &'static str,
    /// The path under [`API_BASE`], e.g. `/repos/acme/app/installation`.
    pub path: String,
    /// The app JWT.
    pub bearer: String,
    pub body: Option<Value>,
}

impl fmt::Debug for GithubRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GithubRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("bearer", &"<redacted>")
            .field("body", &self.body)
            .finish()
    }
}

/// GitHub's answer: its status and JSON body (`null` when it has none).
#[derive(Clone, PartialEq)]
pub struct GithubResponse {
    pub status: u16,
    pub body: Value,
}

impl fmt::Debug for GithubResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // An access-token answer holds the token.
        f.debug_struct("GithubResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Sends one call to the GitHub API. `Err` is a network failure.
pub trait GithubHttp {
    fn send(&self, request: GithubRequest) -> impl Future<Output = Result<GithubResponse, String>>;
}

// ---- tokens -----------------------------------------------------------------------------------

/// An installation token and when it stops working (ms since the epoch). `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct AppToken {
    pub token: String,
    pub expires_ms: u64,
}

impl fmt::Debug for AppToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppToken")
            .field("token", &"<redacted>")
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

/// A token, and whether it has the `workflows` permission ([`AppTokens::token_ci`]).
pub type CiToken<'a> = Pin<Box<dyn Future<Output = Result<(AppToken, bool), ApiError>> + 'a>>;

/// What credential resolution needs from the GitHub App, object-safe so the routes can pass
/// either the app or why it is not configured ([`Unconfigured`]).
pub trait AppTokens: fmt::Debug {
    /// An installation token for `repos` (names, all of `owner`'s), at `now_ms`.
    fn token<'a>(
        &'a self,
        owner: &'a str,
        repos: &'a [String],
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<AppToken, ApiError>> + 'a>>;

    /// [`AppTokens::token`], with the `workflows: write` permission too when `workflows` (the
    /// repos' CI files may change, [`crate::github::ci_files`]). The answer says whether the token
    /// has it: an app not given that permission still gives a token, without it. Only
    /// [`GithubApp`] can ask for it.
    fn token_ci<'a>(
        &'a self,
        owner: &'a str,
        repos: &'a [String],
        now_ms: u64,
        workflows: bool,
    ) -> CiToken<'a> {
        let _ = workflows;
        Box::pin(async move { Ok((self.token(owner, repos, now_ms).await?, false)) })
    }

    /// The key refresh grants are signed with; `None` when the app is not configured.
    fn grant_key(&self) -> Option<[u8; 32]>;

    /// Makes a private repo in the organization `installation` is on (`new_repo`, APP-006): `true`, or
    /// `false` when that name is taken.
    fn make_repo<'a>(
        &'a self,
        installation: u64,
        (owner, name, description): (&'a str, &'a str, &'a str),
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        let _ = (installation, owner, name, description, now_ms);
        Box::pin(std::future::ready(Err(not_configured(
            "this hub has no GitHub App",
        ))))
    }

    /// The app's slug (`GET /app`, M6-001c), for its install address; `None` when unknown.
    fn slug<'a>(&'a self, now_ms: u64) -> Pin<Box<dyn Future<Output = Option<String>> + 'a>> {
        let _ = now_ms;
        Box::pin(std::future::ready(None))
    }
}

/// The GitHub App, as the A2A Worker has it configured.
pub struct GithubApp<S, H> {
    pub key: AppKey,
    pub signer: S,
    pub http: H,
}

impl<S, H> fmt::Debug for GithubApp<S, H> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GithubApp")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

/// The app JWT's header and claims, base64url, joined by `.`: what is signed.
pub fn jwt_signing_input(app_id: u64, now_ms: u64) -> String {
    let now = now_ms / 1000;
    let header = json!({ "alg": "RS256", "typ": "JWT" });
    let claims = json!({
        "iat": now.saturating_sub(JWT_BACKDATE_SECS),
        "exp": now + JWT_LIFETIME_SECS,
        "iss": app_id,
    });
    format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

/// The body of `POST /app/installations/{id}/access_tokens` for `repos` (names).
pub fn token_request_body(repos: &[String]) -> Value {
    token_request_body_ci(repos, false)
}

/// [`token_request_body`], with `workflows: write` too when `workflows` (CI files may change).
pub fn token_request_body_ci(repos: &[String], workflows: bool) -> Value {
    token_request_body_with(repos, workflows, &[])
}

/// [`token_request_body_ci`], with `read` for each of `ci_read` ([`CI_READ_PERMISSIONS`]).
pub fn token_request_body_with(repos: &[String], workflows: bool, ci_read: &[&str]) -> Value {
    let mut permissions: serde_json::Map<String, Value> = TOKEN_PERMISSIONS
        .iter()
        .map(|(name, level)| ((*name).to_owned(), json!(level)))
        .collect();
    if workflows {
        permissions.insert("workflows".to_owned(), json!("write"));
    }
    for name in ci_read {
        permissions.insert((*name).to_owned(), json!("read"));
    }
    json!({ "repositories": repos, "permissions": permissions })
}

/// The optional permissions to ask for, from the installation's `permissions` (`None` when its
/// answer had none: then all that are wanted): `workflows` only where it is `write`, each of
/// [`CI_READ_PERMISSIONS`] where it is `read` or `write`.
pub fn optional_permissions(
    installed: Option<&serde_json::Map<String, Value>>,
    workflows: bool,
) -> (bool, Vec<&'static str>) {
    let level = |name: &str| installed.map(|p| p.get(name).and_then(Value::as_str));
    let workflows = workflows && level("workflows").is_none_or(|l| l == Some("write"));
    let ci_read = CI_READ_PERMISSIONS
        .into_iter()
        .filter(|name| level(name).is_none_or(|l| matches!(l, Some("read" | "write"))))
        .collect();
    (workflows, ci_read)
}

/// `YYYY-MM-DDTHH:MM:SSZ` (GitHub's `expires_at`) as ms since the epoch.
pub fn parse_utc(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let num = |from: usize, to: usize| text.get(from..to)?.parse::<u64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, s) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let (y, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + s * 1000)
}

fn message_of(body: &Value) -> String {
    body.get("message")
        .and_then(Value::as_str)
        .unwrap_or("no message")
        .chars()
        .take(200)
        .collect()
}

impl<S: Rs256, H: GithubHttp> GithubApp<S, H> {
    pub fn new(key: AppKey, signer: S, http: H) -> Self {
        Self { key, signer, http }
    }

    /// A signed app JWT for `now_ms`.
    pub async fn jwt(&self, now_ms: u64) -> Result<String, ApiError> {
        let input = jwt_signing_input(self.key.app_id, now_ms);
        let signature = self
            .signer
            .sign(&self.key.pkcs8, input.as_bytes())
            .await
            .map_err(|error| {
                not_configured(format!(
                    "the GitHub App's private key ({PRIVATE_KEY_SECRET}) could not sign: {error}"
                ))
            })?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    async fn call(
        &self,
        method: &'static str,
        path: String,
        jwt: &str,
        body: Option<Value>,
    ) -> Result<GithubResponse, ApiError> {
        self.http
            .send(GithubRequest {
                method,
                path,
                bearer: jwt.to_owned(),
                body,
            })
            .await
            .map_err(|error| upstream(format!("GitHub could not be reached: {error}")))
    }

    /// The app's installation that covers `owner/repo`.
    pub async fn installation(&self, jwt: &str, owner: &str, repo: &str) -> Result<u64, ApiError> {
        Ok(self.installation_with(jwt, owner, repo).await?.0)
    }

    /// [`GithubApp::installation`], with the permissions it was given (`None` when the answer
    /// has none).
    pub async fn installation_with(
        &self,
        jwt: &str,
        owner: &str,
        repo: &str,
    ) -> Result<(u64, Option<serde_json::Map<String, Value>>), ApiError> {
        let answer = self
            .call(
                "GET",
                format!("/repos/{owner}/{repo}/installation"),
                jwt,
                None,
            )
            .await?;
        match answer.status {
            200 => {
                let id = answer
                    .body
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| upstream("GitHub's installation answer has no id"))?;
                let permissions = answer
                    .body
                    .get("permissions")
                    .and_then(Value::as_object)
                    .cloned();
                Ok((id, permissions))
            }
            404 => Err(ApiError::new(
                409,
                "conflict",
                format!(
                    "the GitHub App is not installed on {owner}/{repo}; install it on {owner}'s \
                     repos (docs/ops/github-app.md)"
                ),
            )),
            401 => Err(not_configured(format!(
                "GitHub refused the app JWT ({}): check {APP_ID_VAR} and {PRIVATE_KEY_SECRET}",
                message_of(&answer.body)
            ))),
            status => Err(upstream(format!(
                "GitHub answered {status} for the app's installation on {owner}: {}",
                message_of(&answer.body)
            ))),
        }
    }

    /// The app's slug, from `GET /app` with the app JWT; `None` on any failure.
    pub async fn app_slug(&self, now_ms: u64) -> Option<String> {
        let jwt = self.jwt(now_ms).await.ok()?;
        let answer = self.call("GET", "/app".to_owned(), &jwt, None).await.ok()?;
        (answer.status == 200)
            .then(|| answer.body.get("slug").and_then(Value::as_str))
            .flatten()
            .filter(|slug| super::accounts::valid_slug(slug))
            .map(str::to_owned)
    }

    /// See [`AppTokens::make_repo`]. The token it is made with can do that one thing, and is not kept.
    async fn new_repo(
        &self,
        installation: u64,
        (owner, name, description): (&str, &str, &str),
        now_ms: u64,
    ) -> Result<bool, ApiError> {
        let jwt = self.jwt(now_ms).await?;
        let path = format!("/app/installations/{installation}/access_tokens");
        let asked = json!({ "permissions": { "repository_creation": "write" } });
        let answer = self.call("POST", path, &jwt, Some(asked)).await?;
        let token = answer.body["token"].as_str().unwrap_or_default();
        if answer.status >= 300 || token.is_empty() || token.contains(['\r', '\n', '\0']) {
            return Err(upstream(format!(
                "GitHub gave no access to make a repo in {owner} ({}): {}",
                answer.status,
                message_of(&answer.body)
            )));
        }
        // With a first commit, so that there is a branch to clone.
        let body = json!({
            "name": name,
            "description": description,
            "private": true,
            "auto_init": true,
        });
        let path = format!("/orgs/{owner}/repos");
        let answer = self.call("POST", path, token, Some(body)).await?;
        match answer.status {
            201 => Ok(true),
            422 if answer.body.to_string().contains("already exists") => Ok(false),
            status => Err(upstream(format!(
                "GitHub didn't make the repo ({status}): {}",
                message_of(&answer.body)
            ))),
        }
    }

    /// An installation token for `owner`'s `repos` (names) with [`TOKEN_PERMISSIONS`].
    pub async fn mint(
        &self,
        owner: &str,
        repos: &[String],
        now_ms: u64,
    ) -> Result<AppToken, ApiError> {
        Ok(self.mint_ci(owner, repos, now_ms, false).await?.0)
    }

    /// [`GithubApp::mint`], asking for `workflows: write` too when `workflows`, and for read on
    /// CI results ([`CI_READ_PERMISSIONS`]), each only where the installation has it
    /// ([`optional_permissions`]). GitHub refuses a token for a permission the installation was
    /// not given (`422`): then it asks again without the CI reads, then without `workflows`
    /// (keeping the reads), then with neither, so one missing permission never takes the others
    /// and the workspace still starts. The answer says whether the token has `workflows`.
    pub async fn mint_ci(
        &self,
        owner: &str,
        repos: &[String],
        now_ms: u64,
        workflows: bool,
    ) -> Result<(AppToken, bool), ApiError> {
        let first = repos
            .first()
            .ok_or_else(|| ApiError::internal("a GitHub App token for no repos"))?;
        let jwt = self.jwt(now_ms).await?;
        let (installation, installed) = self.installation_with(&jwt, owner, first).await?;
        let path = format!("/app/installations/{installation}/access_tokens");
        let (workflows, ci_read) = optional_permissions(installed.as_ref(), workflows);
        let mut tries: Vec<(bool, &[&str])> = vec![(workflows, &ci_read)];
        if !ci_read.is_empty() {
            tries.push((workflows, &[]));
        }
        if workflows {
            if !ci_read.is_empty() {
                tries.push((false, &ci_read));
            }
            tries.push((false, &[]));
        }
        let mut granted = false;
        let mut answer = None;
        for (with_workflows, reads) in tries {
            let got = self
                .call(
                    "POST",
                    path.clone(),
                    &jwt,
                    Some(token_request_body_with(repos, with_workflows, reads)),
                )
                .await?;
            granted = with_workflows;
            let refused = got.status == 422;
            answer = Some(got);
            if !refused {
                break;
            }
        }
        let answer = answer.ok_or_else(|| ApiError::internal("no token request was made"))?;
        match answer.status {
            200 | 201 => {}
            404 | 422 => {
                return Err(ApiError::new(
                    409,
                    "conflict",
                    format!(
                        "the GitHub App cannot give a token for {owner}'s repos {} ({}); check \
                         that it is installed on each and has the permissions in \
                         docs/ops/github-app.md",
                        repos.join(", "),
                        message_of(&answer.body)
                    ),
                ));
            }
            status => {
                return Err(upstream(format!(
                    "GitHub answered {status} for an installation token for {owner}: {}",
                    message_of(&answer.body)
                )));
            }
        }
        let token = answer
            .body
            .get("token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && !t.contains(['\r', '\n', '\0']))
            .ok_or_else(|| upstream("GitHub's access-token answer has no token"))?
            .to_owned();
        let expires_ms = answer
            .body
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(parse_utc)
            .unwrap_or(now_ms + FALLBACK_TOKEN_MS);
        Ok((AppToken { token, expires_ms }, granted))
    }
}

impl<S: Rs256, H: GithubHttp> AppTokens for GithubApp<S, H> {
    fn token<'a>(
        &'a self,
        owner: &'a str,
        repos: &'a [String],
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<AppToken, ApiError>> + 'a>> {
        Box::pin(self.mint(owner, repos, now_ms))
    }

    fn token_ci<'a>(
        &'a self,
        owner: &'a str,
        repos: &'a [String],
        now_ms: u64,
        workflows: bool,
    ) -> CiToken<'a> {
        Box::pin(self.mint_ci(owner, repos, now_ms, workflows))
    }

    fn grant_key(&self) -> Option<[u8; 32]> {
        Some(self.key.grant_key())
    }

    fn make_repo<'a>(
        &'a self,
        installation: u64,
        what: (&'a str, &'a str, &'a str),
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(self.new_repo(installation, what, now_ms))
    }

    fn slug<'a>(&'a self, now_ms: u64) -> Pin<Box<dyn Future<Output = Option<String>> + 'a>> {
        Box::pin(self.app_slug(now_ms))
    }
}

/// The app as the Worker could not configure it: every token is this error (`503`).
#[derive(Debug, Clone)]
pub struct Unconfigured(pub ApiError);

impl AppTokens for Unconfigured {
    fn token<'a>(
        &'a self,
        _owner: &'a str,
        _repos: &'a [String],
        _now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<AppToken, ApiError>> + 'a>> {
        let error = self.0.clone();
        Box::pin(async move { Err(error) })
    }

    fn grant_key(&self) -> Option<[u8; 32]> {
        None
    }
}

// ---- refresh grants ---------------------------------------------------------------------------

/// What lets the Workspace Worker's outbound handler ask for fresh GitHub App tokens
/// (`POST /internal/workspaces/{id}/credentials/refresh`): the workspace, until when it holds,
/// and an HMAC over both and the sandbox machine's current credential, keyed from the app's
/// private key. It goes to the outbound handler's props only (never the container, D1 or a log)
/// and stops working when the workspace is started or woken again (a new machine credential),
/// stopped (the credential is revoked) or at `expires_ms` (the credential's expiry). Its `Debug`
/// hides the grant.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshGrant {
    pub org_id: String,
    pub workspace_id: String,
    pub expires_ms: u64,
    pub grant: String,
}

impl fmt::Debug for RefreshGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshGrant")
            .field("org_id", &self.org_id)
            .field("workspace_id", &self.workspace_id)
            .field("expires_ms", &self.expires_ms)
            .field("grant", &"<redacted>")
            .finish()
    }
}

fn grant_mac(
    key: &[u8; 32],
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    credential_hash: &str,
    expires_ms: u64,
) -> Hmac<Sha256> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(
        format!(
            "github-app refresh v1\n{org_id}\n{workspace_id}\n{machine_id}\n{credential_hash}\n{expires_ms}"
        )
        .as_bytes(),
    );
    mac
}

/// The grant for a workspace whose sandbox machine has `credential_hash`, expiring at
/// `expires_ms`: base64url of the HMAC-SHA256.
pub fn refresh_grant(
    key: &[u8; 32],
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    credential_hash: &str,
    expires_ms: u64,
) -> String {
    let mac = grant_mac(
        key,
        org_id,
        workspace_id,
        machine_id,
        credential_hash,
        expires_ms,
    );
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Checks a grant in constant time.
pub fn grant_ok(
    key: &[u8; 32],
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    credential_hash: &str,
    expires_ms: u64,
    grant: &str,
) -> bool {
    let Ok(given) = URL_SAFE_NO_PAD.decode(grant.as_bytes()) else {
        return false;
    };
    grant_mac(
        key,
        org_id,
        workspace_id,
        machine_id,
        credential_hash,
        expires_ms,
    )
    .verify_slice(&given)
    .is_ok()
}
