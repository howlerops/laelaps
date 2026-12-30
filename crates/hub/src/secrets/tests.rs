//! Native tests of the org credential routes over the real migrations (the HTTP surface is
//! `tests/org_settings.rs`).

use serde_json::{Value, json};

use super::envelope::{Keyring, MasterKey};
use super::{Revealed, gate, handle, reveal, rewrap_batch};
use crate::auth::Principal;
use crate::auth::service::issue_session;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::db::Db;
use crate::threads::ApiError;

const TOKEN: &str = "ghp_live0123456789abcdefSECRETVALUE";

fn keys(byte: u8, previous: Option<u8>) -> Keyring {
    Keyring {
        current: MasterKey::from_bytes([byte; 32]),
        previous: previous.map(|b| MasterKey::from_bytes([b; 32])),
    }
}

fn session(db: &Fake, owner: &Principal, role: &str) -> String {
    let body = json!({ "role": role, "display_name": role });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

fn call(
    db: &Fake,
    keys: Option<&Keyring>,
    bearer: &str,
    method: &str,
    path: &str,
    body: Value,
) -> Result<(u16, Value), ApiError> {
    block_on(async {
        let (caller, policy) = gate(db, Some(bearer), false, method, path).await?;
        handle(db, keys, &caller, &policy, method, &body, T0, "req_x").await
    })
}

/// Every text in every row of `table`, joined.
fn dump(db: &Fake, table: &str) -> String {
    block_on(db.query(&format!("SELECT * FROM {table}"), &[]))
        .expect("dump")
        .iter()
        .map(|row| serde_json::to_string(row).expect("row"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn admins_set_rotate_test_and_delete_and_no_value_is_stored_in_the_clear() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let member = session(&db, &owner, "member");
    let k = keys(1, None);

    for (method, path) in [("GET", "/v1/secrets"), ("PUT", "/v1/secrets/github")] {
        let error = call(&db, Some(&k), &member, method, path, json!({})).expect_err("403");
        assert_eq!(error.status, 403, "{method} {path}");
    }

    let body = json!({ "kind": "github_token", "value": TOKEN });
    let (status, created) =
        call(&db, Some(&k), &admin, "PUT", "/v1/secrets/github", body).expect("set");
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["secret"]["version"], 1);
    assert_eq!(created["secret"]["hint"], "ALUE");
    assert!(!created.to_string().contains("SECRETVALUE"));

    // Nowhere in D1 in the clear: not in the row, not in the audit log.
    for table in ["org_secrets", "audit_log"] {
        let all = dump(&db, table);
        assert!(
            !all.contains(TOKEN) && !all.contains("SECRETVALUE"),
            "{table}: {all}"
        );
    }
    assert_eq!(
        block_on(reveal(&db, &k, "org_a", "github")).expect("reveal"),
        Some(Revealed::Value(TOKEN.to_owned()))
    );

    let (_, tested) = call(
        &db,
        Some(&k),
        &admin,
        "POST",
        "/v1/secrets/github/test",
        Value::Null,
    )
    .expect("test");
    assert_eq!(tested["ok"], true, "{tested}");
    let (_, listed) = call(&db, Some(&k), &admin, "GET", "/v1/secrets", Value::Null).expect("list");
    assert_eq!(listed["secrets"][0]["last_test_ok"], true);
    assert!(!listed.to_string().contains("SECRETVALUE"));

    // Rotate: version 2, the test mark clears, the new value is what opens.
    let rotated = json!({ "kind": "github_token", "value": "ghp_rotated0123456789abcdefNEWONE" });
    let (status, out) =
        call(&db, Some(&k), &admin, "PUT", "/v1/secrets/github", rotated).expect("rotate");
    assert_eq!(status, 200);
    assert_eq!(out["secret"]["version"], 2);
    assert_eq!(out["secret"]["last_test_ok"], Value::Null);
    assert_eq!(
        block_on(reveal(&db, &k, "org_a", "github")).expect("reveal"),
        Some(Revealed::Value(
            "ghp_rotated0123456789abcdefNEWONE".to_owned()
        ))
    );

    // A wrong-looking value is stored but its test says why.
    let odd = json!({ "kind": "github_token", "value": "not-a-github-token-at-all" });
    call(&db, Some(&k), &admin, "PUT", "/v1/secrets/odd", odd).expect("set odd");
    let (_, tested) = call(
        &db,
        Some(&k),
        &admin,
        "POST",
        "/v1/secrets/odd/test",
        Value::Null,
    )
    .expect("test");
    assert_eq!(tested["ok"], false);
    assert!(
        tested["problem"]
            .as_str()
            .expect("problem")
            .contains("GitHub")
    );

    // A model key stays in Secrets Store: only its name is kept, and a value is refused.
    let refused = call(
        &db,
        Some(&k),
        &admin,
        "PUT",
        "/v1/secrets/anthropic",
        json!({ "kind": "model_key", "value": "sk-ant-x" }),
    )
    .expect_err("400");
    assert_eq!(refused.status, 400);
    let (_, model) = call(
        &db,
        None,
        &admin,
        "PUT",
        "/v1/secrets/anthropic",
        json!({ "kind": "model_key", "secret_name": "anthropic_api_key" }),
    )
    .expect("model ref, no master key needed");
    assert_eq!(model["secret"]["secret_name"], "anthropic_api_key");
    assert_eq!(
        block_on(reveal(&db, &k, "org_a", "anthropic")).expect("reveal"),
        Some(Revealed::StoreSecret("anthropic_api_key".to_owned()))
    );

    // Without a master key, a sealed set is 503 and nothing is written.
    let error = call(
        &db,
        None,
        &admin,
        "PUT",
        "/v1/secrets/later",
        json!({ "kind": "agent_api_key", "value": "abcdefgh12345" }),
    )
    .expect_err("503");
    assert_eq!((error.status, error.code), (503, "not_configured"));

    for bad in [
        json!({ "kind": "nope", "value": "x" }),
        json!({ "kind": "agent_api_key" }),
        json!({ "kind": "agent_api_key", "value": "abc", "extra": 1 }),
    ] {
        let error = call(&db, Some(&k), &admin, "PUT", "/v1/secrets/bad", bad).expect_err("400");
        assert_eq!(error.status, 400);
    }
    let error = call(
        &db,
        Some(&k),
        &admin,
        "PUT",
        "/v1/secrets/Bad%20Name",
        json!({ "kind": "agent_api_key", "value": "abcdefgh" }),
    )
    .expect_err("400");
    assert_eq!(error.status, 400);

    let (_, deleted) = call(
        &db,
        Some(&k),
        &admin,
        "DELETE",
        "/v1/secrets/odd",
        Value::Null,
    )
    .expect("delete");
    assert_eq!(deleted["deleted"], "odd");
    let error = call(
        &db,
        Some(&k),
        &admin,
        "DELETE",
        "/v1/secrets/odd",
        Value::Null,
    )
    .expect_err("404");
    assert_eq!(error.status, 404);

    let actions: Vec<String> = block_on(db.query(
        "SELECT action FROM audit_log WHERE action LIKE 'org_secret.%' ORDER BY seq",
        &[],
    ))
    .expect("audit")
    .iter()
    .map(|row| row["action"].as_str().unwrap_or_default().to_owned())
    .collect();
    assert_eq!(
        actions,
        [
            "org_secret.set",
            "org_secret.test",
            "org_secret.set",
            "org_secret.set",
            "org_secret.test",
            "org_secret.set",
            "org_secret.delete",
        ]
    );
}

#[test]
fn another_org_cannot_see_or_open_and_a_rotation_rewraps_every_row() {
    let db = Fake::new();
    let a = seed_org(&db, "org_a", "usr_a");
    let b = seed_org(&db, "org_b", "usr_b");
    let admin_a = session(&db, &a, "admin");
    let admin_b = session(&db, &b, "admin");
    let old = keys(1, None);
    for n in 0..3 {
        let body = json!({ "kind": "agent_api_key", "value": format!("key-{n}-0123456789") });
        call(
            &db,
            Some(&old),
            &admin_a,
            "PUT",
            &format!("/v1/secrets/k{n}"),
            body,
        )
        .expect("set");
    }
    let (_, listed) =
        call(&db, Some(&old), &admin_b, "GET", "/v1/secrets", Value::Null).expect("list");
    assert_eq!(listed["secrets"], json!([]));
    let error = call(
        &db,
        Some(&old),
        &admin_b,
        "POST",
        "/v1/secrets/k0/test",
        Value::Null,
    )
    .expect_err("404");
    assert_eq!(error.status, 404);
    assert_eq!(
        block_on(reveal(&db, &old, "org_b", "k0")).expect("reveal"),
        None
    );

    // Rotation: the new key seals, the old one still opens until the cron re-wraps.
    let rotating = keys(7, Some(1));
    assert_eq!(
        block_on(rewrap_batch(&db, &rotating)).expect("rewrap"),
        (3, 0)
    );
    assert_eq!(
        block_on(rewrap_batch(&db, &rotating)).expect("again"),
        (0, 0)
    );
    let after = keys(7, None);
    for n in 0..3 {
        assert_eq!(
            block_on(reveal(&db, &after, "org_a", &format!("k{n}"))).expect("reveal"),
            Some(Revealed::Value(format!("key-{n}-0123456789")))
        );
    }
    // A key that no configured key opens is counted, not lost.
    let stranger = keys(5, None);
    assert_eq!(
        block_on(rewrap_batch(&db, &stranger)).expect("rewrap"),
        (0, 3)
    );
}

#[test]
fn a_claude_plan_token_is_never_saved_as_an_agents_api_key() {
    // M4-009d: oh-my-pi and Teumi run Claude models on an API key; the plan's sign-in is Claude
    // Code's only, so its token never goes in as one.
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let k = keys(1, None);
    let plan =
        json!({ "kind": "agent_api_key", "value": "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz" });
    let error = call(
        &db,
        Some(&k),
        &admin,
        "PUT",
        "/v1/secrets/anthropic-key",
        plan,
    )
    .expect_err("a plan token");
    assert_eq!((error.status, error.code), (400, "invalid_request"));
    assert!(error.message.contains("Claude plan"), "{}", error.message);
    assert!(!error.message.contains("abcdefghij"), "{}", error.message);
    assert!(dump(&db, "org_secrets").is_empty());
    // An API key goes in, sealed; its last four characters are all that come back.
    let key = json!({ "kind": "agent_api_key", "value": "sk-ant-api03-abcdefghijklmnopWXYZ" });
    let (status, saved) = call(
        &db,
        Some(&k),
        &admin,
        "PUT",
        "/v1/secrets/anthropic-key",
        key,
    )
    .expect("an API key");
    assert_eq!(status, 201);
    assert_eq!(saved["secret"]["hint"], "WXYZ");
    assert!(!saved.to_string().contains("abcdefghijklmnop"));
}

#[test]
fn a_credential_is_its_persons_alone() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let ada = session(&db, &owner, "admin");
    let ben = session(&db, &owner, "admin");
    let k = keys(1, None);
    let run = |who: &str, method: &str, path: &str, body: Value| {
        call(&db, Some(&k), who, method, path, body)
    };
    let key = || json!({ "kind": "agent_api_key", "value": "sk-ant-api03-0123456789abcdef" });
    run(&ada, "PUT", "/v1/secrets/anthropic-key", key()).expect("Ada's key");

    // Ben sees that it is there, and can neither replace, test, delete nor use it.
    let (_, listed) = run(&ben, "GET", "/v1/secrets", Value::Null).expect("list");
    assert_eq!(listed["secrets"][0]["mine"], false);
    for (method, path, body) in [
        ("PUT", "/v1/secrets/anthropic-key", key()),
        ("POST", "/v1/secrets/anthropic-key/test", Value::Null),
        ("DELETE", "/v1/secrets/anthropic-key", Value::Null),
    ] {
        let error = run(&ben, method, path, body).expect_err("not his");
        assert_eq!((error.status, error.code), (403, "forbidden"), "{method}");
    }
    let who = |bearer: &str| {
        block_on(crate::auth::authenticate(&db, Some(bearer), false)).expect("a session")
    };
    let bind = |bearer: &str, source: &str| {
        let body = json!({ "host": "api.anthropic.com", "paths": ["/v1/*"], "header": "x-api-key",
            "source": source });
        block_on(crate::credentials::checked(
            &db,
            &who(bearer),
            "anthropic",
            &body,
        ))
        .map(drop)
        .map_err(|error| error.status)
    };
    assert_eq!(bind(&ada, "org_credential:anthropic-key"), Ok(()));
    assert_eq!(bind(&ben, "org_credential:anthropic-key"), Err(403));
    assert_eq!(bind(&ben, "org_credential:nope"), Err(404));
    // What whoever runs the hub keeps in Secrets Store is the owner's to use.
    assert_eq!(bind(&ben, "secrets_store:ANTHROPIC_KEY"), Err(403));

    // His own, beside hers.
    run(&ben, "PUT", "/v1/secrets/anthropic-key-ben", key()).expect("Ben's key");
    assert_eq!(bind(&ben, "org_credential:anthropic-key-ben"), Ok(()));
    let owners = |method: &str, path: &str| {
        let policy = super::secret_policy(method, path).expect("a route");
        block_on(handle(
            &db,
            Some(&k),
            &owner,
            &policy,
            method,
            &Value::Null,
            T0,
            "req_o",
        ))
    };
    // The org's owner may take one away, not use it.
    let error = owners("POST", "/v1/secrets/anthropic-key/test").expect_err("not theirs");
    assert_eq!(error.status, 403);
    owners("DELETE", "/v1/secrets/anthropic-key").expect("the owner removes it");
}
