//! Apps on the internet (client-api.md §5.22): putting a copy that people tried live, and undoing it.
//!
//! What goes live is the files of a view, the very ones a person opened, so nothing is built on the way.
//! A person's press does it and nothing else can: no tool of an agent leads here.
//!
//! One app has one address for good. Each change of what is there is a *release*. It counts as done only
//! once the public address, opened as anybody would, answers with those files: a new address says
//! "nothing here yet" for a while, and an old page can stay for some seconds.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::cloudflare::{Account, Host, Refusal, Sending};
use super::{failed, kinds, views};
use crate::attachments::store::Blobs;
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Sending takes seconds. One that began this long ago was cut off.
const CUT_OFF_MS: i64 = 3 * 60 * 1000;
/// From then on the public page is late, and people are told.
const LATE_MS: i64 = 2 * 60 * 1000;
/// Most files the public page is checked by.
const CHECKS: usize = 6;
const NAME_MAX: usize = 40;

/// Words that start no name: the names of Laelaps' own Workers, should it ever be the wrong account.
const OURS: [&str; 3] = ["sm-", "laelaps", "modron"];

fn no_such_app() -> ApiError {
    ApiError::not_found("no such app here")
}

fn conflict(code: &'static str, words: impl Into<String>) -> ApiError {
    ApiError::new(409, code, words)
}

/// The start of an app's address, from its title.
fn name_of(title: &str) -> String {
    let mut name = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
        if name.len() >= NAME_MAX {
            break;
        }
    }
    let name = name.trim_matches('-');
    if name.is_empty() {
        "app".to_owned()
    } else if OURS.iter().any(|ours| name.starts_with(ours)) {
        format!("app-{name}")
    } else {
        name.to_owned()
    }
}

/// `path` in an address.
fn encoded(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// What the public address has to answer: the front page, and one file of each other type, since a type
/// that is wrong breaks every file that has it.
fn checks_of(files: &[Sending]) -> Vec<Value> {
    let mut checks: Vec<Value> = Vec::new();
    let front = files.iter().filter(|file| file.path == "index.html");
    // Pages have more than one address each; the front one is enough.
    let others = files.iter().filter(|file| !file.path.ends_with(".html"));
    for file in front.chain(others) {
        let known = checks.iter().any(|check| check["type"] == *file.kind);
        if !known && checks.len() < CHECKS {
            let path = if file.path == "index.html" {
                ""
            } else {
                &file.path
            };
            checks.push(json!({ "path": path, "type": file.kind, "sha256": digest(&file.bytes) }));
        }
    }
    checks
}

/// Whether two types are the same but for what comes after them.
fn same_kind(a: &str, b: &str) -> bool {
    let bare = |kind: &str| {
        let kind = kind.split(';').next().unwrap_or_default();
        kind.trim().to_ascii_lowercase()
    };
    bare(a) == bare(b)
}

/// One app that has an address, as its row is.
struct App {
    id: String,
    name: String,
    title: String,
    url: String,
    open: bool,
}

fn app_of(row: &Row) -> Result<App, DbError> {
    Ok(App {
        id: text(row, "id")?,
        name: text(row, "name")?,
        title: text(row, "title")?,
        url: text(row, "url")?,
        open: int(row, "is_open")? != 0,
    })
}

const APP: &str = "SELECT id, name, title, url, is_open FROM live_apps WHERE org_id = ?";

async fn app_at(db: &impl Db, org_id: &str, place: &str) -> Result<Option<App>, ApiError> {
    let sql = format!("{APP} AND place = ?");
    let rows = db.query(&sql, &[org_id.into(), place.into()]).await;
    let rows = rows.map_err(failed)?;
    rows.first().map(app_of).transpose().map_err(failed)
}

async fn app_by(db: &impl Db, org_id: &str, id: &str) -> Result<App, ApiError> {
    let sql = format!("{APP} AND id = ?");
    let rows = db.query(&sql, &[org_id.into(), id.into()]).await;
    let rows = rows.map_err(failed)?;
    app_of(rows.first().ok_or_else(no_such_app)?).map_err(failed)
}

/// One change of what is live.
#[derive(Debug, Clone)]
struct Release {
    number: i64,
    kind: String,
    version: i64,
    state: String,
    view_id: Option<String>,
    upload: Option<String>,
    checks: String,
    words: Option<String>,
    by: Option<String>,
    at_ms: i64,
}

/// The newest releases of an app, newest first.
async fn releases(db: &impl Db, app_id: &str) -> Result<Vec<Release>, ApiError> {
    let sql = "SELECT r.number, r.kind, r.version, r.state, r.view_id, r.upload, r.checks, r.words, \
         u.display_name AS by_name, r.created_at_ms \
         FROM live_releases r LEFT JOIN users u ON u.id = r.user_id \
         WHERE r.app_id = ? ORDER BY r.number DESC LIMIT 100";
    let rows = db.query(sql, &[app_id.into()]).await.map_err(failed)?;
    let one = |row: &Row| {
        Ok(Release {
            number: int(row, "number")?,
            kind: text(row, "kind")?,
            version: int(row, "version")?,
            state: text(row, "state")?,
            view_id: opt_text(row, "view_id")?,
            upload: opt_text(row, "upload")?,
            checks: text(row, "checks")?,
            words: opt_text(row, "words")?,
            by: opt_text(row, "by_name")?,
            at_ms: int(row, "created_at_ms")?,
        })
    };
    let all: Result<Vec<Release>, DbError> = rows.iter().map(one).collect();
    all.map_err(failed)
}

/// Those that took effect: the first is what is there now.
fn done(all: &[Release]) -> impl Iterator<Item = &Release> {
    let took = |one: &&Release| one.state == "live" || one.state == "checking";
    all.iter().filter(took)
}

/// What an undo puts there: what was there before what is there now. After an `off` that is the same
/// files, back on the address.
fn before(all: &[Release]) -> Option<&Release> {
    let now = done(all).next()?;
    let has_files = |one: &&Release| one.kind != "off" && one.upload.is_some();
    done(all)
        .skip(1)
        .filter(has_files)
        .find(|one| now.kind == "off" || one.version != now.version)
}

/// What people see of it.
fn app_json(app: &App, all: &[Release], now_ms: i64) -> Value {
    let now = done(all).next();
    let newest = all.first();
    let sending = newest.is_some_and(|one| one.state == "sending");
    let state = match now {
        _ if sending => "sending",
        Some(now) if now.kind == "off" => "off",
        Some(now) if now.state == "checking" => "checking",
        Some(_) => "live",
        None => "none",
    };
    let brief = |one: &Release| json!({ "version": one.version, "at_ms": one.at_ms });
    json!({
        "id": app.id,
        "title": app.title,
        "url": app.url,
        "state": state,
        "version": now.map(|now| now.version),
        "view_id": now.and_then(|now| now.view_id.clone()),
        "by": now.and_then(|now| now.by.clone()),
        "at_ms": now.map(|now| now.at_ms),
        "late": state == "checking" && now.is_some_and(|now| now_ms - now.at_ms > LATE_MS),
        "undo": before(all).map(brief),
        "failed": newest.filter(|one| one.state == "failed").map(|one| one.words.clone()),
    })
}

async fn set(db: &impl Db, app: &App, number: i64, to: &str, value: &str) -> Result<(), ApiError> {
    let sql = match to {
        "upload" => "UPDATE live_releases SET upload = ?1 WHERE app_id = ?2 AND number = ?3",
        "failed" => {
            "UPDATE live_releases SET state = 'failed', words = ?1 WHERE app_id = ?2 AND number = ?3"
        }
        _ => "UPDATE live_releases SET state = ?1 WHERE app_id = ?2 AND number = ?3",
    };
    let params = [value.into(), app.id.as_str().into(), number.into()];
    db.execute(sql, &params).await.map(drop).map_err(failed)
}

async fn set_open(db: &impl Db, app: &mut App, open: bool) -> Result<(), ApiError> {
    let sql = "UPDATE live_apps SET is_open = ? WHERE id = ?";
    let params = [open.into(), app.id.as_str().into()];
    db.execute(sql, &params).await.map_err(failed)?;
    app.open = open;
    Ok(())
}

/// Begins a release, unless one is on its way. Answers its number.
async fn begin(
    db: &impl Db,
    caller: &Principal,
    app: &App,
    new: &Release,
) -> Result<i64, ApiError> {
    let sql = "INSERT INTO live_releases \
         (app_id, number, kind, version, state, view_id, upload, checks, user_id, created_at_ms) \
         SELECT ?1, COALESCE(MAX(number), 0) + 1, ?2, \
           CASE WHEN ?3 > 0 THEN ?3 ELSE COALESCE(MAX(CASE WHEN state <> 'failed' THEN version END), 0) + 1 END, \
           'sending', ?4, ?5, ?6, ?7, ?8 FROM live_releases WHERE app_id = ?1 \
         HAVING NOT EXISTS (SELECT 1 FROM live_releases WHERE app_id = ?1 AND state = 'sending')";
    let params = [
        app.id.as_str().into(),
        new.kind.as_str().into(),
        new.version.into(),
        Param::opt(new.view_id.as_deref()),
        Param::opt(new.upload.as_deref()),
        new.checks.as_str().into(),
        caller.user_id.as_str().into(),
        new.at_ms.into(),
    ];
    if db.execute(sql, &params).await.map_err(failed)? == 0 {
        return Err(conflict(
            "busy",
            "this app is on its way to the internet already",
        ));
    }
    let sql = "SELECT number FROM live_releases WHERE app_id = ? AND state = 'sending'";
    let rows = db.query(sql, &[app.id.as_str().into()]).await;
    let rows = rows.map_err(failed)?;
    int(rows.first().ok_or_else(no_such_app)?, "number").map_err(failed)
}

/// Ends a release that was cut off on its way, by what Cloudflare has now.
async fn settle<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    all: &mut [Release],
    now_ms: i64,
) -> Result<(), ApiError> {
    let Some(one) = all.first_mut().filter(|one| one.state == "sending") else {
        return Ok(());
    };
    if now_ms - one.at_ms < CUT_OFF_MS {
        return Ok(());
    }
    let there = match account.deployed(&app.name).await {
        Ok(there) => there,
        Err(Refusal::Gone) => None,
        // Not known yet: the next look asks again.
        Err(_) => return Ok(()),
    };
    let arrived = one.kind != "off" && app.open && there.is_some() && there == one.upload;
    let words = "It was cut off on the way. Nothing changed for the people who use it. Try again.";
    one.state = if arrived { "checking" } else { "failed" }.to_owned();
    if arrived {
        set(db, app, one.number, "state", "checking").await
    } else {
        one.words = Some(words.to_owned());
        set(db, app, one.number, "failed", words).await
    }
}

/// Opens the public address as anybody would; once every check holds, the release is live.
async fn look<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    all: &mut [Release],
) -> Result<(), ApiError> {
    let number = done(all).next().filter(|one| one.state == "checking");
    let Some(number) = number.map(|one| one.number) else {
        return Ok(());
    };
    let Some(one) = all.iter_mut().find(|one| one.number == number) else {
        return Ok(());
    };
    let checks: Vec<Value> = serde_json::from_str(&one.checks).unwrap_or_default();
    // An address nobody has asked for yet, so nothing on the way answers with an older copy.
    let fresh = new_id("v")?;
    for check in &checks {
        let field = |name: &str| check[name].as_str().unwrap_or_default();
        let base = app.url.trim_end_matches('/');
        let url = format!("{base}/{}?{fresh}", encoded(field("path")));
        let Ok(page) = account.host.page(&url).await else {
            return Ok(());
        };
        let right = page.status == 200
            && same_kind(&page.kind, field("type"))
            && digest(&page.bytes) == field("sha256");
        if !right {
            return Ok(());
        }
    }
    one.state = "live".to_owned();
    set(db, app, number, "state", "live").await
}

/// How an app is on the internet now: a look, which moves on what is on its way.
async fn state<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let mut all = releases(db, &app.id).await?;
    settle(db, account, app, &mut all, now_ms).await?;
    look(db, account, app, &mut all).await?;
    Ok(app_json(app, &all, now_ms))
}

/// The live app that a view is a copy of, or `null`.
pub async fn of_view<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    org_id: &str,
    view_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let sql = "SELECT place FROM app_views WHERE id = ? AND org_id = ?";
    let rows = db.query(sql, &[view_id.into(), org_id.into()]).await;
    let rows = rows.map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(Value::Null);
    };
    let place = text(row, "place").map_err(failed)?;
    if let Some(app) = app_at(db, org_id, &place).await? {
        let now = state(db, account, &app, now_ms).await?;
        if now["state"] != "none" || !now["failed"].is_null() {
            return Ok(now);
        }
    }
    asked(db, org_id, &place).await
}

/// The app that waits for a second person's yes, `{state: "asked", asked: {view_id, by, at_ms}}`, or
/// `null`. An ask holds for as long as whoever asked is in the org and its view can be opened.
async fn asked(db: &impl Db, org_id: &str, place: &str) -> Result<Value, ApiError> {
    let sql = "SELECT a.view_id, a.user_id, u.display_name AS by_name, a.created_at_ms \
         FROM live_asks a JOIN members m ON m.org_id = a.org_id AND m.user_id = a.user_id \
         JOIN users u ON u.id = a.user_id JOIN app_views v ON v.id = a.view_id AND v.wiped = 0 \
         WHERE a.org_id = ? AND a.place = ?";
    let rows = db.query(sql, &[org_id.into(), place.into()]).await;
    let rows = rows.map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(Value::Null);
    };
    Ok(json!({ "state": "asked", "asked": {
        "view_id": row["view_id"],
        "by": { "id": row["user_id"], "name": row["by_name"] },
        "at_ms": row["created_at_ms"],
    } }))
}

async fn forget_ask(db: &impl Db, org_id: &str, place: &str) -> Result<(), ApiError> {
    let sql = "DELETE FROM live_asks WHERE org_id = ? AND place = ?";
    let done = db.execute(sql, &[org_id.into(), place.into()]).await;
    done.map(drop).map_err(failed)
}

/// Whether this press may make the app public. The first time takes two people where there are two who
/// can: one asks for a version, and the yes of another to that same version puts it live.
async fn agreed(
    db: &impl Db,
    caller: &Principal,
    (place, view_id): (&str, &str),
    now_ms: i64,
) -> Result<bool, ApiError> {
    let org_id = caller.org_id.as_str();
    let sql = "SELECT COUNT(*) AS n FROM members WHERE org_id = ? AND role <> 'viewer'";
    let rows = db.query(sql, &[org_id.into()]).await.map_err(failed)?;
    let people = rows.first().map_or(Ok(0), |row| int(row, "n"));
    if people.map_err(failed)? < 2 {
        return Ok(true);
    }
    let ask = asked(db, org_id, place).await?;
    let ask = &ask["asked"];
    if ask["view_id"] == view_id && ask["by"]["id"] != *caller.user_id {
        return Ok(true);
    }
    let sql = "INSERT INTO live_asks (org_id, place, view_id, user_id, created_at_ms) \
         VALUES (?, ?, ?, ?, ?) ON CONFLICT (org_id, place) DO UPDATE SET \
         view_id = excluded.view_id, user_id = excluded.user_id, created_at_ms = excluded.created_at_ms";
    let params = [
        org_id.into(),
        place.into(),
        view_id.into(),
        caller.user_id.as_str().into(),
        now_ms.into(),
    ];
    db.execute(sql, &params).await.map_err(failed)?;
    let detail = json!({ "place": place });
    let event = Event::by(caller, "app.live_ask", "app_view", view_id, "", detail);
    audit::record(db, &event).await?;
    Ok(false)
}

/// `DELETE /v1/apps/{view_id}/live`: takes an ask back, or says no to it.
pub async fn decline(db: &impl Db, caller: &Principal, view_id: &str) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let sql = "DELETE FROM live_asks WHERE org_id = ? AND view_id = ?";
    let of = [caller.org_id.as_str().into(), view_id.into()];
    if db.execute(sql, &of).await.map_err(failed)? > 0 {
        let event = Event::by(caller, "app.live_no", "app_view", view_id, "", json!({}));
        audit::record(db, &event).await?;
    }
    Ok(Value::Null)
}

/// `GET /v1/live`: `{apps}`, every app of the org that has an address.
pub async fn list<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let sql = format!("{APP} ORDER BY created_at_ms DESC LIMIT 100");
    let rows = db.query(&sql, &[caller.org_id.as_str().into()]).await;
    let mut apps = Vec::new();
    for row in &rows.map_err(failed)? {
        let app = app_of(row).map_err(failed)?;
        let one = state(db, account, &app, now_ms).await?;
        if one["state"] != "none" {
            apps.push(one);
        }
    }
    Ok(json!({ "apps": apps }))
}

fn refused(refusal: &Refusal) -> ApiError {
    ApiError::new(502, "cloudflare", refusal.to_string())
}

/// Gives a new app its address: a name that nothing has, in the account or here.
async fn place_app<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    org_id: &str,
    (place, title): (&str, &str),
    now_ms: i64,
) -> Result<App, ApiError> {
    let taken = account.names().await.map_err(|error| refused(&error))?;
    let base = name_of(title);
    let id = new_id("app")?;
    for n in 1..=50 {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        if taken.contains(&name) {
            continue;
        }
        let url = account.address_of(&name).await;
        let url = url.map_err(|error| refused(&error))?;
        let sql = "INSERT INTO live_apps (id, org_id, place, name, title, url, created_at_ms) \
             VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING";
        let params = [
            id.as_str().into(),
            org_id.into(),
            place.into(),
            name.as_str().into(),
            title.into(),
            url.into(),
            now_ms.into(),
        ];
        db.execute(sql, &params).await.map_err(failed)?;
        // Ours, or that of somebody who pressed at the same moment.
        if let Some(app) = app_at(db, org_id, place).await? {
            return Ok(app);
        }
    }
    Err(conflict(
        "no_name",
        "every address like its title is taken. Give the app another title in its task",
    ))
}

/// What a person agreed to when they pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yes {
    /// That anybody with the address can open it. Nothing goes live without.
    pub public: bool,
    /// The version they saw live, which this takes the place of; `None` for none.
    pub instead_of: Option<i64>,
}

fn version_there(all: &[Release]) -> Option<i64> {
    let now = done(all).next()?;
    (now.kind != "off").then_some(now.version)
}

fn changed() -> ApiError {
    conflict(
        "changed",
        "what is live changed since you looked. Look again, then decide",
    )
}

fn still(all: &[Release], saw: Option<i64>) -> Result<(), ApiError> {
    if version_there(all) == saw {
        return Ok(());
    }
    Err(changed())
}

/// `POST /v1/apps/{view_id}/live`: puts the view live. Answers how it stands then.
pub async fn ship<H: Host>(
    db: &impl Db,
    blobs: &impl Blobs,
    account: &Account<H>,
    caller: &Principal,
    (view_id, yes): (&str, Yes),
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    if !yes.public {
        return Err(ApiError::invalid_request(
            "public has to be true: anybody with the address can open an app that is live",
        ));
    }
    let org_id = caller.org_id.as_str();
    let view = views::to_send(db, blobs, org_id, view_id).await?;
    // Looked at when it was shown, and again with what is known today.
    for file in &view.files {
        if let Some(why) = kinds::holds_secret(&file.path, &file.bytes) {
            return Err(conflict(
                "private",
                format!(
                    "{} {why}, so it can't go on the internet. Ask for it to be taken out in the task",
                    file.path
                ),
            ));
        }
    }
    let known = app_at(db, org_id, &view.place).await?;
    let was_live = match &known {
        Some(app) => done(&releases(db, &app.id).await?).next().is_some(),
        None => false,
    };
    if !was_live {
        still(&[], yes.instead_of)?;
        if !agreed(db, caller, (&view.place, view_id), now_ms).await? {
            return asked(db, org_id, &view.place).await;
        }
    }
    let mut app = match known {
        Some(app) => app,
        None => place_app(db, account, org_id, (&view.place, &view.title), now_ms).await?,
    };
    let mut all = releases(db, &app.id).await?;
    settle(db, account, &app, &mut all, now_ms).await?;
    still(&all, yes.instead_of)?;
    let there = done(&all).next().filter(|now| now.kind != "off");
    if there.is_some_and(|now| now.view_id.as_deref() == Some(view_id)) {
        return Err(conflict("already_live", "this version is live already"));
    }
    let first = !all.iter().any(|one| one.upload.is_some());
    let new = Release {
        number: 0,
        kind: "ship".to_owned(),
        version: 0,
        state: String::new(),
        view_id: Some(view_id.to_owned()),
        upload: None,
        checks: Value::from(checks_of(&view.files)).to_string(),
        words: None,
        by: None,
        at_ms: now_ms,
    };
    let number = begin(db, caller, &app, &new).await?;
    let sent = async {
        let upload = account.upload(&app.name, &view.files, first).await?;
        // Kept before it is live, so that one that is cut off here is known by it.
        set(db, &app, number, "upload", &upload)
            .await
            .map_err(|_| Refusal::Silent)?;
        Ok(upload)
    }
    .await;
    let result = match sent {
        Ok(upload) => turn(db, account, &mut app, &upload).await,
        Err(refusal) => Err(refusal),
    };
    let title = "UPDATE live_apps SET title = ? WHERE id = ?";
    if result.is_ok() {
        let params = [view.title.as_str().into(), app.id.as_str().into()];
        db.execute(title, &params).await.map_err(failed)?;
        app.title = view.title;
        forget_ask(db, org_id, &view.place).await?;
    }
    finish(
        db,
        account,
        caller,
        (&app, number, "app.live"),
        result,
        now_ms,
    )
    .await
}

/// Makes `upload` what the app's address answers.
async fn turn<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &mut App,
    upload: &str,
) -> Result<(), Refusal> {
    if account.deployed(&app.name).await?.as_deref() != Some(upload) {
        let sent = account.deploy(&app.name, upload).await;
        // An answer that got lost: what is there says whether it went through.
        if sent == Err(Refusal::Silent) {
            if account.deployed(&app.name).await?.as_deref() != Some(upload) {
                return Err(Refusal::Silent);
            }
        } else {
            sent?;
        }
    }
    if !app.open {
        account.open(&app.name, true).await?;
        set_open(db, app, true).await.map_err(|_| Refusal::Silent)?;
    }
    Ok(())
}

async fn finish<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    (app, number, action): (&App, i64, &str),
    result: Result<(), Refusal>,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let ok = result.is_ok();
    match result {
        Ok(()) if action == "app.live_off" => set(db, app, number, "state", "live").await?,
        Ok(()) => set(db, app, number, "state", "checking").await?,
        Err(refusal) => set(db, app, number, "failed", &refusal.to_string()).await?,
    }
    let detail = json!({ "release": number, "ok": ok });
    let event = Event::by(caller, action, "live_app", &app.id, "", detail);
    audit::record(db, &event).await?;
    state(db, account, app, now_ms).await
}

/// `POST /v1/live/{app_id}/undo`: puts back what was live before. Answers how it stands then.
pub async fn undo<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    (app_id, to): (&str, i64),
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let mut app = app_by(db, &caller.org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, &app, &mut all, now_ms).await?;
    let Some(back) = before(&all) else {
        return Err(conflict(
            "nothing_before",
            "nothing was live before this. You can take it off the internet",
        ));
    };
    if back.version != to {
        return Err(changed());
    }
    let upload = back.upload.clone().unwrap_or_default();
    let new = Release {
        kind: "undo".to_owned(),
        at_ms: now_ms,
        ..back.clone()
    };
    let number = begin(db, caller, &app, &new).await?;
    let result = turn(db, account, &mut app, &upload).await;
    finish(
        db,
        account,
        caller,
        (&app, number, "app.live_undo"),
        result,
        now_ms,
    )
    .await
}

/// `POST /v1/live/{app_id}/off`: its address stops answering. Its versions stay, so it can come back.
pub async fn off<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    app_id: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let mut app = app_by(db, &caller.org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, &app, &mut all, now_ms).await?;
    let Some(there) = done(&all).next().filter(|now| now.kind != "off") else {
        return Err(conflict("not_live", "it isn't on the internet"));
    };
    let new = Release {
        kind: "off".to_owned(),
        at_ms: now_ms,
        ..there.clone()
    };
    let number = begin(db, caller, &app, &new).await?;
    let mut result = account.open(&app.name, false).await;
    if result.is_ok() {
        result = set_open(db, &mut app, false)
            .await
            .map_err(|_| Refusal::Silent);
    }
    finish(
        db,
        account,
        caller,
        (&app, number, "app.live_off"),
        result,
        now_ms,
    )
    .await
}
