//! TALK-003: a recording on an idea turned into text (client-api.md §5.21) by the reader
//! (services/talks, whose README has what the two say to each other).
//!
//! - A person asks for the text of a recording ([`Writer::read_file`]). The hub sends the reader a
//!   signed job; the reader fetches the recording by a signed link and sends signed reports back, a
//!   part of about two minutes at a time ([`report`]).
//! - Each part is kept as it comes, and only the one that follows the last kept part. After a stop the
//!   reader goes on from there, so a stop costs one part at most.
//! - The reader sleeps between talks and may vanish. The clock ([`send_due`], the A2A Worker's cron)
//!   asks again when nothing was heard for [`QUIET_MS`]. After [`TRIES_MAX`] times without a new part
//!   the reading has failed, with a reason, and a person can try again.
//! - The finished text is a talk like a pasted one ([`super::talks`]), by the person who asked.
//! - Without a reader ([`Desk::new`]) nothing of this is offered.

use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use super::files::{self, Links};
use super::talks::{TALK_MAX_BYTES, TALKS_MAX};
use super::{TITLE_MAX_CHARS, Writer, derived, failed, one_line};
use crate::attachments::sign::{Claims, Op, Signer, decode_hex};
use crate::audit::{self, Event};
use crate::auth::token::{hex, new_id};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// The vars of the A2A Worker: where the reader is, and the hub's own address, which the reader takes
/// recordings from and sends reports to. The key they share is a secret.
pub const URL_VAR: &str = "TALKS_URL";
pub const KEY_VAR: &str = "TALKS_KEY";
pub const HUB_VAR: &str = "HUB_PUBLIC_URL";
pub const TIME_HEADER: &str = "x-talks-time";
pub const SIGNATURE_HEADER: &str = "x-talks-signature";
/// A report holds the words of about two minutes.
pub const REPORT_MAX_BYTES: usize = 256 * 1024;

/// A signed message is good for this long, either way.
const FRESH_SECONDS: i64 = 300;
/// How long a link to a recording works. Each time the reader is asked it gets a new one.
const LINK_MS: i64 = 60 * 60 * 1000;
/// Without a word from the reader for this long, it is asked again. A part takes it under a minute.
const QUIET_MS: i64 = 5 * 60 * 1000;
/// How often the reader is asked without a new part coming before the hub gives up.
const TRIES_MAX: i64 = 5;
const MINUTE_MS: i64 = 60 * 1000;
/// Most readings the clock sends in one go. The reader takes 20.
const BATCH: i64 = 20;
/// A pause this long in the speech starts a new paragraph.
const PAUSE_MS: i64 = 1500;
/// A paragraph this long, in bytes, ends with its next sentence.
const PARAGRAPH: usize = 700;

/// The reader, and the hub's side of talking to it.
pub struct Desk {
    reader: String,
    hub: String,
    key: Vec<u8>,
}

impl Desk {
    /// `None` unless all three are there: this hub then has no reader.
    pub fn new(reader: Option<String>, key: Option<String>, hub: Option<String>) -> Option<Self> {
        let address = |url: Option<String>| {
            let url = url?.trim().trim_end_matches('/').to_owned();
            (!url.is_empty()).then_some(url)
        };
        let key = key?.trim().as_bytes().to_vec();
        // The reader refuses a shorter one too.
        Signer::new(&key).ok()?;
        Some(Self {
            reader: address(reader)?,
            hub: address(hub)?,
            key,
        })
    }

    fn mac(&self, purpose: &str, seconds: i64, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.key)
            .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
        mac.update(format!("{purpose}\n{seconds}\n").as_bytes());
        mac.update(body);
        mac
    }

    pub(super) fn sign(&self, purpose: &str, seconds: i64, body: &[u8]) -> String {
        hex(&self.mac(purpose, seconds, body).finalize().into_bytes())
    }

    /// `401` unless the reader signed `body` a moment ago.
    pub fn check(
        &self,
        time: &str,
        signature: &str,
        body: &[u8],
        now_ms: i64,
    ) -> Result<(), ApiError> {
        let good = time.parse().ok().zip(decode_hex(signature));
        let good = good.is_some_and(|(seconds, signature): (i64, _)| {
            self.mac("talks-report-v1", seconds, body)
                .verify_slice(&signature)
                .is_ok()
                && seconds.abs_diff(now_ms / 1000) <= FRESH_SECONDS.unsigned_abs()
        });
        good.then_some(())
            .ok_or_else(|| ApiError::new(401, "unauthorized", "not signed by the reader"))
    }

    fn signer(&self) -> Result<Signer, ApiError> {
        Signer::new(&self.key).map_err(|_| ApiError::internal("ideas: the reader's key is short"))
    }

    /// What the link to a recording is signed for. It is no link to a file: that one has another key.
    fn claims(reading_id: &str, expires_ms: u64) -> Claims<'_> {
        Claims {
            op: Op::Get,
            org_id: "talks",
            attachment_id: reading_id,
            expires_ms,
            size: 0,
            mime: "",
        }
    }

    /// The job for one reading, signed.
    fn job(&self, row: &Row, now_ms: i64) -> Result<Outgoing, ApiError> {
        let id = text(row, "id").map_err(failed)?;
        let attempt = int(row, "attempt").map_err(failed)?;
        let expires_ms = u64::try_from(now_ms + LINK_MS).unwrap_or_default();
        let signature = self.signer()?.sign(&Self::claims(&id, expires_ms));
        let at = format!("{}/v1/ideas/readings/{id}", self.hub);
        let body = json!({
            "id": job_name(&id, attempt),
            "recording": format!("{at}/recording?exp={expires_ms}&sig={signature}"),
            "report_to": format!("{at}/report"),
            "from_ms": int(row, "end_ms").map_err(failed)?,
        })
        .to_string();
        let seconds = now_ms / 1000;
        Ok(Outgoing {
            url: format!("{}/v1/jobs", self.reader),
            time: seconds.to_string(),
            signature: self.sign("talks-job-v1", seconds, body.as_bytes()),
            body,
        })
    }
}

/// The name the reader knows a job by.
fn job_name(id: &str, attempt: i64) -> String {
    format!("{id}.{attempt}")
}

/// A signed job, ready to be posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub url: String,
    pub time: String,
    pub signature: String,
    pub body: String,
}

/// Posts a job to the reader.
pub trait Post {
    /// The answer's status and body, or `Err` when there was none.
    fn post(&self, job: Outgoing) -> impl Future<Output = Result<(u16, String), String>>;
}

/// How far a reading is, for the file it is of: `null`, or `{state, done_ms, total_ms, why, talk_id}`.
pub(super) fn reading_json(row: &Row) -> Result<Value, DbError> {
    let Some(state) = opt_text(row, "reading_state")? else {
        return Ok(Value::Null);
    };
    Ok(json!({
        "state": state,
        "done_ms": int(row, "reading_end_ms")?,
        "total_ms": row.get("reading_total_ms"),
        "why": opt_text(row, "reading_why")?,
        "talk_id": opt_text(row, "reading_talk_id")?,
    }))
}

/// Only readings whose recording and idea are there; one that is brought back goes on.
const LIVE: &str = "idea_readings r \
     JOIN idea_files f ON f.id = r.file_id AND f.deleted_at_ms IS NULL \
     JOIN ideas i ON i.id = r.idea_id AND i.deleted_at_ms IS NULL \
     WHERE r.state = 'reading'";
const COLUMNS: &str = "r.id, r.idea_id, r.file_id, r.user_id, r.attempt, r.tries, r.end_ms, \
     r.next_at_ms, f.name, i.org_id";

/// `410`: the reader drops the talk.
fn unwanted() -> ApiError {
    ApiError::new(410, "gone", "nobody waits for this talk any more")
}

async fn live(db: &impl Db, id: &str) -> Result<Row, ApiError> {
    let sql = format!("SELECT {COLUMNS} FROM {LIVE} AND r.id = ?");
    let rows = db.query(&sql, &[id.into()]).await.map_err(failed)?;
    rows.into_iter().next().ok_or_else(unwanted)
}

impl<D: Db> Writer<'_, D> {
    /// `POST /v1/ideas/{id}/files/{file_id}/read`: asks for the text of a recording, or tries again after
    /// a failure, and answers the file. A reading that is under way or done stays as it is.
    pub async fn read_file(
        &self,
        desk: Option<&Desk>,
        reader: &impl Post,
        links: &Links,
        (id, file_id): (&str, &str),
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        let file = files::file(self.db, self.caller, links, id, file_id).await?;
        let desk = desk.ok_or_else(|| {
            ApiError::new(
                409,
                "no_reader",
                "this hub can't turn recordings into text yet",
            )
        })?;
        let mime = file["mime_type"].as_str().unwrap_or_default();
        if !mime.starts_with("audio/") && !mime.starts_with("video/") {
            return Err(ApiError::invalid_request(
                "only a recording has words to hear",
            ));
        }
        let reading_id = new_id("idr")?;
        let begun = self
            .db
            .execute(
                "INSERT INTO idea_readings \
                 (id, idea_id, file_id, user_id, state, next_at_ms, created_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, 'reading', ?5, ?5) \
                 ON CONFLICT (file_id) DO UPDATE SET state = 'reading', why = NULL, tries = 0, \
                 attempt = attempt + 1, user_id = ?4, next_at_ms = ?5 WHERE state = 'failed'",
                &[
                    reading_id.into(),
                    id.into(),
                    file_id.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        if begun > 0 {
            self.audit("idea.file_read", id, json!({ "file_id": file_id }))
                .await?;
            // Now, and not with the clock's next minute. If it doesn't get there, the clock tries.
            send(self.db, desk, reader, self.now_ms, Some(file_id)).await?;
        }
        files::file(self.db, self.caller, links, id, file_id).await
    }
}

/// The clock's step: asks the reader for every reading that is due. Answers how many.
pub async fn send_due(
    db: &impl Db,
    desk: &Desk,
    reader: &impl Post,
    now_ms: i64,
) -> Result<usize, ApiError> {
    send(db, desk, reader, now_ms, None).await
}

async fn send(
    db: &impl Db,
    desk: &Desk,
    reader: &impl Post,
    now_ms: i64,
    file_id: Option<&str>,
) -> Result<usize, ApiError> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {LIVE} AND r.next_at_ms <= ?1 AND (?2 IS NULL OR r.file_id = ?2) \
         ORDER BY r.next_at_ms LIMIT {BATCH}"
    );
    let due = db
        .query(&sql, &[now_ms.into(), Param::opt(file_id)])
        .await
        .map_err(failed)?;
    let mut sent = 0;
    for row in &due {
        let id = text(row, "id").map_err(failed)?;
        let tries = int(row, "tries").map_err(failed)?;
        if tries >= TRIES_MAX {
            fail(db, row, "no_answer").await?;
            continue;
        }
        // Of two that send at once, the clock and a person's press, one does.
        let claimed = db
            .execute(
                "UPDATE idea_readings SET next_at_ms = ?3 \
                 WHERE id = ?1 AND state = 'reading' AND next_at_ms = ?2",
                &[
                    id.as_str().into(),
                    int(row, "next_at_ms").map_err(failed)?.into(),
                    (now_ms + QUIET_MS).into(),
                ],
            )
            .await
            .map_err(failed)?;
        if claimed == 0 {
            continue;
        }
        sent += 1;
        match reader.post(desk.job(row, now_ms)?).await {
            // It has this one already: it is reading it, or others before it.
            Ok((200, body)) if !body.contains("\"done\"") => {}
            // Taken. That counts as a try, since a reader that dies of this talk takes it each time.
            // `done`, yet a report is missing here: the next job has another name, or it stays so.
            Ok((status @ (200 | 202), _)) => {
                let sql = "UPDATE idea_readings SET tries = tries + 1, attempt = attempt + ?2 \
                     WHERE id = ?1";
                let next = i64::from(status == 200);
                db.execute(sql, &[id.as_str().into(), next.into()])
                    .await
                    .map_err(failed)?;
            }
            // The two don't have the same key, or don't speak the same language: a person's to fix.
            Ok((400..=428 | 430..=499, _)) => fail(db, row, "refused").await?,
            // Going to sleep, waking up, full, or not there.
            Ok(_) | Err(_) => later(db, &id, tries, now_ms).await?,
        }
    }
    Ok(sent)
}

/// Sets the next try a little later each time: 1, 2, 4, 8 minutes.
async fn later(db: &impl Db, id: &str, tries: i64, now_ms: i64) -> Result<(), ApiError> {
    let wait = MINUTE_MS << tries.clamp(0, 4);
    let sql = "UPDATE idea_readings SET tries = tries + 1, next_at_ms = ?2 \
         WHERE id = ?1 AND state = 'reading'";
    db.execute(sql, &[id.into(), (now_ms + wait).into()])
        .await
        .map_err(failed)?;
    Ok(())
}

/// The reading stops, with a reason. The parts stay, and trying again goes on after them.
async fn fail(db: &impl Db, row: &Row, why: &str) -> Result<(), ApiError> {
    let params = [
        text(row, "id").map_err(failed)?.into(),
        int(row, "attempt").map_err(failed)?.into(),
        why.into(),
    ];
    let sql = "UPDATE idea_readings SET state = 'failed', why = ?3 \
         WHERE id = ?1 AND attempt = ?2 AND state = 'reading'";
    db.execute(sql, &params).await.map_err(failed)?;
    Ok(())
}

/// The recording of a reading, for the reader: `GET /v1/ideas/readings/{id}/recording?exp&sig`.
/// Answers the idea and the file; `403` for a link that is none, `410` once nobody waits for it.
pub async fn recording(
    db: &impl Db,
    desk: &Desk,
    id: &str,
    query: &str,
    now_ms: i64,
) -> Result<(String, String), ApiError> {
    let value = |name: &str| files::query_value(query, name);
    let good = value("exp").parse().is_ok_and(|expires_ms| {
        let claims = Desk::claims(id, expires_ms);
        let now_ms = u64::try_from(now_ms).unwrap_or_default();
        desk.signer()
            .is_ok_and(|signer| signer.verify(&claims, value("sig"), now_ms).is_ok())
    });
    if !good {
        return Err(files::bad_link());
    }
    let row = live(db, id).await?;
    let field = |name: &str| text(&row, name).map_err(failed);
    Ok((field("idea_id")?, field("file_id")?))
}

/// What the reader sends, as in its README.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Report {
    Part {
        job: String,
        total_ms: Option<i64>,
        start_ms: i64,
        end_ms: i64,
        segments: Vec<Segment>,
    },
    Done {
        job: String,
        end_ms: i64,
    },
    Failed {
        job: String,
        why: String,
        again: bool,
    },
}

#[derive(Debug, Deserialize)]
struct Segment {
    start_ms: i64,
    end_ms: i64,
    text: String,
}

/// `POST /v1/ideas/readings/{id}/report`, already checked by [`Desk::check`]. A report that comes twice
/// changes nothing the second time.
pub async fn report(
    db: &impl Db,
    id: &str,
    body: &[u8],
    request_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let report: Report = serde_json::from_slice(body)
        .map_err(|error| ApiError::invalid_request(format!("not a report: {error}")))?;
    let row = live(db, id).await?;
    let attempt = int(&row, "attempt").map_err(failed)?;
    let (Report::Part { job, .. } | Report::Done { job, .. } | Report::Failed { job, .. }) =
        &report;
    if *job != job_name(id, attempt) {
        return Err(unwanted());
    }
    let kept = int(&row, "end_ms").map_err(failed)?;
    // The reader went on from a place this hub doesn't know. It drops the talk, and the clock sends it
    // again from where the words end here.
    let gap = || ApiError::new(409, "gap", "parts before this one are missing");
    match report {
        Report::Part { start_ms, .. } if start_ms > kept => return Err(gap()),
        // It came before, and its answer was lost.
        Report::Part { start_ms, .. } if start_ms < kept => {}
        Report::Part {
            total_ms,
            start_ms,
            end_ms,
            segments,
            ..
        } => {
            if end_ms <= start_ms {
                return Err(ApiError::invalid_request("a part ends after it starts"));
            }
            let words: Vec<Value> = segments
                .iter()
                .map(|s| json!([s.start_ms, s.end_ms, one_line(&s.text)]))
                .collect();
            db.execute(
                "INSERT INTO idea_reading_parts (reading_id, start_ms, end_ms, words) \
                 VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING",
                &[
                    id.into(),
                    start_ms.into(),
                    end_ms.into(),
                    Param::Text(Value::Array(words).to_string()),
                ],
            )
            .await
            .map_err(failed)?;
            // Its own end, should another part have come to this place first.
            db.execute(
                "UPDATE idea_readings SET tries = 0, next_at_ms = ?3, \
                 total_ms = COALESCE(?4, total_ms), end_ms = (SELECT end_ms \
                 FROM idea_reading_parts WHERE reading_id = ?1 AND start_ms = ?2) \
                 WHERE id = ?1 AND state = 'reading' AND end_ms = ?2",
                &[
                    id.into(),
                    start_ms.into(),
                    (now_ms + QUIET_MS).into(),
                    total_ms.map_or(Param::Null, Param::from),
                ],
            )
            .await
            .map_err(failed)?;
        }
        Report::Done { end_ms, .. } if end_ms > kept => return Err(gap()),
        Report::Done { .. } => finish(db, &row, request_id, now_ms).await?,
        // It says itself that another go could work: the clock's to try, before a person has to.
        Report::Failed { again: true, .. } if int(&row, "tries").map_err(failed)? < TRIES_MAX => {
            // The try was counted when the reader took the job.
            let tries = int(&row, "tries").map_err(failed)?;
            let wait = MINUTE_MS << (tries - 1).clamp(0, 4);
            let sql =
                "UPDATE idea_readings SET next_at_ms = ?2 WHERE id = ?1 AND state = 'reading'";
            db.execute(sql, &[id.into(), (now_ms + wait).into()])
                .await
                .map_err(failed)?;
        }
        Report::Failed { why, .. } => {
            // Ours to word for people, so only a reason that is known.
            let known = ["unreadable", "too_long", "too_big", "not_fetched"];
            let why = known.into_iter().find(|k| *k == why).unwrap_or("reader");
            fail(db, &row, why).await?;
        }
    }
    Ok(json!({ "kept": true }))
}

/// All parts are here: their words become a talk, and the parts go.
async fn finish(db: &impl Db, row: &Row, request_id: &str, now_ms: i64) -> Result<(), ApiError> {
    let field = |name: &str| text(row, name).map_err(failed);
    let (id, idea_id, user_id) = (field("id")?, field("idea_id")?, field("user_id")?);
    let parts = db
        .query(
            "SELECT words FROM idea_reading_parts WHERE reading_id = ? ORDER BY start_ms",
            &[id.as_str().into()],
        )
        .await
        .map_err(failed)?;
    let mut said: Vec<(i64, i64, String)> = Vec::new();
    for part in &parts {
        let words = text(part, "words").map_err(failed)?;
        let words: Vec<(i64, i64, String)> = serde_json::from_str(&words)
            .map_err(|error| ApiError::internal(format!("ideas: a part of a talk: {error}")))?;
        said.extend(words);
    }
    let (body, marks) = written(&said);
    if body.is_empty() {
        return fail(db, row, "no_words").await;
    }
    if body.len() > TALK_MAX_BYTES {
        return fail(db, row, "too_long").await;
    }
    let talk_id = derived("idt", &["reading", &id]);
    let added = db
        .execute(
            "INSERT INTO idea_talks (id, idea_id, title, body, user_id, created_at_ms) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE (SELECT COUNT(*) FROM idea_talks \
             WHERE idea_id = ?2 AND deleted_at_ms IS NULL) < ?7 ON CONFLICT DO NOTHING",
            &[
                talk_id.as_str().into(),
                idea_id.as_str().into(),
                title(&field("name")?).into(),
                body.as_str().into(),
                user_id.as_str().into(),
                now_ms.into(),
                TALKS_MAX.into(),
            ],
        )
        .await
        .map_err(failed)?;
    let sql = "SELECT 1 AS n FROM idea_talks WHERE id = ?";
    let there = db.query(sql, &[talk_id.as_str().into()]).await;
    if there.map_err(failed)?.is_empty() {
        return fail(db, row, "too_many").await;
    }
    if added > 0 {
        let detail = json!({
            "talk_id": talk_id, "chars": body.chars().count(), "file_id": field("file_id")?,
        });
        let event = Event {
            org_id: &field("org_id")?,
            actor_user_id: &user_id,
            actor_device_id: "",
            action: "idea.talk_add",
            target_kind: "idea",
            target_id: &idea_id,
            request_id,
            detail,
        };
        audit::record(db, &event).await?;
    }
    let sql = "UPDATE idea_readings SET state = 'done', talk_id = ?2, marks = ?3 \
         WHERE id = ?1 AND state = 'reading'";
    let marks = Param::Text(Value::Array(marks).to_string());
    db.execute(sql, &[id.as_str().into(), talk_id.as_str().into(), marks])
        .await
        .map_err(failed)?;
    let sql = "DELETE FROM idea_reading_parts WHERE reading_id = ?";
    db.execute(sql, &[id.as_str().into()])
        .await
        .map_err(failed)?;
    Ok(())
}

/// A talk is called what its recording was: "Walk home.m4a" becomes "Walk home".
fn title(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let stem = if stem.trim().is_empty() { name } else { stem };
    stem.trim().chars().take(TITLE_MAX_CHARS).collect()
}

/// The words as paragraphs, and `[start_ms, end_ms, start_byte, end_byte]` of when each stretch was said
/// and where it stands (`moments.rs`).
fn written(said: &[(i64, i64, String)]) -> (String, Vec<Value>) {
    let mut out = String::new();
    let mut marks = Vec::new();
    let (mut paragraph, mut before) = (0, 0);
    for (start_ms, end_ms, words) in said {
        if words.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let long = out.len() - paragraph >= PARAGRAPH && out.ends_with(['.', '?', '!']);
            if long || start_ms - before >= PAUSE_MS {
                out.push_str("\n\n");
                paragraph = out.len();
            } else {
                out.push(' ');
            }
        }
        let from = out.len();
        out.push_str(words);
        marks.push(json!([start_ms, end_ms, from, out.len()]));
        before = *end_ms;
    }
    (out, marks)
}
