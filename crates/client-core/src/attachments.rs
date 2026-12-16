//! Uploading an attachment (client-api.md §5.6, M3-017c): `POST /v1/attachments` declares the
//! file and answers two signed URLs; the bytes go to `upload_url` with a `PUT`; the answer's
//! `part` is the FilePart a prompt carries.
//!
//! The size and type are checked here before anything is sent (1 byte to 20 MB, `type/subtype`),
//! as the hub checks them, so a client gets the same refusal without a round trip. The create
//! declares the bytes' SHA-256 too, so the hub refuses a `PUT` of other bytes (422) and the part
//! carries the digest the runner checks after its download.

use protocol::tunnel::ContentPart;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::outbox::valid_key;
use crate::prompts::{HubRequestError, call};

/// The largest attachment the hub takes, in bytes (client-api.md §5.6: 20 MB).
pub const MAX_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;

/// The `POST /v1/attachments` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uploaded {
    /// The signed `PUT` URL the bytes went to.
    pub upload_url: String,
    /// The signed `GET` URL of the content; also the part's `url`.
    pub url: String,
    /// When both URLs expire (RFC 3339).
    pub expires_at: String,
    /// The FilePart to put in a prompt.
    pub part: ContentPart,
}

/// Why an upload was not made.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("an attachment is 1 byte to 20 MB; this one is {0} bytes")]
    Size(u64),
    #[error("mime type {0:?} is not type/subtype")]
    MimeType(String),
    #[error(transparent)]
    Hub(#[from] HubRequestError),
}

/// `type/subtype`, each part non-empty with letters, digits, `.`, `+` and `-` (the hub's rule).
fn valid_mime(mime: &str) -> bool {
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

/// Declares `name` (`mime_type`, `bytes.len()` bytes) with `POST {api}/attachments` and the
/// bearer `token`, then `PUT`s `bytes` to the signed upload URL. `api` is the `…/v1` base URL.
/// A retry with the same `idempotency_key` gets the same URLs, so the `PUT` can be repeated.
pub async fn upload_attachment(
    api: &str,
    token: Option<&str>,
    idempotency_key: &str,
    name: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<Uploaded, UploadError> {
    const CREATE: &str = "POST /v1/attachments";
    const PUT: &str = "PUT upload_url";
    if !valid_key(idempotency_key) {
        return Err(HubRequestError::BadKey(idempotency_key.to_owned()).into());
    }
    let size = bytes.len() as u64;
    if size == 0 || size > MAX_ATTACHMENT_BYTES {
        return Err(UploadError::Size(size));
    }
    let mime_type = mime_type.trim().to_ascii_lowercase();
    if !valid_mime(&mime_type) {
        return Err(UploadError::MimeType(mime_type));
    }
    let http = reqwest::Client::new();
    let mut builder = http
        .post(format!("{}/attachments", api.trim_end_matches('/')))
        .header("Idempotency-Key", idempotency_key)
        .json(&json!({
            "name": name,
            "mime_type": mime_type,
            "size": size,
            "sha256": sha256_hex(bytes),
        }));
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    let body = call(builder, CREATE, 201).await?;
    let uploaded: Uploaded =
        serde_json::from_value(body.clone()).map_err(|_| HubRequestError::Malformed {
            route: CREATE,
            body,
        })?;
    // The signed URL is the credential: no bearer token on the PUT.
    call(
        http.put(&uploaded.upload_url).body(bytes.to_vec()),
        PUT,
        204,
    )
    .await?;
    Ok(uploaded)
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
