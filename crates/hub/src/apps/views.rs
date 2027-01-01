//! The views of an app (client-api.md §5.22): each a copy of its files as a task showed them, and what
//! opens one for a person.
//!
//! Three passes, one after the other, each a secret whose hash alone is kept. A press makes a *ticket*:
//! it is in the address the browser is sent to, so it works once and for two minutes. The app Worker
//! trades it for a *visit*, a cookie that only that browser has. With the visit it asks for a *frame*
//! each time the app is opened, which its files are read with; the page that holds it is in a frame of
//! ours, so no address a person could copy has it. Every one ends with the session the press came from.

use serde_json::{Value, json};

use super::cloudflare::Sending;
use super::failed;
use super::folder::App;
use super::kinds;
use crate::attachments::store::{BlobError, Blobs};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::{hash_token, new_id};
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Most views of one task that keep their files: an older one goes when a newer one comes.
pub const KEPT: i64 = 10;
/// Most characters of a title.
pub const TITLE_MAX: usize = 120;
const TICKET_MS: i64 = 2 * 60 * 1000;
/// How long an app stays open in a browser.
pub const VISIT_MS: i64 = 12 * 60 * 60 * 1000;

fn blobs_failed(error: BlobError) -> ApiError {
    ApiError::internal(format!("apps: files: {}", error.0))
}

fn no_such_view() -> ApiError {
    ApiError::not_found("no such app here")
}

fn prefix(org_id: &str, view_id: &str) -> String {
    format!("apps/{org_id}/{view_id}/")
}

/// Where a module of the app's server is kept, among its files.
fn module(org_id: &str, view_id: &str, n: usize) -> String {
    format!("{}server/{n}", prefix(org_id, view_id))
}

/// What a task shows: who it is for, and what it is.
#[derive(Debug, Clone)]
pub struct Showing<'a> {
    pub thread_id: &'a str,
    /// The person the task works for.
    pub person: &'a Principal,
    pub agent: Option<&'a str>,
    /// Which app it is ([`place`]).
    pub place: &'a str,
    pub title: &'a str,
    pub now_ms: i64,
}

/// Which app the one in `folder` (from the workspace's root) is, over all tasks: the same folder of the
/// same repo is the same app. `repos` is the workspace's row (migration 0039).
pub fn place(repos: Option<&str>, folder: &str, thread_id: &str) -> String {
    let repos: Value = repos
        .and_then(|repos| serde_json::from_str(repos).ok())
        .unwrap_or_default();
    let (dir, rest) = folder.split_once('/').unwrap_or((folder, ""));
    let repo = repos.as_array().into_iter().flatten().find_map(|repo| {
        let name = repo["repo"].as_str().filter(|_| repo["dir"] == dir)?;
        Some(name.to_ascii_lowercase())
    });
    match repo {
        Some(repo) => format!("{repo}:{rest}"),
        None => format!("{thread_id}:{folder}"),
    }
}

/// Keeps `app` as the task's newest view; answers its number.
pub async fn show(
    db: &impl Db,
    blobs: &impl Blobs,
    on: &Showing<'_>,
    mut app: App,
) -> Result<i64, ApiError> {
    let id = new_id("apv")?;
    let org_id = on.person.org_id.as_str();
    app.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut files = Vec::new();
    let mut total = 0;
    for (n, file) in app.files.into_iter().enumerate() {
        let kind = kinds::type_of(&file.path);
        total += file.bytes.len();
        files.push(json!({ "path": file.path, "type": kind, "size": file.bytes.len() }));
        let key = format!("{}{n}", prefix(org_id, &id));
        blobs
            .put(&key, file.bytes, kind)
            .await
            .map_err(blobs_failed)?;
    }
    let mut server = Vec::new();
    for (n, file) in app.server.into_iter().enumerate() {
        total += file.bytes.len();
        let key = module(org_id, &id, n);
        let put = blobs.put(&key, file.bytes, "application/octet-stream");
        put.await.map_err(blobs_failed)?;
        server.push(Value::from(file.path));
    }
    let server = Some(server).filter(|server| !server.is_empty());
    let sql = "INSERT INTO app_views \
         (id, org_id, thread_id, number, place, title, files, bytes, commit_sha, changed, user_id, agent, \
          created_at_ms, server) \
         SELECT ?1, ?2, ?3, (SELECT COALESCE(MAX(number), 0) + 1 FROM app_views \
           WHERE org_id = ?2 AND thread_id = ?3), ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13";
    let params = [
        id.as_str().into(),
        org_id.into(),
        on.thread_id.into(),
        on.place.into(),
        on.title.into(),
        Value::from(files).to_string().into(),
        i64::try_from(total).unwrap_or(i64::MAX).into(),
        Param::opt(app.commit),
        app.changed.into(),
        on.person.user_id.as_str().into(),
        Param::opt(on.agent),
        on.now_ms.into(),
        Param::opt(server.map(|server| Value::from(server).to_string())),
    ];
    db.execute(sql, &params).await.map_err(failed)?;
    let sql = "SELECT number FROM app_views WHERE id = ?";
    let rows = db.query(sql, &[id.as_str().into()]).await.map_err(failed)?;
    let number = int(rows.first().ok_or_else(no_such_view)?, "number").map_err(failed)?;
    let detail = json!({ "thread_id": on.thread_id, "number": number });
    let event = Event::by(on.person, "app.shown", "app_view", &id, "", detail);
    audit::record(db, &event).await?;
    let old =
        "SELECT id FROM app_views WHERE org_id = ? AND thread_id = ? AND wiped = 0 AND number <= ?";
    let these = [org_id.into(), on.thread_id.into(), (number - KEPT).into()];
    wipe(db, blobs, org_id, old, &these).await?;
    Ok(number)
}

/// Takes the files of the views that `sql` finds away, for good.
async fn wipe(
    db: &impl Db,
    blobs: &impl Blobs,
    org_id: &str,
    sql: &str,
    params: &[Param],
) -> Result<(), ApiError> {
    for row in db.query(sql, params).await.map_err(failed)? {
        let id = text(&row, "id").map_err(failed)?;
        // First nobody can open it any more, then the files: one that is cut off here is found by its
        // prefix with the next `wipe` of the task.
        let keys = blobs
            .keys_under(&prefix(org_id, &id))
            .await
            .map_err(blobs_failed)?;
        db.execute(
            "DELETE FROM app_passes WHERE view_id = ?",
            &[id.as_str().into()],
        )
        .await
        .map_err(failed)?;
        blobs.delete_all(keys).await.map_err(blobs_failed)?;
        db.execute("UPDATE app_views SET wiped = 1 WHERE id = ?", &[id.into()])
            .await
            .map_err(failed)?;
    }
    Ok(())
}

/// A task was deleted: what it showed goes with it.
pub async fn delete_for_thread(
    db: &impl Db,
    blobs: &impl Blobs,
    org_id: &str,
    thread_id: &str,
) -> Result<(), ApiError> {
    let of = [org_id.into(), thread_id.into()];
    let sql = "SELECT id FROM app_views WHERE org_id = ? AND thread_id = ? AND wiped = 0";
    wipe(db, blobs, org_id, sql, &of).await?;
    let sql = "DELETE FROM app_views WHERE org_id = ? AND thread_id = ?";
    db.execute(sql, &of).await.map(drop).map_err(failed)
}

fn view_json(row: &Row) -> Result<Value, DbError> {
    let mut by = json!({ "id": text(row, "user_id")?, "name": text(row, "by_name")? });
    if let Some(agent) = opt_text(row, "agent")? {
        by["agent"] = agent.into();
    }
    Ok(json!({
        "id": text(row, "id")?,
        "number": int(row, "number")?,
        "app": text(row, "place")?,
        "title": text(row, "title")?,
        "files": int(row, "file_count")?,
        "bytes": int(row, "bytes")?,
        "commit": opt_text(row, "commit_sha")?,
        "changed": int(row, "changed")? != 0,
        "server": int(row, "has_server")? != 0,
        "by": by,
        "created_at_ms": int(row, "created_at_ms")?,
    }))
}

/// `GET /v1/threads/{thread_id}/apps`: `{apps}`, what the task showed that can still be opened, newest
/// first.
pub async fn list(db: &impl Db, caller: &Principal, thread_id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let owner = crate::db::queries::live_thread_org(db, thread_id)
        .await
        .map_err(failed)?;
    if owner.as_deref() != Some(caller.org_id.as_str()) {
        return Err(ApiError::not_found("no such thread"));
    }
    let sql = "SELECT v.id, v.number, v.place, v.title, json_array_length(v.files) AS file_count, v.bytes, \
         v.commit_sha, v.changed, v.server IS NOT NULL AS has_server, v.user_id, u.display_name AS by_name, v.agent, v.created_at_ms \
         FROM app_views v JOIN users u ON u.id = v.user_id \
         WHERE v.org_id = ? AND v.thread_id = ? AND v.wiped = 0 ORDER BY v.number DESC";
    let these = [caller.org_id.as_str().into(), thread_id.into()];
    let rows = db.query(sql, &these).await.map_err(failed)?;
    let apps: Result<Vec<Value>, DbError> = rows.iter().map(view_json).collect();
    Ok(json!({ "apps": apps.map_err(failed)? }))
}

/// A view on its way to the internet (`live`): which app it is, its files, and the modules of its server.
pub struct Leaving {
    pub place: String,
    pub title: String,
    pub files: Vec<Sending>,
    pub server: Vec<Sending>,
}

pub async fn to_send(
    db: &impl Db,
    blobs: &impl Blobs,
    org_id: &str,
    view_id: &str,
) -> Result<Leaving, ApiError> {
    let sql = "SELECT place, title, files, server FROM app_views WHERE id = ? AND org_id = ? AND wiped = 0";
    let rows = db.query(sql, &[view_id.into(), org_id.into()]).await;
    let rows = rows.map_err(failed)?;
    let row = rows.first().ok_or_else(no_such_view)?;
    let read = |error| ApiError::internal(format!("apps: files of a view: {error}"));
    let listed: Vec<Value> =
        serde_json::from_str(&text(row, "files").map_err(failed)?).map_err(read)?;
    let modules = opt_text(row, "server").map_err(failed)?;
    let modules: Vec<String> =
        serde_json::from_str(modules.as_deref().unwrap_or("[]")).map_err(read)?;
    let mut files = Vec::with_capacity(listed.len());
    for (n, file) in listed.iter().enumerate() {
        let path = file["path"].as_str().unwrap_or_default();
        let key = format!("{}{n}", prefix(org_id, view_id));
        files.push(leaving(blobs, &key, path).await?);
    }
    let mut server = Vec::with_capacity(modules.len());
    for (n, path) in modules.iter().enumerate() {
        server.push(leaving(blobs, &module(org_id, view_id, n), path).await?);
    }
    Ok(Leaving {
        place: text(row, "place").map_err(failed)?,
        title: text(row, "title").map_err(failed)?,
        files,
        server,
    })
}

async fn leaving(blobs: &impl Blobs, key: &str, path: &str) -> Result<Sending, ApiError> {
    let stored = blobs.get(key).await.map_err(blobs_failed)?;
    Ok(Sending {
        path: path.to_owned(),
        kind: kinds::type_of(path).to_owned(),
        bytes: stored.ok_or_else(no_such_view)?.bytes,
    })
}

/// A new pass, and what it is by its hash.
async fn pass(
    db: &impl Db,
    kind: &str,
    (view_id, user_id, session_id): (&str, &str, Option<&str>),
    until_ms: i64,
) -> Result<String, ApiError> {
    let secret = new_id(kind)?;
    let secret = secret.rsplit('_').next().unwrap_or_default().to_owned();
    let sql = "INSERT INTO app_passes (hash, kind, view_id, user_id, session_id, expires_at_ms) \
         VALUES (?, ?, ?, ?, ?, ?)";
    let params = [
        hash_token(&secret).into(),
        kind.into(),
        view_id.into(),
        user_id.into(),
        Param::opt(session_id),
        until_ms.into(),
    ];
    db.execute(sql, &params).await.map_err(failed)?;
    Ok(secret)
}

/// `POST /v1/apps/{view_id}/open`: `{url}`, which opens it once, in the browser of whoever asked.
pub async fn open(
    db: &impl Db,
    caller: &Principal,
    view_id: &str,
    address: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let sql = "SELECT thread_id FROM app_views WHERE id = ? AND org_id = ? AND wiped = 0";
    let of = [view_id.into(), caller.org_id.as_str().into()];
    let rows = db.query(sql, &of).await.map_err(failed)?;
    rows.first().ok_or_else(no_such_view)?;
    db.execute(
        "DELETE FROM app_passes WHERE expires_at_ms <= ?",
        &[now_ms.into()],
    )
    .await
    .map_err(failed)?;
    let whose = (
        view_id,
        caller.user_id.as_str(),
        caller.session_id.as_deref(),
    );
    let ticket = pass(db, "ticket", whose, now_ms + TICKET_MS).await?;
    Ok(json!({ "url": format!("{}/open/{ticket}", address.trim_end_matches('/')) }))
}

/// The view a pass of `kind` opens, for as long as its person is in the org and signed in where they
/// pressed.
async fn held(
    db: &impl Db,
    kind: &str,
    secret: &str,
    now_ms: i64,
) -> Result<Option<Row>, ApiError> {
    let sql = "SELECT v.id, v.org_id, v.number, v.title, v.files, v.server, p.user_id, p.session_id, \
         p.expires_at_ms, (SELECT MAX(number) FROM app_views n \
           WHERE n.org_id = v.org_id AND n.thread_id = v.thread_id) AS newest \
         FROM app_passes p JOIN app_views v ON v.id = p.view_id AND v.wiped = 0 \
         JOIN members m ON m.org_id = v.org_id AND m.user_id = p.user_id \
         WHERE p.hash = ? AND p.kind = ? AND p.expires_at_ms > ? \
         AND (p.session_id IS NULL OR EXISTS (SELECT 1 FROM sessions s \
           JOIN devices d ON d.id = s.device_id AND d.revoked_at IS NULL \
           WHERE s.id = p.session_id AND s.revoked_at IS NULL \
           AND s.expires_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now')))";
    let params = [hash_token(secret).into(), kind.into(), now_ms.into()];
    let mut rows = db.query(sql, &params).await.map_err(failed)?;
    Ok(rows.pop())
}

fn whose(row: &Row) -> Result<(String, String, Option<String>), ApiError> {
    let of = |name: &str| text(row, name).map_err(failed);
    let session = opt_text(row, "session_id").map_err(failed)?;
    Ok((of("id")?, of("user_id")?, session))
}

/// Trades a ticket for a visit: `{view, visit, seconds}`. `None` for one that was used, is over, or
/// never was.
pub async fn enter(db: &impl Db, ticket: &str, now_ms: i64) -> Result<Option<Value>, ApiError> {
    let Some(row) = held(db, "ticket", ticket, now_ms).await? else {
        return Ok(None);
    };
    // Of two that come with it at once, one gets in.
    let sql = "DELETE FROM app_passes WHERE hash = ? AND kind = 'ticket'";
    let used = db.execute(sql, &[hash_token(ticket).into()]).await;
    if used.map_err(failed)? == 0 {
        return Ok(None);
    }
    let (view, user, session) = whose(&row)?;
    let visit = pass(
        db,
        "visit",
        (&view, &user, session.as_deref()),
        now_ms + VISIT_MS,
    )
    .await?;
    Ok(Some(
        json!({ "view": view, "visit": visit, "seconds": VISIT_MS / 1000 }),
    ))
}

/// What a visit to `view_id` opens now: `{title, number, newest, frame, server}`, `server` being whether
/// the app has one.
pub async fn visit(
    db: &impl Db,
    view_id: &str,
    visit: &str,
    now_ms: i64,
) -> Result<Option<Value>, ApiError> {
    let row = held(db, "visit", visit, now_ms).await?;
    let Some(row) = row.filter(|row| row["id"] == view_id) else {
        return Ok(None);
    };
    let (view, user, session) = whose(&row)?;
    let until = int(&row, "expires_at_ms").map_err(failed)?;
    let frame = pass(db, "frame", (&view, &user, session.as_deref()), until).await?;
    Ok(Some(json!({
        "title": row["title"],
        "number": row["number"],
        "newest": row["newest"],
        "frame": frame,
        "server": row["server"].is_string(),
    })))
}

/// One file of the app a frame is of: its bytes and type. `path` is what stands after the frame in the
/// address, decoded; a folder is its index.html, and what the app has no file for is its front page
/// when it reads like a page of it, since many apps draw their own pages.
pub async fn file(
    db: &impl Db,
    blobs: &impl Blobs,
    frame: &str,
    path: &str,
    now_ms: i64,
) -> Result<Option<(Vec<u8>, String)>, ApiError> {
    let Some(row) = held(db, "frame", frame, now_ms).await? else {
        return Ok(None);
    };
    let files = text(&row, "files").map_err(failed)?;
    let files: Vec<Value> = serde_json::from_str(&files)
        .map_err(|error| ApiError::internal(format!("apps: files of a view: {error}")))?;
    let at = |path: &str| files.iter().position(|file| file["path"] == path);
    let path = path.trim_start_matches('/');
    let folder = path.trim_end_matches('/');
    let last = folder.rsplit('/').next().unwrap_or_default();
    let found = if path.is_empty() {
        at("index.html")
    } else {
        at(path)
            .or_else(|| at(&format!("{folder}/index.html")))
            .or_else(|| at(&format!("{folder}.html")))
            .or_else(|| at("index.html").filter(|_| !last.contains('.')))
    };
    let Some(n) = found else {
        return Ok(None);
    };
    let of = |name: &str| text(&row, name).map_err(failed);
    let key = format!("{}{n}", prefix(&of("org_id")?, &of("id")?));
    let stored = blobs.get(&key).await.map_err(blobs_failed)?;
    let kind = files[n]["type"].as_str().unwrap_or_default().to_owned();
    Ok(stored.map(|stored| (stored.bytes, kind)))
}

/// The view whose app's server a frame may ask, and that server's modules: `{view, modules}`. `None` when
/// the app has none, or the frame opens nothing.
pub async fn server(db: &impl Db, frame: &str, now_ms: i64) -> Result<Option<Value>, ApiError> {
    let row = held(db, "frame", frame, now_ms).await?;
    let Some((row, modules)) = row.and_then(|row| {
        let modules = serde_json::from_str::<Value>(row["server"].as_str()?).ok()?;
        Some((row, modules))
    }) else {
        return Ok(None);
    };
    Ok(Some(json!({ "view": row["id"], "modules": modules })))
}

/// One module of that server.
pub async fn code(
    db: &impl Db,
    blobs: &impl Blobs,
    (frame, name): (&str, &str),
    now_ms: i64,
) -> Result<Option<Vec<u8>>, ApiError> {
    let Some(row) = held(db, "frame", frame, now_ms).await? else {
        return Ok(None);
    };
    let modules = row["server"].as_str().unwrap_or("[]");
    let modules: Vec<String> = serde_json::from_str(modules)
        .map_err(|error| ApiError::internal(format!("apps: the server of a view: {error}")))?;
    let Some(n) = modules.iter().position(|module| module == name) else {
        return Ok(None);
    };
    let of = |name: &str| text(&row, name).map_err(failed);
    let key = module(&of("org_id")?, &of("id")?, n);
    let stored = blobs.get(&key).await.map_err(blobs_failed)?;
    Ok(stored.map(|stored| stored.bytes))
}
