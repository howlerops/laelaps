//! M4-001 live tests of the workspace image routes against a running hub (`wrangler dev
//! --local`): an admin registers versions (the first is the default, a tag never changes), a
//! member cannot, the default moves, and the changes are audited.
//!
//! Run with `bash scripts/hub-test.sh images`.

mod common;

use serde_json::{Value, json};

use common::*;

fn session(role: &str) -> String {
    let body = json!({ "role": role, "display_name": unique("usr", role) });
    let reply = http("POST", "/v1/auth/sessions", true, None, Some(&body));
    assert_eq!(reply.status, 201, "issue {role}: {}", reply.body);
    reply.json()["session"]["token"]
        .as_str()
        .expect("token")
        .to_owned()
}

fn digest(n: u8) -> String {
    format!(
        "sha256:{}",
        format!("{n:x}")
            .repeat(64)
            .chars()
            .take(64)
            .collect::<String>()
    )
}

fn version(tag: &str, digest: &str) -> Value {
    json!({ "tag": tag, "digest": digest, "sbom_r2_key": format!("sboms/{tag}.spdx.json") })
}

#[test]
fn an_admin_registers_versions_and_moves_the_default() {
    let _serial = serial();
    let admin = session("admin");
    let member = session("member");
    let first = unique("img", "a");
    let second = unique("img", "b");

    let refused = http_as(
        "POST",
        "/v1/images",
        Some(&member),
        None,
        Some(&version(&first, &digest(1))),
    );
    assert_eq!(refused.status, 403, "{}", refused.body);

    let made = http_as(
        "POST",
        "/v1/images",
        Some(&admin),
        None,
        Some(&version(&first, &digest(1))),
    );
    assert!(matches!(made.status, 201), "{}", made.body);
    let again = http_as(
        "POST",
        "/v1/images",
        Some(&admin),
        None,
        Some(&version(&first, &digest(1))),
    );
    assert_eq!(again.status, 200, "{}", again.body);
    let changed = http_as(
        "POST",
        "/v1/images",
        Some(&admin),
        None,
        Some(&version(&first, &digest(2))),
    );
    assert_eq!(changed.status, 409, "{}", changed.body);
    let bad = http_as(
        "POST",
        "/v1/images",
        Some(&admin),
        None,
        Some(&json!({ "tag": first, "digest": "latest", "sbom_r2_key": "x.json" })),
    );
    assert_eq!(bad.status, 400, "{}", bad.body);

    let made = http_as(
        "POST",
        "/v1/images",
        Some(&admin),
        None,
        Some(&version(&second, &digest(2))),
    );
    assert_eq!(made.status, 201, "{}", made.body);
    let moved = http_as(
        "POST",
        &format!("/v1/images/{second}/default"),
        Some(&admin),
        None,
        None,
    );
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(moved.json()["version"]["is_default"], true);

    let listed = http_as("GET", "/v1/images", Some(&member), None, None);
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed = listed.json();
    assert_eq!(listed["default"], second.as_str(), "{listed}");
    let defaults = listed["versions"]
        .as_array()
        .expect("versions")
        .iter()
        .filter(|v| v["is_default"] == true)
        .count();
    assert_eq!(defaults, 1, "{listed}");

    let unknown = http_as("POST", "/v1/images/nope/default", Some(&admin), None, None);
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    let workspace = http_as(
        "GET",
        "/v1/workspaces/ws_none/image",
        Some(&member),
        None,
        None,
    );
    assert_eq!(workspace.status, 404, "{}", workspace.body);

    let audit = http("GET", "/v1/dev/audit?limit=1000", true, None, None);
    assert_eq!(audit.status, 200, "{}", audit.body);
    let text = audit.body.clone();
    assert!(
        text.contains("image.register") && text.contains("image.default"),
        "{text}"
    );
}
