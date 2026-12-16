//! Native tests of the image routes and workspace assignment over the real migrations (the
//! HTTP surface is `tests/images.rs`).

use serde_json::{Value, json};

use super::{assign_default, gate, handle, set_workspace_image, valid_sbom_key, valid_tag};
use crate::auth::Principal;
use crate::auth::github_tests::{Fake, block_on, seed_org};
use crate::auth::service::issue_session;
use crate::db::Db;
use crate::threads::ApiError;

const D1: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const D2: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";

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
        let (caller, policy) = gate(db, Some(bearer), false, method, path).await?;
        handle(db, &caller, &policy, method, path, &body, "req_i").await
    })
}

fn version(tag: &str, digest: &str) -> Value {
    json!({ "tag": tag, "digest": digest, "sbom_r2_key": format!("sboms/{tag}.spdx.json") })
}

fn add_workspace(db: &Fake, org: &str, id: &str) {
    block_on(db.execute(
        "INSERT INTO workspaces (id, org_id, name, kind) VALUES (?, ?, ?, 'cloud')",
        &[id.into(), org.into(), id.into()],
    ))
    .expect("workspace");
}

#[test]
fn admins_register_versions_the_first_is_the_default_and_tags_never_change() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin", "ada");
    let member = session(&db, &owner, "member", "mia");
    let viewer = session(&db, &owner, "viewer", "vic");

    let refused = call(&db, &member, "POST", "/v1/images", version("v1", D1)).expect_err("403");
    assert_eq!(refused.status, 403);

    let (status, first) = call(&db, &admin, "POST", "/v1/images", version("v1", D1)).expect("201");
    assert_eq!(status, 201, "{first}");
    assert_eq!(
        first["version"]["is_default"], true,
        "the first version is the default"
    );
    let (status, _) = call(&db, &admin, "POST", "/v1/images", version("v1", D1)).expect("200");
    assert_eq!(status, 200, "the same version again");
    let changed = call(&db, &admin, "POST", "/v1/images", version("v1", D2)).expect_err("409");
    assert_eq!(changed.status, 409, "a tag never changes");

    let (status, second) = call(&db, &admin, "POST", "/v1/images", version("v2", D2)).expect("201");
    assert_eq!(status, 201);
    assert_eq!(second["version"]["is_default"], false);

    let (_, listed) = call(&db, &viewer, "GET", "/v1/images", json!(null)).expect("list");
    assert_eq!(listed["default"], "v1", "{listed}");
    assert_eq!(listed["versions"].as_array().expect("versions").len(), 2);

    let refused =
        call(&db, &member, "POST", "/v1/images/v2/default", json!(null)).expect_err("403");
    assert_eq!(refused.status, 403);
    let (_, made) =
        call(&db, &admin, "POST", "/v1/images/v2/default", json!(null)).expect("default");
    assert_eq!(made["version"]["tag"], "v2");
    let (_, listed) = call(&db, &viewer, "GET", "/v1/images", json!(null)).expect("list");
    assert_eq!(listed["default"], "v2");
    let defaults = listed["versions"]
        .as_array()
        .expect("versions")
        .iter()
        .filter(|v| v["is_default"] == true)
        .count();
    assert_eq!(defaults, 1, "one default at a time: {listed}");

    let unknown = call(&db, &admin, "POST", "/v1/images/v9/default", json!(null)).expect_err("404");
    assert_eq!(unknown.status, 404);

    let actions: Vec<String> = block_on(db.query(
        "SELECT action FROM audit_log WHERE action LIKE 'image.%' ORDER BY seq",
        &[],
    ))
    .expect("audit")
    .iter()
    .map(|row| row["action"].as_str().unwrap_or_default().to_owned())
    .collect();
    assert_eq!(
        actions,
        ["image.register", "image.register", "image.default"]
    );
}

#[test]
fn bad_bodies_are_refused() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin", "ada");
    for body in [
        json!({ "tag": "v1", "digest": "sha256:abc", "sbom_r2_key": "sboms/v1.json" }),
        json!({ "tag": "-v1", "digest": D1, "sbom_r2_key": "sboms/v1.json" }),
        json!({ "tag": "v1", "digest": D1, "sbom_r2_key": "../v1.json" }),
        json!({ "tag": "v1", "digest": D1 }),
        json!({ "tag": "v1", "digest": D1, "sbom_r2_key": "sboms/v1.json", "extra": 1 }),
    ] {
        let error = call(&db, &admin, "POST", "/v1/images", body.clone()).expect_err("400");
        assert_eq!(error.status, 400, "{body}");
    }
    assert!(valid_tag("2026.12.16-abc_1"));
    assert!(!valid_tag(&"a".repeat(129)));
    assert!(valid_sbom_key("sboms/2026/v1.spdx.json"));
    assert!(!valid_sbom_key("sboms//v1.json"));
    assert!(!valid_sbom_key("/sboms/v1.json"));
}

#[test]
fn new_workspaces_get_the_default_and_existing_ones_keep_theirs() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin", "ada");
    let viewer = session(&db, &owner, "viewer", "vic");
    add_workspace(&db, "org_a", "ws_old");
    // No version yet: nothing is recorded.
    assert_eq!(
        block_on(assign_default(&db, "org_a", "ws_old")).expect("none"),
        None
    );

    call(&db, &admin, "POST", "/v1/images", version("v1", D1)).expect("v1");
    let given = block_on(assign_default(&db, "org_a", "ws_old"))
        .expect("v1")
        .expect("some");
    assert_eq!(given["tag"], "v1");

    call(&db, &admin, "POST", "/v1/images", version("v2", D2)).expect("v2");
    call(&db, &admin, "POST", "/v1/images/v2/default", json!(null)).expect("default");
    add_workspace(&db, "org_a", "ws_new");
    let given = block_on(assign_default(&db, "org_a", "ws_new"))
        .expect("v2")
        .expect("some");
    assert_eq!(given["tag"], "v2", "a new workspace gets the new default");
    let kept = block_on(assign_default(&db, "org_a", "ws_old"))
        .expect("kept")
        .expect("some");
    assert_eq!(kept["tag"], "v1", "an existing workspace keeps its version");

    let (_, shown) = call(
        &db,
        &viewer,
        "GET",
        "/v1/workspaces/ws_old/image",
        json!(null),
    )
    .expect("show");
    assert_eq!(shown["version"]["tag"], "v1", "{shown}");
    assert_eq!(shown["version"]["digest"], D1);

    block_on(set_workspace_image(&db, "org_a", "ws_old", "v2")).expect("upgraded");
    let (_, shown) = call(
        &db,
        &viewer,
        "GET",
        "/v1/workspaces/ws_old/image",
        json!(null),
    )
    .expect("show");
    assert_eq!(shown["version"]["tag"], "v2");
    let unknown = block_on(set_workspace_image(&db, "org_a", "ws_old", "v9")).expect_err("404");
    assert_eq!(unknown.status, 404);
}

#[test]
fn orgs_stay_apart() {
    let db = Fake::new();
    let owner_a = seed_org(&db, "org_a", "usr_a");
    let owner_b = seed_org(&db, "org_b", "usr_b");
    let admin_a = session(&db, &owner_a, "admin", "ada");
    let admin_b = session(&db, &owner_b, "admin", "bob");
    call(&db, &admin_a, "POST", "/v1/images", version("v1", D1)).expect("a");
    let (_, listed) = call(&db, &admin_b, "GET", "/v1/images", json!(null)).expect("b");
    assert_eq!(listed["versions"], json!([]));
    assert_eq!(listed["default"], Value::Null);
    let missing =
        call(&db, &admin_b, "POST", "/v1/images/v1/default", json!(null)).expect_err("404");
    assert_eq!(missing.status, 404);
    // b registers its own v1 with another digest: tags are per org.
    let (status, _) = call(&db, &admin_b, "POST", "/v1/images", version("v1", D2)).expect("b v1");
    assert_eq!(status, 201);
    add_workspace(&db, "org_a", "ws_a");
    let hidden = call(
        &db,
        &admin_b,
        "GET",
        "/v1/workspaces/ws_a/image",
        json!(null),
    )
    .expect_err("404");
    assert_eq!(hidden.status, 404);
}
