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
/// What is on the list when nobody here has an address: Cloudflare takes no empty one, and mail to this goes
/// nowhere.
const NOBODY: &str = "nobody@laelaps.invalid";

/// The address of each member, sorted. The one they sign in here with counts where no other was given.
async fn wanted(db: &impl Db) -> Result<Vec<String>, ApiError> {
    let sql = "SELECT DISTINCT lower(trim(COALESCE(m.apps_email, u.email))) AS email \
         FROM members m JOIN users u ON u.id = m.user_id \
         WHERE COALESCE(m.apps_email, u.email, '') <> '' ORDER BY 1";
    let rows = db.query(sql, &[]).await.map_err(failed)?;
    let all: Result<Vec<String>, _> = rows.iter().map(|row| text(row, "email")).collect();
    let mut all = all.map_err(failed)?;
    all.sort();
    Ok(all)
}

/// What is known of the account's gate.
struct Known {
    managed: bool,
    listed: Vec<String>,
    revoke: i64,
    dirty: i64,
    words: Option<String>,
    asked_at_ms: i64,
}

async fn known(db: &impl Db) -> Result<Known, ApiError> {
    let sql =
        "SELECT managed, listed, revoke, dirty, words, asked_at_ms FROM apps_gate WHERE id = 1";
    let rows = db.query(sql, &[]).await.map_err(failed)?;
    let one = |row: &Row| {
        Ok(Known {
            managed: int(row, "managed")? != 0,
            listed: serde_json::from_str(&text(row, "listed")?).unwrap_or_default(),
            revoke: int(row, "revoke")?,
            dirty: int(row, "dirty")?,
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
    Ok(known(db).await?.managed)
}

async fn count(db: &impl Db, what: &str) -> Result<(), ApiError> {
    let sql = format!("UPDATE apps_gate SET {what} = {what} + 1 WHERE id = 1");
    db.execute(&sql, &[]).await.map(drop).map_err(failed)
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
    managed: bool,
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
        let mut list = people.clone();
        if list.is_empty() && managed {
            list.push(NOBODY.to_owned());
        }
        let goes = guard.loses(&list);
        if guard.differs(&list) {
            count(db, "dirty").await?;
            *writes += 1;
        }
        // Before, should this be cut off. And after: until then whoever goes could sign in again, also when
        // somebody else ended all sign-ins in between.
        if goes {
            count(db, "revoke").await?;
        }
        let changed = match account.admit(&guard, &list).await {
            Ok(changed) => changed,
            Err(refusal) => return stopped(refusal, true),
        };
        if goes {
            count(db, "revoke").await?;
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
    let (managed, listed, words) = match bring(db, account, was.managed, &mut writes).await? {
        Ok(listed) => (true, listed, None),
        // Nobody allowed it yet: that is how it is set up, and no fault. Once it was allowed, it is one.
        Err(Stopped {
            refusal: Refusal::Gate,
            shown: false,
        }) if !was.managed => (false, was.listed, None),
        Err(Stopped { refusal, shown }) => {
            (was.managed || shown, was.listed, Some(refusal.to_string()))
        }
    };
    // What a try that was cut off wrote is known only once one got through with nobody else at it.
    let sql = "UPDATE apps_gate SET managed = ?1, listed = ?2, words = ?3, asked_at_ms = ?4, \
         dirty = CASE WHEN ?3 IS NULL AND dirty = ?5 THEN 0 ELSE dirty END WHERE id = 1";
    let params = [
        i64::from(managed).into(),
        json!(listed).to_string().into(),
        crate::db::Param::opt(words.as_deref()),
        now_ms.into(),
        (was.dirty + writes).into(),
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
    let in_step =
        now.managed && now.revoke == 0 && now.dirty == 0 && now.listed == wanted(db).await?;
    Ok(json!({ "set_up": true, "managed": now.managed, "in_step": in_step, "words": now.words }))
}
