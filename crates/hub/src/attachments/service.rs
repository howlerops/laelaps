//! The attachment logic (M2-009) over [`Db`] (the `attachments` row, audit rows) and [`Blobs`]
//! (R2). Runtime-agnostic: `routes.rs` reads the request, the env and the clock, and calls these.
//!
//! - [`Attachments::create`]: `POST /v1/attachments` (member, Idempotency-Key, audited). Answers
//!   the two signed URLs and the FilePart. The same key with the same body replays the stored
//!   answer for 24 hours; the same key with another body is `422 idempotency_mismatch`. The
//!   record is the attachment's D1 row (M2-009a): `UNIQUE (org_id, user_id, idempotency_key)`
//!   lets one of two concurrent requests insert, and the other replays its answer.
//! - [`Attachments::check_upload`] and [`Attachments::store_upload`]: the signed `PUT`. The
//!   signature names the declared size and MIME type; the bytes must match the size and be at
//!   most 20 MB. A stored upload marks the row uploaded.
//! - [`sweep`]: the cron trigger's removal of attachments with no upload a day after creation,
//!   row and any blob (M2-009a).
//! - [`Attachments::content`]: the signed `GET`, answered with the bytes and the stored type.
//!
//! Object keys are org-scoped (`orgs/{org}/attachments/...`). Every signed URL names its org and
//! attachment, and the signature covers both, so a URL reaches only its own object.

use protocol::turn_event::{format_timestamp, is_valid_id};
use serde_json::{Value, json};

use super::sign::{Claims, Op, Signer};
use super::store::{BlobError, Blobs, Stored};
use super::{MAX_BYTES, URL_TTL_MS};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, int, text};
use crate::threads::{ApiError, IDEMPOTENCY_TTL_MS, request_hash, valid_idempotency_key};

/// The path the create route is mounted at. It is part of the idempotency request hash.
pub const CREATE_PATH: &str = "/v1/attachments";

/// Longest attachment name, in characters.
const MAX_NAME_CHARS: usize = 255;

/// What a client declared in `POST /v1/attachments`, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    /// The bytes' SHA-256 as 64 lowercase hex digits, when the client sent one. The upload must
    /// match it, and the FilePart carries it so the runner checks the download too.
    pub sha256: Option<String>,
}

/// What a valid signed upload URL grants: where the bytes go and what they must be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadGrant {
    pub org_id: String,
    pub attachment_id: String,
    pub key: String,
    pub size: u64,
    pub mime: String,
}

/// The `POST /v1/attachments` request as the route hands it over.
#[derive(Debug, Clone, Copy)]
pub struct CreateRequest<'a> {
    /// `https://host` of the hub, the origin of the signed URLs.
    pub origin: &'a str,
    /// The `Idempotency-Key` header, if sent.
    pub idempotency_key: Option<&'a str>,
    pub body: &'a Value,
    pub request_id: &'a str,
}

/// The R2 key of one attachment's bytes, org-scoped.
pub fn object_key(org_id: &str, attachment_id: &str) -> String {
    format!("orgs/{org_id}/attachments/blob/{attachment_id}")
}

/// How many never-uploaded attachments one [`sweep`] removes at most. The cron runs hourly.
pub const SWEEP_BATCH: i64 = 500;

/// The idempotency record of an attachment: its row's key columns.
struct Record {
    attachment_id: String,
    request_hash: String,
    response_json: String,
    created_ms: u64,
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("attachments: database: {error}"))
}

fn ms(value: u64) -> Param {
    Param::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

/// The row that holds `(org, user, key)`, if any.
async fn find_record<D: Db>(
    db: &D,
    org_id: &str,
    user_id: &str,
    key: &str,
) -> Result<Option<Record>, ApiError> {
    let rows = db
        .query(
            "SELECT attachment_id, request_hash, response_json, created_ms FROM attachments \
             WHERE org_id = ? AND user_id = ? AND idempotency_key = ?",
            &[org_id.into(), user_id.into(), key.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Record {
        attachment_id: text(row, "attachment_id").map_err(db_failure)?,
        request_hash: text(row, "request_hash").map_err(db_failure)?,
        response_json: text(row, "response_json").map_err(db_failure)?,
        created_ms: u64::try_from(int(row, "created_ms").map_err(db_failure)?).unwrap_or(0),
    }))
}

/// Checks the body of `POST /v1/attachments`: a name, a `type/subtype` MIME type and a size of
/// 1 byte to 20 MB. A size above 20 MB is `413`.
pub fn parse_declared(body: &Value) -> Result<Declared, ApiError> {
    let name = match body.get("name") {
        Some(Value::String(name)) => name.trim().to_owned(),
        _ => return Err(ApiError::invalid_request("name is required")),
    };
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_request(format!(
            "name must be 1-{MAX_NAME_CHARS} characters without control characters"
        )));
    }
    let mime_type = match body.get("mime_type") {
        Some(Value::String(mime)) => mime.trim().to_ascii_lowercase(),
        _ => return Err(ApiError::invalid_request("mime_type is required")),
    };
    if !valid_mime(&mime_type) {
        return Err(ApiError::invalid_request(
            "mime_type must be type/subtype made of letters, digits, '.', '+' and '-'",
        ));
    }
    let size = body
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| ApiError::invalid_request("size must be a whole number of bytes"))?;
    if size == 0 {
        return Err(ApiError::invalid_request("size must be at least 1 byte"));
    }
    if size > MAX_BYTES {
        return Err(ApiError::new(
            413,
            "invalid_request",
            format!("an attachment is at most {MAX_BYTES} bytes (20 MB)"),
        ));
    }
    let sha256 = match body.get("sha256") {
        None | Some(Value::Null) => None,
        Some(Value::String(hex))
            if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Some(hex.to_ascii_lowercase())
        }
        Some(_) => {
            return Err(ApiError::invalid_request(
                "sha256 must be 64 hex digits (the SHA-256 of the bytes)",
            ));
        }
    };
    Ok(Declared {
        name,
        mime_type,
        size,
        sha256,
    })
}

/// `type/subtype`, each part non-empty with letters, digits, `.`, `+` and `-` only. Such a value
/// needs no percent-encoding in a URL query.
pub(crate) fn valid_mime(mime: &str) -> bool {
    let Some((kind, subtype)) = mime.split_once('/') else {
        return false;
    };
    let token = |part: &str| {
        !part.is_empty()
            && part.len() <= 127
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
    };
    token(kind) && token(subtype)
}

/// The value of `name` in a raw query string (`a=1&b=2`). No percent-decoding: the values this
/// module signs are plain tokens and it writes them that way.
fn query_value<'a>(query: Option<&'a str>, name: &str) -> Option<&'a str> {
    query?.split('&').find_map(|pair| {
        pair.split_once('=')
            .filter(|(key, _)| *key == name)
            .map(|(_, value)| value)
    })
}

/// The answer for a refused signed URL: the same for every reason, so a probe learns nothing.
fn refused() -> ApiError {
    ApiError::new(403, "forbidden", "the URL is not valid or has expired")
}

/// The record's answer when it is within the idempotency window and was made for the same body;
/// `None` once the window has passed; a different body is `422`.
fn replay(record: &Record, hash: &str, now_ms: u64) -> Result<Option<Value>, ApiError> {
    if now_ms.saturating_sub(record.created_ms) >= IDEMPOTENCY_TTL_MS {
        return Ok(None);
    }
    if record.request_hash != hash {
        return Err(ApiError::new(
            422,
            "idempotency_mismatch",
            "this Idempotency-Key was already used with another body",
        ));
    }
    serde_json::from_str(&record.response_json)
        .map(Some)
        .map_err(|error| ApiError::internal(format!("attachments: idempotency record: {error}")))
}

fn blob_failure(error: BlobError) -> ApiError {
    ApiError::internal(format!("attachments: storage: {}", error.0))
}

/// The upload URL: `PUT` bytes of exactly `declared.size`, of `declared.mime_type`.
fn upload_url(
    signer: &Signer,
    origin: &str,
    org_id: &str,
    attachment_id: &str,
    expires_ms: u64,
    declared: &Declared,
) -> String {
    let claims = Claims {
        op: Op::Put,
        org_id,
        attachment_id,
        expires_ms,
        size: declared.size,
        mime: &declared.mime_type,
    };
    let signature = signer.sign(&claims);
    format!(
        "{origin}/v1/attachments/{org_id}/{attachment_id}/upload?size={}&mime={}&exp={expires_ms}&sig={signature}",
        declared.size, declared.mime_type
    )
}

/// The content URL: `GET` returns the bytes with the type they were uploaded with.
fn content_url(
    signer: &Signer,
    origin: &str,
    org_id: &str,
    attachment_id: &str,
    expires_ms: u64,
) -> String {
    let claims = Claims {
        op: Op::Get,
        org_id,
        attachment_id,
        expires_ms,
        size: 0,
        mime: "",
    };
    let signature = signer.sign(&claims);
    format!("{origin}/v1/attachments/{org_id}/{attachment_id}?exp={expires_ms}&sig={signature}")
}

/// The attachment service over one bucket and one signing key.
pub struct Attachments<'a, B> {
    blobs: &'a B,
    signer: &'a Signer,
}

impl<'a, B: Blobs> Attachments<'a, B> {
    pub fn new(blobs: &'a B, signer: &'a Signer) -> Self {
        Self { blobs, signer }
    }

    /// `POST /v1/attachments`: member role; `Idempotency-Key` required; audited in `db`. Answers
    /// the `upload_url`, the `url`, `expires_at` (both URLs expire then) and the FilePart `part`.
    pub async fn create<D: Db>(
        &self,
        db: &D,
        principal: &Principal,
        request: &CreateRequest<'_>,
        now_ms: u64,
    ) -> Result<Value, ApiError> {
        principal.require(Role::Member)?;
        let key = request.idempotency_key.ok_or_else(|| {
            ApiError::new(
                400,
                "idempotency_key_required",
                "the Idempotency-Key header is required",
            )
        })?;
        if !valid_idempotency_key(key) {
            return Err(ApiError::invalid_request(
                "Idempotency-Key must be 1-128 characters of [A-Za-z0-9_:.-], not starting with local:",
            ));
        }
        let declared = parse_declared(request.body)?;
        let hash = request_hash("POST", CREATE_PATH, request.body);
        let org_id = principal.org_id.as_str();
        let user_id = principal.user_id.as_str();
        if let Some(record) = find_record(db, org_id, user_id, key).await? {
            if let Some(response) = replay(&record, &hash, now_ms)? {
                return Ok(response);
            }
            // Past the window: the key is free again. The old attachment keeps its row.
            db.execute(
                "UPDATE attachments SET idempotency_key = NULL WHERE attachment_id = ?",
                &[record.attachment_id.as_str().into()],
            )
            .await
            .map_err(db_failure)?;
        }

        let attachment_id = new_id("att")?;
        let expires_ms = now_ms.saturating_add(URL_TTL_MS);
        let upload = upload_url(
            self.signer,
            request.origin,
            org_id,
            &attachment_id,
            expires_ms,
            &declared,
        );
        let url = content_url(
            self.signer,
            request.origin,
            org_id,
            &attachment_id,
            expires_ms,
        );
        let mut part = json!({
            "type": "file",
            "url": url,
            "name": declared.name,
            "mime_type": declared.mime_type,
            "size": declared.size,
        });
        if let Some(sha256) = &declared.sha256 {
            part["sha256"] = json!(sha256);
        }
        let response = json!({
            "upload_url": upload,
            "url": url,
            "expires_at": format_timestamp(expires_ms),
            "part": part,
        });

        let inserted = db
            .execute(
                "INSERT INTO attachments (attachment_id, org_id, user_id, idempotency_key, \
                 request_hash, response_json, created_ms) VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (org_id, user_id, idempotency_key) DO NOTHING",
                &[
                    attachment_id.as_str().into(),
                    org_id.into(),
                    user_id.into(),
                    key.into(),
                    hash.as_str().into(),
                    response.to_string().into(),
                    ms(now_ms),
                ],
            )
            .await
            .map_err(db_failure)?;
        if inserted == 0 {
            // A concurrent request with this key inserted first: answer as it did.
            let record = find_record(db, org_id, user_id, key)
                .await?
                .ok_or_else(|| {
                    ApiError::internal("attachments: the idempotency record went missing")
                })?;
            return replay(&record, &hash, now_ms)?.ok_or_else(|| {
                ApiError::internal("attachments: the idempotency record expired at once")
            });
        }

        let audited = audit::record(
            db,
            &Event::by(
                principal,
                "attachment.create",
                "attachment",
                &attachment_id,
                request.request_id,
                json!({ "mime_type": declared.mime_type, "size": declared.size }),
            ),
        )
        .await;
        if let Err(error) = audited {
            // Without its audit row the attachment does not exist; a retry makes it again.
            let _ = db
                .execute(
                    "DELETE FROM attachments WHERE attachment_id = ?",
                    &[attachment_id.as_str().into()],
                )
                .await;
            return Err(error);
        }
        Ok(response)
    }

    /// Checks an upload URL's path and query (`size`, `mime`, `exp`, `sig`). Any failure, or an
    /// expired URL, is `403`. Answers where the bytes go and what they must be.
    pub fn check_upload(
        &self,
        now_ms: u64,
        org_id: &str,
        attachment_id: &str,
        query: Option<&str>,
    ) -> Result<UploadGrant, ApiError> {
        if !is_valid_id(org_id) || !is_valid_id(attachment_id) {
            return Err(refused());
        }
        let number = |name: &str| query_value(query, name).and_then(|v| v.parse::<u64>().ok());
        let expires_ms = number("exp").ok_or_else(refused)?;
        let size = number("size").ok_or_else(refused)?;
        let mime = query_value(query, "mime").ok_or_else(refused)?;
        let signature = query_value(query, "sig").ok_or_else(refused)?;
        let claims = Claims {
            op: Op::Put,
            org_id,
            attachment_id,
            expires_ms,
            size,
            mime,
        };
        self.signer
            .verify(&claims, signature, now_ms)
            .map_err(|_| refused())?;
        Ok(UploadGrant {
            org_id: org_id.to_owned(),
            attachment_id: attachment_id.to_owned(),
            key: object_key(org_id, attachment_id),
            size,
            mime: mime.to_owned(),
        })
    }

    /// Stores the bytes of a checked upload and marks the attachment uploaded. Above 20 MB is
    /// `413`; a size other than the declared one is `400`. Nothing is stored unless both hold. An
    /// attachment the sweep already removed is `404`, and the bytes are deleted again.
    pub async fn store_upload<D: Db>(
        &self,
        db: &D,
        grant: &UploadGrant,
        now_ms: u64,
        bytes: Vec<u8>,
    ) -> Result<(), ApiError> {
        let len = bytes.len() as u64;
        if len > MAX_BYTES {
            return Err(ApiError::new(
                413,
                "invalid_request",
                "an attachment is at most 20 MB",
            ));
        }
        if len != grant.size {
            return Err(ApiError::invalid_request(format!(
                "the body is {len} bytes; the declared size is {}",
                grant.size
            )));
        }
        let rows = db
            .query(
                "SELECT response_json FROM attachments WHERE org_id = ? AND attachment_id = ?",
                &[
                    grant.org_id.as_str().into(),
                    grant.attachment_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        let Some(row) = rows.first() else {
            return Err(ApiError::not_found("this attachment no longer exists"));
        };
        let declared_sha =
            serde_json::from_str::<Value>(&text(row, "response_json").map_err(db_failure)?)
                .ok()
                .and_then(|answer| answer["part"]["sha256"].as_str().map(str::to_owned));
        if let Some(expected) = declared_sha {
            let actual = sha256_hex(&bytes);
            if actual != expected {
                return Err(ApiError::new(
                    422,
                    "invalid_request",
                    "the body's sha256 does not match the one declared at create",
                ));
            }
        }
        self.blobs
            .put(&grant.key, bytes, &grant.mime)
            .await
            .map_err(blob_failure)?;
        let marked = db
            .execute(
                "UPDATE attachments SET uploaded_ms = ? WHERE org_id = ? AND attachment_id = ?",
                &[
                    ms(now_ms),
                    grant.org_id.as_str().into(),
                    grant.attachment_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        if marked == 0 {
            // The sweep removed the row while the bytes were on their way: remove them too.
            self.blobs.delete(&grant.key).await.map_err(blob_failure)?;
            return Err(ApiError::not_found("this attachment no longer exists"));
        }
        Ok(())
    }

    /// Serves a content URL: `403` for a bad or expired signature, `404` when nothing has been
    /// uploaded yet.
    pub async fn content(
        &self,
        now_ms: u64,
        org_id: &str,
        attachment_id: &str,
        query: Option<&str>,
    ) -> Result<Stored, ApiError> {
        if !is_valid_id(org_id) || !is_valid_id(attachment_id) {
            return Err(refused());
        }
        let expires_ms = query_value(query, "exp")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(refused)?;
        let signature = query_value(query, "sig").ok_or_else(refused)?;
        let claims = Claims {
            op: Op::Get,
            org_id,
            attachment_id,
            expires_ms,
            size: 0,
            mime: "",
        };
        self.signer
            .verify(&claims, signature, now_ms)
            .map_err(|_| refused())?;
        self.blobs
            .get(&object_key(org_id, attachment_id))
            .await
            .map_err(blob_failure)?
            .ok_or_else(|| ApiError::not_found("no content has been uploaded for this attachment"))
    }
}

/// The cron trigger's sweep (M2-009a): attachments with no upload [`URL_TTL_MS`] after creation,
/// when their upload URL has expired, lose their row and any blob, oldest first and at most
/// [`SWEEP_BATCH`] per run. The row goes first, only while it is still not uploaded, so an upload
/// that lands meanwhile either marks its row first (and is kept) or finds it gone (and deletes its
/// own bytes). Answers how many were removed.
pub async fn sweep<D: Db, B: Blobs>(db: &D, blobs: &B, now_ms: u64) -> Result<usize, ApiError> {
    let cutoff = now_ms.saturating_sub(URL_TTL_MS);
    let rows = db
        .query(
            "SELECT attachment_id, org_id FROM attachments \
             WHERE uploaded_ms IS NULL AND created_ms <= ? ORDER BY created_ms LIMIT ?",
            &[ms(cutoff), Param::Int(SWEEP_BATCH)],
        )
        .await
        .map_err(db_failure)?;
    let mut removed = 0;
    for row in &rows {
        let attachment_id = text(row, "attachment_id").map_err(db_failure)?;
        let org_id = text(row, "org_id").map_err(db_failure)?;
        let deleted = db
            .execute(
                "DELETE FROM attachments WHERE attachment_id = ? AND uploaded_ms IS NULL",
                &[attachment_id.as_str().into()],
            )
            .await
            .map_err(db_failure)?;
        if deleted == 0 {
            continue;
        }
        blobs
            .delete(&object_key(&org_id, &attachment_id))
            .await
            .map_err(blob_failure)?;
        removed += 1;
    }
    Ok(removed)
}

/// Deletes the attachments a deleted thread named (M2-012b): each row of `org_id` with one of
/// `attachment_ids`, then its blob. An id of another org, or one already gone, is skipped, so a
/// prompt that pasted someone else's URL cannot delete it. Answers how many rows were removed.
pub async fn delete_for_thread<D: Db, B: Blobs>(
    db: &D,
    blobs: &B,
    org_id: &str,
    attachment_ids: &[String],
) -> Result<usize, ApiError> {
    let mut removed = 0;
    for attachment_id in attachment_ids {
        let deleted = db
            .execute(
                "DELETE FROM attachments WHERE org_id = ? AND attachment_id = ?",
                &[org_id.into(), attachment_id.as_str().into()],
            )
            .await
            .map_err(db_failure)?;
        if deleted == 0 {
            continue;
        }
        blobs
            .delete(&object_key(org_id, attachment_id))
            .await
            .map_err(blob_failure)?;
        removed += 1;
    }
    Ok(removed)
}

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
