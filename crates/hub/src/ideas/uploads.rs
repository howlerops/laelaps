//! IDEA-017: a large file on an idea arrives in pieces (client-api.md §5.21).
//!
//! - The bytes come in order. The hub knows how many are there ([`Writer::start_upload`] and every
//!   later answer say it as `at`), so whoever sends goes on from there after a dropped connection, a
//!   closed page or a day later. Bytes for another place change nothing.
//! - They are kept in parts of [`PART_BYTES`], and stay so: a Worker has 128 MB of memory, so nothing
//!   ever holds a whole file. The last part grows with what comes, under another key each time
//!   ([`part_key`]): of two requests that carry the same bytes, the late one spoils nothing.
//! - Without a size it is a recording that is still being made. Its bytes come as somebody talks, and
//!   when nothing came for [`SILENT_MS`], what is there is the file ([`tend`], the A2A Worker's cron).
//! - What will be a file counts as one from the start, for the limits of an idea and of the hub.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use super::files::{
    self, COUNTED, FILE_MAX_BYTES, FILES_MAX, Links, STORED, TOTAL_MAX_BYTES, mime_of, name_of,
    object_key, part_key, storage,
};
use super::{Writer, derived, failed, get, no_key, other_words};
use crate::attachments::store::Blobs;
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, Param, Role, Row, int, text};
use crate::threads::{ApiError, valid_idempotency_key};

/// How much of a file is in one part. A dropped connection costs one at most.
pub const PART_BYTES: i64 = 4 * 1024 * 1024;
/// The rest of a file is waited for this long after the last bytes.
const UNFINISHED_MS: i64 = 24 * 60 * 60 * 1000;
/// A recording that nothing came of for this long has ended.
const SILENT_MS: i64 = 60 * 60 * 1000;
/// Most bytes of the front of a recording that can be written again when it ends.
const HEAD_MAX: usize = 4 * 1024;
/// Most uploads one [`tend`] handles.
const BATCH: i64 = 20;

const COLUMNS: &str = "u.id, u.idea_id, u.name, u.mime_type, u.size, u.part_size, u.received, \
     u.state, u.user_id, u.heard_at_ms, i.org_id, i.purged_at_ms IS NOT NULL AS purged";
const TABLES: &str = "idea_uploads u JOIN ideas i ON i.id = u.idea_id";

/// A file that is still arriving.
struct Upload {
    id: String,
    idea_id: String,
    org_id: String,
    name: String,
    mime_type: String,
    size: Option<i64>,
    part_size: i64,
    received: i64,
    state: String,
    user_id: String,
    heard_at_ms: i64,
    purged: bool,
}

impl Upload {
    fn from(row: &Row) -> Result<Self, ApiError> {
        let text = |name: &str| text(row, name).map_err(failed);
        let int = |name: &str| int(row, name).map_err(failed);
        Ok(Self {
            id: text("id")?,
            idea_id: text("idea_id")?,
            org_id: text("org_id")?,
            name: text("name")?,
            mime_type: text("mime_type")?,
            size: match row.get("size") {
                None | Some(Value::Null) => None,
                Some(_) => Some(int("size")?),
            },
            part_size: int("part_size")?,
            received: int("received")?,
            state: text("state")?,
            user_id: text("user_id")?,
            heard_at_ms: int("heard_at_ms")?,
            purged: int("purged")? != 0,
        })
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "size": self.size,
            "part_size": self.part_size,
            "at": self.received,
            "heard_at_ms": self.heard_at_ms,
        })
    }

    fn key(&self) -> String {
        object_key(&self.org_id, &self.idea_id, &self.id)
    }

    /// The keys of the parts that hold the bytes there are.
    fn keys(&self) -> Vec<String> {
        let (part, all) = (unsigned(self.part_size), unsigned(self.received));
        let reads = files::reads(&self.key(), Some(part), all, 0, all);
        reads.into_iter().map(|read| read.key).collect()
    }
}

fn unsigned(n: i64) -> u64 {
    u64::try_from(n).unwrap_or_default()
}

async fn find(db: &impl Db, id: &str) -> Result<Option<Upload>, ApiError> {
    let sql = format!("SELECT {COLUMNS} FROM {TABLES} WHERE u.id = ?");
    let rows = db.query(&sql, &[id.into()]).await.map_err(failed)?;
    rows.first().map(Upload::from).transpose()
}

fn too_long() -> ApiError {
    ApiError::new(413, "too_large", "a file on an idea is at most 500 MB")
}

fn no_such_upload() -> ApiError {
    ApiError::not_found("this file is not arriving; start again")
}

/// The caller's own files that are still arriving on an idea they may read, the last heard of first: in
/// the answer of `GET /v1/ideas/{id}/files`, so that a page can say what stopped half way.
pub async fn arriving(db: &impl Db, caller: &Principal, id: &str) -> Result<Value, ApiError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE u.idea_id = ? AND u.user_id = ? \
         AND u.state = 'open' ORDER BY u.heard_at_ms DESC, u.id LIMIT {FILES_MAX}"
    );
    let params = [id.into(), caller.user_id.as_str().into()];
    let rows = db.query(&sql, &params).await.map_err(failed)?;
    let all: Result<Vec<Value>, ApiError> = rows
        .iter()
        .map(|row| Upload::from(row).map(|upload| upload.json()))
        .collect();
    all.map(Value::Array)
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/uploads` (`{name, mime_type, size?}`): begins a file, or finds how far the
    /// one with this `Idempotency-Key` is. Answers `{id, name, size, part_size, at, file}`: `file` is
    /// the file once it is there, else `null`.
    pub async fn start_upload(
        &self,
        links: &Links,
        id: &str,
        key: Option<&str>,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let key = key
            .filter(|key| valid_idempotency_key(key))
            .ok_or_else(no_key)?;
        let said = |field: &str| body.get(field).and_then(Value::as_str).unwrap_or_default();
        let (name, mime) = (name_of(said("name"))?, mime_of(said("mime_type")));
        let size = match body.get("size") {
            None | Some(Value::Null) => None,
            Some(size) => {
                let size = size.as_i64().filter(|size| *size > 0);
                let why = "size is the number of bytes in the file, at least 1";
                Some(size.ok_or_else(|| ApiError::invalid_request(why))?)
            }
        };
        if size > Some(FILE_MAX_BYTES) {
            return Err(too_long());
        }
        let (org, user) = (&self.caller.org_id, &self.caller.user_id);
        let file_id = derived("idf", &[org, user, id, key]);
        if let Some(answer) = self.finished(links, id, &file_id).await? {
            return Ok(answer);
        }
        let sql = format!(
            "INSERT INTO idea_uploads (id, idea_id, name, mime_type, size, part_size, user_id, \
             created_at_ms, heard_at_ms) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8 \
             WHERE EXISTS (SELECT 1 FROM ideas WHERE id = ?2 AND deleted_at_ms IS NULL) \
             AND {COUNTED} < ?9 AND {STORED} + COALESCE(?5, 1) <= ?10 ON CONFLICT DO NOTHING"
        );
        let params = [
            file_id.as_str().into(),
            id.into(),
            name.as_str().into(),
            mime.as_str().into(),
            size.map_or(Param::Null, Param::from),
            PART_BYTES.into(),
            user.as_str().into(),
            self.now_ms.into(),
            FILES_MAX.into(),
            TOTAL_MAX_BYTES.into(),
        ];
        self.db.execute(&sql, &params).await.map_err(failed)?;
        let Some(upload) = find(self.db, &file_id).await? else {
            get(self.db, self.caller, id).await?;
            return Err(self.no_room(id).await?);
        };
        if upload.state == "dropped" {
            return Err(files::not_added());
        }
        // Somebody goes on with it, so the clock leaves it alone.
        let sql = "UPDATE idea_uploads SET heard_at_ms = ?2 \
             WHERE id = ?1 AND state = 'open' AND heard_at_ms < ?2";
        let params = [file_id.as_str().into(), self.now_ms.into()];
        self.db.execute(sql, &params).await.map_err(failed)?;
        if (&upload.name, &upload.mime_type, upload.size) != (&name, &mime, size) {
            return Err(other_words());
        }
        Ok(answer(&upload, Value::Null))
    }

    /// The answer about a file that has all its bytes; `409` if it was deleted since.
    async fn finished(
        &self,
        links: &Links,
        id: &str,
        file_id: &str,
    ) -> Result<Option<Value>, ApiError> {
        let sql = "SELECT id, name, size, deleted_at_ms IS NOT NULL AS deleted FROM idea_files \
             WHERE id = ? AND idea_id = ? AND uploaded_at_ms IS NOT NULL";
        let rows = self.db.query(sql, &[file_id.into(), id.into()]).await;
        let rows = rows.map_err(failed)?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        if int(row, "deleted").map_err(failed)? != 0 {
            return Err(files::not_added());
        }
        let size = int(row, "size").map_err(failed)?;
        Ok(Some(json!({
            "id": file_id,
            "name": text(row, "name").map_err(failed)?,
            "size": size,
            "part_size": PART_BYTES,
            "at": size,
            "file": files::file(self.db, self.caller, links, id, file_id).await?,
        })))
    }

    /// The upload, for the person whose file it is.
    async fn mine(&self, id: &str, upload_id: &str) -> Result<Upload, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let found = find(self.db, upload_id).await?;
        found
            .filter(|upload| upload.idea_id == id && upload.user_id == self.caller.user_id)
            .filter(|upload| upload.state != "dropped")
            .ok_or_else(no_such_upload)
    }

    /// `PUT /v1/ideas/{id}/uploads/{upload_id}?at=` with bytes as the body, at most a part of them:
    /// adds them at `at`. Answers how far the file is, also when these bytes belong elsewhere: `at` in
    /// the answer is what comes next.
    pub async fn add_bytes(
        &self,
        blobs: &impl Blobs,
        id: &str,
        upload_id: &str,
        at: i64,
        bytes: Vec<u8>,
    ) -> Result<Value, ApiError> {
        let upload = self.mine(id, upload_id).await?;
        if upload.state != "open" || at != upload.received {
            return Ok(answer(&upload, Value::Null));
        }
        let length = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        if length == 0 || length > upload.part_size {
            let why = format!("send 1 to {} bytes at a time", upload.part_size);
            return Err(ApiError::invalid_request(why));
        }
        let received = at + length;
        match upload.size {
            Some(size) if received > size => {
                let why = format!("this file has {size} bytes, and these go past its end");
                return Err(ApiError::invalid_request(why));
            }
            None if received > FILE_MAX_BYTES => return Err(too_long()),
            _ => {}
        }

        let (key, part) = (upload.key(), unsigned(upload.part_size));
        let (n, within) = (unsigned(at) / part, unsigned(at) % part);
        let before = (within > 0).then(|| part_key(&key, n, within));
        let mut full = match &before {
            Some(key) => {
                let found = blobs.get(key).await.map_err(storage)?;
                // Somebody else's request was faster and took it away: `at` says so.
                let Some(found) = found else {
                    let now = self.mine(id, upload_id).await?;
                    if now.received == at && now.state == "open" {
                        return Err(ApiError::internal("ideas: a part of a file is missing"));
                    }
                    return Ok(answer(&now, Value::Null));
                };
                found.bytes
            }
            None => Vec::new(),
        };
        full.extend(bytes);
        let split = full.len().min(usize::try_from(part).unwrap_or(usize::MAX));
        let over = full.split_off(split);
        let mut written = Vec::new();
        for (n, bytes) in [(n, full), (n + 1, over)] {
            if bytes.is_empty() {
                continue;
            }
            let key = part_key(&key, n, bytes.len() as u64);
            let put = blobs.put(&key, bytes, &upload.mime_type).await;
            put.map_err(storage)?;
            written.push(key);
        }

        let sql = format!(
            "UPDATE idea_uploads SET received = ?3, heard_at_ms = ?4 \
             WHERE id = ?1 AND received = ?2 AND state = 'open' \
             AND (size IS NOT NULL OR {STORED} + ?3 - ?2 <= ?5)"
        );
        let params = [
            upload_id.into(),
            at.into(),
            received.into(),
            self.now_ms.into(),
            TOTAL_MAX_BYTES.into(),
        ];
        let kept = self.db.execute(&sql, &params).await.map_err(failed)?;
        if kept > 0 {
            if let Some(before) = before {
                // If this fails, it goes when the file is done.
                let _ = blobs.delete(&before).await;
            }
            let heard_at_ms = self.now_ms;
            let upload = Upload {
                received,
                heard_at_ms,
                ..upload
            };
            return Ok(answer(&upload, Value::Null));
        }
        match find(self.db, upload_id).await? {
            Some(now) if now.state == "open" => {
                if now.received == at {
                    let parts = now.keys();
                    written.retain(|key| !parts.contains(key));
                    blobs.delete_all(written).await.map_err(storage)?;
                    return Err(self.no_room(id).await?);
                }
                // The same bytes came twice. What this request stored may be what the other one
                // counts on, so it stays until the file is done.
                Ok(answer(&now, Value::Null))
            }
            // It ended meanwhile, and nothing is added to it any more: what is no part of it goes.
            now => {
                let parts = match &now {
                    Some(now) if now.state == "closing" => now.keys(),
                    _ => self.parts_of(&upload).await?,
                };
                written.retain(|key| !parts.contains(key));
                blobs.delete_all(written).await.map_err(storage)?;
                let now = now.filter(|now| now.state == "closing");
                now.map(|now| answer(&now, Value::Null))
                    .ok_or_else(no_such_upload)
            }
        }
    }

    /// The keys of the parts of the file that `upload` became, if it did and has them still.
    async fn parts_of(&self, upload: &Upload) -> Result<Vec<String>, ApiError> {
        let sql = "SELECT size FROM idea_files WHERE id = ? AND purged_at_ms IS NULL";
        let rows = self.db.query(sql, &[upload.id.as_str().into()]).await;
        let rows = rows.map_err(failed)?;
        let Some(row) = rows.first() else {
            return Ok(Vec::new());
        };
        let (part, size) = (
            unsigned(upload.part_size),
            int(row, "size").map_err(failed)?,
        );
        let reads = files::reads(&upload.key(), Some(part), unsigned(size), 0, unsigned(size));
        Ok(reads.into_iter().map(|read| read.key).collect())
    }

    /// `POST /v1/ideas/{id}/uploads/{upload_id}/finish`: all bytes are there, and it is a file now, which
    /// is the answer. `409` while some of a file of a known size are missing. A browser that recorded
    /// knows only now how long it was: `head` (base64) takes the place of the first bytes of a recording.
    pub async fn finish_upload(
        &self,
        blobs: &impl Blobs,
        links: &Links,
        id: &str,
        upload_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let upload = match self.mine(id, upload_id).await {
            Ok(upload) => upload,
            // A retry, whose first answer was lost.
            Err(error) if error.status == 404 => {
                let done = self.finished(links, id, upload_id).await?;
                return done.map(|done| done["file"].clone()).ok_or(error);
            }
            Err(error) => return Err(error),
        };
        if upload.received == 0 {
            return Err(ApiError::invalid_request("this file is empty"));
        }
        if upload.size.is_some_and(|size| size != upload.received) {
            let why = format!("{} bytes of this file are there", upload.received);
            return Err(ApiError::new(409, "unfinished", why));
        }
        if let Some(head) = body.get("head").and_then(Value::as_str) {
            new_head(blobs, &upload, head).await?;
        }
        close(self.db, blobs, &upload, self.request_id, self.now_ms).await?;
        files::file(self.db, self.caller, links, id, upload_id).await
    }

    /// `DELETE /v1/ideas/{id}/uploads/{upload_id}`: the rest does not come, and what is there goes.
    pub async fn drop_upload(
        &self,
        blobs: &impl Blobs,
        id: &str,
        upload_id: &str,
    ) -> Result<Value, ApiError> {
        let upload = self.mine(id, upload_id).await?;
        discard(self.db, blobs, &upload, i64::MAX).await?;
        Ok(json!({ "id": upload_id, "deleted": true }))
    }
}

fn answer(upload: &Upload, file: Value) -> Value {
    let mut out = upload.json();
    out["file"] = file;
    out
}

/// Writes the first bytes of a recording again, as many as `head` has.
async fn new_head(blobs: &impl Blobs, upload: &Upload, head: &str) -> Result<(), ApiError> {
    let wrong = || ApiError::invalid_request("head is the first bytes of a recording, in base64");
    let head = STANDARD.decode(head).map_err(|_| wrong())?;
    let first = upload.keys().into_iter().next().ok_or_else(wrong)?;
    if upload.size.is_some() || head.len() > HEAD_MAX {
        return Err(wrong());
    }
    let found = blobs.get(&first).await.map_err(storage)?;
    let mut bytes = found
        .ok_or_else(|| ApiError::internal("ideas: a part of a file is missing"))?
        .bytes;
    let place = bytes.get_mut(..head.len()).ok_or_else(wrong)?;
    place.copy_from_slice(&head);
    let put = blobs.put(&first, bytes, &upload.mime_type).await;
    put.map_err(storage)
}

/// What is there becomes the file. Every step can be done again, so whoever comes next (a retry, the
/// clock) finishes what stopped half way.
async fn close(
    db: &impl Db,
    blobs: &impl Blobs,
    upload: &Upload,
    request_id: &str,
    now_ms: i64,
) -> Result<(), ApiError> {
    let id = upload.id.as_str();
    // From here on no bytes are added.
    let sql = "UPDATE idea_uploads SET state = 'closing' \
         WHERE id = ?1 AND received = ?2 AND state IN ('open', 'closing')";
    let params = [id.into(), upload.received.into()];
    if db.execute(sql, &params).await.map_err(failed)? == 0 {
        return Err(ApiError::new(409, "unfinished", "more of this file came"));
    }
    let parts = upload.keys();
    let strays = blobs.keys_under(&format!("{}/", upload.key())).await;
    let mut strays = strays.map_err(storage)?;
    if parts.iter().any(|part| !strays.contains(part)) {
        // It cannot become whole any more: better no file than one with a hole.
        discard(db, blobs, upload, i64::MAX).await?;
        return Err(no_such_upload());
    }
    // An idea that is deleted but can be brought back gets it too.
    let sql = "INSERT INTO idea_files (id, idea_id, name, mime_type, size, part_size, user_id, \
         created_at_ms, uploaded_at_ms) \
         SELECT u.id, u.idea_id, u.name, u.mime_type, u.received, u.part_size, u.user_id, ?2, ?2 \
         FROM idea_uploads u JOIN ideas i ON i.id = u.idea_id AND i.purged_at_ms IS NULL \
         WHERE u.id = ?1 AND u.state = 'closing' ON CONFLICT DO NOTHING";
    let added = db.execute(sql, &[id.into(), now_ms.into()]).await;
    if added.map_err(failed)? > 0 {
        let detail = json!({
            "file_id": id, "mime_type": upload.mime_type, "size": upload.received,
        });
        let event = Event {
            org_id: &upload.org_id,
            actor_user_id: &upload.user_id,
            actor_device_id: "",
            action: "idea.file_add",
            target_kind: "idea",
            target_id: &upload.idea_id,
            request_id,
            detail,
        };
        audit::record(db, &event).await?;
    }
    // Earlier states of the last part, that a request left behind.
    strays.retain(|key| !parts.contains(key));
    if !strays.is_empty() {
        blobs.delete_all(strays).await.map_err(storage)?;
    }
    let sql = "DELETE FROM idea_uploads WHERE id = ?1 AND state = 'closing' \
         AND EXISTS (SELECT 1 FROM idea_files WHERE id = ?1)";
    db.execute(sql, &[id.into()]).await.map_err(failed)?;
    Ok(())
}

/// The bytes go, and then the row that says where they are. One that was heard of after `heard_ms` stays.
async fn discard(
    db: &impl Db,
    blobs: &impl Blobs,
    upload: &Upload,
    heard_ms: i64,
) -> Result<(), ApiError> {
    let id = upload.id.as_str();
    // It became a file: the bytes are that one's.
    let sql = "DELETE FROM idea_uploads WHERE id = ?1 \
         AND EXISTS (SELECT 1 FROM idea_files WHERE id = ?1)";
    db.execute(sql, &[id.into()]).await.map_err(failed)?;
    let sql = "UPDATE idea_uploads SET state = 'dropped' WHERE id = ?1 AND heard_at_ms <= ?2 \
         AND NOT EXISTS (SELECT 1 FROM idea_files WHERE id = ?1)";
    let params = [id.into(), heard_ms.into()];
    db.execute(sql, &params).await.map_err(failed)?;
    if find(db, id).await?.is_none_or(|now| now.state != "dropped") {
        return Ok(());
    }
    let keys = blobs.keys_under(&format!("{}/", upload.key())).await;
    let keys = keys.map_err(storage)?;
    if !keys.is_empty() {
        blobs.delete_all(keys).await.map_err(storage)?;
    }
    let sql = "DELETE FROM idea_uploads WHERE id = ?1 AND state = 'dropped'";
    db.execute(sql, &[id.into()]).await.map_err(failed)?;
    Ok(())
}

/// The clock's step (the A2A Worker's cron): ends what nobody goes on with. A recording becomes a file
/// as far as it came; a file whose rest did not come within a day goes. Answers how many.
pub async fn tend(db: &impl Db, blobs: &impl Blobs, now_ms: i64) -> Result<usize, ApiError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE u.heard_at_ms <= ?1 \
         AND (u.size IS NULL OR u.state <> 'open' OR i.purged_at_ms IS NOT NULL \
         OR u.heard_at_ms <= ?2) ORDER BY u.heard_at_ms LIMIT {BATCH}"
    );
    let params = [(now_ms - SILENT_MS).into(), (now_ms - UNFINISHED_MS).into()];
    let rows = db.query(&sql, &params).await.map_err(failed)?;
    let mut wrong = None;
    for row in &rows {
        // One that goes wrong does not hold up the ones behind it.
        if let Err(error) = tend_one(db, blobs, &Upload::from(row)?, now_ms).await {
            wrong.get_or_insert(error);
        }
    }
    wrong.map_or(Ok(rows.len()), Err)
}

async fn tend_one(
    db: &impl Db,
    blobs: &impl Blobs,
    upload: &Upload,
    now_ms: i64,
) -> Result<(), ApiError> {
    let whole = upload.size.is_none() && upload.received > 0;
    if !upload.purged && (upload.state == "closing" || (upload.state == "open" && whole)) {
        return match close(db, blobs, upload, "", now_ms).await {
            // It goes on after all, or some of it is gone.
            Err(error) if matches!(error.status, 404 | 409) => Ok(()),
            done => done,
        };
    }
    discard(db, blobs, upload, upload.heard_at_ms).await
}
