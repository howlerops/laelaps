//! IDEA-026, IDEA-027: the sketches of an idea (client-api.md §5.21): clickable web pages an agent
//! builds when somebody says "show me". Every version of one is kept.
//!
//! A sketch is code an agent wrote, so nothing here ever serves it from the hub's address: the sketch
//! Worker (crates/sketch-worker) does, on an address of its own, cut off from the app and from the
//! internet. It knows a sketch by the secret in its link ([`opened`]), which a person turns on and off,
//! or by a pass that a signed-in person's press makes (`sketch_passes`). No agent can do either, and
//! none is told the link. A link shows the version that a person put on it (IDEA-045): what an agent
//! saves after that stays in the group until somebody puts it on the link too.

use serde_json::{Map, Value, json};

use super::{BODY_MAX_BYTES, TITLE_MAX_CHARS, Writer, failed, get, one_line};
use crate::auth::Principal;
use crate::auth::token::{hash_token, new_id, secrets_match};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Most sketches of one idea, and most versions of them all together: the list has every one.
pub const SKETCHES_MAX: i64 = 50;
pub const VERSIONS_MAX: i64 = 500;
/// Most bytes of pages in all sketches of one idea, every version counted: the hub's own data is in
/// the same database.
pub const IDEA_MAX_BYTES: i64 = 20 * 1024 * 1024;
/// The var with the sketch Worker's address (`https://…`, no path), on the A2A Worker.
pub const ADDRESS_VAR: &str = "SKETCH_URL";
/// Letters in the secret of a link: 128 random bits, in hex.
const LINK_CHARS: usize = 32;

const BY: &str = "v.user_id, v.agent, u.display_name AS by_name, v.created_at_ms";

/// Whether idea `?1` has room for one more page of `?2` bytes (`?3`: [`IDEA_MAX_BYTES`]).
const ROOM: &str = "(SELECT COUNT(*) < 500 AND COALESCE(SUM(o.bytes), 0) + ?2 <= ?3 \
     FROM idea_sketch_versions o JOIN idea_sketches s ON s.id = o.sketch_id \
     WHERE s.idea_id = ?1 AND o.wiped = 0)";
/// Whether it has room for one more sketch. A row that never got a page takes nobody's place.
const ANOTHER: &str = "(SELECT COUNT(DISTINCT s.id) < 50 FROM idea_sketches s \
     JOIN idea_sketch_versions v ON v.sketch_id = s.id \
     WHERE s.idea_id = ?1 AND s.deleted_at_ms IS NULL)";
const _: () = assert!(
    SKETCHES_MAX == 50 && VERSIONS_MAX == 500,
    "ROOM and ANOTHER say them too"
);

fn full() -> ApiError {
    ApiError::new(
        409,
        "sketches_full",
        format!(
            "an idea keeps {SKETCHES_MAX} sketches, {VERSIONS_MAX} versions of them and {} MB in \
             all; ask them to delete one they no longer need",
            IDEA_MAX_BYTES >> 20
        ),
    )
}

pub(super) fn no_such_sketch() -> ApiError {
    ApiError::not_found("no such sketch on this idea")
}

/// What opens version `number` of a sketch beside its link. Who has the link alone cannot tell it:
/// it takes the sketch's `proof_key`, which never leaves the database. (Not its id: the agent knows
/// that, and may write it into the page.) Earlier versions may hold what somebody asked to have taken
/// out before they handed the link on.
fn proof(key: &str, secret: &str, number: i64) -> String {
    hash_token(&format!("sketch-version\0{key}\0{secret}\0{number}"))[..LINK_CHARS].to_owned()
}

fn by_json(row: &Row) -> Result<Value, DbError> {
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "by_name")? });
    if let Some(agent) = opt_text(row, "agent")? {
        by["agent"] = agent.into();
    }
    Ok(by)
}

/// The versions of the caller's idea's sketches in rows, sketches newest first, each with its
/// versions newest first, folded: `{id, title, version, by, …, link, versions}`.
fn fold(rows: &[Row], address: &str) -> Result<Vec<Value>, DbError> {
    let mut out: Vec<Value> = Vec::new();
    for row in rows {
        let id = text(row, "id")?;
        let key = text(row, "proof_key")?;
        let number = int(row, "number")?;
        let url = opt_text(row, "link")?
            .map(|secret| format!("{}/{secret}", address.trim_end_matches('/')));
        let at = url.as_ref().zip(opt_text(row, "link")?);
        let version = json!({
            "number": number,
            "title": text(row, "title")?,
            "by": by_json(row)?,
            "created_at_ms": int(row, "created_at_ms")?,
            // Only the group is shown these; the link itself opens the version on it alone.
            "url": at.map(|(url, secret)| format!("{url}/{number}/{}", proof(&key, &secret, number))),
        });
        if out.last().is_none_or(|last| last["id"] != *id) {
            let link = match &url {
                Some(url) => json!({
                    "url": url,
                    "version": int(row, "link_number")?,
                    "by": { "id": text(row, "link_by")?, "name": text(row, "link_by_name")? },
                    "at_ms": int(row, "link_at_ms")?,
                }),
                None => Value::Null,
            };
            out.push(json!({
                "id": id,
                "title": version["title"],
                "version": version["number"],
                "by": version["by"],
                "updated_at_ms": version["created_at_ms"],
                "link": link,
                "versions": [],
            }));
        }
        if let Some(all) = out
            .last_mut()
            .and_then(|last| last["versions"].as_array_mut())
        {
            all.push(version);
        }
    }
    Ok(out)
}

async fn of_idea(
    db: &impl Db,
    org_id: &str,
    id: &str,
    address: &str,
) -> Result<Vec<Value>, ApiError> {
    let sql = format!(
        "SELECT s.id, s.proof_key, s.link, s.link_number, s.link_by, s.link_at_ms, l.display_name AS link_by_name, \
         v.number, v.title, {BY} FROM idea_sketches s \
         JOIN ideas i ON i.id = s.idea_id AND i.deleted_at_ms IS NULL AND i.org_id = ? \
         JOIN idea_sketch_versions v ON v.sketch_id = s.id \
         JOIN users u ON u.id = v.user_id LEFT JOIN users l ON l.id = s.link_by \
         WHERE s.idea_id = ? AND s.deleted_at_ms IS NULL ORDER BY s.seq DESC, v.number DESC"
    );
    let rows = db
        .query(&sql, &[org_id.into(), id.into()])
        .await
        .map_err(failed)?;
    fold(&rows, address).map_err(failed)
}

/// `GET /v1/ideas/{id}/sketches`: `{sketches}`, newest first, without their pages.
pub async fn list(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    address: &str,
) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    Ok(json!({ "sketches": of_idea(db, &caller.org_id, id, address).await? }))
}

/// One sketch, as in the list.
async fn one(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    sketch_id: &str,
    address: &str,
) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let all = of_idea(db, &caller.org_id, id, address).await?;
    all.into_iter()
        .find(|sketch| sketch["id"] == sketch_id)
        .ok_or_else(no_such_sketch)
}

/// Version `number` of a sketch of the caller's idea, the newest for `None`: its `number`, `title`
/// and `html`.
pub async fn version(
    db: &impl Db,
    caller: &Principal,
    id: &str,
    sketch_id: &str,
    number: Option<i64>,
) -> Result<Value, ApiError> {
    get(db, caller, id).await?;
    let sql = "SELECT v.number, v.title, v.html FROM idea_sketch_versions v \
         JOIN idea_sketches s ON s.id = v.sketch_id AND s.deleted_at_ms IS NULL \
         WHERE s.id = ?1 AND s.idea_id = ?2 AND v.number = COALESCE(?3, \
         (SELECT MAX(number) FROM idea_sketch_versions WHERE sketch_id = ?1))";
    let params = [
        sketch_id.into(),
        id.into(),
        number.map_or(Param::Null, Param::from),
    ];
    let rows = db.query(sql, &params).await.map_err(failed)?;
    let row = rows.first().ok_or_else(no_such_sketch)?;
    page_json(row).map_err(failed)
}

pub(super) fn page_json(row: &Row) -> Result<Value, DbError> {
    Ok(json!({
        "number": int(row, "number")?,
        "title": text(row, "title")?,
        "html": text(row, "html")?,
    }))
}

/// What the link with this secret opens, for whoever has it: `{number, title, html, newest}`, or
/// `None` when it opens nothing, whatever the reason. It is the version on the link, or with a number
/// and its [`proof`] that one. Who has the link alone is not told that there is a newer one. Asked on
/// every visit, so a link that is turned off opens nothing from then on.
pub async fn opened(
    db: &impl Db,
    secret: &str,
    version: Option<(i64, &str)>,
) -> Result<Option<Value>, ApiError> {
    if secret.len() != LINK_CHARS || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let sql = "SELECT s.proof_key, v.number, v.title, v.html, \
         (SELECT MAX(number) FROM idea_sketch_versions WHERE sketch_id = s.id) AS newest \
         FROM idea_sketches s JOIN ideas i ON i.id = s.idea_id AND i.deleted_at_ms IS NULL \
         JOIN idea_sketch_versions v ON v.sketch_id = s.id \
         WHERE s.link = ?1 AND s.deleted_at_ms IS NULL AND v.number = COALESCE(?2, s.link_number)";
    let number = version.map_or(Param::Null, |(number, _)| number.into());
    let rows = db
        .query(sql, &[secret.into(), number])
        .await
        .map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if let Some((number, given)) = version {
        let key = text(row, "proof_key").map_err(failed)?;
        if !secrets_match(given, &proof(&key, secret, number)) {
            return Ok(None);
        }
    }
    let mut page = page_json(row).map_err(failed)?;
    page["newest"] = match version {
        Some(_) => int(row, "newest").map_err(failed)?.into(),
        None => page["number"].clone(),
    };
    Ok(Some(page))
}

/// The tags of a page that starts with `<name`, lowercase.
fn tags<'a>(page: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    page.match_indices(name)
        .filter_map(move |(at, _)| page[at + name.len()..].split('>').next())
        .filter(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '/'))
}

/// A page as an agent sent it, checked. It is kept to the letter. What could never work on the
/// sketch's address is refused here, where the agent can still mend it.
fn page(args: &Map<String, Value>) -> Result<(String, &str), ApiError> {
    let title = args.get("title").and_then(Value::as_str).unwrap_or("");
    let title = one_line(title);
    if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
        return Err(ApiError::invalid_request(format!(
            "title says what the sketch shows, in 1-{TITLE_MAX_CHARS} characters"
        )));
    }
    let html = args.get("html").and_then(Value::as_str).unwrap_or("");
    if html.len() > BODY_MAX_BYTES {
        return Err(ApiError::new(
            413,
            "too_large",
            format!("a sketch is at most {BODY_MAX_BYTES} bytes (256 KB)"),
        ));
    }
    let small = html.to_ascii_lowercase();
    if !small.contains("<body") && !small.contains("<html") && !small.contains("<!doctype") {
        return Err(ApiError::invalid_request(
            "html is the whole page, one HTML document from <!doctype html> to </html>",
        ));
    }
    let loads = tags(&small, "<script").any(|tag| tag.contains("src="))
        || tags(&small, "<link").any(|tag| tag.contains("stylesheet"));
    if loads {
        return Err(ApiError::invalid_request(
            "the page loads a script or a stylesheet from somewhere else, and a sketch can load \
             nothing: write the CSS and the JavaScript into the page itself, without libraries",
        ));
    }
    // Ways to the network that the sketch Worker's policy cannot close in every browser. A page that
    // hides them gets past this; the strip above every sketch says to type nothing private.
    let reaches = [
        "rtcpeerconnection",
        "dns-prefetch",
        "preconnect",
        "content-security-policy",
    ];
    if let Some(way) = reaches.iter().find(|way| small.contains(**way)) {
        return Err(ApiError::invalid_request(format!(
            "the page uses {way}, and a sketch has nothing to do with the network: leave it out"
        )));
    }
    Ok((title, html))
}

impl<D: Db> Writer<'_, D> {
    /// Saves what `agent` built (`{title, html}`): a new sketch, or with `{sketch, base}` the next
    /// version of one. Answers `(sketch id, number)`. The same page again saves nothing.
    pub async fn save_sketch(
        &self,
        id: &str,
        agent: &str,
        args: &Map<String, Value>,
    ) -> Result<(String, i64), ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let (title, html) = page(args)?;
        let bytes = i64::try_from(html.len()).unwrap_or(i64::MAX);
        let (sketch_id, base) = match args.get("sketch") {
            None | Some(Value::Null) => match self.same_sketch(id, &title, html).await? {
                Some(known) => return Ok(known),
                None => (self.new_sketch(id, bytes).await?, 0),
            },
            Some(sketch) => {
                let sketch = sketch.as_str().ok_or_else(|| {
                    ApiError::invalid_request("sketch is the id of a sketch of this idea")
                })?;
                let now = version(self.db, self.caller, id, sketch, None).await?;
                let number = now["number"].as_i64().unwrap_or_default();
                if now["title"] == title && now["html"] == html {
                    return Ok((sketch.to_owned(), number));
                }
                let base = args.get("base").and_then(Value::as_i64).ok_or_else(|| {
                    ApiError::invalid_request("base is the version of the sketch you changed")
                })?;
                if base != number {
                    return Err(changed(number));
                }
                (sketch.to_owned(), base)
            }
        };
        let sql = format!(
            "INSERT INTO idea_sketch_versions \
             (sketch_id, number, user_id, agent, created_at_ms, bytes, title, html) \
             SELECT ?4, ?5 + 1, ?6, ?7, ?8, ?2, ?9, ?10 WHERE {ROOM} AND ?5 = \
             (SELECT COALESCE(MAX(number), 0) FROM idea_sketch_versions WHERE sketch_id = ?4) \
             AND (?5 > 0 OR {ANOTHER}) \
             AND EXISTS (SELECT 1 FROM idea_sketches WHERE id = ?4 AND deleted_at_ms IS NULL) \
             ON CONFLICT DO NOTHING"
        );
        let params = [
            id.into(),
            bytes.into(),
            IDEA_MAX_BYTES.into(),
            sketch_id.as_str().into(),
            base.into(),
            self.caller.user_id.as_str().into(),
            agent.into(),
            self.now_ms.into(),
            title.as_str().into(),
            html.into(),
        ];
        let added = self.db.execute(&sql, &params).await.map_err(failed)?;
        if added == 0 {
            // The idea or the sketch was deleted meanwhile (`404`), or somebody else's agent was first.
            get(self.db, self.caller, id).await?;
            let newest = match base {
                0 => 0,
                _ => version(self.db, self.caller, id, &sketch_id, None).await?["number"]
                    .as_i64()
                    .unwrap_or_default(),
            };
            if newest != base {
                return Err(changed(newest));
            }
            return Err(full());
        }
        let detail = json!({ "sketch_id": sketch_id, "version": base + 1, "agent": agent });
        self.audit("idea.sketch_save", id, detail).await?;
        Ok((sketch_id, base + 1))
    }

    /// The sketch that shows just this already: the answer to a first try was lost.
    async fn same_sketch(
        &self,
        id: &str,
        title: &str,
        html: &str,
    ) -> Result<Option<(String, i64)>, ApiError> {
        let sql = "SELECT s.id, v.number FROM idea_sketches s \
             JOIN idea_sketch_versions v ON v.sketch_id = s.id AND v.number = \
             (SELECT MAX(number) FROM idea_sketch_versions WHERE sketch_id = s.id) \
             WHERE s.idea_id = ? AND s.deleted_at_ms IS NULL AND v.title = ? AND v.html = ?";
        let rows = self
            .db
            .query(sql, &[id.into(), title.into(), html.into()])
            .await
            .map_err(failed)?;
        rows.first()
            .map(|row| Ok((text(row, "id")?.to_owned(), int(row, "number")?)))
            .transpose()
            .map_err(failed)
    }

    /// A row for a new sketch of `bytes`; the first version makes it one that people see.
    async fn new_sketch(&self, id: &str, bytes: i64) -> Result<String, ApiError> {
        let sketch_id = new_id("ids")?;
        let sql = format!(
            "INSERT INTO idea_sketches (id, idea_id, proof_key, created_at_ms) \
             SELECT ?4, ?1, ?5, ?6 WHERE {ROOM} AND {ANOTHER} \
             AND EXISTS (SELECT 1 FROM ideas WHERE id = ?1 AND deleted_at_ms IS NULL)"
        );
        let params = [
            id.into(),
            bytes.into(),
            IDEA_MAX_BYTES.into(),
            sketch_id.as_str().into(),
            new_id("k")?.into(),
            self.now_ms.into(),
        ];
        if self.db.execute(&sql, &params).await.map_err(failed)? == 0 {
            // `404` when the idea was deleted meanwhile.
            get(self.db, self.caller, id).await?;
            return Err(full());
        }
        Ok(sketch_id)
    }

    /// `POST …/sketches/{sketch_id}/link` `{version?}` turns its link on, `DELETE` off; both answer the
    /// sketch. The link shows that version, the newest when it is left out, until a person puts another
    /// on it: the same call again. On again is a new address; on while it is on, without a version,
    /// changes nothing.
    pub async fn sketch_link(
        &self,
        id: &str,
        sketch_id: &str,
        (on, version): (bool, Option<&Value>),
        address: &str,
    ) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        // `404` for one of another org or another idea.
        let now = one(self.db, self.caller, id, sketch_id, address).await?;
        let version = version.filter(|version| !version.is_null());
        let known = now["versions"].as_array().into_iter().flatten();
        if let Some(version) = version
            && !known.into_iter().any(|v| v["number"] == *version)
        {
            return Err(ApiError::invalid_request(
                "version is the number of a version of this sketch",
            ));
        }
        let number = version
            .unwrap_or(&now["version"])
            .as_i64()
            .unwrap_or_default();
        if on && address.is_empty() {
            return Err(ApiError::new(
                409,
                "no_sketch_address",
                "this hub has no address to open sketches on",
            ));
        }
        let changed = if on {
            let secret = new_id("s")?.split_off(2);
            let sql = "UPDATE idea_sketches SET link = ?2, link_by = ?3, link_at_ms = ?4, \
                 link_number = ?5 WHERE id = ?1 AND link IS NULL AND deleted_at_ms IS NULL";
            let params = [
                sketch_id.into(),
                secret.into(),
                self.caller.user_id.as_str().into(),
                self.now_ms.into(),
                number.into(),
            ];
            self.db.execute(sql, &params).await
        } else {
            let sql = "UPDATE idea_sketches SET link = NULL, link_by = NULL, link_at_ms = NULL \
                 WHERE id = ?1 AND link IS NOT NULL";
            self.db.execute(sql, &[sketch_id.into()]).await
        };
        if changed.map_err(failed)? > 0 {
            let action = if on {
                "idea.sketch_link_on"
            } else {
                "idea.sketch_link_off"
            };
            let detail = match on {
                true => json!({ "sketch_id": sketch_id, "version": number }),
                false => json!({ "sketch_id": sketch_id }),
            };
            self.audit(action, id, detail).await?;
        } else if on && version.is_some() {
            let sql = "UPDATE idea_sketches SET link_number = ?2 \
                 WHERE id = ?1 AND link IS NOT NULL AND link_number IS NOT ?2";
            let put = self
                .db
                .execute(sql, &[sketch_id.into(), number.into()])
                .await;
            if put.map_err(failed)? > 0 {
                let detail = json!({ "sketch_id": sketch_id, "version": number });
                self.audit("idea.sketch_link_version", id, detail).await?;
            }
        }
        one(self.db, self.caller, id, sketch_id, address).await
    }

    /// `DELETE …/sketches/{sketch_id}`: deletes every version of it for good (`{id, deleted}`), and
    /// its link opens nothing. Deleting it again changes nothing.
    pub async fn delete_sketch(&self, id: &str, sketch_id: &str) -> Result<Value, ApiError> {
        self.caller.require(Role::Member)?;
        get(self.db, self.caller, id).await?;
        let wiped = self
            .db
            .execute(
                "UPDATE idea_sketches SET link = NULL, link_by = NULL, link_at_ms = NULL, \
                 deleted_by = ?3, deleted_at_ms = ?4 \
                 WHERE id = ?1 AND idea_id = ?2 AND deleted_at_ms IS NULL",
                &[
                    sketch_id.into(),
                    id.into(),
                    self.caller.user_id.as_str().into(),
                    self.now_ms.into(),
                ],
            )
            .await
            .map_err(failed)?;
        let known = self
            .db
            .query(
                "SELECT 1 AS n FROM idea_sketches WHERE id = ? AND idea_id = ?",
                &[sketch_id.into(), id.into()],
            )
            .await
            .map_err(failed)?;
        if known.is_empty() {
            return Err(no_such_sketch());
        }
        if wiped > 0 {
            self.audit("idea.sketch_delete", id, json!({ "sketch_id": sketch_id }))
                .await?;
        }
        Ok(json!({ "id": sketch_id, "deleted": true }))
    }
}

fn changed(newest: i64) -> ApiError {
    ApiError::new(
        409,
        "conflict",
        format!(
            "the sketch is at version {newest} now, so nothing was saved; read it again with \
             idea_read_sketch, work your changes into that one, and save over it"
        ),
    )
}
