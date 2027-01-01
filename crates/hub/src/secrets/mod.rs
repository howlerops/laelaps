//! M2-002: per-org service credentials and the org settings routes for them (client-api.md
//! §5.12, docs/ops/secrets.md).
//!
//! GitHub tokens, BYO agent API keys, Cloudflare Access service tokens and Cloudflare deploy
//! tokens are stored in D1 `org_secrets`, envelope-encrypted ([`envelope`]): a value never
//! reaches D1, a log, an audit row or an answer in the clear. Model API keys stay in Cloudflare
//! Secrets Store: their row (`kind: model_key`) holds only the secret's name.
//!
//! Routes, all admin (`org_secret.*` audit actions):
//! - `GET /v1/secrets`: the org's credentials, never their values.
//! - `PUT /v1/secrets/{name}`: set or rotate one (the version counts sets).
//! - `POST /v1/secrets/{name}/test`: decrypts it and checks its shape for its kind.
//! - `DELETE /v1/secrets/{name}`.
//!
//! A credential is the person's who added it: only they replace it, test it or give it to a cloud
//! workspace of theirs, so nobody's work runs on somebody else's key or account ([`is_theirs`]).
//! Any admin sees that it is there, and the org's owner may remove it.
//!
//! [`reveal`] is the one way back to a value, for the hub's own outbound calls. The logic is
//! generic over [`Db`], so the native tests run it on the real migrations.

pub mod envelope;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

use serde_json::{Value, json};

use self::envelope::{EnvelopeError, Keyring, Sealed, open, rewrap, row_aad, seal};
use crate::audit::{self, Event};
use crate::auth::policy::OrgPolicy;
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// The Worker secret (or, in local dev, var) that holds the current master key.
pub const MASTER_KEY_VAR: &str = "MASTER_KEY";
/// During a master key rotation: the key being retired, which still opens its rows.
pub const PREVIOUS_KEY_VAR: &str = "MASTER_KEY_PREVIOUS";
/// The optional Secrets Store binding of the master key; it wins over [`MASTER_KEY_VAR`].
pub const MASTER_KEY_STORE_BINDING: &str = "MASTER_KEY_STORE";

/// The largest value a credential may have.
pub const MAX_VALUE_BYTES: usize = 8 * 1024;
/// The most credentials an org keeps.
pub const MAX_SECRETS_PER_ORG: i64 = 200;
/// Rows one cron run re-wraps during a master key rotation.
pub const REWRAP_BATCH: i64 = 200;

/// What a Claude plan OAuth token starts with (`sk-ant-oat…`): refused as an `agent_api_key`.
pub const CLAUDE_PLAN_TOKEN: &str = "sk-ant-oat";

/// The kinds of credential, and whether each is stored as a sealed value.
pub const KINDS: &[(&str, bool)] = &[
    ("github_token", true),
    ("agent_api_key", true),
    ("access_service_token", true),
    ("cloudflare_deploy_token", true),
    ("model_key", false),
];

/// The routes, their role and audit action.
pub fn secret_policy(method: &str, path: &str) -> Option<OrgPolicy> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let make = |action, target: Option<&str>| {
        Some(OrgPolicy {
            role: Role::Admin,
            action,
            target: target.map(str::to_owned),
        })
    };
    match (method, segments.as_slice()) {
        ("GET", ["v1", "secrets"]) => make(None, None),
        ("PUT", ["v1", "secrets", name]) => make(Some("org_secret.set"), Some(name)),
        ("DELETE", ["v1", "secrets", name]) => make(Some("org_secret.delete"), Some(name)),
        ("POST", ["v1", "secrets", name, "test"]) => make(Some("org_secret.test"), Some(name)),
        _ => None,
    }
}

/// Authenticates the caller and checks the route's role.
pub async fn gate(
    db: &impl Db,
    authorization: Option<&str>,
    dev_fixtures: bool,
    method: &str,
    path: &str,
) -> Result<(Principal, OrgPolicy), ApiError> {
    let principal = authenticate(db, authorization, dev_fixtures).await?;
    let policy = secret_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated route. `keys` is `None` when no master key is configured: only the routes that
/// seal or open need it (`503 not_configured`).
#[allow(clippy::too_many_arguments)]
pub async fn handle(
    db: &impl Db,
    keys: Option<&Keyring>,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = policy.target.as_deref().unwrap_or_default();
    match (method, policy.action) {
        ("GET", None) => Ok((200, list(db, caller).await?)),
        ("PUT", Some(_)) => put(db, keys, caller, name, body, now_ms, request_id).await,
        ("DELETE", Some(_)) => Ok((200, delete(db, caller, name, request_id).await?)),
        ("POST", Some(_)) => Ok((200, test(db, keys, caller, name, now_ms, request_id).await?)),
        _ => Err(ApiError::not_found(format!("no route for {method}"))),
    }
}

fn db_error(error: DbError) -> ApiError {
    ApiError::internal(format!("org secrets: {error}"))
}

fn envelope_error(error: EnvelopeError) -> ApiError {
    match error {
        EnvelopeError::BadMasterKey => ApiError::new(503, "not_configured", error.to_string()),
        other => ApiError::internal(other.to_string()),
    }
}

fn need_keys(keys: Option<&Keyring>) -> Result<&Keyring, ApiError> {
    keys.ok_or_else(|| {
        ApiError::new(
            503,
            "not_configured",
            format!("{MASTER_KEY_VAR} is not set; see docs/ops/secrets.md"),
        )
    })
}

/// A credential name: 1 to 64 of `[a-z0-9_.-]`, starting with a letter or digit.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The last four characters of a value of twelve or more, for the settings screen.
pub fn hint_of(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 12 {
        return String::new();
    }
    chars[chars.len() - 4..].iter().collect()
}

/// Whether `value` looks like a credential of `kind` (the test route's shape check). Says what
/// is wrong, or `None` when it looks right. Never echoes the value.
pub fn shape_problem(kind: &str, value: &str) -> Option<&'static str> {
    if value.chars().any(char::is_whitespace) {
        return Some("the value has whitespace in it");
    }
    match kind {
        "github_token" => {
            let known = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];
            (!known.iter().any(|prefix| value.starts_with(prefix))).then_some(
                "not a GitHub token (expected ghp_, gho_, ghu_, ghs_, ghr_ or github_pat_)",
            )
        }
        "access_service_token" => {
            let shaped = value
                .split_once(':')
                .is_some_and(|(id, secret)| id.ends_with(".access") && !secret.is_empty());
            (!shaped).then_some("expected CLIENT_ID.access:CLIENT_SECRET")
        }
        "cloudflare_deploy_token" => {
            (value.len() < 40).then_some("shorter than a Cloudflare API token")
        }
        _ => (value.len() < 8).then_some("shorter than any API key"),
    }
}

/// Whether the credential in `row` is `caller`'s: they added it. One whose person is gone, or was
/// never on record, is the org owner's.
fn is_theirs(caller: &Principal, row: &Row) -> bool {
    match row.get("created_by_user_id").and_then(Value::as_str) {
        Some(person) => person == caller.user_id,
        None => caller.role == Role::Owner,
    }
}

fn not_theirs(name: &str) -> ApiError {
    ApiError::new(
        403,
        "forbidden",
        format!(
            "{name} was added by someone else, and only they may use or change it: add your own"
        ),
    )
}

/// `404` when the org has no credential `name`, `403` when it is somebody else's.
pub async fn usable(db: &impl Db, caller: &Principal, name: &str) -> Result<(), ApiError> {
    match load(db, &caller.org_id, name).await? {
        None => Err(ApiError::not_found(format!("no org credential {name}"))),
        Some(row) if is_theirs(caller, &row) => Ok(()),
        Some(_) => Err(not_theirs(name)),
    }
}

fn view(caller: &Principal, row: &Row) -> Result<Value, ApiError> {
    let tested = match row.get("last_tested_at_ms") {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        _ => Value::Null,
    };
    let ok = match row.get("last_test_ok") {
        Some(Value::Number(n)) => Value::Bool(n.as_i64() == Some(1)),
        _ => Value::Null,
    };
    Ok(json!({
        "name": text(row, "name").map_err(db_error)?,
        "kind": text(row, "kind").map_err(db_error)?,
        "version": int(row, "version").map_err(db_error)?,
        "hint": text(row, "hint").map_err(db_error)?,
        "secret_name": opt_text(row, "secret_ref").map_err(db_error)?,
        "created_at_ms": int(row, "created_at_ms").map_err(db_error)?,
        "updated_at_ms": int(row, "updated_at_ms").map_err(db_error)?,
        "last_tested_at_ms": tested,
        "last_test_ok": ok,
        "mine": is_theirs(caller, row),
    }))
}

const COLUMNS: &str = "name, kind, version, hint, secret_ref, created_at_ms, updated_at_ms, \
                       last_tested_at_ms, last_test_ok, created_by_user_id";

async fn list(db: &impl Db, caller: &Principal) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM org_secrets WHERE org_id = ? ORDER BY name"),
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_error)?;
    let secrets = rows
        .iter()
        .map(|row| view(caller, row))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "secrets": secrets }))
}

async fn load(db: &impl Db, org_id: &str, name: &str) -> Result<Option<Row>, ApiError> {
    Ok(db
        .query(
            "SELECT * FROM org_secrets WHERE org_id = ? AND name = ?",
            &[org_id.into(), name.into()],
        )
        .await
        .map_err(db_error)?
        .into_iter()
        .next())
}

fn sealed_of(row: &Row) -> Result<Sealed, ApiError> {
    Ok(Sealed {
        key_id: text(row, "key_id").map_err(db_error)?,
        wrapped_key: text(row, "wrapped_key").map_err(db_error)?,
        ciphertext: text(row, "ciphertext").map_err(db_error)?,
    })
}

fn checked_name(name: &str) -> Result<&str, ApiError> {
    if valid_name(name) {
        Ok(name)
    } else {
        Err(ApiError::invalid_request(
            "name must be 1-64 of [a-z0-9_.-], starting with a letter or digit",
        ))
    }
}

/// `PUT /v1/secrets/{name}`: `{ "kind", "value" }`, or `{ "kind": "model_key", "secret_name" }`.
async fn put(
    db: &impl Db,
    keys: Option<&Keyring>,
    caller: &Principal,
    name: &str,
    body: &Value,
    now_ms: i64,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let name = checked_name(name)?;
    let object = body
        .as_object()
        .ok_or_else(|| ApiError::invalid_request("body must be a JSON object"))?;
    if let Some(field) = object
        .keys()
        .find(|key| !["kind", "value", "secret_name"].contains(&key.as_str()))
    {
        return Err(ApiError::invalid_request(format!("unknown field {field}")));
    }
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid_request("kind is required"))?;
    let sealed_kind = KINDS
        .iter()
        .find(|(known, _)| *known == kind)
        .map(|(_, sealed)| *sealed)
        .ok_or_else(|| ApiError::invalid_request(format!("unknown kind {kind}")))?;
    let existing = load(db, &caller.org_id, name).await?;
    if existing.as_ref().is_some_and(|row| !is_theirs(caller, row)) {
        return Err(not_theirs(name));
    }
    if existing.is_none() {
        let count = db
            .query(
                "SELECT count(*) AS n FROM org_secrets WHERE org_id = ?",
                &[caller.org_id.as_str().into()],
            )
            .await
            .map_err(db_error)?;
        if count
            .first()
            .map(|row| int(row, "n"))
            .transpose()
            .map_err(db_error)?
            .unwrap_or(0)
            >= MAX_SECRETS_PER_ORG
        {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("the org has {MAX_SECRETS_PER_ORG} credentials, the most it keeps"),
            ));
        }
    }
    let version = match &existing {
        Some(row) => int(row, "version").map_err(db_error)? + 1,
        None => 1,
    };
    let (sealed, secret_ref, hint) = if sealed_kind {
        if object.contains_key("secret_name") {
            return Err(ApiError::invalid_request(format!(
                "{kind} takes a value, not a secret_name"
            )));
        }
        let value = object
            .get("value")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::invalid_request("value is required"))?;
        if value.len() > MAX_VALUE_BYTES {
            return Err(ApiError::invalid_request(format!(
                "value is longer than {MAX_VALUE_BYTES} bytes"
            )));
        }
        // M4-009d: a Claude plan token (`claude setup-token`'s) is never an agent's API key; the
        // plan's sign-in is Claude Code's only.
        if kind == "agent_api_key" && value.contains(CLAUDE_PLAN_TOKEN) {
            return Err(ApiError::invalid_request(
                "that is a Claude plan sign-in token, not an API key: agents other than Claude Code never run on the Claude plan; make an API key in the Claude Console",
            ));
        }
        let keys = need_keys(keys)?;
        let aad = row_aad(&caller.org_id, name, version);
        let sealed = seal(keys, &aad, value.as_bytes()).map_err(envelope_error)?;
        (Some(sealed), None, hint_of(value))
    } else {
        if object.contains_key("value") {
            return Err(ApiError::invalid_request(
                "a model_key stays in Secrets Store: send secret_name, not value",
            ));
        }
        let secret_name = object
            .get("secret_name")
            .and_then(Value::as_str)
            .filter(|name| valid_store_name(name))
            .ok_or_else(|| {
                ApiError::invalid_request("secret_name is required: 1-255 of [A-Za-z0-9_-]")
            })?;
        (None, Some(secret_name.to_owned()), String::new())
    };
    let (key_id, wrapped, ciphertext) = match &sealed {
        Some(sealed) => (
            Param::Text(sealed.key_id.clone()),
            Param::Text(sealed.wrapped_key.clone()),
            Param::Text(sealed.ciphertext.clone()),
        ),
        None => (Param::Null, Param::Null, Param::Null),
    };
    db.execute(
        "INSERT INTO org_secrets (org_id, name, kind, version, key_id, wrapped_key, ciphertext, \
         secret_ref, hint, created_by_user_id, created_at_ms, updated_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, (SELECT id FROM users WHERE id = ?), ?, ?) \
         ON CONFLICT (org_id, name) DO UPDATE SET kind = excluded.kind, \
         version = excluded.version, key_id = excluded.key_id, \
         wrapped_key = excluded.wrapped_key, ciphertext = excluded.ciphertext, \
         secret_ref = excluded.secret_ref, hint = excluded.hint, \
         updated_at_ms = excluded.updated_at_ms, last_tested_at_ms = NULL, last_test_ok = NULL",
        &[
            caller.org_id.as_str().into(),
            name.into(),
            kind.into(),
            Param::Int(version),
            key_id,
            wrapped,
            ciphertext,
            Param::opt(secret_ref.clone()),
            hint.as_str().into(),
            caller.user_id.as_str().into(),
            Param::Int(now_ms),
            Param::Int(now_ms),
        ],
    )
    .await
    .map_err(db_error)?;
    crate::workspaces::early::credential_changed(db, &caller.org_id).await?;
    audit::record(
        db,
        &Event::by(
            caller,
            "org_secret.set",
            "org_secret",
            name,
            request_id,
            json!({ "kind": kind, "version": version, "rotated": existing.is_some() }),
        ),
    )
    .await?;
    let row = load(db, &caller.org_id, name)
        .await?
        .ok_or_else(|| ApiError::internal("org secret vanished after its write"))?;
    let status = if existing.is_some() { 200 } else { 201 };
    Ok((status, json!({ "secret": view(caller, &row)? })))
}

/// A Secrets Store secret name: 1 to 255 of `[A-Za-z0-9_-]`.
fn valid_store_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

async fn delete(
    db: &impl Db,
    caller: &Principal,
    name: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    if let Some(row) = load(db, &caller.org_id, name).await?
        && caller.role != Role::Owner
        && !is_theirs(caller, &row)
    {
        return Err(not_theirs(name));
    }
    let removed = db
        .execute(
            "DELETE FROM org_secrets WHERE org_id = ? AND name = ?",
            &[caller.org_id.as_str().into(), name.into()],
        )
        .await
        .map_err(db_error)?;
    if removed == 0 {
        return Err(ApiError::not_found(format!("no credential {name}")));
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "org_secret.delete",
            "org_secret",
            name,
            request_id,
            json!({}),
        ),
    )
    .await?;
    Ok(json!({ "deleted": name }))
}

/// `POST /v1/secrets/{name}/test`: the value decrypts with the configured master key and looks
/// like its kind. It does not call the provider (the credential's first real use does).
async fn test(
    db: &impl Db,
    keys: Option<&Keyring>,
    caller: &Principal,
    name: &str,
    now_ms: i64,
    request_id: &str,
) -> Result<Value, ApiError> {
    let row = load(db, &caller.org_id, name)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no credential {name}")))?;
    if !is_theirs(caller, &row) {
        return Err(not_theirs(name));
    }
    let kind = text(&row, "kind").map_err(db_error)?;
    let (ok, problem) = if kind == "model_key" {
        (true, None)
    } else {
        let keys = need_keys(keys)?;
        let version = int(&row, "version").map_err(db_error)?;
        match open(
            keys,
            &row_aad(&caller.org_id, name, version),
            &sealed_of(&row)?,
        ) {
            Ok(bytes) => {
                let value = String::from_utf8(bytes).unwrap_or_default();
                let problem = shape_problem(&kind, &value);
                (problem.is_none(), problem)
            }
            Err(EnvelopeError::UnknownKeyId(_)) => (
                false,
                Some("sealed with a master key that is no longer configured"),
            ),
            Err(EnvelopeError::Corrupt) => (false, Some("does not decrypt")),
            Err(other) => return Err(envelope_error(other)),
        }
    };
    db.execute(
        "UPDATE org_secrets SET last_tested_at_ms = ?, last_test_ok = ? WHERE org_id = ? AND name = ?",
        &[
            Param::Int(now_ms),
            Param::Int(i64::from(ok)),
            caller.org_id.as_str().into(),
            name.into(),
        ],
    )
    .await
    .map_err(db_error)?;
    audit::record(
        db,
        &Event::by(
            caller,
            "org_secret.test",
            "org_secret",
            name,
            request_id,
            json!({ "ok": ok }),
        ),
    )
    .await?;
    Ok(json!({ "name": name, "kind": kind, "ok": ok, "problem": problem }))
}

/// What a stored credential resolves to for the hub's own outbound calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revealed {
    /// The decrypted value.
    Value(String),
    /// A model key: the name of the Secrets Store secret that holds it.
    StoreSecret(String),
}

/// Opens one credential of `org_id`. `None` when there is none by that name.
pub async fn reveal(
    db: &impl Db,
    keys: &Keyring,
    org_id: &str,
    name: &str,
) -> Result<Option<Revealed>, ApiError> {
    let Some(row) = load(db, org_id, name).await? else {
        return Ok(None);
    };
    if let Some(secret) = opt_text(&row, "secret_ref").map_err(db_error)? {
        return Ok(Some(Revealed::StoreSecret(secret)));
    }
    let version = int(&row, "version").map_err(db_error)?;
    let bytes =
        open(keys, &row_aad(org_id, name, version), &sealed_of(&row)?).map_err(envelope_error)?;
    let value = String::from_utf8(bytes)
        .map_err(|_| ApiError::internal(format!("credential {name} is not UTF-8")))?;
    Ok(Some(Revealed::Value(value)))
}

/// The cron half of a master key rotation: re-wraps up to [`REWRAP_BATCH`] rows still sealed
/// under another key. Answers `(rewrapped, left)`; `left` counts rows no configured key opens.
pub async fn rewrap_batch(db: &impl Db, keys: &Keyring) -> Result<(usize, usize), ApiError> {
    let rows = db
        .query(
            "SELECT org_id, name, version, key_id, wrapped_key, ciphertext FROM org_secrets \
             WHERE key_id IS NOT NULL AND key_id <> ? LIMIT ?",
            &[keys.current.id().into(), Param::Int(REWRAP_BATCH)],
        )
        .await
        .map_err(db_error)?;
    let mut done = 0;
    let mut left = 0;
    for row in &rows {
        let org = text(row, "org_id").map_err(db_error)?;
        let name = text(row, "name").map_err(db_error)?;
        let version = int(row, "version").map_err(db_error)?;
        let sealed = sealed_of(row)?;
        match rewrap(keys, &row_aad(&org, &name, version), &sealed) {
            Ok(Some(new)) => {
                db.execute(
                    "UPDATE org_secrets SET key_id = ?, wrapped_key = ? \
                     WHERE org_id = ? AND name = ? AND version = ? AND key_id = ?",
                    &[
                        new.key_id.as_str().into(),
                        new.wrapped_key.as_str().into(),
                        org.as_str().into(),
                        name.as_str().into(),
                        Param::Int(version),
                        sealed.key_id.as_str().into(),
                    ],
                )
                .await
                .map_err(db_error)?;
                done += 1;
            }
            Ok(None) => {}
            Err(_) => left += 1,
        }
    }
    Ok((done, left))
}
