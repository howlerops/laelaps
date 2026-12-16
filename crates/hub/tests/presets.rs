//! M3-011b live tests of the approval preset routes (client-api.md §5.10) against a running hub
//! (`wrangler dev --local`): a member adds a preset, the same one again is `200`, a viewer reads
//! but cannot add, the workspace filter is percent-decoded, and the delete is audited.
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh presets` starts the hub and sets it. Without
//! `HUB_URL` every test fails with a message saying so; nothing passes vacuously.

mod common;

use serde_json::{Value, json};

use common::*;

/// A session for a new user with `role`, issued by the dev owner; returns its token.
fn session(role: &str) -> String {
    let body = json!({ "role": role, "display_name": unique("usr", role) });
    let reply = http("POST", "/v1/auth/sessions", true, None, Some(&body));
    assert_eq!(reply.status, 201, "issue {role}: {}", reply.body);
    reply.json()["session"]["token"]
        .as_str()
        .expect("token")
        .to_owned()
}

#[test]
fn a_member_adds_and_deletes_a_preset_and_a_viewer_only_reads() {
    let member = session("member");
    let viewer = session("viewer");
    let workspace = format!("/src/{}", unique("ws", "presets"));
    let body = json!({ "workspace": workspace, "tool_kind": "read" });

    let refused = http_as("POST", "/v1/presets", Some(&viewer), None, Some(&body));
    assert_eq!(refused.status, 403, "{}", refused.body);

    let created = http_as("POST", "/v1/presets", Some(&member), None, Some(&body));
    assert_eq!(created.status, 201, "{}", created.body);
    let preset = created.json()["preset"].clone();
    let id = preset["id"].as_str().expect("id").to_owned();
    assert_eq!(preset["workspace"], workspace.as_str());
    assert_eq!(preset["decision"], "allow");
    let again = http_as("POST", "/v1/presets", Some(&member), None, Some(&body));
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.json()["preset"]["id"], id.as_str());

    let bad = http_as(
        "POST",
        "/v1/presets",
        Some(&member),
        None,
        Some(&json!({ "workspace": workspace })),
    );
    assert_eq!(bad.status, 400, "{}", bad.body);

    let encoded = workspace.replace('/', "%2F");
    let listed = http_as(
        "GET",
        &format!("/v1/presets?workspace={encoded}"),
        Some(&viewer),
        None,
        None,
    );
    assert_eq!(listed.status, 200, "{}", listed.body);
    let presets: Vec<Value> = listed.json()["presets"].as_array().expect("list").clone();
    assert_eq!(presets.len(), 1, "{presets:?}");
    assert_eq!(presets[0]["id"], id.as_str());

    let path = format!("/v1/presets/{id}");
    assert_eq!(
        http_as("DELETE", &path, Some(&viewer), None, None).status,
        403
    );
    let deleted = http_as("DELETE", &path, Some(&member), None, None);
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    assert_eq!(
        http_as("DELETE", &path, Some(&member), None, None).status,
        404
    );

    let audit = http("GET", "/v1/dev/audit?limit=1000", true, None, None);
    assert_eq!(audit.status, 200, "{}", audit.body);
    let actions: Vec<String> = audit.json()["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|entry| entry["target_id"] == id.as_str())
        .map(|entry| entry["action"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(actions, ["preset.create", "preset.delete"]);
}
