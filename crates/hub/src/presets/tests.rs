//! Native tests of the preset routes over the real migrations (the HTTP surface is
//! `tests/presets.rs`).

use serde_json::{Value, json};

use super::{Filter, gate, handle};
use crate::auth::Principal;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};
use crate::auth::service::issue_session;
use crate::db::Db;
use crate::threads::ApiError;

fn session(db: &Fake, owner: &Principal, role: &str, name: &str) -> String {
    let body = json!({ "role": role, "display_name": name });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

fn call(
    db: &Fake,
    bearer: &str,
    method: &str,
    path: &str,
    body: Value,
) -> Result<(u16, Value), ApiError> {
    block_on(async {
        let (path, query) = path
            .split_once('?')
            .map_or((path, None), |(p, q)| (p, Some(q)));
        let (caller, policy) = gate(db, Some(bearer), false, method, path).await?;
        handle(db, &caller, &policy, method, query, &body, T0, "req_p").await
    })
}

fn audit_actions(db: &Fake) -> Vec<String> {
    block_on(db.query(
        "SELECT action FROM audit_log WHERE action LIKE 'preset.%' ORDER BY seq",
        &[],
    ))
    .expect("audit")
    .iter()
    .map(|row| row["action"].as_str().unwrap_or_default().to_owned())
    .collect()
}

#[test]
fn members_add_and_delete_presets_viewers_only_read_and_orgs_stay_apart() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let viewer = session(&db, &owner, "viewer", "vic");
    let member = session(&db, &owner, "member", "mia");
    let body = json!({ "workspace": "/src/app", "tool_kind": "read" });

    let error = call(&db, &viewer, "POST", "/v1/presets", body.clone()).expect_err("403");
    assert_eq!(error.status, 403);

    let (status, created) = call(&db, &member, "POST", "/v1/presets", body.clone()).expect("201");
    assert_eq!(status, 201);
    let preset = &created["preset"];
    assert!(preset["id"].as_str().unwrap().starts_with("prs_"));
    assert_eq!(preset["workspace"], "/src/app");
    assert_eq!(preset["tool_kind"], "read");
    assert_eq!(preset["machine_id"], Value::Null);
    assert_eq!(preset["title"], Value::Null);
    assert_eq!(preset["decision"], "allow");

    // The same preset again: 200 with the same row, no second audit row.
    let (status, again) = call(&db, &member, "POST", "/v1/presets", body).expect("200");
    assert_eq!(status, 200);
    assert_eq!(again["preset"]["id"], preset["id"]);
    assert_eq!(audit_actions(&db), ["preset.create"]);

    // One for a machine and a title; the filter by machine includes the "any machine" one.
    call(
        &db,
        &member,
        "POST",
        "/v1/presets",
        json!({ "workspace": "/src/app", "machine_id": "mch_1", "title": "Run tests" }),
    )
    .expect("201");
    call(
        &db,
        &member,
        "POST",
        "/v1/presets",
        json!({ "workspace": "/src/other", "tool_kind": "edit" }),
    )
    .expect("201");
    let (_, listed) = call(&db, &viewer, "GET", "/v1/presets", json!({})).expect("list");
    assert_eq!(listed["presets"].as_array().unwrap().len(), 3);
    let (_, filtered) = call(
        &db,
        &viewer,
        "GET",
        "/v1/presets?workspace=%2Fsrc%2Fapp&machine_id=mch_1",
        json!({}),
    )
    .expect("filtered");
    assert_eq!(filtered["presets"].as_array().unwrap().len(), 2);
    let (_, other_machine) = call(
        &db,
        &viewer,
        "GET",
        "/v1/presets?workspace=%2Fsrc%2Fapp&machine_id=mch_2",
        json!({}),
    )
    .expect("filtered");
    assert_eq!(other_machine["presets"].as_array().unwrap().len(), 1);

    // Another org sees none of them and cannot delete one.
    let other = seed_org(&db, "org_b", "usr_other");
    let stranger = session(&db, &other, "admin", "sam");
    let (_, none) = call(&db, &stranger, "GET", "/v1/presets", json!({})).expect("list");
    assert_eq!(none["presets"], json!([]));
    let id = preset["id"].as_str().unwrap();
    let path = format!("/v1/presets/{id}");
    assert_eq!(
        call(&db, &stranger, "DELETE", &path, json!({}))
            .expect_err("404")
            .status,
        404
    );
    assert_eq!(
        call(&db, &viewer, "DELETE", &path, json!({}))
            .expect_err("403")
            .status,
        403
    );
    let (status, deleted) = call(&db, &member, "DELETE", &path, json!({})).expect("delete");
    assert_eq!((status, &deleted["deleted"]), (200, &json!(id)));
    assert_eq!(
        call(&db, &member, "DELETE", &path, json!({}))
            .expect_err("gone")
            .status,
        404
    );
    assert_eq!(
        audit_actions(&db),
        [
            "preset.create",
            "preset.create",
            "preset.create",
            "preset.delete"
        ]
    );
}

#[test]
fn a_bad_preset_is_refused() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let member = session(&db, &owner, "member", "mia");
    for body in [
        json!({ "tool_kind": "read" }),
        json!({ "workspace": "/src" }),
        json!({ "workspace": "/src", "tool_kind": "launch_missiles" }),
        json!({ "workspace": "/src", "tool_kind": "read", "decision": "deny" }),
        json!({ "workspace": 7, "tool_kind": "read" }),
        json!({ "workspace": "/src", "title": "x".repeat(600) }),
        json!(["not", "an", "object"]),
    ] {
        let error = call(&db, &member, "POST", "/v1/presets", body.clone()).expect_err("400");
        assert_eq!(error.status, 400, "{body}");
    }
    assert!(Filter::parse(Some("color=blue")).is_err());
    assert!(audit_actions(&db).is_empty());
}
