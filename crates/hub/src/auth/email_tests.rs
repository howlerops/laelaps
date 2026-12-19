//! Native tests of the email sign-in (`email.rs`) over the in-memory SQLite fake: the token's
//! life (hash only, single use, 15 minutes), the answer that never names the allowed address, the
//! rate limits, and who a redeemed token signs in. The live HTTP surface is `tests/email_signin.rs`.

use serde_json::{Value, json};

use super::authenticate;
use super::email::{
    SEND_COOLDOWN_MS, SENDS_PER_HOUR, TOKEN_TTL_MS, issue, link, message, normalize, purge, redeem,
    start, started_body,
};
use super::service::bootstrap;
use super::test_db::{Fake, T0, block_on, seed_org};
use super::token::hash_token;
use crate::db::Role;
use crate::devices::limits::{EMAIL_PER_IP_PER_MINUTE, ip_key};
use crate::threads::ApiError;

const ALLOWED: &str = "you@example.com";
const MINUTE: i64 = 60_000;

fn start_for(
    db: &Fake,
    email: &str,
    ip: Option<&str>,
    now: i64,
) -> Result<Option<String>, ApiError> {
    block_on(start(
        db,
        Some(ALLOWED),
        &json!({ "email": email }),
        ip,
        now,
        true,
    ))
    .and_then(|started| match started.allowed {
        // What the route does after its answer.
        Some(email) => block_on(issue(db, &email, now, true)),
        None => Ok(None),
    })
}

/// A fresh token for the allowed address, without the mail limits.
fn token_for(db: &Fake, now: i64) -> String {
    block_on(issue(db, ALLOWED, now, false))
        .expect("issue")
        .expect("a token for the allowed address")
}

fn redeem_at(db: &Fake, token: &str, now: i64) -> Result<Value, ApiError> {
    block_on(redeem(
        db,
        Some(ALLOWED),
        &json!({ "token": token }),
        now,
        "req_t",
    ))
}

#[test]
fn without_signin_email_both_routes_are_not_configured() {
    let db = Fake::new();
    for configured in [None, Some(""), Some("   ")] {
        let error = block_on(start(
            &db,
            configured,
            &json!({ "email": ALLOWED }),
            None,
            T0,
            true,
        ))
        .expect_err("no SIGNIN_EMAIL");
        assert_eq!((error.status, error.code), (503, "not_configured"));
        let error = block_on(redeem(&db, configured, &json!({ "token": "x" }), T0, "r"))
            .expect_err("no SIGNIN_EMAIL");
        assert_eq!(error.status, 503);
    }
}

#[test]
fn only_the_allowed_address_gets_a_token_and_only_its_hash_is_stored() {
    let db = Fake::new();
    for other in [
        "someone@example.com",
        "you@example.org",
        "you+x@example.com",
    ] {
        assert_eq!(
            start_for(&db, other, None, T0).expect("202"),
            None,
            "{other}"
        );
    }
    assert_eq!(db.count("SELECT COUNT(*) AS n FROM email_signin_tokens"), 0);
    // Trimmed and case-insensitive.
    let token = start_for(&db, "  You@Example.COM ", None, T0)
        .expect("202")
        .expect("token");
    assert!(token.starts_with("sml_") && token.len() == 68, "{token}");
    let rows =
        db.rows("SELECT token_hash, email, expires_at_ms, used_at_ms FROM email_signin_tokens");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["token_hash"], hash_token(&token));
    assert_eq!(rows[0]["email"], ALLOWED);
    assert_eq!(rows[0]["expires_at_ms"], T0 + TOKEN_TTL_MS);
    assert!(!format!("{rows:?}").contains(&token));
    // The answer does not depend on the address.
    assert_eq!(started_body()["status"], "sent");
    assert_eq!(started_body()["expires_in"], 900);
}

#[test]
fn a_malformed_address_is_invalid() {
    let db = Fake::new();
    for body in [
        json!({}),
        json!({ "email": "" }),
        json!({ "email": 3 }),
        json!({ "email": "nope" }),
    ] {
        let error = block_on(start(&db, Some(ALLOWED), &body, None, T0, true)).expect_err("400");
        assert_eq!(error.status, 400, "{body}");
    }
    let long = format!("{}@example.com", "a".repeat(400));
    assert_eq!(
        start_for(&db, &long, None, T0).expect_err("400").status,
        400
    );
}

#[test]
fn starts_are_limited_per_ip_and_an_ipv6_host_by_its_64() {
    let db = Fake::new();
    let ip = Some("203.0.113.7");
    for i in 0..EMAIL_PER_IP_PER_MINUTE {
        start_for(&db, "other@example.com", ip, T0 + i).expect("under the limit");
    }
    let error = start_for(&db, ALLOWED, ip, T0 + 10).expect_err("over the limit");
    assert_eq!((error.status, error.code), (429, "rate_limited"));
    // Another IP is not limited by the first one.
    assert!(
        start_for(&db, ALLOWED, Some("203.0.113.8"), T0 + 10)
            .expect("ok")
            .is_some()
    );

    // IPv6: every address of one /64 shares the count.
    assert_eq!(ip_key("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
    assert_eq!(ip_key("2001:db8:1:2:bbbb::9"), ip_key("2001:db8:1:2::5"));
    assert_ne!(ip_key("2001:db8:1:3::1"), ip_key("2001:db8:1:2::1"));
    assert_eq!(ip_key("::ffff:203.0.113.9"), "203.0.113.9");
    assert_eq!(ip_key("203.0.113.9"), "203.0.113.9");
    let db = Fake::new();
    for i in 0..EMAIL_PER_IP_PER_MINUTE {
        let rotated = format!("2001:db8:1:2::{:x}", i + 1);
        start_for(&db, "other@example.com", Some(&rotated), T0 + i).expect("under the limit");
    }
    let error = start_for(
        &db,
        "other@example.com",
        Some("2001:db8:1:2:ffff::1"),
        T0 + 10,
    )
    .expect_err("same /64");
    assert_eq!(error.status, 429);
}

#[test]
fn one_mail_per_cooldown_and_a_new_link_ends_the_older_ones() {
    let db = Fake::new();
    let first = start_for(&db, ALLOWED, None, T0)
        .expect("ok")
        .expect("a token");
    // Inside the cooldown: the same 202 from the route, but nothing is made or sent.
    assert_eq!(
        start_for(&db, ALLOWED, None, T0 + SEND_COOLDOWN_MS - 1).expect("202"),
        None
    );
    // After it: a fresh link, and the first one no longer works.
    let second = start_for(&db, ALLOWED, None, T0 + SEND_COOLDOWN_MS + 1)
        .expect("ok")
        .expect("a token");
    let at = T0 + SEND_COOLDOWN_MS + 2;
    assert_eq!(
        redeem_at(&db, &first, at).expect_err("replaced").status,
        410
    );
    redeem_at(&db, &second, at).expect("the newest link works");

    // The cooldown alone never reaches the hourly ceiling.
    const { assert!(60 * MINUTE / SEND_COOLDOWN_MS <= SENDS_PER_HOUR) };
    // The ceiling holds even if the cooldown is waited out.
    let db = Fake::new();
    for i in 0..SENDS_PER_HOUR {
        db.exec(&format!(
            "INSERT INTO email_signin_tokens (id, token_hash, email, created_at_ms, expires_at_ms) \
             VALUES ('est_{i}', '{:064x}', '{ALLOWED}', {}, {})",
            i,
            T0 - 10 * MINUTE - i,
            T0
        ));
    }
    assert_eq!(start_for(&db, ALLOWED, None, T0).expect("202"), None);
    assert!(
        start_for(&db, ALLOWED, None, T0 + 51 * MINUTE)
            .expect("ok")
            .is_some()
    );
}

#[test]
fn the_first_sign_in_on_an_empty_hub_makes_the_org_and_its_owner() {
    let db = Fake::new();
    let token = token_for(&db, T0);
    let session = redeem_at(&db, &token, T0 + MINUTE).expect("redeem");
    assert_eq!(session["role"], "owner");
    assert_eq!(session["org"]["name"], "Howlerops");
    assert_eq!(session["user"]["email"], ALLOWED);
    assert_eq!(session["user"]["display_name"], "you");
    let bearer = format!("Bearer {}", session["token"].as_str().expect("token"));
    let principal = block_on(authenticate(&db, Some(&bearer), false)).expect("session works");
    assert_eq!(principal.role, Role::Owner);
    assert_eq!(
        db.count("SELECT COUNT(*) AS n FROM audit_log WHERE action = 'auth.email.signin'"),
        1
    );
    // The bootstrap is taken: the operator's fallback now answers 409.
    let error = block_on(bootstrap(
        &db,
        Some("boot"),
        Some("Bearer boot"),
        &json!({ "org_name": "X", "user_name": "Y" }),
        "r",
    ))
    .expect_err("already bootstrapped");
    assert_eq!(error.status, 409);
}

#[test]
fn a_token_is_used_once_and_expires_after_15_minutes() {
    let db = Fake::new();
    let token = token_for(&db, T0);
    redeem_at(&db, &token, T0 + 1).expect("first use");
    let again = redeem_at(&db, &token, T0 + 2).expect_err("second use");
    assert_eq!((again.status, again.code), (410, "expired"));

    let late = token_for(&db, T0);
    let error = redeem_at(&db, &late, T0 + TOKEN_TTL_MS).expect_err("expired");
    assert_eq!(error.status, 410);
    for junk in [
        "",
        "sml_nothex",
        "smt_0000",
        &format!("sml_{}", "0".repeat(64)),
    ] {
        assert_eq!(
            redeem_at(&db, junk, T0).expect_err("junk").status,
            410,
            "{junk}"
        );
    }
    // The purge drops tokens past their expiry and the grace.
    block_on(purge(&db, T0 + TOKEN_TTL_MS + 10, 0)).expect("purge");
    assert_eq!(db.count("SELECT COUNT(*) AS n FROM email_signin_tokens"), 0);
}

#[test]
fn a_token_for_an_address_no_longer_allowed_is_refused() {
    let db = Fake::new();
    let token = token_for(&db, T0);
    let error = block_on(redeem(
        &db,
        Some("new@example.com"),
        &json!({ "token": token }),
        T0 + 1,
        "r",
    ))
    .expect_err("address changed");
    assert_eq!(error.status, 410);
}

#[test]
fn the_bootstrap_owner_without_an_email_gets_it_and_signs_in() {
    let db = Fake::new();
    let made = block_on(bootstrap(
        &db,
        Some("boot"),
        Some("Bearer boot"),
        &json!({ "org_name": "Acme", "user_name": "Boss" }),
        "r",
    ))
    .expect("bootstrap");
    let owner_id = made["user"]["id"].as_str().expect("owner id").to_owned();
    let session = redeem_at(&db, &token_for(&db, T0), T0 + 1).expect("linked");
    assert_eq!(session["user"]["id"], owner_id.as_str());
    assert_eq!(session["role"], "owner");
    assert_eq!(session["org"]["name"], "Acme");
    let rows = db.rows(&format!("SELECT email FROM users WHERE id = '{owner_id}'"));
    assert_eq!(rows[0]["email"], ALLOWED);
    // From now on the address finds the user directly.
    let again = redeem_at(&db, &token_for(&db, T0 + 2), T0 + 3).expect("existing");
    assert_eq!(again["user"]["id"], owner_id.as_str());
    assert_eq!(
        db.count("SELECT COUNT(*) AS n FROM users WHERE email IS NOT NULL"),
        1
    );
}

#[test]
fn nobody_is_picked_when_the_owner_is_not_unique_or_has_another_email() {
    let db = Fake::new();
    db.exec("INSERT INTO auth_bootstrap (id) VALUES (1)");
    seed_org(&db, "org_a", "usr_a");
    seed_org(&db, "org_b", "usr_b");
    let error = redeem_at(&db, &token_for(&db, T0), T0 + 1).expect_err("two owners");
    assert_eq!((error.status, error.code), (403, "forbidden"));

    let db = Fake::new();
    db.exec("INSERT INTO auth_bootstrap (id) VALUES (1)");
    seed_org(&db, "org_a", "usr_a");
    db.exec("UPDATE users SET email = 'boss@example.com' WHERE id = 'usr_a'");
    let error = redeem_at(&db, &token_for(&db, T0), T0 + 1).expect_err("another email");
    assert_eq!(error.status, 403);
    assert_eq!(
        db.count("SELECT COUNT(*) AS n FROM users WHERE email = 'you@example.com'"),
        0
    );
}

#[test]
fn the_link_and_the_mail() {
    assert_eq!(
        link("https://hub.example.com/", "sml_ab"),
        "https://hub.example.com/signin#token=sml_ab"
    );
    let (subject, text, html) = message("https://hub.example.com/signin#token=sml_ab");
    assert_eq!(subject, "Your Laelaps sign-in link");
    assert_eq!(
        (super::email::FROM_NAME, super::email::FROM_ADDRESS),
        ("Laelaps", "laelaps@howlerops.com")
    );
    for body in [&text, &html] {
        assert!(body.contains("Sign in to Laelaps:"));
        assert!(body.contains("https://hub.example.com/signin#token=sml_ab"));
        assert!(body.contains("expires in 15 minutes"));
        assert!(body.contains("If you didn't ask"));
    }
    assert!(message("https://x/\"<b>").2.contains("&quot;&lt;b&gt;"));
    assert_eq!(normalize("  A@B.Example "), "a@b.example");
}
