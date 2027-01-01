//! How an invited person joins (AUTH-010): GitHub sign-in (`auth::github`) finds the open invite
//! for the account GitHub vouches for, and only then makes the person and their membership.
//!
//! An invite made with the account's numeric id (`github_id`) is that account's, whatever it is
//! called now. One without it is taken by login, only while younger than
//! [`LINK_BY_LOGIN_MAX_AGE_MS`]: a login that was given up can be registered by someone else.
//! The inviter must still be in the org with a role that may invite.

use serde_json::json;

use super::db_failure;
use crate::audit::{self, Event};
use crate::auth::github::{GithubUser, LINK_BY_LOGIN_MAX_AGE_MS};
use crate::auth::token::new_id;
use crate::db::{Db, DbError, Param, opt_text, text};
use crate::threads::ApiError;

/// Takes the open invite of `account`, if there is one: `(user, org)`. `known` is the user who has
/// this GitHub account already (removed from the org earlier, or a member of another one).
pub async fn accept(
    db: &impl Db,
    account: &GithubUser,
    known: Option<&str>,
    now_ms: i64,
) -> Result<Option<(String, String)>, ApiError> {
    let rows = db
        .query(
            "SELECT i.id, i.org_id, i.role, i.invited_by_user_id, i.apps_email FROM org_invites i \
             JOIN members m ON m.org_id = i.org_id AND m.user_id = i.invited_by_user_id \
               AND m.role IN ('owner', 'admin') \
             WHERE i.accepted_at_ms IS NULL AND i.revoked_at_ms IS NULL AND i.expires_at_ms > ?1 \
               AND (i.github_id = ?2 OR (i.github_id IS NULL AND i.github_login = lower(?3) \
                    AND i.created_at_ms > ?4)) \
             ORDER BY i.created_at_ms DESC, i.id LIMIT 1",
            &[
                now_ms.into(),
                account.id.into(),
                account.login.as_str().into(),
                (now_ms - LINK_BY_LOGIN_MAX_AGE_MS).into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let invite = text(row, "id").map_err(db_failure)?;
    let org = text(row, "org_id").map_err(db_failure)?;
    let role = text(row, "role").map_err(db_failure)?;
    let invited_by = opt_text(row, "invited_by_user_id").map_err(db_failure)?;
    let apps_email = opt_text(row, "apps_email").map_err(db_failure)?;
    // One sign-in wins it.
    let taken = db
        .execute(
            "UPDATE org_invites SET accepted_at_ms = ? WHERE id = ? AND accepted_at_ms IS NULL \
             AND revoked_at_ms IS NULL",
            &[now_ms.into(), invite.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    if taken != 1 {
        return Ok(None);
    }
    let user = match known {
        Some(user) => user.to_owned(),
        None => new_id("usr")?,
    };
    let joined = async {
        if known.is_none() {
            // Whoever held the login before loses it: a login moves with its account.
            db.execute(
                "UPDATE users SET github_login = NULL WHERE lower(github_login) = lower(?)",
                &[account.login.as_str().into()],
            )
            .await?;
            db.execute(
                "INSERT INTO users (id, display_name, github_id, github_login) VALUES (?, ?, ?, ?)",
                &[
                    user.as_str().into(),
                    account.shown_name().into(),
                    account.id.into(),
                    account.login.as_str().into(),
                ],
            )
            .await?;
        }
        // Somebody who is a member already keeps the role they have.
        db.execute(
            "INSERT INTO members (org_id, user_id, role, apps_email) VALUES (?, ?, ?, ?) \
             ON CONFLICT (org_id, user_id) DO NOTHING",
            &[
                org.as_str().into(),
                user.as_str().into(),
                role.as_str().into(),
                Param::opt(apps_email.as_deref()),
            ],
        )
        .await?;
        db.execute(
            "UPDATE org_invites SET accepted_user_id = ? WHERE id = ?",
            &[user.as_str().into(), invite.as_str().into()],
        )
        .await
    }
    .await;
    let recorded = match joined {
        Ok(_) => {
            let event = Event {
                org_id: &org,
                actor_user_id: &user,
                actor_device_id: "",
                action: "member.join",
                target_kind: "invite",
                target_id: &invite,
                request_id: "",
                detail: json!({
                    "github_login": account.login,
                    "role": role,
                    "invited_by": invited_by,
                }),
            };
            audit::record(db, &event).await
        }
        Err(error) => Err(db_failure(error)),
    };
    if let Err(error) = recorded {
        let _ = undo(db, &invite, known.is_none().then_some(user.as_str())).await;
        return Err(error);
    }
    Ok(Some((user, org)))
}

/// Puts the invite back, and takes away the person it made (their membership goes with them).
async fn undo(db: &impl Db, invite: &str, made: Option<&str>) -> Result<(), DbError> {
    if let Some(user) = made {
        db.execute("DELETE FROM users WHERE id = ?", &[user.into()])
            .await?;
    }
    db.execute(
        "UPDATE org_invites SET accepted_at_ms = NULL, accepted_user_id = NULL WHERE id = ?",
        &[invite.into()],
    )
    .await
    .map(drop)
}
