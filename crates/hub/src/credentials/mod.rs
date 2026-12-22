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
//! GitHub is scoped by repo: a binding for `api.github.com` must name `/repos/<owner>/<repo>`
//! prefixes and one for `github.com` `/<owner>/<repo>` prefixes, and none may name an admin path
//! (hooks, deploy keys, collaborators, secrets, branch protection, settings). The outbound
//! handler refuses requests to admin paths on credential hosts as well.

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Param, Role, Row, int, text};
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
        })
        .ok_or_else(|| {
            ApiError::invalid_request(
                "source must be org_credential:<name> (an org credential) or secrets_store:<name> (a Secrets Store secret)",
            )
        })?;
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

/// Checks a binding's id and body, and that the org credential it names exists.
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
        let found = db
            .query(
                "SELECT 1 AS found FROM org_secrets WHERE org_id = ? AND name = ?",
                &[caller.org_id.as_str().into(), name.into()],
            )
            .await
            .map_err(db_error)?;
        if found.is_empty() {
            return Err(ApiError::not_found(format!("no org credential {name}")));
        }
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
/// audited. Takes effect at the workspace's next start or wake.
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
    check(db, caller, workspace_id).await?;
    let binding = checked(db, caller, binding_id, body).await?;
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
    check(db, caller, workspace_id).await?;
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
/// org credential decrypted, or its Secrets Store secret's name. A binding whose org credential
/// is gone fails the start (`409`), as does one that needs the master key when none is set
/// (`503`): a workspace never starts without a credential it was given.
pub async fn resolve(
    db: &impl Db,
    keys: Option<&Keyring>,
    org_id: &str,
    workspace_id: &str,
) -> Result<Vec<CredentialRule>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM workspace_credentials WHERE org_id = ? AND workspace_id = ? \
                 ORDER BY id"
            ),
            &[org_id.into(), workspace_id.into()],
        )
        .await
        .map_err(db_error)?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in &rows {
        let id = text(row, "id").map_err(db_error)?;
        let source = text(row, "source").map_err(db_error)?;
        let (value, secret) = if let Some(name) = source.strip_prefix(SECRETS_STORE) {
            (None, Some(name.to_owned()))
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
        let paths =
            serde_json::from_str::<Vec<String>>(&text(row, "path_prefixes").map_err(db_error)?)
                .map_err(|e| ApiError::internal(format!("credential binding {id}: {e}")))?;
        rules.push(CredentialRule {
            id,
            host: text(row, "host").map_err(db_error)?,
            paths,
            header: text(row, "header").map_err(db_error)?,
            format: text(row, "format").map_err(db_error)?,
            value,
            secret,
        });
    }
    Ok(rules)
}
