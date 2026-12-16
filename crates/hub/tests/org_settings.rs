//! M2-002 live test of org credentials (client-api.md §5.12, docs/ops/secrets.md) against a
//! running hub (`wrangler dev --local`): an admin stores a GitHub token, a member cannot, no
//! read returns the value, a rotation bumps the version, and the token's text appears nowhere
//! in the local D1 database's files.
//!
//! Needs `HUB_URL` and `HUB_PERSIST`. `bash scripts/hub-test.sh org_settings` starts
//! the hub with a random per-run master key and sets both. Without them every test fails
//! with a message saying so; nothing passes vacuously.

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

/// A token-shaped value no other run or test uses, so a hit in the D1 files can only be this one.
fn fake_token() -> String {
    let tail: String = unique("x", "gh")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    format!("ghp_SmLiveTest{tail}Zq9")
}

/// Every byte the local D1 holds: the SQLite files (database, write-ahead log, journal) under
/// the hub's `--persist-to` directory. Raw bytes, so a value that only sits in the log counts.
fn d1_bytes() -> Vec<u8> {
    let persist =
        std::env::var("HUB_PERSIST").expect("HUB_PERSIST is unset: run scripts/hub-test.sh");
    let root = std::path::Path::new(&persist).join("v3").join("d1");
    let mut stack = vec![root.clone()];
    let mut bytes = Vec::new();
    let mut files = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}")) {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "sqlite")
                || path.to_string_lossy().contains(".sqlite-")
            {
                bytes.extend(std::fs::read(&path).expect("read a D1 file"));
                files += 1;
            }
        }
    }
    assert!(files > 0, "no D1 files under {root:?}");
    bytes
}

#[test]
fn an_admin_stores_and_rotates_a_github_token_that_never_appears_in_plaintext() {
    let _serial = serial();
    let admin = session("admin");
    let member = session("member");
    let name = unique("gh", "org");
    let path = format!("/v1/secrets/{name}");
    let first = fake_token();
    let second = fake_token();

    let refused = http_as(
        "PUT",
        &path,
        Some(&member),
        None,
        Some(&json!({ "kind": "github_token", "value": first })),
    );
    assert_eq!(refused.status, 403, "member set: {}", refused.body);

    let set = http_as(
        "PUT",
        &path,
        Some(&admin),
        None,
        Some(&json!({ "kind": "github_token", "value": first })),
    );
    assert_eq!(set.status, 201, "set: {}", set.body);
    assert_eq!(set.json()["secret"]["version"], 1, "{}", set.body);
    assert!(!set.body.contains(&first), "the set echoed the value");

    let list = http_as("GET", "/v1/secrets", Some(&admin), None, None);
    assert_eq!(list.status, 200, "list: {}", list.body);
    assert!(!list.body.contains(&first), "the list leaked the value");
    let listed: Vec<Value> = list.json()["secrets"]
        .as_array()
        .expect("secrets array")
        .clone();
    let row = listed
        .iter()
        .find(|row| row["name"] == name.as_str())
        .unwrap_or_else(|| panic!("{name} not listed: {}", list.body));
    assert_eq!(row["kind"], "github_token");
    assert_eq!(row["hint"], &first[first.len() - 4..]);

    let member_list = http_as("GET", "/v1/secrets", Some(&member), None, None);
    assert_eq!(member_list.status, 403, "member list: {}", member_list.body);

    let tested = http_as("POST", &format!("{path}/test"), Some(&admin), None, None);
    assert_eq!(tested.status, 200, "test: {}", tested.body);
    assert_eq!(tested.json()["ok"], true, "{}", tested.body);
    assert!(!tested.body.contains(&first), "the test echoed the value");

    let rotated = http_as(
        "PUT",
        &path,
        Some(&admin),
        None,
        Some(&json!({ "kind": "github_token", "value": second })),
    );
    assert_eq!(rotated.status, 200, "rotate: {}", rotated.body);
    assert_eq!(rotated.json()["secret"]["version"], 2, "{}", rotated.body);

    let stored = d1_bytes();
    assert!(
        find(&stored, name.as_bytes()).is_some(),
        "the D1 files have no row for {name}"
    );
    assert!(
        find(&stored, first.as_bytes()).is_none(),
        "the first token is in D1 in plaintext"
    );
    assert!(
        find(&stored, second.as_bytes()).is_none(),
        "the second token is in D1 in plaintext"
    );

    let deleted = http_as("DELETE", &path, Some(&admin), None, None);
    assert_eq!(deleted.status, 200, "delete: {}", deleted.body);
    let gone = http_as("POST", &format!("{path}/test"), Some(&admin), None, None);
    assert_eq!(gone.status, 404, "test after delete: {}", gone.body);
}
