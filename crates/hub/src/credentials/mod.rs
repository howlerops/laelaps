//! M4-004: credentials bound to a cloud workspace, injected at the edge by the Workspace DO's
//! outbound handler (`workers/workspace/src/outbound.ts`) and never placed in the sandbox.
//!
//! A binding ties a credential to a workspace, a hostname and path prefixes, with the header it
//! goes in (`authorization: Bearer {}`, `x-api-key: {}`, git's `Basic {basic:x-access-token}`).
//! The credential is named, never stored here: `org_credential:<name>` is an org credential of
//! M2-002 (sealed in `org_secrets`), `secrets_store:<name>` a Cloudflare Secrets Store secret the
//! Workspace Worker reads through its binding `SS_<name>` (a binding per secret is static
//! wrangler config; see docs/ops/workspace-credentials.md).
//!
//! At each start and wake the hub [`resolve`]s the workspace's bindings (it decrypts org
//! credentials with the master key) and sends them in `StartRequest.credentials` /
//! `WakeRequest.credentials`; the DO hands them to the outbound handler's props and never
//! stores, logs or returns them. After a DO eviction they are gone with the container; the next
//! start or wake brings them again.
//!
//! Routes (served by the A2A Worker, `workspace_do::routes`), all admin and none returning a
//! value: `GET /v1/workspaces/{id}/credentials`, `GET|PUT|DELETE
//! /v1/workspaces/{id}/credentials/{binding}` (PUT and DELETE audited as
//! `workspace_credential.set` / `.delete`).
//!
//! A third source, `github_app` (M6-001b, `github::app`), names no stored value: at each start
//! and wake the A2A Worker mints a GitHub App installation token per repo owner for exactly the
//! repos the workspace's `github_app` bindings name, and gives each binding its owner's token
//! with its expiry. The Workspace Worker's outbound handler asks for fresh tokens before they run
//! out ([`refresh`], `POST /internal/workspaces/{id}/credentials/refresh`) with the refresh grant
//! a start or wake gives it ([`refresh_grant_for`]).
//!
//! GitHub is scoped by repo: a binding for `api.github.com` must name `/repos/<owner>/<repo>`
//! prefixes and one for `github.com` `/<owner>/<repo>` prefixes, and none may name an admin path
//! (hooks, deploy keys, collaborators, secrets, branch protection, settings). The outbound
//! handler refuses requests to admin paths on credential hosts as well.

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, text};
use crate::github::app::{AppTokens, RefreshGrant};
use crate::secrets::envelope::Keyring;
use crate::secrets::{MASTER_KEY_VAR, Revealed, reveal};
use crate::threads::ApiError;
use crate::workspace_do::CredentialRule;
use crate::workspaces::create::valid_hostname;

/// Most bindings one workspace has (the Workspace DO's `CREDENTIAL_LIMIT`).
pub const MAX_BINDINGS: usize = 32;
/// Most path prefixes one binding has (`CREDENTIAL_PATH_LIMIT`).
pub const MAX_PATHS: usize = 16;
const MAX_PATH_CHARS: usize = 512;
const MAX_FORMAT_CHARS: usize = 256;

/// The source prefix of an org credential (M2-002).
pub const ORG_CREDENTIAL: &str = "org_credential:";
/// The source prefix of a Secrets Store secret.
pub const SECRETS_STORE: &str = "secrets_store:";
/// The source of a GitHub App installation token (M6-001b), minted at each start and wake.
pub const GITHUB_APP: &str = crate::github::app::SOURCE;

/// Where a start or wake gets the values its bindings name: the master keys for org credentials
/// (M4-004) and the GitHub App for `github_app` bindings (M6-001b). `None` fails a start whose
/// workspace has such a binding (`503`). An `Option<&Keyring>` converts into one with no app.
/// `access` (M6-001c) is the check workspace creation makes before it gives a workspace GitHub
/// App access to a repo: that the creator's own connected GitHub accounts can push to it. Without
/// it such a creation is refused (`503`); starts and wakes do not use it.
#[derive(Clone, Copy, Default)]
pub struct Sources<'a> {
    pub keys: Option<&'a Keyring>,
    pub github: Option<&'a dyn AppTokens>,
    pub access: Option<&'a dyn crate::github::accounts::RepoAccess>,
}

impl std::fmt::Debug for Sources<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sources")
            .field("keys", &self.keys.map(|_| "<redacted>"))
            .field("github", &self.github)
            .field("access", &self.access.map(|_| "<set>"))
            .finish()
    }
}

impl<'a> From<Option<&'a Keyring>> for Sources<'a> {
    fn from(keys: Option<&'a Keyring>) -> Self {
        Self {
            keys,
            ..Self::default()
        }
    }
}

/// Headers a binding may not set: the host and hop-by-hop headers.
const FORBIDDEN_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
    "proxy-connection",
];

// Kept in step with workers/workspace/src/outbound.ts (REPO_ADMIN and REPO_ADMIN_UNDER).
const REPO_ADMIN: &[&str] = &[
    "hooks",
    "keys",
    "collaborators",
    "invitations",
    "environments",
    "rulesets",
    "transfer",
    "pages",
    "autolinks",
    "vulnerability-alerts",
    "automated-security-fixes",
    "private-vulnerability-reporting",
    "interaction-limits",
];
const REPO_ADMIN_UNDER: &[(&str, &[&str])] = &[
    (
        "actions",
        &["secrets", "variables", "permissions", "runners", "oidc"],
    ),
    ("dependabot", &["secrets"]),
    ("codespaces", &["secrets"]),
];

const COLUMNS: &str =
    "id, workspace_id, host, path_prefixes, header, format, source, created_at_ms, updated_at_ms";

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("workspace credentials: {error}"))
}

/// A binding id: 1 to 64 of `[a-z0-9_.-]`, starting with a letter or digit.
pub fn valid_binding_id(id: &str) -> bool {
    crate::secrets::valid_name(id)
}

/// A Secrets Store secret name: 1 to 255 of `[A-Za-z0-9_-]`.
fn valid_store_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A path prefix: absolute; no whitespace, control characters, `?`, `#`, `%` or `\`; no empty,
/// `.` or `..` segments; `*` only as a last `/*` (`/*` alone is every path).
pub fn path_problem(prefix: &str) -> Option<&'static str> {
    if prefix == "/*" {
        return None;
    }
    if prefix.is_empty() || prefix.chars().count() > MAX_PATH_CHARS {
        return Some("must be 1 to 512 characters");
    }
    if !prefix.starts_with('/') {
        return Some("must start with /");
    }
    let body = prefix.strip_suffix("/*").unwrap_or(prefix);
    if body
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "?#%\\*".contains(c))
    {
        return Some("must not contain whitespace, ?, #, %, \\ or * (except a last /*)");
    }
    let segments: Vec<&str> = body.split('/').skip(1).collect();
    let last = segments.len().saturating_sub(1);
    if segments
        .iter()
        .enumerate()
        .any(|(i, s)| *s == "." || *s == ".." || (s.is_empty() && i < last))
    {
        return Some("must not contain empty, . or .. segments");
    }
    None
}

/// Whether a path prefix names a GitHub admin path under `/repos/<owner>/<repo>` (its segments
/// after the repo), as the outbound handler refuses them.
fn repo_admin(rest: &[&str]) -> bool {
    let Some(first) = rest.first() else {
        return false;
    };
    if REPO_ADMIN.contains(first) {
        return true;
    }
    if let Some((_, under)) = REPO_ADMIN_UNDER.iter().find(|(name, _)| name == first) {
        return rest.get(1).is_some_and(|second| under.contains(second));
    }
    *first == "branches" && rest.get(2) == Some(&"protection")
}

/// For GitHub hosts: a prefix must be scoped to one repo and name no admin path.
pub fn github_scope_problem(host: &str, prefix: &str) -> Option<String> {
    let body = prefix.strip_suffix("/*").unwrap_or(prefix);
    let segments: Vec<&str> = body.split('/').skip(1).filter(|s| !s.is_empty()).collect();
    let named = |s: Option<&&str>| s.is_some_and(|s| !s.is_empty() && *s != "*");
    match host {
        "api.github.com" => {
            if segments.first() != Some(&"repos")
                || !named(segments.get(1))
                || !named(segments.get(2))
            {
                return Some(format!(
                    "{prefix}: api.github.com credentials must be scoped to /repos/<owner>/<repo>"
                ));
            }
            repo_admin(&segments[3..]).then(|| format!("{prefix}: names a GitHub admin path"))
        }
        "github.com" => {
            if !named(segments.first())
                || !named(segments.get(1))
                || segments.first() == Some(&"settings")
            {
                return Some(format!(
                    "{prefix}: github.com credentials must be scoped to /<owner>/<repo>"
                ));
            }
            (segments.get(2) == Some(&"settings"))
                .then(|| format!("{prefix}: names a GitHub admin path"))
        }
        _ => None,
    }
}

/// The `(owner, repo)` a GitHub path prefix is scoped to (`/repos/<o>/<r>/…` on api.github.com,
/// `/<o>/<r>[.git]/…` on github.com), or `None` for another host or an unscoped prefix.
pub fn github_repo<'p>(host: &str, prefix: &'p str) -> Option<(&'p str, &'p str)> {
    let body = prefix.strip_suffix("/*").unwrap_or(prefix);
    let mut segments = body.split('/').skip(1);
    let (owner, repo) = match host {
        "api.github.com" => {
            if segments.next() != Some("repos") {
                return None;
            }
            (segments.next()?, segments.next()?)
        }
        "github.com" => (segments.next()?, segments.next()?),
        _ => return None,
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    (!owner.is_empty() && !repo.is_empty() && owner != "*" && repo != "*").then_some((owner, repo))
}

/// A header format holds exactly one placeholder, `{}` or `{basic:USER}`, and is one line.
pub fn format_problem(format: &str) -> Option<&'static str> {
    if format.is_empty() || format.chars().count() > MAX_FORMAT_CHARS {
        return Some("format must be 1 to 256 characters");
    }
    if format.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
        return Some("format must be one line");
    }
    let braces = format.chars().filter(|c| *c == '{' || *c == '}').count();
    let plain = format.matches("{}").count();
    let basic = format
        .match_indices("{basic:")
        .filter(|(at, _)| {
            format[at + 7..]
                .find('}')
                .is_some_and(|end| !format[at + 7..at + 7 + end].contains([':', '{']))
        })
        .count();
    if braces != 2 || plain + basic != 1 {
        return Some("format must hold exactly one {} or {basic:USER}");
    }
    None
}

fn header_ok(header: &str) -> bool {
    (1..=64).contains(&header.len())
        && header
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !header.starts_with('-')
        && !FORBIDDEN_HEADERS.contains(&header)
}

/// A checked binding body ([`checked`]).
#[derive(Debug, Clone)]
pub struct Binding {
    host: String,
    paths: Vec<String>,
    header: String,
    format: String,
    source: String,
}

impl Binding {
    /// The host the outbound handler injects this binding on.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// What it binds, as JSON: two bindings with the same shape do the same. It names its credential
    /// and never holds it.
    pub(crate) fn shape(&self) -> Value {
        json!([self.host, self.paths, self.header, self.format, self.source])
    }
}

fn parse_body(body: &Value) -> Result<Binding, ApiError> {
    let object = body
        .as_object()
        .ok_or_else(|| ApiError::invalid_request("body must be a JSON object"))?;
    if let Some(field) = object
        .keys()
        .find(|k| !["host", "paths", "header", "format", "source"].contains(&k.as_str()))
    {
        return Err(ApiError::invalid_request(format!(
            "unknown field {field} (a binding names its credential in source, never holds it)"
        )));
    }
    let host = object
        .get("host")
        .and_then(Value::as_str)
        .filter(|h| valid_hostname(h))
        .ok_or_else(|| ApiError::invalid_request("host must be a lowercase hostname"))?;
    if host == "hub.internal" {
        return Err(ApiError::invalid_request("host must not be hub.internal"));
    }
    // A person's own sign-in to Claude Code (M4-008b) goes to these hosts with Claude Code's own
    // headers; Laelaps never puts a credential on them, nor takes one off.
    if crate::workspaces::create::CLAUDE_SIGN_IN_HOSTS.contains(&host) {
        return Err(ApiError::invalid_request(format!(
            "host {host} is Claude's sign-in host: Claude Code signs in there by itself, so no credential may be bound to it"
        )));
    }
    // Likewise the ChatGPT sign-in of Codex, omp and Teumi (M4-009a).
    if crate::workspaces::create::OPENAI_SIGN_IN_HOSTS.contains(&host) {
        return Err(ApiError::invalid_request(format!(
            "host {host} is OpenAI's sign-in host: the agents sign in there by themselves, so no credential may be bound to it"
        )));
    }
    let list = object
        .get("paths")
        .and_then(Value::as_array)
        .filter(|l| (1..=MAX_PATHS).contains(&l.len()))
        .ok_or_else(|| {
            ApiError::invalid_request(format!("paths must hold 1 to {MAX_PATHS} path prefixes"))
        })?;
    let mut paths = Vec::with_capacity(list.len());
    for entry in list {
        let prefix = entry
            .as_str()
            .ok_or_else(|| ApiError::invalid_request("paths must be strings"))?;
        if let Some(problem) = path_problem(prefix) {
            return Err(ApiError::invalid_request(format!(
                "path {prefix} {problem}"
            )));
        }
        if let Some(problem) = github_scope_problem(host, prefix) {
            return Err(ApiError::invalid_request(problem));
        }
        if !paths.iter().any(|p| p == prefix) {
            paths.push(prefix.to_owned());
        }
    }
    let header = object
        .get("header")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|h| header_ok(h))
        .ok_or_else(|| {
            ApiError::invalid_request(
                "header must be a header name (letters, digits, -) other than host and hop-by-hop headers",
            )
        })?;
    let format = match object.get("format") {
        None | Some(Value::Null) if header == "authorization" => "Bearer {}".to_owned(),
        None | Some(Value::Null) => "{}".to_owned(),
        Some(value) => value
            .as_str()
            .ok_or_else(|| ApiError::invalid_request("format must be a string"))?
            .to_owned(),
    };
    if let Some(problem) = format_problem(&format) {
        return Err(ApiError::invalid_request(problem));
    }
    let source = object
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| {
            s.strip_prefix(ORG_CREDENTIAL)
                .is_some_and(crate::secrets::valid_name)
                || s.strip_prefix(SECRETS_STORE).is_some_and(valid_store_name)
                || *s == GITHUB_APP
        })
        .ok_or_else(|| {
            ApiError::invalid_request(
                "source must be org_credential:<name> (an org credential), secrets_store:<name> (a Secrets Store secret) or github_app (a GitHub App installation token)",
            )
        })?;
    if source == GITHUB_APP {
        // One installation token per owner: a binding's paths all name repos of one owner.
        let mut owners = paths
            .iter()
            .filter_map(|p| github_repo(host, p).map(|(o, _)| o));
        let first = owners.next();
        if first.is_none() || owners.any(|o| !o.eq_ignore_ascii_case(first.unwrap_or_default())) {
            return Err(ApiError::invalid_request(
                "a github_app binding is for github.com or api.github.com, with paths of one owner's repos",
            ));
        }
    }
    Ok(Binding {
        host: host.to_owned(),
        paths,
        header,
        format,
        source: source.to_owned(),
    })
}

fn view(row: &Row) -> Result<Value, ApiError> {
    let paths = text(row, "path_prefixes")
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!([]));
    Ok(json!({
        "id": text(row, "id").map_err(db_error)?,
        "workspace_id": text(row, "workspace_id").map_err(db_error)?,
        "host": text(row, "host").map_err(db_error)?,
        "paths": paths,
        "header": text(row, "header").map_err(db_error)?,
        "format": text(row, "format").map_err(db_error)?,
        "source": text(row, "source").map_err(db_error)?,
        "created_at_ms": int(row, "created_at_ms").map_err(db_error)?,
        "updated_at_ms": int(row, "updated_at_ms").map_err(db_error)?,
    }))
}

/// [`check`], and the workspace is the caller's own: its tasks work with what is bound to it.
async fn check_own(db: &impl Db, caller: &Principal, workspace_id: &str) -> Result<(), ApiError> {
    check(db, caller, workspace_id).await?;
    let rows = db
        .query(
            "SELECT owner_user_id FROM workspaces WHERE id = ? AND org_id = ?",
            &[workspace_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let owner = rows
        .first()
        .and_then(|row| row.get("owner_user_id")?.as_str());
    if owner.is_some_and(|owner| owner != caller.user_id) {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the workspace's owner may change its credentials",
        ));
    }
    Ok(())
}

/// The caller is an admin and the workspace is one of the org's cloud workspaces, not archived.
async fn check(db: &impl Db, caller: &Principal, workspace_id: &str) -> Result<(), ApiError> {
    caller.require(Role::Admin)?;
    let found = db
        .query(
            "SELECT 1 AS found FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud' \
             AND status != 'archived'",
            &[workspace_id.into(), caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    if found.is_empty() {
        return Err(ApiError::new(404, "not_found", "no such workspace"));
    }
    Ok(())
}

async fn load(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
    binding_id: &str,
) -> Result<Option<Row>, ApiError> {
    Ok(db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? \
                 AND id = ?"
            ),
            &[org_id.into(), workspace_id.into(), binding_id.into()],
        )
        .await
        .map_err(db_error)?
        .into_iter()
        .next())
}

/// `GET /v1/workspaces/{id}/credentials`: the workspace's bindings, never a value. Admin.
pub async fn list(db: &impl Db, caller: &Principal, workspace_id: &str) -> Result<Value, ApiError> {
    check(db, caller, workspace_id).await?;
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? \
                 ORDER BY id"
            ),
            &[caller.org_id.as_str().into(), workspace_id.into()],
        )
        .await
        .map_err(db_error)?;
    let credentials = rows.iter().map(view).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "credentials": credentials }))
}

/// `GET /v1/workspaces/{id}/credentials/{binding}`. Admin.
pub async fn get(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    binding_id: &str,
) -> Result<Value, ApiError> {
    check(db, caller, workspace_id).await?;
    let row = load(db, &caller.org_id, workspace_id, binding_id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no credential binding {binding_id}")))?;
    Ok(json!({ "credential": view(&row)? }))
}

/// Checks a binding's id and body, and that the org credential it names exists and is the
/// caller's own.
pub async fn checked(
    db: &impl Db,
    caller: &Principal,
    binding_id: &str,
    body: &Value,
) -> Result<Binding, ApiError> {
    if !valid_binding_id(binding_id) {
        return Err(ApiError::invalid_request(
            "binding id must be 1-64 of [a-z0-9_.-], starting with a letter or digit",
        ));
    }
    let binding = parse_body(body)?;
    if let Some(name) = binding.source.strip_prefix(ORG_CREDENTIAL) {
        crate::secrets::usable(db, caller, name).await?;
    }
    // Secrets Store has no person on record for a secret: whoever runs the hub put it there.
    if binding.source.starts_with(SECRETS_STORE) && caller.role != Role::Owner {
        return Err(ApiError::new(
            403,
            "forbidden",
            "only the org's owner may use a Secrets Store secret: add a credential of your own",
        ));
    }
    Ok(binding)
}

/// The `credentials` of `POST /v1/workspaces`: an object of binding id to binding body, each
/// checked as by [`put`] (at most [`MAX_BINDINGS`]). Missing is none.
pub async fn checked_many(
    db: &impl Db,
    caller: &Principal,
    value: Option<&Value>,
) -> Result<Vec<(String, Binding)>, ApiError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let object = value.as_object().ok_or_else(|| {
        ApiError::invalid_request("credentials must be an object of binding id to binding")
    })?;
    if object.len() > MAX_BINDINGS {
        return Err(ApiError::invalid_request(format!(
            "credentials has more than {MAX_BINDINGS} bindings"
        )));
    }
    let mut out = Vec::with_capacity(object.len());
    for (id, body) in object {
        out.push((id.clone(), checked(db, caller, id, body).await?));
    }
    Ok(out)
}

/// `PUT /v1/workspaces/{id}/credentials/{binding}` `{host, paths, header, format?, source}`:
/// creates (`201`) or replaces (`200`) a binding. The named org credential must exist. Admin;
/// audited. Takes effect at the workspace's next start or wake. A binding on `api.anthropic.com`
/// (a Claude API key) is refused on a workspace that copies a sign-in or waits to launch a
/// `claude-code` task (M4-009d, `workspaces::claude_key`); the route also asks the workspace's DO.
#[allow(clippy::too_many_arguments)]
pub async fn put(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    binding_id: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    check_own(db, caller, workspace_id).await?;
    let binding = checked(db, caller, binding_id, body).await?;
    // M4-009d: a Claude API key never joins the Claude plan's sign-in in one workspace.
    if binding.host() == crate::workspaces::claude_key::ANTHROPIC_HOST {
        crate::workspaces::claude_key::check_binding_add(db, &caller.org_id, workspace_id).await?;
    }
    store(
        db,
        caller,
        workspace_id,
        binding_id,
        &binding,
        now_ms,
        request_id,
    )
    .await
}

/// Writes a checked binding of a workspace the caller may change (create or replace). Audited.
#[allow(clippy::too_many_arguments)]
pub async fn store(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    binding_id: &str,
    binding: &Binding,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let existing = load(db, &caller.org_id, workspace_id, binding_id).await?;
    if existing.is_none() {
        let count = db
            .query(
                "SELECT count(*) AS n FROM workspace_credentials WHERE org_id = ? AND workspace_id = ?",
                &[caller.org_id.as_str().into(), workspace_id.into()],
            )
            .await
            .map_err(db_error)?;
        let n = count
            .first()
            .map(|row| int(row, "n"))
            .transpose()
            .map_err(db_error)?
            .unwrap_or(0);
        if n >= MAX_BINDINGS as i64 {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("the workspace has {MAX_BINDINGS} credential bindings, the most it keeps"),
            ));
        }
    }
    let paths = serde_json::to_string(&binding.paths).unwrap_or_else(|_| "[]".to_owned());
    db.execute(
        "INSERT INTO workspace_credentials (org_id, workspace_id, id, host, path_prefixes, header, \
         format, source, created_by_user_id, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, (SELECT id FROM users WHERE id = ?), ?, ?) \
         ON CONFLICT (workspace_id, id) DO UPDATE SET host = excluded.host, \
         path_prefixes = excluded.path_prefixes, header = excluded.header, \
         format = excluded.format, source = excluded.source, updated_at_ms = excluded.updated_at_ms",
        &[
            caller.org_id.as_str().into(),
            workspace_id.into(),
            binding_id.into(),
            binding.host.as_str().into(),
            paths.as_str().into(),
            binding.header.as_str().into(),
            binding.format.as_str().into(),
            binding.source.as_str().into(),
            caller.user_id.as_str().into(),
            Param::Int(now_ms),
            Param::Int(now_ms),
        ],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace_credential.set",
            "workspace",
            workspace_id,
            request_id,
            json!({
                "binding": binding_id,
                "host": binding.host,
                "paths": binding.paths,
                "header": binding.header,
                "source": binding.source,
                "replaced": existing.is_some(),
            }),
        ),
    )
    .await?;
    let row = load(db, &caller.org_id, workspace_id, binding_id)
        .await?
        .ok_or_else(|| ApiError::internal("credential binding vanished after its write"))?;
    let status = if existing.is_some() { 200 } else { 201 };
    Ok((status, json!({ "credential": view(&row)? })))
}

/// `DELETE /v1/workspaces/{id}/credentials/{binding}`. Admin; audited. A running workspace keeps
/// the credential until its next start or wake.
pub async fn delete(
    db: &impl Db,
    caller: &Principal,
    workspace_id: &str,
    binding_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    check_own(db, caller, workspace_id).await?;
    let removed = db
        .execute(
            "DELETE FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? AND id = ?",
            &[
                caller.org_id.as_str().into(),
                workspace_id.into(),
                binding_id.into(),
            ],
        )
        .await
        .map_err(db_error)?;
    if removed == 0 {
        return Err(ApiError::not_found(format!(
            "no credential binding {binding_id}"
        )));
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace_credential.delete",
            "workspace",
            workspace_id,
            request_id,
            json!({ "binding": binding_id }),
        ),
    )
    .await?;
    Ok(json!({ "deleted": binding_id }))
}

/// The rules a start or wake of `workspace_id` gives its outbound handler: each binding with its
/// org credential decrypted, its Secrets Store secret's name, or (`github_app`) a GitHub App
/// installation token for its owner with the token's expiry. A binding whose org credential is
/// gone fails the start (`409`), as does one that needs the master key or the GitHub App when
/// the Worker has none (`503`): a workspace never starts without a credential it was given.
pub async fn resolve<'s>(
    db: &impl Db,
    sources: impl Into<Sources<'s>>,
    org_id: &str,
    workspace_id: &str,
    now_ms: u64,
) -> Result<Vec<CredentialRule>, ApiError> {
    let Sources {
        keys,
        github,
        access,
    } = sources.into();
    let rows = bindings_of(db, org_id, workspace_id).await?;
    recheck_push(db, access, org_id, workspace_id, &rows, now_ms).await?;
    let (tokens, off) = org_github_tokens(db, org_id, &rows, github, now_ms).await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in &rows {
        let id = text(row, "id").map_err(db_error)?;
        let source = text(row, "source").map_err(db_error)?;
        let host = text(row, "host").map_err(db_error)?;
        let paths = paths_of(row, &id)?;
        let mut expires_ms = None;
        let (value, secret) = if let Some(name) = source.strip_prefix(SECRETS_STORE) {
            (None, Some(name.to_owned()))
        } else if source == GITHUB_APP {
            let token = token_for(&tokens, &off, &host, &paths, &id)?;
            expires_ms = Some(token.expires_ms);
            (Some(token.token.clone()), None)
        } else {
            let name = source.strip_prefix(ORG_CREDENTIAL).unwrap_or_default();
            let keys = keys.ok_or_else(|| {
                ApiError::new(
                    503,
                    "not_configured",
                    format!(
                        "credential binding {id} needs the master key ({MASTER_KEY_VAR}), which \
                         this Worker does not have; see docs/ops/workspace-credentials.md"
                    ),
                )
            })?;
            match reveal(db, keys, org_id, name).await? {
                Some(Revealed::Value(value)) => (Some(value), None),
                Some(Revealed::StoreSecret(secret)) => (None, Some(secret)),
                None => {
                    return Err(ApiError::new(
                        409,
                        "conflict",
                        format!(
                            "credential binding {id} names org credential {name}, which no longer exists"
                        ),
                    ));
                }
            }
        };
        rules.push(CredentialRule {
            id,
            host,
            paths,
            header: text(row, "header").map_err(db_error)?,
            format: text(row, "format").map_err(db_error)?,
            value,
            secret,
            expires_ms,
        });
    }
    Ok(rules)
}

/// The workspace owner's GitHub push access to each repo of its `github_app` bindings, asked
/// again at every start, wake and token refresh (`access`, none in tests that pass none): the
/// App's token reaches whatever its installation covers, so it follows the repos' own rules
/// only while the owner can still push. A clear no refuses (`403`, naming the repo); an answer
/// GitHub could not give lets it go on, so an outage doesn't stop the work.
async fn recheck_push(
    db: &impl Db,
    access: Option<&dyn crate::github::accounts::RepoAccess>,
    org_id: &str,
    workspace_id: &str,
    rows: &[Row],
    now_ms: u64,
) -> Result<(), ApiError> {
    let Some(access) = access else {
        return Ok(());
    };
    let mut repos: Vec<String> = Vec::new();
    for row in rows {
        if text(row, "source").map_err(db_error)? != GITHUB_APP {
            continue;
        }
        let id = text(row, "id").map_err(db_error)?;
        let host = text(row, "host").map_err(db_error)?;
        for prefix in paths_of(row, &id)? {
            if let Some((owner, repo)) = github_repo(&host, &prefix) {
                let full = format!("{owner}/{repo}");
                if !repos.iter().any(|r| r.eq_ignore_ascii_case(&full)) {
                    repos.push(full);
                }
            }
        }
    }
    if repos.is_empty() {
        return Ok(());
    }
    let owner = db
        .query(
            "SELECT owner_user_id FROM workspaces WHERE id = ? AND org_id = ?",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    let Some(owner) = owner
        .first()
        .and_then(|row| row.get("owner_user_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(());
    };
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    for repo in &repos {
        if let Ok(None) = access.push_check(&owner, repo, now).await {
            return Err(ApiError::new(
                403,
                "forbidden",
                format!(
                    "the workspace's owner can no longer push to {repo} on GitHub, so the \
                     workspace no longer gets access to it"
                ),
            ));
        }
    }
    Ok(())
}

async fn bindings_of(db: &impl Db, org_id: &str, workspace_id: &str) -> Result<Vec<Row>, ApiError> {
    db.query(
        &format!(
            "SELECT {COLUMNS} FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? \
             ORDER BY id"
        ),
        &[org_id.into(), workspace_id.into()],
    )
    .await
    .map_err(db_error)
}

fn paths_of(row: &Row, id: &str) -> Result<Vec<String>, ApiError> {
    serde_json::from_str::<Vec<String>>(&text(row, "path_prefixes").map_err(db_error)?)
        .map_err(|e| ApiError::internal(format!("credential binding {id}: {e}")))
}

/// One installation token per repo owner (lowercased), for the repos the `github_app` bindings
/// in `rows` name, in the order they first appear. No `github_app` binding asks for nothing.
/// A minted token: for the owner (lowercase), and whether it was asked with the `workflows`
/// permission (the repos' CI-file switch is on, [`crate::github::ci_files`]).
type GithubTokens = Vec<((String, bool), crate::github::app::AppToken)>;

/// [`github_tokens`] for `org_id`'s switches, noting which owners' installations refused the
/// `workflows` permission ([`crate::github::ci_files::note_grants`]).
async fn org_github_tokens(
    db: &impl Db,
    org_id: &str,
    rows: &[Row],
    github: Option<&dyn AppTokens>,
    now_ms: u64,
) -> Result<(GithubTokens, Vec<String>), ApiError> {
    if !rows
        .iter()
        .any(|row| text(row, "source").is_ok_and(|s| s == GITHUB_APP))
    {
        return Ok((Vec::new(), Vec::new()));
    }
    let off = crate::github::ci_files::off_repos(db, org_id).await?;
    let (tokens, grants) = github_tokens(rows, github, &off, now_ms).await?;
    crate::github::ci_files::note_grants(db, org_id, &grants, now_ms).await?;
    Ok((tokens, off))
}

/// One token per owner and switch state: the repos whose CI-file switch is on get one with
/// `workflows` asked for, the rest (in `off`) one without. Also the owners asked for it, and
/// whether each was given it.
async fn github_tokens(
    rows: &[Row],
    github: Option<&dyn AppTokens>,
    off: &[String],
    now_ms: u64,
) -> Result<(GithubTokens, Vec<(String, bool)>), ApiError> {
    // owner as first written, (lowercased owner, workflows), repo names
    let mut wanted: Vec<(String, (String, bool), Vec<String>)> = Vec::new();
    for row in rows {
        if text(row, "source").map_err(db_error)? != GITHUB_APP {
            continue;
        }
        let id = text(row, "id").map_err(db_error)?;
        let host = text(row, "host").map_err(db_error)?;
        for prefix in paths_of(row, &id)? {
            let Some((owner, repo)) = github_repo(&host, &prefix) else {
                return Err(ApiError::internal(format!(
                    "github_app binding {id} has a path that names no repo"
                )));
            };
            let key = (
                owner.to_ascii_lowercase(),
                crate::github::ci_files::allowed(off, owner, repo),
            );
            let at = match wanted.iter().position(|(_, k, _)| *k == key) {
                Some(at) => at,
                None => {
                    wanted.push((owner.to_owned(), key, Vec::new()));
                    wanted.len() - 1
                }
            };
            let repos = &mut wanted[at].2;
            if !repos.iter().any(|r| r.eq_ignore_ascii_case(repo)) {
                repos.push(repo.to_owned());
            }
        }
    }
    if wanted.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let github = github.ok_or_else(|| {
        ApiError::new(
            503,
            "not_configured",
            format!(
                "the workspace's GitHub access is the GitHub App, which this Worker does not \
                 have ({} and {}); see docs/ops/github-app.md",
                crate::github::app::APP_ID_VAR,
                crate::github::app::PRIVATE_KEY_SECRET
            ),
        )
    })?;
    let mut tokens = Vec::with_capacity(wanted.len());
    let mut grants: Vec<(String, bool)> = Vec::new();
    for (owner, key, repos) in &wanted {
        let token = if key.1 {
            let (token, granted) = github.token_ci(owner, repos, now_ms, true).await?;
            match grants
                .iter_mut()
                .find(|(o, _)| o.eq_ignore_ascii_case(owner))
            {
                Some(seen) => seen.1 &= granted,
                None => grants.push((owner.clone(), granted)),
            }
            token
        } else {
            github.token(owner, repos, now_ms).await?
        };
        tokens.push((key.clone(), token));
    }
    Ok((tokens, grants))
}

fn token_for<'t>(
    tokens: &'t [((String, bool), crate::github::app::AppToken)],
    off: &[String],
    host: &str,
    paths: &[String],
    id: &str,
) -> Result<&'t crate::github::app::AppToken, ApiError> {
    let key = paths
        .first()
        .and_then(|p| github_repo(host, p))
        .map(|(owner, repo)| {
            (
                owner.to_ascii_lowercase(),
                crate::github::ci_files::allowed(off, owner, repo),
            )
        })
        .unwrap_or_default();
    tokens
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, token)| token)
        .ok_or_else(|| ApiError::internal(format!("no GitHub App token for binding {id}")))
}

/// The refresh grant a start or wake gives the outbound handler with `rules` (M6-001b), for the
/// sandbox machine credential just issued: `None` when no rule is a GitHub App token, or no app
/// is configured to key it.
pub fn refresh_grant_for<'s>(
    sources: impl Into<Sources<'s>>,
    rules: &[CredentialRule],
    org_id: &str,
    workspace_id: &str,
    machine_id: &str,
    credential_hash: &str,
    expires_ms: u64,
) -> Option<RefreshGrant> {
    if !rules.iter().any(|r| r.expires_ms.is_some()) {
        return None;
    }
    let key = sources.into().github?.grant_key()?;
    Some(RefreshGrant {
        org_id: org_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        expires_ms,
        grant: crate::github::app::refresh_grant(
            &key,
            org_id,
            workspace_id,
            machine_id,
            credential_hash,
            expires_ms,
        ),
    })
}

/// Whether `grant` holds for `workspace_id` now (M6-001b): the workspace is one of the org's live
/// cloud workspaces, and the grant matches its sandbox machine credential, which is not revoked.
/// `403` otherwise; `503` when the GitHub App is not configured.
async fn check_grant(
    db: &impl Db,
    github: Option<&dyn AppTokens>,
    workspace_id: &str,
    grant: &RefreshGrant,
    now_ms: u64,
) -> Result<(), ApiError> {
    let refused = || ApiError::new(403, "forbidden", "the refresh grant does not hold");
    if grant.workspace_id != workspace_id || now_ms >= grant.expires_ms {
        return Err(refused());
    }
    let org_id = grant.org_id.as_str();
    let live = db
        .query(
            "SELECT 1 AS found FROM workspaces WHERE id = ? AND org_id = ? AND kind = 'cloud' \
             AND status != 'archived'",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    if live.is_empty() {
        return Err(refused());
    }
    let machine_id = crate::workspace_do::credential::sandbox_machine_id(org_id, workspace_id);
    let machine = db
        .query(
            "SELECT credential_hash, revoked_at FROM machines WHERE id = ? AND org_id = ? \
             AND kind = 'sandbox'",
            &[machine_id.as_str().into(), org_id.into()],
        )
        .await
        .map_err(db_error)?;
    let Some(machine) = machine.first() else {
        return Err(refused());
    };
    if machine.get("revoked_at").is_some_and(|v| !v.is_null()) {
        return Err(refused());
    }
    let credential_hash = text(machine, "credential_hash").map_err(db_error)?;
    let key = github.and_then(|g| g.grant_key()).ok_or_else(|| {
        ApiError::new(
            503,
            "not_configured",
            "the GitHub App is not configured on this Worker; see docs/ops/github-app.md",
        )
    })?;
    if !crate::github::app::grant_ok(
        &key,
        org_id,
        workspace_id,
        &machine_id,
        &credential_hash,
        grant.expires_ms,
        &grant.grant,
    ) {
        return Err(refused());
    }
    Ok(())
}

/// The repos (`owner/name`) the workspace's `github_app` bindings name.
pub async fn workspace_repos(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<Vec<String>, ApiError> {
    let mut repos: Vec<String> = Vec::new();
    for row in bindings_of(db, org_id, workspace_id).await? {
        if text(&row, "source").map_err(db_error)? != GITHUB_APP {
            continue;
        }
        let id = text(&row, "id").map_err(db_error)?;
        let host = text(&row, "host").map_err(db_error)?;
        for prefix in paths_of(&row, &id)? {
            if let Some((owner, repo)) = github_repo(&host, &prefix) {
                let full = format!("{owner}/{repo}");
                if !repos.iter().any(|r| r.eq_ignore_ascii_case(&full)) {
                    repos.push(full);
                }
            }
        }
    }
    Ok(repos)
}

/// `POST /internal/workspaces/{id}/credentials/push` `{grant…, repo}` (M1A-017f): the outbound
/// handler's ask, before a push to `repo` on github.com, for a token with the `workflows`
/// permission. Given only where the repo's CI-file switch is off and the workspace's owner said
/// yes to a CI change there within the hour ([`crate::github::ci_files::allow`]): then a token for
/// that one repo, used for that push and never kept. `{value: null}` otherwise, and the push
/// goes with the workspace's usual token. The same grant check as [`refresh`].
pub async fn push_token(
    db: &impl Db,
    github: Option<&dyn AppTokens>,
    workspace_id: &str,
    grant: &RefreshGrant,
    repo: &str,
    now_ms: u64,
) -> Result<Value, ApiError> {
    check_grant(db, github, workspace_id, grant, now_ms).await?;
    let org_id = grant.org_id.as_str();
    let none = || Ok(json!({ "value": null }));
    let Some(full) = workspace_repos(db, org_id, workspace_id)
        .await?
        .into_iter()
        .find(|r| r.eq_ignore_ascii_case(repo))
    else {
        return none();
    };
    let Some((owner, name)) = full.split_once('/') else {
        return none();
    };
    let off = crate::github::ci_files::off_repos(db, org_id).await?;
    if crate::github::ci_files::allowed(&off, owner, name)
        || !crate::github::ci_files::granted(db, org_id, workspace_id, &full, now_ms).await?
    {
        return none();
    }
    let Some(github) = github else {
        return none();
    };
    let repos = [name.to_owned()];
    let (token, has) = github.token_ci(owner, &repos, now_ms, true).await?;
    crate::github::ci_files::note_grants(db, org_id, &[(owner.to_owned(), has)], now_ms).await?;
    if !has {
        return Ok(json!({ "value": null, "missing": crate::github::ci_files::WORKFLOWS }));
    }
    Ok(json!({ "value": token.token, "expiresMs": token.expires_ms }))
}

/// `POST /internal/workspaces/{id}/credentials/refresh` `{orgId, workspaceId, expiresMs, grant}`
/// (M6-001b): fresh GitHub App tokens for the workspace's `github_app` bindings, as
/// `{credentials: [CredentialRule…]}` with `value` and `expiresMs`. Only the Workspace Worker's
/// outbound handler reaches it (its `A2A` service binding; this Worker has no public URL and the
/// hub forwards no `/internal` path), and it holds only for a grant that matches the workspace's
/// sandbox machine credential now (a start or wake since makes a new one), while that credential
/// is not revoked (a stop) or expired: `403` otherwise. The answer goes to the outbound handler's
/// memory only; nothing is stored or logged.
pub async fn refresh(
    db: &impl Db,
    github: Option<&dyn AppTokens>,
    access: Option<&dyn crate::github::accounts::RepoAccess>,
    workspace_id: &str,
    grant: &RefreshGrant,
    now_ms: u64,
) -> Result<Value, ApiError> {
    check_grant(db, github, workspace_id, grant, now_ms).await?;
    let org_id = grant.org_id.as_str();
    let rows: Vec<Row> = bindings_of(db, org_id, workspace_id)
        .await?
        .into_iter()
        .filter(|row| text(row, "source").is_ok_and(|s| s == GITHUB_APP))
        .collect();
    recheck_push(db, access, org_id, workspace_id, &rows, now_ms).await?;
    let rules = resolve_rows(db, org_id, &rows, github, now_ms).await?;
    Ok(json!({ "credentials": rules }))
}

/// The `github_app` rules of `rows`, freshly minted.
async fn resolve_rows(
    db: &impl Db,
    org_id: &str,
    rows: &[Row],
    github: Option<&dyn AppTokens>,
    now_ms: u64,
) -> Result<Vec<CredentialRule>, ApiError> {
    let (tokens, off) = org_github_tokens(db, org_id, rows, github, now_ms).await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let id = text(row, "id").map_err(db_error)?;
        let host = text(row, "host").map_err(db_error)?;
        let paths = paths_of(row, &id)?;
        let token = token_for(&tokens, &off, &host, &paths, &id)?;
        rules.push(CredentialRule {
            value: Some(token.token.clone()),
            expires_ms: Some(token.expires_ms),
            header: text(row, "header").map_err(db_error)?,
            format: text(row, "format").map_err(db_error)?,
            secret: None,
            id,
            host,
            paths,
        });
    }
    Ok(rules)
}
