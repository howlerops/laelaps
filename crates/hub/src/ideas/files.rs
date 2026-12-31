//! IDEA-010: the files of an idea (client-api.md §5.21): a voice memo, a PDF, a photo.
//!
//! - A file belongs to its idea, not to a task: `attachments::service::delete_for_thread` never
//!   sees it, so deleting a task leaves it where it is.
//! - One authenticated request brings the bytes of a small file; a larger one arrives in pieces and
//!   stays in them ([`super::uploads`]). The row is written first and shown once the bytes are stored,
//!   so a listed file always opens. [`sweep`] (the hub's hourly cron) takes away what
//!   never arrived, and the bytes of what is deleted for good.
//! - A player or an `<img>` cannot send a session, so each answer carries a fresh signed link. The
//!   link is good for at least [`LINK_MS`], and it is the same one for as long, so a page that asks
//!   every few seconds does not load a photo again each time. A deleted file's link stops at once.
//! - A deleted file can be brought back for as long as a deleted idea can ([`super::trash`]). Its bytes
//!   go when that time is up, or when somebody deletes it for good.
//! - Links are signed with a key the hub makes from its attachment key ([`link_key`]) and hands to
//!   the A2A Worker with each request about ideas, as it does its sign-in address.
//! - Files are served from the app's own address, so only what a browser shows without running
//!   anything opens there ([`shown`]); the rest is a download.
//! - All ideas together hold [`TOTAL_MAX_BYTES`]: the bucket stays within what R2 gives for free.

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

use super::readings::reading_json;
use super::trash::{KEEP_MS, deleted_json, not_deleted};
use super::{Writer, derived, failed, get, no_key, one_line};
use crate::attachments::MAX_BYTES;
use crate::attachments::service::valid_mime;
use crate::attachments::sign::{Claims, Op, Signer};
use crate::attachments::store::{BlobError, Blobs};
use crate::auth::Principal;
use crate::auth::token::hex;
use crate::db::{Db, DbError, Role, Row, int, opt_text, text};
use crate::threads::{ApiError, valid_idempotency_key};

/// Most files on one idea.
pub const FILES_MAX: i64 = 200;
/// Most bytes in the files of all ideas of this hub. R2 stores 10 GB for free, and the hub's
/// attachments and backups need some of that.
pub const TOTAL_MAX_BYTES: i64 = 5 * 1024 * 1024 * 1024;
/// Most bytes in one file: a talk of many hours, or a short film.
pub const FILE_MAX_BYTES: i64 = 500 * 1024 * 1024;
/// How much of a file is held in memory at once while it is sent out: a Worker has 128 MB in all.
const READ_BYTES: u64 = 4 * 1024 * 1024;
/// Most files that go with one question: what the agent takes in one prompt, were each a large photo.
pub const ASKED_MAX: usize = 3;
/// Most names the agent is told.
const NAMED_MAX: i64 = 20;
/// Most characters in a file's name.
const NAME_MAX_CHARS: usize = 255;
/// A link works for this long at the least, and for twice this long at the most.
pub const LINK_MS: u64 = 12 * 60 * 60 * 1000;
/// Bytes that have not arrived after this long are not coming.
const UNFINISHED_MS: i64 = 24 * 60 * 60 * 1000;
/// How many files one [`sweep`] handles at most. The cron runs hourly.
const SWEEP_BATCH: i64 = 200;

const COLUMNS: &str = "f.id, f.idea_id, f.name, f.mime_type, f.size, f.part_size, f.user_id, \
     u.display_name AS by_name, f.created_at_ms, f.deleted_by, f.deleted_at_ms, \
     d.display_name AS deleted_by_name, i.org_id, r.state AS reading_state, \
     r.end_ms AS reading_end_ms, r.total_ms AS reading_total_ms, r.why AS reading_why, \
     r.talk_id AS reading_talk_id";
/// Nothing of a deleted idea's files is ever read.
const TABLES: &str = "idea_files f \
     JOIN ideas i ON i.id = f.idea_id AND i.deleted_at_ms IS NULL \
     JOIN users u ON u.id = f.user_id LEFT JOIN users d ON d.id = f.deleted_by \
     LEFT JOIN idea_readings r ON r.file_id = f.id \
     WHERE f.idea_id = ? AND f.uploaded_at_ms IS NOT NULL AND f.purged_at_ms IS NULL";

/// The key of the links to files, from the hub's attachment key: whoever learns one of the two
/// links cannot make the other, and the A2A Worker never has the attachment key itself.
pub fn link_key(attachment_key: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(attachment_key)
        .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    mac.update(b"idea-files-v1");
    hex(&mac.finalize().into_bytes())
}

pub(super) fn no_such_file() -> ApiError {
    ApiError::not_found("no such file on this idea")
}

/// `413` for a file over 20 MB in one request.
pub fn too_large() -> ApiError {
    ApiError::new(
        413,
        "too_large",
        "one request takes at most 20 MB; send a larger file in pieces, up to 500 MB",
    )
}

pub(super) fn storage(error: BlobError) -> ApiError {
    ApiError::internal(format!("ideas: storage: {}", error.0))
}

/// The R2 key of a file's bytes: under the idea, so nothing that deletes a task's files finds it.
pub(super) fn object_key(org_id: &str, id: &str, file_id: &str) -> String {
    format!("orgs/{org_id}/ideas/{id}/{file_id}")
}

/// Makes and checks the links, for one address of the hub.
pub struct Links {
    signer: Signer,
    /// `https://host`, as the request addressed the hub.
    origin: String,
    now_ms: u64,
}

impl Links {
    pub fn new(key: &str, origin: String, now_ms: i64) -> Result<Self, ApiError> {
        let signer = Signer::new(key.as_bytes()).map_err(|_| {
            ApiError::internal("ideas: there is no key to sign links to files with")
        })?;
        Ok(Self {
            signer,
            origin,
            now_ms: u64::try_from(now_ms).unwrap_or_default(),
        })
    }

    fn claims<'a>(id: &'a str, file_id: &'a str, expires_ms: u64) -> Claims<'a> {
        Claims {
            op: Op::Get,
            org_id: id,
            attachment_id: file_id,
            expires_ms,
            size: 0,
            mime: "",
        }
    }

    fn link(&self, id: &str, file_id: &str) -> String {
        let expires_ms = (self.now_ms / LINK_MS + 2) * LINK_MS;
        let signature = self.signer.sign(&Self::claims(id, file_id, expires_ms));
        format!(
            "{}/v1/ideas/{id}/files/{file_id}/content?exp={expires_ms}&sig={signature}",
            self.origin
        )
    }

    /// `403`, the same for every reason, unless `query` is the one a link of this file carries.
    fn check(&self, id: &str, file_id: &str, query: &str) -> Result<(), ApiError> {
        let value = |name: &str| query_value(query, name);
        let good = value("exp").parse().is_ok_and(|expires_ms| {
            let claims = Self::claims(id, file_id, expires_ms);
            self.signer
                .verify(&claims, value("sig"), self.now_ms)
                .is_ok()
        });
        good.then_some(()).ok_or_else(bad_link)
    }
}

/// What `name` is in the query of a link, as it stands there.
pub(super) fn query_value<'a>(query: &'a str, name: &str) -> &'a str {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
        .unwrap_or_default()
}

pub(super) fn bad_link() -> ApiError {
    ApiError::new(403, "forbidden", "the link is not valid or has expired")
}

/// A file, with a link that opens it; a deleted one has `deleted` instead (`trash::deleted_json`).
fn file_json(row: &Row, links: &Links) -> Result<Value, DbError> {
    let (id, file_id) = (text(row, "idea_id")?, text(row, "id")?);
    let (how, what) = match opt_text(row, "deleted_by")? {
        None => ("url", links.link(&id, &file_id).into()),
        Some(_) => ("deleted", deleted_json(row)?),
    };
    Ok(json!({
        (how): what,
        "id": file_id,
        "idea_id": id,
        "name": text(row, "name")?,
        "mime_type": text(row, "mime_type")?,
        "size": int(row, "size")?,
        "by": { "id": text(row, "user_id")?, "name": text(row, "by_name")? },
        "created_at_ms": int(row, "created_at_ms")?,
        "reading": reading_json(row)?,
    }))
}

async fn row(db: &impl Db, id: &str, file_id: &str) -> Result<Option<Row>, ApiError> {
    let sql = format!("SELECT {COLUMNS} FROM {TABLES} AND f.id = ? AND f.deleted_at_ms IS NULL");
    let rows = db
        .query(&sql, &[id.into(), file_id.into()])
        .await
        .map_err(failed)?;
    Ok(rows.into_iter().next())
}

/// `GET /v1/ideas/{id}/files`: `{files, deleted}`: the files, newest first, each with a link that opens
/// it, and those that can still be brought back, the last deleted first.
pub async fn list(
    db: &impl Db,
    caller: &Principal,
    links: &Links,
    id: &str,
) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let mut both = Vec::new();
    for (is, order) in [("IS NULL", "f.seq"), ("IS NOT NULL", "f.deleted_at_ms")] {
        let sql = format!(
            "SELECT {COLUMNS} FROM {TABLES} AND f.deleted_at_ms {is} \
             ORDER BY {order} DESC LIMIT {FILES_MAX}"
        );
        let rows = db.query(&sql, &[id.into()]).await.map_err(failed)?;
        let files: Vec<Value> = rows
            .iter()
            .map(|row| file_json(row, links))
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        both.push(files);
    }
    Ok(json!({ "files": both[0], "deleted": both[1] }))
}

/// `GET /v1/ideas/{id}/files/{file_id}`: one file, with a link that opens it.
pub async fn file(
    db: &impl Db,
    caller: &Principal,
    links: &Links,
    id: &str,
    file_id: &str,
) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let row = row(db, id, file_id).await?.ok_or_else(no_such_file)?;
    file_json(&row, links).map_err(failed)
}

/// Whether an agent can open a file of this type: it reads words and looks at pictures, the four kinds
/// that models take. It hears and watches nothing.
pub fn agent_reads(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/pdf"
                | "application/json"
                | "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
        )
}

/// The files a person gives the agent with a question (IDEA-021), as parts of the prompt, in the order
/// they were picked. Their computer fetches each one by its link.
pub async fn prompt_parts(
    db: &impl Db,
    links: &Links,
    id: &str,
    file_ids: &[&str],
) -> Result<Vec<Value>, ApiError> {
    if file_ids.len() > ASKED_MAX {
        return Err(ApiError::invalid_request(format!(
            "at most {ASKED_MAX} files go with one question"
        )));
    }
    let mut parts = Vec::new();
    for file_id in file_ids {
        let row = row(db, id, file_id).await?.ok_or_else(no_such_file)?;
        let field = |name: &str| text(&row, name).map_err(failed);
        let mime = field("mime_type")?;
        if !agent_reads(&mime) {
            return Err(ApiError::invalid_request(
                "Teumi reads PDFs, photos and text files only",
            ));
        }
        let size = int(&row, "size").map_err(failed)?;
        // What a computer fetches for its agent (`sidecar::bridge::files`).
        if u64::try_from(size).unwrap_or(u64::MAX) > MAX_BYTES {
            return Err(ApiError::invalid_request(
                "Teumi reads files of up to 20 MB",
            ));
        }
        parts.push(json!({
            "type": "file",
            "name": field("name")?,
            "mime_type": mime,
            "url": links.link(id, file_id),
            "size": size,
        }));
    }
    Ok(parts)
}

/// A file on the idea, as the hub tells the agent of it.
pub struct Filed {
    pub id: String,
    pub name: String,
    /// The agent can open it, so it can go with a question ([`prompt_parts`]).
    pub opens: bool,
}

/// The newest files, for what the hub tells the agent.
pub async fn filed(db: &impl Db, id: &str) -> Result<Vec<Filed>, ApiError> {
    let sql = format!(
        "SELECT f.id, f.name, f.mime_type, f.size FROM {TABLES} AND f.deleted_at_ms IS NULL ORDER BY f.seq DESC LIMIT {NAMED_MAX}"
    );
    let rows = db.query(&sql, &[id.into()]).await.map_err(failed)?;
    rows.iter()
        .map(|row| {
            let size = int(row, "size").map_err(failed)?;
            Ok(Filed {
                id: text(row, "id").map_err(failed)?,
                name: text(row, "name").map_err(failed)?,
                opens: agent_reads(&text(row, "mime_type").map_err(failed)?)
                    && u64::try_from(size).is_ok_and(|size| size <= MAX_BYTES),
            })
        })
        .collect()
}

/// What a `Range` header asks of a file of `size` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Whole,
    /// `offset`, `length`.
    Part(u64, u64),
    /// `416`: past the end.
    Nothing,
    /// `304`: the browser has it, and it may still show it.
    Known,
}

/// Reads one `bytes=` range. Several ranges, another unit or nonsense get the whole file, as RFC
/// 9110 allows.
pub fn wanted(range: Option<&str>, size: u64) -> Wanted {
    let Some((from, to)) = range
        .and_then(|range| range.trim().strip_prefix("bytes="))
        .filter(|range| !range.contains(','))
        .and_then(|range| range.split_once('-'))
    else {
        return Wanted::Whole;
    };
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() {
        return match to.parse::<u64>() {
            Ok(0) => Wanted::Nothing,
            Ok(last) => Wanted::Part(size.saturating_sub(last), last.min(size)),
            Err(_) => Wanted::Whole,
        };
    }
    let Ok(from) = from.parse::<u64>() else {
        return Wanted::Whole;
    };
    let to = match to {
        "" => u64::MAX,
        to => match to.parse::<u64>() {
            Ok(to) if to >= from => to,
            _ => return Wanted::Whole,
        },
    };
    if from >= size {
        return Wanted::Nothing;
    }
    Wanted::Part(from, to.min(size - 1) - from + 1)
}

/// Whether a browser shows a file of this type without running anything in it. An SVG or a page
/// would run as the app itself.
pub fn shown(mime: &str) -> bool {
    mime.starts_with("audio/")
        || mime.starts_with("video/")
        || matches!(
            mime,
            "application/pdf"
                | "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/avif"
                | "image/heic"
                | "image/heif"
                | "text/plain"
        )
}

/// The `content-disposition` of a file: shown or downloaded, under its own name.
pub fn disposition(name: &str, mime: &str) -> String {
    let how = if shown(mime) { "inline" } else { "attachment" };
    let mut out = format!("{how}; filename*=UTF-8''");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A stretch of one stored object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    pub key: String,
    pub offset: u64,
    pub length: u64,
}

impl Read {
    pub async fn bytes(&self, blobs: &impl Blobs) -> Result<Vec<u8>, ApiError> {
        let found = blobs.get_part(&self.key, self.offset, self.length).await;
        Ok(found.map_err(storage)?.ok_or_else(no_such_file)?.bytes)
    }
}

/// The key of the part of a file that begins at `n * part_size` and holds `length` bytes. A part that
/// grows gets another key each time, so that a late request writes over nothing newer.
pub(super) fn part_key(key: &str, n: u64, length: u64) -> String {
    format!("{key}/{n}-{length}")
}

/// Where `length` bytes from `offset` of a file of `size` are, in reads that each fit in memory.
pub(super) fn reads(
    key: &str,
    part_size: Option<u64>,
    size: u64,
    offset: u64,
    length: u64,
) -> Vec<Read> {
    let (step, end) = (part_size.unwrap_or(READ_BYTES).max(1), offset + length);
    let mut out = Vec::new();
    let mut at = offset;
    while at < end {
        let (n, within) = (at / step, at % step);
        let length = (step - within).min(end - at);
        out.push(match part_size {
            Some(_) => Read {
                key: part_key(key, n, step.min(size - n * step)),
                offset: within,
                length,
            },
            None => Read {
                key: key.to_owned(),
                offset: at,
                length,
            },
        });
        at += length;
    }
    out
}

/// What [`content`] found of a file of `size`: the first of the bytes asked for, and where the `rest` of
/// them are.
#[derive(Debug, PartialEq, Eq)]
pub struct Content {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub wanted: Wanted,
    pub bytes: Vec<u8>,
    pub rest: Vec<Read>,
}

/// `GET /v1/ideas/{id}/files/{file_id}/content?exp&sig`: the bytes. The link is the credential. `known`
/// is `If-None-Match`: a file never changes, so its id is its tag, and a browser that has the bytes
/// only asks whether the file is still there.
pub async fn content(
    db: &impl Db,
    blobs: &impl Blobs,
    links: &Links,
    (id, file_id): (&str, &str),
    query: &str,
    range: Option<&str>,
    known: Option<&str>,
) -> Result<Content, ApiError> {
    links.check(id, file_id, query)?;
    bytes(db, blobs, (id, file_id), range, known).await
}

/// The bytes of a file, for whoever was found to hold a link to it.
pub async fn bytes(
    db: &impl Db,
    blobs: &impl Blobs,
    (id, file_id): (&str, &str),
    range: Option<&str>,
    known: Option<&str>,
) -> Result<Content, ApiError> {
    let row = row(db, id, file_id).await?.ok_or_else(no_such_file)?;
    let size = u64::try_from(int(&row, "size").map_err(failed)?).unwrap_or_default();
    let key = object_key(&text(&row, "org_id").map_err(failed)?, id, file_id);
    let wanted = match known {
        Some(known) if range.is_none() && known.contains(file_id) => Wanted::Known,
        _ => wanted(range, size),
    };
    let part_size = match row.get("part_size") {
        None | Some(Value::Null) => None,
        Some(_) => u64::try_from(int(&row, "part_size").map_err(failed)?).ok(),
    };
    let (offset, length) = match wanted {
        Wanted::Whole => (0, size),
        Wanted::Part(offset, length) => (offset, length),
        Wanted::Nothing | Wanted::Known => (0, 0),
    };
    let mut rest = reads(&key, part_size, size, offset, length);
    // The first is read here, so that a file that is not there says so.
    let bytes = match rest.is_empty() {
        true => Vec::new(),
        false => rest.remove(0).bytes(blobs).await?,
    };
    Ok(Content {
        id: file_id.to_owned(),
        name: text(&row, "name").map_err(failed)?,
        mime_type: text(&row, "mime_type").map_err(failed)?,
        size,
        wanted,
        bytes,
        rest,
    })
}

/// The name of a file as it is kept: one line.
pub(super) fn name_of(name: &str) -> Result<String, ApiError> {
    let name = one_line(name);
    let long = name.chars().count() > NAME_MAX_CHARS;
    if name.is_empty() || long || name.chars().any(char::is_control) {
        let why = format!("name must be 1 to {NAME_MAX_CHARS} characters");
        return Err(ApiError::invalid_request(why));
    }
    Ok(name)
}

/// The type of a file as it is kept: without parameters, and no nonsense.
pub(super) fn mime_of(mime: &str) -> String {
    let mime = mime.split(';').next().unwrap_or_default().trim();
    let mime = mime.to_ascii_lowercase();
    match valid_mime(&mime) {
        true => mime,
        false => "application/octet-stream".to_owned(),
    }
}

/// The files of an idea, with those that are still arriving. `?2` is the idea.
pub(super) const COUNTED: &str = "((SELECT COUNT(*) FROM idea_files WHERE idea_id = ?2 AND deleted_at_ms IS NULL) \
     + (SELECT COUNT(*) FROM idea_uploads WHERE idea_id = ?2 AND state <> 'dropped'))";
/// The bytes that all ideas hold together, or are about to.
pub(super) const STORED: &str = "((SELECT COALESCE(SUM(size), 0) FROM idea_files WHERE bytes_gone_at_ms IS NULL) \
     + (SELECT COALESCE(SUM(COALESCE(size, received)), 0) FROM idea_uploads))";

/// `409`: this key made a file that is gone.
pub(super) fn not_added() -> ApiError {
    ApiError::new(
        409,
        "file_not_added",
        "this file was deleted, or came too late; add it again as a new one",
    )
}

/// A file as the request sends it: its name and type beside the bytes.
pub struct Upload<'a> {
    pub name: &'a str,
    pub mime_type: &'a str,
    pub bytes: Vec<u8>,
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/files?name=` with the bytes as the body: adds a file. Its id comes from
    /// the `Idempotency-Key`, so a retry finishes or finds the first try.
    pub async fn add_file(
        &self,
        blobs: &impl Blobs,
        links: &Links,
        id: &str,
        key: Option<&str>,
        file: Upload<'_>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let key = key
            .filter(|key| valid_idempotency_key(key))
            .ok_or_else(no_key)?;
        let name = name_of(file.name)?;
        let mime = mime_of(file.mime_type);
        if file.bytes.is_empty() {
            return Err(ApiError::invalid_request("this file is empty"));
        }
        if file.bytes.len() as u64 > MAX_BYTES {
            return Err(too_large());
        }
        let size = i64::try_from(file.bytes.len()).unwrap_or(i64::MAX);
        let (org, user) = (&self.caller.org_id, &self.caller.user_id);
        let file_id = derived("idf", &[org, user, id, key]);
        self.db
            .execute(
                &format!(
                    "INSERT INTO idea_files \
                     (id, idea_id, name, mime_type, size, user_id, created_at_ms) \
                     SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 \
                     WHERE EXISTS (SELECT 1 FROM ideas WHERE id = ?2 AND deleted_at_ms IS NULL) \
                     AND {COUNTED} < ?8 AND {STORED} + ?5 <= ?9 ON CONFLICT DO NOTHING"
                ),
                &[
                    file_id.as_str().into(),
                    id.into(),
                    name.as_str().into(),
                    mime.as_str().into(),
                    size.into(),
                    user.as_str().into(),
                    self.now_ms.into(),
                    FILES_MAX.into(),
                    TOTAL_MAX_BYTES.into(),
                ],
            )
            .await
            .map_err(failed)?;
        let kept = self
            .db
            .query(
                "SELECT name, mime_type, size, uploaded_at_ms IS NOT NULL AS uploaded, \
                 deleted_at_ms IS NOT NULL AS deleted FROM idea_files WHERE id = ?",
                &[file_id.as_str().into()],
            )
            .await
            .map_err(failed)?;
        let Some(kept) = kept.first() else {
            get(self.db, self.caller, id).await?;
            return Err(self.no_room(id).await?);
        };
        if int(kept, "deleted").map_err(failed)? != 0 {
            return Err(not_added());
        }
        if text(kept, "name").map_err(failed)? != name
            || text(kept, "mime_type").map_err(failed)? != mime
            || int(kept, "size").map_err(failed)? != size
        {
            return Err(super::other_words());
        }
        if int(kept, "uploaded").map_err(failed)? == 0 {
            blobs
                .put(&object_key(org, id, &file_id), file.bytes, &mime)
                .await
                .map_err(storage)?;
            let done = self
                .db
                .execute(
                    "UPDATE idea_files SET uploaded_at_ms = ? \
                     WHERE id = ? AND uploaded_at_ms IS NULL AND deleted_at_ms IS NULL",
                    &[self.now_ms.into(), file_id.as_str().into()],
                )
                .await
                .map_err(failed)?;
            if done > 0 {
                let detail = json!({ "file_id": file_id, "mime_type": mime, "size": size });
                self.audit("idea.file_add", id, detail).await?;
            } else if !self.has_row(&file_id).await? {
                // The file went while its bytes were on their way, and the sweep may have been past
                // already: they go here. Another try with this key would find the row.
                blobs
                    .delete(&object_key(org, id, &file_id))
                    .await
                    .map_err(storage)?;
            }
        }
        self::file(self.db, self.caller, links, id, &file_id).await
    }

    /// The file as a row, deleted or not, but for one whose bytes are gone or an idea of another org.
    async fn kept(&self, id: &str, file_id: &str) -> Result<Row, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let sql = format!("SELECT {COLUMNS} FROM {TABLES} AND f.id = ?");
        let params = [id.into(), file_id.into()];
        let rows = self.db.query(&sql, &params).await.map_err(failed)?;
        rows.into_iter().next().ok_or_else(no_such_file)
    }

    /// `DELETE /v1/ideas/{id}/files/{file_id}`: hides a file (`{id, deleted}`), for
    /// [`trash::KEEP_MS`](super::trash::KEEP_MS). Its links stop at once.
    pub async fn delete_file(&self, id: &str, file_id: &str) -> Result<Value, ApiError> {
        self.kept(id, file_id).await?;
        let sql = "UPDATE idea_files SET deleted_by = ?2, deleted_at_ms = ?3 \
             WHERE id = ?1 AND deleted_at_ms IS NULL";
        self.change_file("idea.file_delete", id, file_id, sql)
            .await?;
        Ok(json!({ "id": file_id, "deleted": true }))
    }

    /// `DELETE /v1/ideas/{id}/files/{file_id}?for_good=1`: the name and the bytes of a deleted file are
    /// gone now; `409` for one that is not deleted (any more).
    pub async fn delete_file_for_good(
        &self,
        blobs: &impl Blobs,
        id: &str,
        file_id: &str,
    ) -> Result<Value, ApiError> {
        let row = self.kept(id, file_id).await?;
        let sql = "UPDATE idea_files SET name = '', purged_at_ms = ?3 \
             WHERE id = ?1 AND deleted_at_ms IS NOT NULL AND purged_at_ms IS NULL AND ?2 <> ''";
        self.change_file("idea.file_purge", id, file_id, sql)
            .await?;
        if file_is_there(self.db, id, file_id).await? {
            return Err(not_deleted("file"));
        }
        // If storage is down, the sweep tries again.
        let key = object_key(&text(&row, "org_id").map_err(failed)?, id, file_id);
        drop_bytes(self.db, blobs, &key, file_id, self.now_ms).await?;
        Ok(json!({ "id": file_id, "deleted": true }))
    }

    /// `POST /v1/ideas/{id}/files/{file_id}/restore`: brings a deleted file back and answers it.
    pub async fn restore_file(
        &self,
        links: &Links,
        id: &str,
        file_id: &str,
    ) -> Result<Value, ApiError> {
        self.kept(id, file_id).await?;
        let sql = format!(
            "UPDATE idea_files SET deleted_by = NULL, deleted_at_ms = NULL \
             WHERE id = ?1 AND deleted_at_ms IS NOT NULL AND purged_at_ms IS NULL \
             AND ?2 <> '' AND ?3 > 0 AND (SELECT COUNT(*) FROM idea_files o \
             WHERE o.idea_id = idea_files.idea_id AND o.deleted_at_ms IS NULL) < {FILES_MAX}"
        );
        self.change_file("idea.file_restore", id, file_id, &sql)
            .await?;
        // Still deleted: the idea is full.
        if !text(&self.kept(id, file_id).await?, "deleted_by")
            .unwrap_or_default()
            .is_empty()
        {
            return Err(self.no_room(id).await?);
        }
        self::file(self.db, self.caller, links, id, file_id).await
    }

    /// Runs `sql` with the file, the caller and the time as `?1` to `?3`; audits what it changed.
    async fn change_file(
        &self,
        action: &str,
        id: &str,
        file_id: &str,
        sql: &str,
    ) -> Result<(), ApiError> {
        let user = self.caller.user_id.as_str();
        let params = [file_id.into(), user.into(), self.now_ms.into()];
        if self.db.execute(sql, &params).await.map_err(failed)? > 0 {
            self.audit(action, id, json!({ "file_id": file_id }))
                .await?;
        }
        Ok(())
    }

    /// Whether these bytes belong to a file, hidden or not, that can still be opened some day.
    async fn has_row(&self, file_id: &str) -> Result<bool, ApiError> {
        let sql = "SELECT 1 AS n FROM idea_files \
             WHERE id = ? AND uploaded_at_ms IS NOT NULL AND purged_at_ms IS NULL";
        let rows = self.db.query(sql, &[file_id.into()]).await;
        Ok(!rows.map_err(failed)?.is_empty())
    }

    /// Why a file was not added: this idea is full, or all of them together are.
    pub(super) async fn no_room(&self, id: &str) -> Result<ApiError, ApiError> {
        let rows = self
            .db
            .query(
                &format!("SELECT {COUNTED} AS n WHERE ?1 <> ''"),
                &[id.into(), id.into()],
            )
            .await
            .map_err(failed)?;
        let full = match rows.first() {
            Some(row) => int(row, "n").map_err(failed)? >= FILES_MAX,
            None => false,
        };
        let why = if full {
            format!("an idea holds at most {FILES_MAX} files")
        } else {
            "there is no room left for files: all ideas together hold 5 GB, deleted ones too until \
             they are gone for good"
                .to_owned()
        };
        Ok(ApiError::new(409, "no_room", why))
    }
}

async fn file_is_there(db: &impl Db, id: &str, file_id: &str) -> Result<bool, ApiError> {
    Ok(row(db, id, file_id).await?.is_some())
}

/// Takes the bytes of a file that is deleted for good out of storage.
async fn drop_bytes(
    db: &impl Db,
    blobs: &impl Blobs,
    key: &str,
    file_id: &str,
    now_ms: i64,
) -> Result<(), ApiError> {
    blobs.delete(key).await.map_err(storage)?;
    // One that came in pieces.
    let parts = blobs.keys_under(&format!("{key}/")).await;
    let parts = parts.map_err(storage)?;
    if !parts.is_empty() {
        blobs.delete_all(parts).await.map_err(storage)?;
    }
    let sql = "UPDATE idea_files SET bytes_gone_at_ms = ?2 \
         WHERE id = ?1 AND purged_at_ms IS NOT NULL AND bytes_gone_at_ms IS NULL";
    db.execute(sql, &[file_id.into(), now_ms.into()])
        .await
        .map_err(failed)?;
    Ok(())
}

/// Files that are to go: their bytes never came (`?1` is the oldest that still may), they were deleted
/// [`KEEP_MS`] ago (`?2`), or their idea is gone for good.
const DUE: &str = "((f.uploaded_at_ms IS NULL AND f.created_at_ms < ?1) \
     OR (f.deleted_at_ms IS NOT NULL AND f.deleted_at_ms <= ?2) OR EXISTS \
     (SELECT 1 FROM ideas p WHERE p.id = f.idea_id AND p.purged_at_ms IS NOT NULL))";

/// The cron's step, after [`trash::sweep`](super::trash::sweep): takes away files whose bytes never
/// arrived, and the bytes of those nobody can bring back any more. Answers how many. What R2 did not
/// remove is tried again with the next run.
///
/// The row changes before the bytes go: whoever finds a file finds its bytes too, and bytes that land
/// after their row went are taken away by `add_file`.
pub async fn sweep(db: &impl Db, blobs: &impl Blobs, now_ms: i64) -> Result<usize, ApiError> {
    let (unfinished, long_ago) = (now_ms - UNFINISHED_MS, now_ms - KEEP_MS);
    let sql = format!(
        "SELECT f.id, f.idea_id, i.org_id, f.purged_at_ms IS NOT NULL AS purged \
         FROM idea_files f JOIN ideas i ON i.id = f.idea_id WHERE f.bytes_gone_at_ms IS NULL \
         AND (f.purged_at_ms IS NOT NULL OR {DUE}) ORDER BY f.seq LIMIT {SWEEP_BATCH}"
    );
    let rows = db
        .query(&sql, &[unfinished.into(), long_ago.into()])
        .await
        .map_err(failed)?;
    // The row stays, without its name: a late retry of the upload finds that it is too late.
    let claim = format!(
        "UPDATE idea_files AS f SET name = '', purged_at_ms = ?4, \
         deleted_at_ms = COALESCE(deleted_at_ms, ?4), deleted_by = COALESCE(deleted_by, \
         (SELECT p.deleted_by FROM ideas p WHERE p.id = f.idea_id), user_id) \
         WHERE f.id = ?3 AND f.purged_at_ms IS NULL AND {DUE}"
    );
    let mut gone = 0;
    for row in &rows {
        let field = |name: &str| text(row, name).map_err(failed);
        let (file_id, id, org) = (field("id")?, field("idea_id")?, field("org_id")?);
        let params = [
            unfinished.into(),
            long_ago.into(),
            file_id.as_str().into(),
            now_ms.into(),
        ];
        // Nothing changed: it was brought back, or arrived, since it was read.
        if int(row, "purged").map_err(failed)? == 0
            && db.execute(&claim, &params).await.map_err(failed)? == 0
        {
            continue;
        }
        drop_bytes(
            db,
            blobs,
            &object_key(&org, &id, &file_id),
            &file_id,
            now_ms,
        )
        .await?;
        gone += 1;
    }
    Ok(gone)
}
