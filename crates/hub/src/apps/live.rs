//! Apps on the internet (client-api.md §5.22): putting a copy that people tried live, and undoing it.
//!
//! What goes live is the files of a view, the very ones a person opened, so nothing is built on the way.
//! A person's press does it and nothing else can: no tool of an agent leads here.
//!
//! One app has one address for good. Each change of what is there is a *release*. It counts as done only
//! once the public address, opened as anybody would, answers with those files: a new address says
//! "nothing here yet" for a while, and an old page can stay for some seconds.
//!
//! A release is `sending` until it is known how it ended. An answer can get lost, and a request can be cut
//! off, after Cloudflare did it; so what is public is never concluded from our own side: Cloudflare is
//! asked which version answers, and whether the address does ([`there`]). Each step of a release holds
//! only while it is still `sending`, so one that comes back late changes nothing.
//!
//! An app with a server of its own (APP-009) keeps what people save in it, so its address opens only for the
//! people who sign in with Cloudflare. Before its code goes anywhere, a new address is looked at as a
//! stranger ([`Account::door`]): where Cloudflare asks for no sign-in, the app doesn't go live. Its front
//! then takes that very sign-in and no other, and the app counts as live once its own address asks for it.
//! Who may sign in is not decided here: one list, for all apps of the account (`people`).
//!
//! Where Laelaps may change who gets in (APP-010, `gate`), a release also says whether the app is for everybody
//! or for the people on that list (`door`), and counts as live once its address does so. Deleting what an app
//! saved is a release too, so nothing else of the app goes on meanwhile.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::cloudflare::{Account, Door, Host, Refusal, Sending, SignIn, server_of};
use super::{failed, kinds, people, views};
use crate::attachments::store::Blobs;
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Sending takes seconds. One that began this long ago, and that Cloudflare doesn't have, was cut off.
const CUT_OFF_MS: i64 = 5 * 60 * 1000;
/// From then on the public page is late, and people are told.
const LATE_MS: i64 = 2 * 60 * 1000;
/// An address that had nothing on it reaches Cloudflare's machines one by one: on the first real app, Dec 30,
/// our own look was fine after 20 s, and other people still got "nothing here yet" for 105 s. So "live" is
/// said of it no sooner.
const NEW_ADDRESS_MS: i64 = 2 * 60 * 1000;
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

/// What the public address has to answer: the front page, the largest file, which is the program where
/// there is one, and one file of each other type, since a type that is wrong breaks every file that has it.
fn checks_of(files: &[Sending]) -> Vec<Value> {
    let mut checks: Vec<Value> = Vec::new();
    let front = files.iter().filter(|file| file.path == "index.html");
    // Pages have more than one address each; the front one is enough.
    let others = || files.iter().filter(|file| !file.path.ends_with(".html"));
    let largest = others().max_by_key(|file| file.bytes.len());
    for file in front.chain(largest).chain(others()) {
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
    place: String,
    name: String,
    title: String,
    url: String,
    /// Whether a Worker of its name was ever asked for, so that one of that name is ours.
    made: bool,
}

fn app_of(row: &Row) -> Result<App, DbError> {
    Ok(App {
        id: text(row, "id")?,
        place: text(row, "place")?,
        name: text(row, "name")?,
        title: text(row, "title")?,
        url: text(row, "url")?,
        made: int(row, "made")? != 0,
    })
}

const APP: &str = "SELECT id, place, name, title, url, made FROM live_apps WHERE org_id = ?";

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
    /// The version of its server, and the sign-in its front asks for; `None` for files alone.
    server_upload: Option<String>,
    sign_in: Option<String>,
    /// Whether its address asks a stranger to sign in.
    closed: bool,
    /// What it does to who gets in, if anything: `open` to everybody, or `shut` but for the list.
    door: Option<String>,
    /// For an `off`: whether it deletes what the app saved as well.
    wipe: bool,
    checks: String,
    words: Option<String>,
    by: Option<String>,
    user_id: Option<String>,
    at_ms: i64,
}

/// The releases of an app, newest first. All of them: an old one can be why the app stays shut.
async fn releases(db: &impl Db, app_id: &str) -> Result<Vec<Release>, ApiError> {
    let sql = "SELECT r.number, r.kind, r.version, r.state, r.view_id, r.upload, \
         r.server_upload, r.sign_in, r.closed, r.door, r.wipe, r.checks, r.words, r.user_id, u.display_name AS by_name, r.created_at_ms \
         FROM live_releases r LEFT JOIN users u ON u.id = r.user_id \
         WHERE r.app_id = ? ORDER BY r.number DESC";
    let rows = db.query(sql, &[app_id.into()]).await.map_err(failed)?;
    let one = |row: &Row| {
        Ok(Release {
            number: int(row, "number")?,
            kind: text(row, "kind")?,
            version: int(row, "version")?,
            state: text(row, "state")?,
            view_id: opt_text(row, "view_id")?,
            upload: opt_text(row, "upload")?,
            server_upload: opt_text(row, "server_upload")?,
            sign_in: opt_text(row, "sign_in")?,
            closed: int(row, "closed")? != 0,
            door: opt_text(row, "door")?,
            wipe: int(row, "wipe")? != 0,
            checks: text(row, "checks")?,
            words: opt_text(row, "words")?,
            by: opt_text(row, "by_name")?,
            user_id: opt_text(row, "user_id")?,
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

/// Whether a version with a server was ever there, so that people may have saved things in the app. From then
/// on each version that goes live is for those who sign in, also one of files alone.
fn keeps(all: &[Release]) -> bool {
    done(all).any(|one| one.sign_in.is_some())
}

/// Whether the version that is there is known to be for those who sign in alone. One of files that everybody
/// could open isn't shut before its address was seen to be.
fn is_closed(all: &[Release]) -> bool {
    let mut of = done(all);
    let Some(now) = of.next() else {
        return false;
    };
    // What was there when its address was last seen, or said it was for everybody.
    let before = of.find(|one| one.state == "live" || !one.closed);
    let was_open = before.is_some_and(|one| one.kind != "off" && !one.closed);
    now.closed && !(now.state == "checking" && now.sign_in.is_none() && was_open)
}

/// Until when the address counts as new: from the first change that put something on it, an update
/// meanwhile or not.
fn new_until(all: &[Release]) -> i64 {
    let open = done(all).take_while(|one| one.kind != "off");
    open.last().map_or(0, |one| one.at_ms + NEW_ADDRESS_MS)
}

/// Whether its server is there still, with what people saved.
fn kept(all: &[Release]) -> bool {
    done(all).any(|one| one.server_upload.is_some())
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
    let new_until = new_until(all);
    let late = |now: &Release| now_ms - now.at_ms.max(new_until) > LATE_MS;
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
        "new_address": state == "checking" && now_ms < new_until,
        "late": state == "checking" && now.is_some_and(late),
        "closed": is_closed(all),
        "closing": now.is_some_and(|now| now.closed) && !is_closed(all),
        "server": keeps(all),
        "kept": kept(all),
        "wiping": newest.is_some_and(|one| one.wipe && one.state == "sending"),
        "undo": before(all).map(brief),
        "failed": newest.and_then(|one| one.words.clone()),
    })
}

/// Ends a release that is `sending`, as `to`, and says so in the audit log. `false` when it had ended
/// already: whoever ended it was right.
async fn end(
    db: &impl Db,
    org_id: &str,
    app: &App,
    one: &mut Release,
    to: Result<&str, String>,
) -> Result<bool, ApiError> {
    let (state, words) = match to {
        // One that got there can have words too: who gets in isn't as it was to be.
        Ok(state) => (state, one.words.clone()),
        Err(words) => ("failed", Some(words)),
    };
    let sql = "UPDATE live_releases SET state = ?1, words = ?2, door = ?5, closed = ?6 \
         WHERE app_id = ?3 AND number = ?4 AND state = 'sending'";
    let params = [
        state.into(),
        Param::opt(words.as_deref()),
        app.id.as_str().into(),
        one.number.into(),
        Param::opt(one.door.as_deref()),
        i64::from(one.closed).into(),
    ];
    if db.execute(sql, &params).await.map_err(failed)? == 0 {
        return Ok(false);
    }
    one.state = state.to_owned();
    one.words = words;
    let action = match one.kind.as_str() {
        "undo" => "app.live_undo",
        "off" if one.wipe => "app.live_wipe",
        "off" => "app.live_off",
        _ => "app.live",
    };
    let event = Event {
        org_id,
        actor_user_id: one.user_id.as_deref().unwrap_or_default(),
        actor_device_id: "",
        action,
        target_kind: "live_app",
        target_id: &app.id,
        request_id: "",
        detail: json!({ "release": one.number, "ok": state != "failed" }),
    };
    audit::record(db, &event).await?;
    // The yes of two people was to this once. To open the app again takes them anew.
    if state != "failed"
        && one.kind == "ship"
        && let Some(view_id) = &one.view_id
    {
        let sql = "DELETE FROM live_asks WHERE org_id = ? AND place = ? AND view_id = ?";
        let of = [
            org_id.into(),
            app.place.as_str().into(),
            view_id.as_str().into(),
        ];
        db.execute(sql, &of).await.map_err(failed)?;
    }
    Ok(true)
}

/// Whether the release is still on its way as far as anybody knows: what a slow one asks before it
/// changes what is public.
async fn still_sending(db: &impl Db, app: &App, number: i64) -> Result<bool, ApiError> {
    let sql = "SELECT 1 FROM live_releases WHERE app_id = ? AND number = ? AND state = 'sending'";
    let of = [app.id.as_str().into(), number.into()];
    let rows = db.query(sql, &of).await.map_err(failed)?;
    Ok(!rows.is_empty())
}

/// Whether what the release was to do is so at Cloudflare; `None` while that can't be known.
async fn there<H: Host>(account: &Account<H>, app: &App, one: &Release) -> Option<bool> {
    let gone = |refusal: Refusal| (refusal == Refusal::Gone).then_some(false);
    let open = match account.is_open(&app.name).await {
        Ok(open) => open,
        Err(refusal) => gone(refusal)?,
    };
    if one.kind == "off" {
        return Some(!open);
    }
    if !open || one.upload.is_none() {
        return Some(false);
    }
    let server = server_of(&app.name);
    let front = (app.name.as_str(), &one.upload);
    let of = [
        Some(front),
        one.server_upload
            .is_some()
            .then_some((&*server, &one.server_upload)),
    ];
    for (name, upload) in of.into_iter().flatten() {
        match account.deployed(name).await {
            Ok(version) if version == *upload => {}
            Ok(_) => return Some(false),
            Err(refusal) => return gone(refusal),
        }
    }
    Some(true)
}

/// What a release that arrived is from then on.
fn arrived(one: &Release) -> &'static str {
    if one.kind == "off" {
        "live"
    } else {
        "checking"
    }
}

/// Begins a release after the newest in `all`, which the person's yes was held against, unless one is on
/// its way or came meanwhile. Answers it.
async fn begin(
    db: &impl Db,
    caller: &Principal,
    app: &App,
    all: &[Release],
    new: Release,
) -> Result<Release, ApiError> {
    let newest = all.first().map_or(0, |one| one.number);
    let sql = "INSERT INTO live_releases \
         (app_id, number, kind, version, state, view_id, upload, checks, user_id, created_at_ms, \
          server_upload, sign_in, closed, door, wipe) \
         SELECT ?1, COALESCE(MAX(number), 0) + 1, ?2, \
           CASE WHEN ?3 > 0 THEN ?3 ELSE COALESCE(MAX(CASE WHEN state <> 'failed' THEN version END), 0) + 1 END, \
           'sending', ?4, ?5, ?6, ?7, ?8, ?10, ?11, ?12, ?13, ?14 FROM live_releases WHERE app_id = ?1 \
         HAVING COALESCE(MAX(number), 0) = ?9 \
           AND NOT EXISTS (SELECT 1 FROM live_releases WHERE app_id = ?1 AND state = 'sending')";
    let params = [
        app.id.as_str().into(),
        new.kind.as_str().into(),
        new.version.into(),
        Param::opt(new.view_id.as_deref()),
        Param::opt(new.upload.as_deref()),
        new.checks.as_str().into(),
        caller.user_id.as_str().into(),
        new.at_ms.into(),
        newest.into(),
        Param::opt(new.server_upload.as_deref()),
        Param::opt(new.sign_in.as_deref()),
        i64::from(new.closed).into(),
        Param::opt(new.door.as_deref()),
        i64::from(new.wipe).into(),
    ];
    let begun = db.execute(sql, &params).await.map_err(failed)?;
    let now = releases(db, &app.id).await?.into_iter().next();
    let now = now.filter(|one| one.state == "sending");
    match now {
        Some(one) if begun > 0 && one.number == newest + 1 => Ok(one),
        Some(_) => Err(conflict(
            "busy",
            "this app is on its way to the internet already",
        )),
        None => Err(changed()),
    }
}

/// Looks how a release that nobody saw end did, by what Cloudflare has now.
async fn settle<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    (org_id, app): (&str, &App),
    all: &mut [Release],
    now_ms: i64,
) -> Result<(), ApiError> {
    let Some(one) = all.first_mut().filter(|one| one.state == "sending") else {
        return Ok(());
    };
    if one.wipe {
        // By one look at a time: a second one could get there when the app has a new server.
        let sql = "UPDATE live_releases SET created_at_ms = ? \
             WHERE app_id = ? AND number = ? AND state = 'sending' AND created_at_ms = ?";
        let of = [
            now_ms.into(),
            app.id.as_str().into(),
            one.number.into(),
            one.at_ms.into(),
        ];
        if now_ms - one.at_ms > CUT_OFF_MS && db.execute(sql, &of).await.map_err(failed)? > 0 {
            erase(db, account, (org_id, app), one).await?;
            if one.state == "live" {
                for gone in all.iter_mut().filter(|one| one.sign_in.is_some()) {
                    (gone.upload, gone.server_upload) = (None, None);
                }
            }
        }
        return Ok(());
    }
    match there(account, app, one).await {
        Some(true) => {
            if !still_sending(db, app, one.number).await? {
                return Ok(());
            }
            let to = match shut_door(account, app, one).await {
                Ok(()) => Ok(arrived(one)),
                Err(Refusal::Silent) => return Ok(()),
                Err(refusal) => Err(refusal.to_string()),
            };
            if to.is_ok() {
                open_door(db, account, app, one).await?;
            }
            end(db, org_id, app, one, to).await?;
        }
        Some(false) if now_ms - one.at_ms > CUT_OFF_MS => {
            let words = "It was cut off on the way. What was there before still is. Try again.";
            let words = mend(db, account, app, one, words.to_owned()).await?;
            end(db, org_id, app, one, Err(words)).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Opens the public address as anybody would; once every check holds, the release is live. At a new
/// address one good answer says little, so it isn't asked before [`NEW_ADDRESS_MS`].
async fn look<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    all: &mut [Release],
    now_ms: i64,
) -> Result<(), ApiError> {
    // One of files alone that asked for a sign-in may have been opened to everybody since, and a change that
    // went wrong may have shut it on its way.
    let tried = all.first().is_some_and(|one| one.words.is_some());
    let opened =
        |one: &Release| one.state == "live" && one.sign_in.is_none() && (one.closed || tried);
    let number = done(all).next().filter(|one| one.kind != "off");
    let number = number.filter(|one| one.state == "checking" || opened(one));
    let Some(number) = number.map(|one| one.number) else {
        return Ok(());
    };
    if now_ms < new_until(all) {
        return Ok(());
    }
    let Some(one) = all.iter_mut().find(|one| one.number == number) else {
        return Ok(());
    };
    let checks: Vec<Value> = serde_json::from_str(&one.checks).unwrap_or_default();
    // An address nobody has asked for yet, so nothing on the way answers with an older copy.
    let fresh = new_id("v")?;
    let wanted = one.sign_in.as_deref().and_then(SignIn::from_json);
    let mut closed = false;
    for check in &checks {
        let field = |name: &str| check[name].as_str().unwrap_or_default();
        let base = app.url.trim_end_matches('/');
        let url = format!("{base}/{}?{fresh}", encoded(field("path")));
        let Ok(page) = account.host.page(&url).await else {
            return Ok(());
        };
        // What is behind a sign-in can't be seen from here; which version Cloudflare has there is known.
        if let Some(asked) = SignIn::asked(&page) {
            if wanted.as_ref().is_some_and(|wanted| *wanted != asked) {
                return Ok(());
            }
            closed = true;
            break;
        }
        // An app with a server lets no stranger in, so this is its own front, without that sign-in.
        if wanted.is_some() {
            return Ok(());
        }
        let right = page.status == 200
            && same_kind(&page.kind, field("type"))
            && digest(&page.bytes) == field("sha256");
        if !right {
            return Ok(());
        }
    }
    if one.state == "live" && one.closed == closed {
        return Ok(());
    }
    // Who gets in was changed with it, and Cloudflare doesn't do so everywhere yet.
    let as_said = |door: &str| closed == (door == "shut");
    if one.state == "checking" && !one.door.as_deref().is_none_or(as_said) {
        return Ok(());
    }
    one.state = "live".to_owned();
    one.closed = closed;
    let sql = "UPDATE live_releases SET state = 'live', closed = ? \
         WHERE app_id = ? AND number = ? AND state IN ('checking', 'live')";
    let of = [
        i64::from(closed).into(),
        app.id.as_str().into(),
        number.into(),
    ];
    db.execute(sql, &of).await.map(drop).map_err(failed)
}

/// How an app is on the internet now: a look, which moves on what is on its way.
async fn state<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    (org_id, app): (&str, &App),
    now_ms: i64,
) -> Result<Value, ApiError> {
    let mut all = releases(db, &app.id).await?;
    settle(db, account, (org_id, app), &mut all, now_ms).await?;
    look(db, account, app, &mut all, now_ms).await?;
    let mut now = app_json(app, &all, now_ms);
    if now["state"] != "none" {
        // What is live can wait for a second yes too: the first version of it that keeps things.
        let mut asked = asked(db, org_id, &app.place).await?;
        if !asked.is_null() {
            now["asked"] = asked["asked"].take();
        }
        now["wipe"] = wipe_asked(db, app, &all, now_ms).await?;
    }
    Ok(now)
}

/// How the app at `place` stands: the live app, what waits for a second yes, or `null`.
pub async fn at_place<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    org_id: &str,
    place: &str,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let now = match app_at(db, org_id, place).await? {
        Some(app) => state(db, account, (org_id, &app), now_ms).await?,
        None => Value::Null,
    };
    if !now.is_null() && now["state"] != "none" {
        return Ok(now);
    }
    let mut asked = asked(db, org_id, place).await?;
    // Why the last try didn't get there stays beside what is asked now.
    if asked.is_null() {
        return Ok(if now["failed"].is_null() {
            Value::Null
        } else {
            now
        });
    }
    asked["failed"] = now["failed"].clone();
    Ok(asked)
}

/// The app that waits for a second person's yes, `{state: "asked", asked: {view_id, number, title, by,
/// at_ms}}`, or `null`. An ask holds for as long as whoever asked may put an app live and its view can be opened.
async fn asked(db: &impl Db, org_id: &str, place: &str) -> Result<Value, ApiError> {
    let sql = "SELECT a.view_id, v.number, v.title, v.server IS NOT NULL AS has_server, a.user_id, \
         u.display_name AS by_name, a.created_at_ms FROM live_asks a \
         JOIN members m ON m.org_id = a.org_id AND m.user_id = a.user_id AND m.role <> 'viewer' \
         JOIN users u ON u.id = a.user_id JOIN app_views v ON v.id = a.view_id AND v.wiped = 0 \
         WHERE a.org_id = ? AND a.place = ?";
    let rows = db.query(sql, &[org_id.into(), place.into()]).await;
    let rows = rows.map_err(failed)?;
    let Some(row) = rows.first() else {
        return Ok(Value::Null);
    };
    Ok(json!({ "state": "asked", "asked": {
        "view_id": row["view_id"],
        "number": row["number"],
        "title": row["title"],
        "server": int(row, "has_server").map_err(failed)? != 0,
        "by": { "id": row["user_id"], "name": row["by_name"] },
        "at_ms": row["created_at_ms"],
    } }))
}

async fn forget_ask(db: &impl Db, org_id: &str, place: &str) -> Result<(), ApiError> {
    let sql = "DELETE FROM live_asks WHERE org_id = ? AND place = ?";
    let done = db.execute(sql, &[org_id.into(), place.into()]).await;
    done.map(drop).map_err(failed)
}

/// Whether this press may make the app public, or have it keep what people save. The first time takes two
/// people where there are two who can: one asks for a version, and the yes of another to that same version puts it live.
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
        let one = state(db, account, (&caller.org_id, &app), now_ms).await?;
        if one["state"] != "none" {
            apps.push(one);
        }
    }
    Ok(json!({ "apps": apps }))
}

fn refused(refusal: &Refusal) -> ApiError {
    ApiError::new(502, "cloudflare", refusal.to_string())
}

/// Gives an app its address: a name that nothing has, in the account or here. Also a second time, when
/// another Worker took the name before the app got there (`old`).
async fn place_app<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    org_id: &str,
    (place, title): (&str, &str),
    old: Option<&App>,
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
        // A server that was left behind has what people saved in another app.
        if taken.contains(&name) || taken.contains(&server_of(&name)) {
            continue;
        }
        let url = account.address_of(&name).await;
        let url = url.map_err(|error| refused(&error))?;
        let done = if let Some(old) = old {
            let sql = "UPDATE OR IGNORE live_apps SET name = ?, url = ? WHERE id = ? AND made = 0";
            let params = [name.as_str().into(), url.into(), old.id.as_str().into()];
            db.execute(sql, &params).await
        } else {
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
            db.execute(sql, &params).await
        };
        let done = done.map_err(failed)? > 0;
        // Ours, or that of somebody who pressed at the same moment.
        if let Some(app) = app_at(db, org_id, place).await?
            && (done || old.is_none())
        {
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
    /// That anybody with the address can open it. No app of files alone goes live without.
    pub public: bool,
    /// That whoever is on the sign-in's list can open it, and that it keeps what they save. No app with a
    /// server goes live without.
    pub signed_in: bool,
    /// The version they saw live, which this takes the place of; `None` for none.
    pub instead_of: Option<i64>,
    /// That what they saw there was only for the people on the list: a press that said nothing of opening it
    /// doesn't.
    pub was_closed: bool,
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
    if !yes.public && !yes.signed_in {
        return Err(ApiError::invalid_request(
            "public has to be true: anybody with the address can open an app that is live",
        ));
    }
    let org_id = caller.org_id.as_str();
    let view = views::to_send(db, blobs, org_id, view_id).await?;
    let served = !view.server.is_empty();
    // Looked at when it was shown, and again with what is known today.
    for file in view.files.iter().chain(&view.server) {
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
    // Everything below is held against this, and `begin` refuses when anything came since.
    let mut all = Vec::new();
    if let Some(app) = &known {
        all = releases(db, &app.id).await?;
        settle(db, account, (org_id, app), &mut all, now_ms).await?;
    }
    still(&all, yes.instead_of)?;
    let was_live = done(&all).next().is_some();
    let kept_before = keeps(&all);
    let closed = served || kept_before;
    if closed && !yes.signed_in {
        return Err(ApiError::invalid_request(
            "signed_in has to be true: this app has a server, so it is for the people who sign in, and \
             keeps what they save",
        ));
    }
    let managed = people::is_managed(db).await?;
    if !closed && !yes.public && !managed {
        return Err(ApiError::invalid_request(
            "public has to be true: this app has no server, and this Laelaps may not change who gets in",
        ));
    }
    let shuts = closed || !yes.public;
    // Files that were for the list alone become public like an app that was never live.
    let opens = !shuts && done(&all).next().is_none_or(|now| managed && now.closed);
    if opens && was_live && !yes.was_closed {
        return Err(changed());
    }
    let mut sign_in = None;
    if shuts {
        let asked = asks(account).await?;
        if let Some(app) = &known
            && !managed
        {
            shut(account, app, &all, &asked).await?;
        }
        sign_in = closed.then_some(asked);
    }
    if (opens || (served && !kept_before))
        && !agreed(db, caller, (&view.place, view_id), now_ms).await?
    {
        return at_place(db, account, org_id, &view.place, now_ms).await;
    }
    let mut app = match known {
        Some(app) => app,
        None => {
            let named = (view.place.as_str(), view.title.as_str());
            place_app(db, account, org_id, named, None, now_ms).await?
        }
    };
    let sign_in_text = sign_in.as_ref().map(SignIn::to_json);
    let now_there = done(&all).next().filter(|now| now.kind != "off");
    // The same version again makes sense when the sign-in was set up anew meanwhile.
    if let Some(now) = now_there
        && now.view_id.as_deref() == Some(view_id)
        && now.sign_in == sign_in_text
    {
        if !managed || now.closed == shuts {
            return Err(conflict("already_live", "this version is live already"));
        }
        return turn_door(db, account, caller, (&app, &all), shuts, now_ms).await;
    }
    if !app.made
        && account
            .names()
            .await
            .map_err(|error| refused(&error))?
            .contains(&app.name)
    {
        // A first try that never got to Cloudflare left it its name, and somebody else has it now.
        let named = (view.place.as_str(), view.title.as_str());
        app = place_app(db, account, org_id, named, Some(&app), now_ms).await?;
    }
    let new = Release {
        number: 0,
        kind: "ship".to_owned(),
        version: 0,
        state: String::new(),
        view_id: Some(view_id.to_owned()),
        upload: None,
        server_upload: None,
        closed: shuts,
        // An update of one that is open leaves the door alone: only what two people said yes to opens it.
        door: match (managed, shuts) {
            (true, true) => Some("shut".to_owned()),
            (true, false) if opens => Some("open".to_owned()),
            _ => None,
        },
        wipe: false,
        sign_in: sign_in_text,
        checks: Value::from(checks_of(&view.files)).to_string(),
        words: None,
        by: None,
        user_id: None,
        at_ms: now_ms,
    };
    let first = !all.iter().any(|one| one.upload.is_some());
    let mut one = begin(db, caller, &app, &all, new).await?;
    // From here on a Worker of that name is this app's, also when no answer comes.
    let sql = "UPDATE live_apps SET made = 1, title = ? WHERE id = ?";
    let params = [view.title.as_str().into(), app.id.as_str().into()];
    db.execute(sql, &params).await.map_err(failed)?;
    app.title = view.title;
    let sent = async {
        // The server first: the front that is made next binds it.
        let server = if served {
            Some(send_server(account, &app, &view.server).await?)
        } else {
            None
        };
        // A version of files alone leaves the server of the one before it where it is.
        let there = served || closed && account.names().await?.contains(&server_of(&app.name));
        let front = sign_in.as_ref().map(|sign_in| (sign_in, there));
        let front = account.upload(&app.name, &view.files, front, first).await?;
        Ok::<_, Refusal>((front, server))
    };
    match sent.await {
        Ok((upload, server)) => {
            let sql = "UPDATE live_releases SET upload = ?, server_upload = ? \
                 WHERE app_id = ? AND number = ?";
            let params = [
                upload.as_str().into(),
                Param::opt(server.as_deref()),
                app.id.as_str().into(),
                one.number.into(),
            ];
            db.execute(sql, &params).await.map_err(failed)?;
            one.upload = Some(upload);
            one.server_upload = server;
            turn(db, account, (org_id, &app), &mut one).await?;
            // An update of files alone leaves the ask for the first version that keeps things.
            if one.state != "failed" && (opens || served || !was_live) {
                forget_ask(db, org_id, &view.place).await?;
            }
        }
        // Nothing public changes by an upload, so there is nothing to find out.
        Err(refusal) => {
            end(db, org_id, &app, &mut one, Err(refusal.to_string())).await?;
        }
    }
    state(db, account, (org_id, &app), now_ms).await
}

/// Who wants what the app saved deleted, `{by, at_ms}`, or `null`. It waits for a second person's yes so long.
const WIPE_ASK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

async fn wipe_asked(
    db: &impl Db,
    app: &App,
    all: &[Release],
    now_ms: i64,
) -> Result<Value, ApiError> {
    // An ask from before it was last there says nothing about what was saved since.
    let Some(off) = done(all).next().filter(|now| now.kind == "off") else {
        return Ok(Value::Null);
    };
    let from = off.at_ms.max(now_ms - WIPE_ASK_MS);
    let sql = "SELECT a.wipe_user_id, a.wipe_at_ms, u.display_name AS by_name FROM live_apps a \
         JOIN members m ON m.org_id = a.org_id AND m.user_id = a.wipe_user_id \
           AND m.role IN ('owner', 'admin') \
         JOIN users u ON u.id = a.wipe_user_id WHERE a.id = ? AND a.wipe_at_ms >= ?";
    let of = [app.id.as_str().into(), from.into()];
    let rows = db.query(sql, &of).await.map_err(failed)?;
    Ok(rows.first().map_or(Value::Null, |row| {
        json!({ "by": { "id": row["wipe_user_id"], "name": row["by_name"] }, "at_ms": row["wipe_at_ms"] })
    }))
}

async fn ask_wipe(db: &impl Db, app: &App, by: Option<(&str, i64)>) -> Result<(), ApiError> {
    let sql = "UPDATE live_apps SET wipe_user_id = ?, wipe_at_ms = ? WHERE id = ?";
    let params = [
        Param::opt(by.map(|(user, _)| user)),
        by.map_or(Param::Null, |(_, at)| at.into()),
        app.id.as_str().into(),
    ];
    db.execute(sql, &params).await.map(drop).map_err(failed)
}

/// `POST /v1/live/{app_id}/wipe {yes}`: deletes what people saved in an app, for good, once it is off the
/// internet. It takes the yes of two people where two can give it; `yes: false` takes the ask back. Its
/// versions with a server go with it: the next one that goes live starts empty. Answers how it stands then.
pub async fn wipe<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    (app_id, yes): (&str, bool),
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Admin)?;
    let org_id = caller.org_id.as_str();
    let app = app_by(db, org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, (org_id, &app), &mut all, now_ms).await?;
    if !yes {
        ask_wipe(db, &app, None).await?;
        return state(db, account, (org_id, &app), now_ms).await;
    }
    if !kept(&all) {
        return Err(conflict("nothing_kept", "this app has nothing saved"));
    }
    let off = done(&all).next().filter(|now| now.kind == "off");
    let Some(off) = off.filter(|_| all[0].state != "sending") else {
        return Err(conflict(
            "still_live",
            "take the app off the internet first, then delete what it saved",
        ));
    };
    let sql = "SELECT COUNT(*) AS n FROM members WHERE org_id = ? AND role IN ('owner', 'admin')";
    let rows = db.query(sql, &[org_id.into()]).await.map_err(failed)?;
    let people = rows.first().map_or(Ok(0), |row| int(row, "n"));
    let asked = wipe_asked(db, &app, &all, now_ms).await?;
    let second = asked["by"]["id"]
        .as_str()
        .is_some_and(|by| by != caller.user_id);
    if people.map_err(failed)? > 1 && !second {
        ask_wipe(db, &app, Some((&caller.user_id, now_ms))).await?;
        let event = Event::by(
            caller,
            "app.live_wipe_ask",
            "live_app",
            app_id,
            "",
            json!({}),
        );
        audit::record(db, &event).await?;
        return state(db, account, (org_id, &app), now_ms).await;
    }
    let new = Release {
        at_ms: now_ms,
        door: None,
        wipe: true,
        ..off.clone()
    };
    let mut one = begin(db, caller, &app, &all, new).await?;
    erase(db, account, (org_id, &app), &mut one).await?;
    state(db, account, (org_id, &app), now_ms).await
}

/// Deletes what the app saved, for the release that is to. Without an answer it stays on its way, and a later
/// look does it again: what is gone already is no fault.
async fn erase<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    (org_id, app): (&str, &App),
    one: &mut Release,
) -> Result<(), ApiError> {
    if !still_sending(db, app, one.number).await? {
        return Ok(());
    }
    let why = match account.is_open(&app.name).await {
        Ok(false) | Err(Refusal::Gone) => match account.wipe(&app.name).await {
            Ok(()) => None,
            Err(Refusal::Silent) => return Ok(()),
            Err(refusal) => Some(refusal.to_string()),
        },
        Ok(true) => Some("It is on the internet still, so nothing was deleted.".to_owned()),
        Err(refusal) => Some(refusal.to_string()),
    };
    if let Some(why) = why {
        return end(db, org_id, app, one, Err(why)).await.map(drop);
    }
    // Nothing of them can be put back: their server is gone, and the front asks it.
    let sql = "UPDATE live_releases SET upload = NULL, server_upload = NULL \
         WHERE app_id = ? AND sign_in IS NOT NULL AND number <= ?";
    let of = [app.id.as_str().into(), one.number.into()];
    db.execute(sql, &of).await.map_err(failed)?;
    ask_wipe(db, app, None).await?;
    end(db, org_id, app, one, Ok("live")).await.map(drop)
}

/// Changes who gets in and nothing else: the version that is live goes live again with its other door.
async fn turn_door<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    (app, all): (&App, &[Release]),
    shuts: bool,
    now_ms: i64,
) -> Result<Value, ApiError> {
    let org_id = caller.org_id.as_str();
    let now = done(all).next().ok_or_else(changed)?;
    let new = Release {
        kind: "ship".to_owned(),
        at_ms: now_ms,
        closed: shuts,
        door: Some(if shuts { "shut" } else { "open" }.to_owned()),
        ..now.clone()
    };
    let mut one = begin(db, caller, app, all, new).await?;
    turn(db, account, (org_id, app), &mut one).await?;
    state(db, account, (org_id, app), now_ms).await
}

/// `POST /v1/live/{app_id}/door {everyone, instead_of}`: opens a live app to everybody, or to the people on
/// the list alone. Opening takes two people like going live does. One that keeps what people save is never
/// opened. Answers how it stands then.
pub async fn door<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    caller: &Principal,
    (app_id, everyone, instead_of): (&str, bool, Option<i64>),
    now_ms: i64,
) -> Result<Value, ApiError> {
    caller.require(Role::Member)?;
    let org_id = caller.org_id.as_str();
    let app = app_by(db, org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, (org_id, &app), &mut all, now_ms).await?;
    still(&all, instead_of)?;
    let Some(now) = done(&all).next().filter(|now| now.kind != "off") else {
        return Err(conflict("not_live", "it isn't on the internet"));
    };
    if !people::is_managed(db).await? {
        return Err(conflict(
            "no_gate",
            "this Laelaps may not change who gets in at Cloudflare yet",
        ));
    }
    if everyone && keeps(&all) {
        return Err(conflict(
            "keeps",
            "this app keeps what people save, so it is only for the people on the list",
        ));
    }
    // One that wasn't seen shut yet can be shut once more.
    if now.closed != everyone && (everyone || now.state == "live") {
        return state(db, account, (org_id, &app), now_ms).await;
    }
    if everyone {
        let Some(view_id) = &now.view_id else {
            return Err(changed());
        };
        if !agreed(db, caller, (&app.place, view_id), now_ms).await? {
            return state(db, account, (org_id, &app), now_ms).await;
        }
    } else {
        asks(account).await?;
    }
    turn_door(db, account, caller, (&app, &all), !everyone, now_ms).await
}

/// The sign-in that Cloudflare asks for at a new app's address. Without one no app with a server goes live.
async fn asks<H: Host>(account: &Account<H>) -> Result<SignIn, ApiError> {
    match account.door().await.map_err(|error| refused(&error))? {
        Door::Asks(sign_in) => Ok(sign_in),
        Door::Open => Err(conflict(
            "no_sign_in",
            "this app keeps what people save, and Cloudflare asks nobody to sign in at a new app's address \
             yet, so anybody could open it. Whoever looks after Laelaps has to switch that sign-in on",
        )),
        Door::New => Err(conflict(
            "door_new",
            "before the first app with a server goes live, Laelaps looks whether Cloudflare keeps strangers \
             out. That takes about two minutes, once. Press again then",
        )),
    }
}

/// Refuses an app whose own address lets everybody in, by a rule that was made for it at Cloudflare: with its
/// server it would stay shut to all, since nobody is asked to sign in there.
async fn shut<H: Host>(
    account: &Account<H>,
    app: &App,
    all: &[Release],
    sign_in: &SignIn,
) -> Result<(), ApiError> {
    if done(all).next().is_none_or(|now| now.kind == "off") {
        return Ok(());
    }
    let fresh = new_id("v")?;
    let url = format!("{}/?{fresh}", app.url.trim_end_matches('/'));
    let page = account.host.page(&url).await;
    let page = page.map_err(|_| refused(&Refusal::Silent))?;
    if page.status != 200 || SignIn::asked(&page).as_ref() == Some(sign_in) {
        return Ok(());
    }
    Err(conflict(
        "open_to_all",
        "a version with a server is only for the people who sign in, and Cloudflare has a rule that lets \
         everybody into this app. Take that rule away first, then press again",
    ))
}

/// Uploads the app's server. Its Worker is made when there is none: the first time, and after somebody
/// deleted it with what the app kept. A try that got no answer may have made it.
async fn send_server<H: Host>(
    account: &Account<H>,
    app: &App,
    modules: &[Sending],
) -> Result<String, Refusal> {
    let name = server_of(&app.name);
    let made = account.names().await?.contains(&name);
    account.upload_server(&app.name, modules, !made).await
}

/// Keeps everybody out but the people on the list, where the release is to.
async fn shut_door<H: Host>(account: &Account<H>, app: &App, one: &Release) -> Result<(), Refusal> {
    if one.door.as_deref() != Some("shut") {
        return Ok(());
    }
    account.for_all(&app.name, &app.title, false).await
}

/// Lets everybody in, where the release is to. Its files are there by then, so when that can't be done the app
/// is live for the people on the list, and says so.
async fn open_door<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    one: &mut Release,
) -> Result<(), ApiError> {
    if one.door.as_deref() != Some("open") || !still_sending(db, app, one.number).await? {
        return Ok(());
    }
    let opened = account.for_all(&app.name, &app.title, true).await;
    // It took so long that it counted as cut off, and somebody shut the app since.
    let all = releases(db, &app.id).await?;
    let newest = all.iter().find(|other| other.state != "failed");
    if newest.is_some_and(|other| other.number != one.number && other.closed) {
        // Should this fail, the next look sees the app open and says so.
        let _ = account.for_all(&app.name, &app.title, false).await;
        return Ok(());
    }
    let Err(refusal) = opened else {
        return Ok(());
    };
    if account.is_for_all(&app.name).await == Ok(true) {
        return Ok(());
    }
    if refusal == Refusal::Gate {
        people::was_refused(db).await?;
    }
    one.door = None;
    one.closed = true;
    one.words = Some(format!(
        "It is live, but only for the people on the list: it couldn't be opened to everyone. {refusal}"
    ));
    Ok(())
}

/// Does what is public of a release, and ends it once it is known how it went.
async fn turn<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    (org_id, app): (&str, &App),
    one: &mut Release,
) -> Result<(), ApiError> {
    let name = app.name.as_str();
    let result = if one.kind == "off" {
        account.open(name, false).await
    } else {
        let upload = one.upload.clone().unwrap_or_default();
        // It took so long that it counts as cut off, and others may have gone on since.
        if !still_sending(db, app, one.number).await? {
            return Ok(());
        }
        let mut result = Ok(());
        // Shut before what is new gets there, and opened after it.
        match shut_door(account, app, one).await {
            Ok(()) => {}
            // It may be: the next looks find out.
            Err(Refusal::Silent) => return Ok(()),
            Err(refusal) => {
                if refusal == Refusal::Gate {
                    people::was_refused(db).await?;
                }
                let words = refusal.to_string();
                return end(db, org_id, app, one, Err(words)).await.map(drop);
            }
        }
        // An app's server before its page: an old page meets a new server sooner than the reverse.
        if let Some(server) = &one.server_upload {
            result = put(account, &server_of(name), server).await;
            if result.is_ok() && !still_sending(db, app, one.number).await? {
                return Ok(());
            }
        }
        if result.is_ok() {
            result = put(account, name, &upload).await;
        }
        if result.is_ok() {
            if !still_sending(db, app, one.number).await? {
                return Ok(());
            }
            result = account.open(name, true).await;
        }
        result
    };
    let to = match result {
        Ok(()) => Ok(arrived(one)),
        Err(refusal) => match there(account, app, one).await {
            Some(true) => Ok(arrived(one)),
            // It may still go through: the next looks find out.
            Some(false) if refusal == Refusal::Silent => return Ok(()),
            None => return Ok(()),
            Some(false) => Err(mend(db, account, app, one, refusal.to_string()).await?),
        },
    };
    if to.is_ok() {
        open_door(db, account, app, one).await?;
    }
    end(db, org_id, app, one, to).await.map(drop)
}

/// Before a release ends as failed, for `why`, with its server there already: the page that is still live
/// gets its own server back. Answers what people are told.
async fn mend<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    app: &App,
    failed: &Release,
    why: String,
) -> Result<String, ApiError> {
    if failed.server_upload.is_none() {
        return Ok(why);
    }
    let all = releases(db, &app.id).await?;
    let Some(server) = done(&all).next().and_then(|now| now.server_upload.clone()) else {
        return Ok(why);
    };
    let name = server_of(&app.name);
    for _ in 0..2 {
        if put(account, &name, &server).await.is_ok() {
            return Ok(why);
        }
    }
    Ok(format!(
        "{why} The app's page is the old one, and its server may be the new one. Put a version live to set that right."
    ))
}

/// Makes `version` the one that answers, unless it is.
async fn put<H: Host>(account: &Account<H>, name: &str, version: &str) -> Result<(), Refusal> {
    match account.deployed(name).await {
        Ok(Some(there)) if there == version => Ok(()),
        _ => account.deploy(name, version).await,
    }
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
    let org_id = caller.org_id.as_str();
    let app = app_by(db, org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, (org_id, &app), &mut all, now_ms).await?;
    let Some(back) = before(&all) else {
        return Err(conflict(
            "nothing_before",
            "nothing was live before this. You can take it off the internet",
        ));
    };
    if back.version != to {
        return Err(changed());
    }
    if let Some(its) = back.sign_in.as_deref().and_then(SignIn::from_json)
        && matches!(account.door().await, Ok(Door::Asks(now)) if now != its)
    {
        return Err(conflict(
            "sign_in_changed",
            "the sign-in at Cloudflare was set up anew since that version was live, so nobody could open it. \
             Put it live again from the task that built it",
        ));
    }
    // It changes the files, and not who gets in: that is Cloudflare's rule for the address, as it is now. One
    // of files alone that was shut may be on its way to that still.
    let closed = back.sign_in.is_some() || done(&all).next().is_some_and(|now| now.closed);
    let shuts = closed && back.sign_in.is_none() && people::is_managed(db).await?;
    let new = Release {
        kind: "undo".to_owned(),
        at_ms: now_ms,
        closed,
        door: shuts.then(|| "shut".to_owned()),
        wipe: false,
        ..back.clone()
    };
    let mut one = begin(db, caller, &app, &all, new).await?;
    turn(db, account, (org_id, &app), &mut one).await?;
    state(db, account, (org_id, &app), now_ms).await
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
    let org_id = caller.org_id.as_str();
    let app = app_by(db, org_id, app_id).await?;
    let mut all = releases(db, &app.id).await?;
    settle(db, account, (org_id, &app), &mut all, now_ms).await?;
    let now = done(&all).next().filter(|now| now.kind != "off");
    // Whatever is known here, one that answers can be taken off.
    let last = match now {
        Some(now) => Some(now),
        None if account.is_open(&app.name).await == Ok(true) => all.first(),
        None => None,
    };
    let Some(last) = last else {
        return Err(conflict("not_live", "it isn't on the internet"));
    };
    let new = Release {
        kind: "off".to_owned(),
        at_ms: now_ms,
        door: None,
        wipe: false,
        ..last.clone()
    };
    let mut one = begin(db, caller, &app, &all, new).await?;
    turn(db, account, (org_id, &app), &mut one).await?;
    state(db, account, (org_id, &app), now_ms).await
}
