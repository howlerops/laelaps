//! Who may open live apps (APP-010): the members of this Laelaps, each by one address. This is the one
//! place where it is decided; Cloudflare's list is made from it ([`sync`]), and each app's own check takes
//! whom Cloudflare signed in.
//!
//! A change here counts once Cloudflare has it, and a call can fail. So nothing is remembered as done that
//! wasn't: what Cloudflare has is kept beside what it should have (`apps_gate`), and every few minutes, at
//! each change and whenever somebody looks, the two are compared. Somebody who was taken off the list could
//! go on with the sign-in they have, so those are ended, and that too is tried until it is done.

use serde_json::{Value, json};

use super::cloudflare::{Account, Host, Refusal};
use super::failed;
use crate::auth::Principal;
use crate::db::{Db, Role, Row, int, opt_text, text};
use crate::threads::ApiError;

/// Cloudflare is asked again after this long, also when nothing changed here: somebody may have there.
const ASK_MS: i64 = 60 * 60 * 1000;
/// How often a list that changed on the way is taken anew.
const TURNS: usize = 4;
/// A call to Cloudflare is given up before this, so a list that somebody else began to write has landed then.
const LANDED_MS: i64 = 2 * 60 * 1000;

/// The address of each member, sorted. The one they sign in here with counts where no other was given, and for
/// an owner it always does: nothing that is done here takes it off the list.
async fn wanted(db: &impl Db) -> Result<Vec<String>, ApiError> {
    let sql = "SELECT lower(trim(COALESCE(m.apps_email, u.email, ''))) AS email \
         FROM members m JOIN users u ON u.id = m.user_id \
         UNION SELECT lower(trim(COALESCE(u.email, ''))) \
         FROM members m JOIN users u ON u.id = m.user_id WHERE m.role = 'owner'";
    let rows = db.query(sql, &[]).await.map_err(failed)?;
    let all: Result<Vec<String>, _> = rows.iter().map(|row| text(row, "email")).collect();
    let mut all = all.map_err(failed)?;
    // One that Cloudflare doesn't take would keep every other change of the list from it.
    all.retain(|email| crate::members::is_address(email));
    all.sort();
    Ok(all)
}

/// Whether an owner is among `people`. A list without one is never written, whatever became of the members.
async fn has_owner(db: &impl Db, people: &[String]) -> Result<bool, ApiError> {
    let sql = "SELECT lower(trim(COALESCE(m.apps_email, u.email, ''))) AS email \
         FROM members m JOIN users u ON u.id = m.user_id WHERE m.role = 'owner'";
    let rows = db.query(sql, &[]).await.map_err(failed)?;
    let owners: Result<Vec<String>, _> = rows.iter().map(|row| text(row, "email")).collect();
    Ok(owners
        .map_err(failed)?
        .iter()
        .any(|one| people.contains(one)))
}

/// What is known of the account's gate.
struct Known {
    managed: bool,
    listed: Vec<String>,
    revoke: i64,
    dirty: i64,
    dirty_at_ms: i64,
    refused: bool,
    words: Option<String>,
    asked_at_ms: i64,
}

async fn known(db: &impl Db) -> Result<Known, ApiError> {
    let sql = "SELECT managed, listed, revoke, dirty, dirty_at_ms, refused, words, asked_at_ms FROM apps_gate WHERE id = 1";
    let rows = db.query(sql, &[]).await.map_err(failed)?;
    let one = |row: &Row| {
        Ok(Known {
            managed: int(row, "managed")? != 0,
            listed: serde_json::from_str(&text(row, "listed")?).unwrap_or_default(),
            revoke: int(row, "revoke")?,
            dirty: int(row, "dirty")?,
            dirty_at_ms: int(row, "dirty_at_ms")?,
            refused: int(row, "refused")? != 0,
            words: opt_text(row, "words")?,
            asked_at_ms: int(row, "asked_at_ms")?,
        })
    };
    let row = rows
        .first()
        .ok_or_else(|| ApiError::internal("apps: no gate"))?;
    one(row).map_err(failed)
}

/// Whether Laelaps may change who gets in, when Cloudflare was last asked.
pub async fn is_managed(db: &impl Db) -> Result<bool, ApiError> {
    let known = known(db).await?;
    Ok(known.managed && !known.refused)
}

/// Cloudflare refused it just now. Who gets in stays as it is there, and apps go live as they do without
/// the permission, until a look finds it is back.
pub async fn was_refused(db: &impl Db) -> Result<(), ApiError> {
    let sql = "UPDATE apps_gate SET refused = 1, asked_at_ms = 0 WHERE id = 1";
    db.execute(sql, &[]).await.map(drop).map_err(failed)
}

/// Notes that somebody is taken off the list, so that sign-ins have to be ended.
async fn somebody_goes(db: &impl Db) -> Result<(), ApiError> {
    let sql = "UPDATE apps_gate SET revoke = revoke + 1 WHERE id = 1";
    db.execute(sql, &[]).await.map(drop).map_err(failed)
}

/// Why a try failed, and whether Cloudflare showed its list before that.
struct Stopped {
    refusal: Refusal,
    shown: bool,
}

/// One try to make Cloudflare's list the one here. Answers what it has now, and counts what it wrote.
async fn bring<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    (managed, now_ms): (bool, i64),
    writes: &mut i64,
) -> Result<Result<Vec<String>, Stopped>, ApiError> {
    let stopped = |refusal, shown| Ok(Err(Stopped { refusal, shown }));
    for _ in 0..TURNS {
        let guard = match account.guard().await {
            Ok(guard) => guard,
            Err(refusal) => return stopped(refusal, false),
        };
        // Read after Cloudflare's, and once more when it was written: of two at once the last one sees both.
        let people = wanted(db).await?;
        // The first time, whoever was put there by hand stays until they are a member here too.
        if !managed && guard.loses(&people) {
            let why = "its list has somebody who is no member here. Add them here, or take them off there";
            return stopped(Refusal::Said(why.to_owned()), false);
        }
        if !has_owner(db, &people).await? {
            let why =
                "no owner of this Laelaps has an address here, and the list never goes without one";
            return stopped(Refusal::Said(why.to_owned()), managed);
        }
        let goes = guard.loses(&people);
        if guard.differs(&people) {
            let sql = "UPDATE apps_gate SET dirty = dirty + 1, dirty_at_ms = ? WHERE id = 1";
            db.execute(sql, &[now_ms.into()]).await.map_err(failed)?;
            *writes += 1;
        }
        // Before, should this be cut off. And after: until then whoever goes could sign in again, also when
        // somebody else ended all sign-ins in between.
        if goes {
            somebody_goes(db).await?;
        }
        let changed = match account.admit(&guard, &people).await {
            Ok(changed) => changed,
            Err(refusal) => return stopped(refusal, true),
        };
        if goes {
            somebody_goes(db).await?;
        }
        let due = known(db).await?.revoke;
        if due > 0 {
            if let Err(refusal) = account.sign_out_all(&guard).await {
                return stopped(refusal, true);
            }
            let sql = "UPDATE apps_gate SET revoke = 0 WHERE id = 1 AND revoke = ?";
            db.execute(sql, &[due.into()]).await.map_err(failed)?;
        }
        if !changed || wanted(db).await? == people {
            return Ok(Ok(people));
        }
    }
    stopped(Refusal::Silent, true)
}

/// Brings Cloudflare's list in step with the one here, where that is due.
pub async fn sync<H: Host>(
    db: &impl Db,
    account: &Account<H>,
    now_ms: i64,
) -> Result<(), ApiError> {
    let was = known(db).await?;
    let people = wanted(db).await?;
    let differs = was.managed && (was.listed != people || was.revoke > 0 || was.dirty > 0);
    if !differs && was.words.is_none() && now_ms - was.asked_at_ms < ASK_MS {
        return Ok(());
    }
    let mut writes = 0;
    let tried = bring(db, account, (was.managed, now_ms), &mut writes).await?;
    let mut refused = false;
    let (managed, listed, words) = match tried {
        Ok(listed) => (true, listed, None),
        Err(Stopped { refusal, shown }) => {
            refused = refusal == Refusal::Gate;
            // Nobody allowed it yet: that is how it is set up, and no fault. Once it was allowed, it is one.
            let fault = was.managed || shown || !refused;
            let words = fault.then(|| refusal.to_string());
            (was.managed || shown, was.listed, words)
        }
    };
    // What a try that was cut off wrote is known only once one got through with nobody else at it, and with
    // nothing of it on its way any more.
    let landed = was.dirty == 0 || now_ms - was.dirty_at_ms > LANDED_MS;
    let sql = "UPDATE apps_gate SET managed = ?1, listed = ?2, words = ?3, asked_at_ms = ?4, refused = ?7, \
         dirty = CASE WHEN ?3 IS NULL AND dirty = ?5 AND ?6 THEN 0 ELSE dirty END WHERE id = 1";
    let params = [
        i64::from(managed).into(),
        json!(listed).to_string().into(),
        crate::db::Param::opt(words.as_deref()),
        now_ms.into(),
        (was.dirty + writes).into(),
        i64::from(landed).into(),
        i64::from(refused).into(),
    ];
    db.execute(sql, &params).await.map(drop).map_err(failed)
}

/// `GET /v1/live/people`: `{set_up, managed, in_step, words}`, after a look; `POST` (admin) asks
/// Cloudflare whatever was known. Each person's address is with the members.
pub async fn state<H: Host>(
    db: &impl Db,
    account: Option<&Account<H>>,
    caller: &Principal,
    (anew, now_ms): (bool, i64),
) -> Result<Value, ApiError> {
    caller.require(Role::Viewer)?;
    let Some(account) = account else {
        return Ok(json!({ "set_up": false, "managed": false, "in_step": false, "words": null }));
    };
    if anew {
        caller.require(Role::Admin)?;
        let sql = "UPDATE apps_gate SET asked_at_ms = 0 WHERE id = 1";
        db.execute(sql, &[]).await.map_err(failed)?;
    }
    sync(db, account, now_ms).await?;
    let now = known(db).await?;
    let in_step = now.managed
        && now.words.is_none()
        && now.revoke == 0
        && now.dirty == 0
        && now.listed == wanted(db).await?;
    Ok(json!({ "set_up": true, "managed": now.managed, "in_step": in_step, "words": now.words }))
}
