//! Live tests of the UI profile routes (client-api.md §5.17, docs/ux/standard.md §11) against a
//! running hub (`wrangler dev --local`): a new user has none (`404`), a push is stored and read
//! back with an `ETag`, `If-None-Match` is a `304`, a bad profile is a `422` naming each
//! problem, a check stores nothing, a reset goes back to `404`, each user sees only their own,
//! and the schemas are served publicly (static files).
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh ui_profile` starts the hub and sets it. Without
//! `HUB_URL` every test fails with a message saying so; nothing passes vacuously.

mod common;

use std::io::{Read, Write};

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

/// One request with extra headers; returns the status, the response head and the body.
fn request(
    method: &str,
    path: &str,
    token: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = connect();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        authority()
    );
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    let body = body.unwrap_or_default();
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(head.as_bytes()).expect("send request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (response_head, _) = text.split_once("\r\n\r\n").expect("response head");
    let reply = parse_reply(&text);
    (reply.status, response_head.to_ascii_lowercase(), reply.body)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines()
        .find_map(|line| line.strip_prefix(&format!("{name}: ")))
        .map(str::trim)
}

fn json_of(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|error| panic!("not JSON ({error}): {body}"))
}

#[test]
fn a_profile_is_pushed_read_cached_checked_and_reset() {
    let viewer = session("viewer");
    let other = session("member");

    let (status, _, body) = request("GET", "/v1/ui/profile", Some(&viewer), &[], None);
    assert_eq!(status, 404, "{body}");
    assert_eq!(
        request("GET", "/v1/ui/profile", None, &[], None).0,
        401,
        "signed in only"
    );

    let profile = json!({
        "version": 1,
        "settings": { "appearance": "dark", "theme": "ember" },
        "themes": { "ember": { "cssVars": { "dark": { "attention": "oklch(0.8 0.15 60)" } } } },
        "layouts": { "main": { "sidebar": { "sections": [
            { "id": "machines" }, { "id": "needs-you", "collapsed": true }
        ] } } },
        "keys": { "palette": "mod+shift+p" },
    })
    .to_string();
    let (status, head, body) = request("PUT", "/v1/ui/profile", Some(&viewer), &[], Some(&profile));
    assert_eq!(status, 200, "{body}");
    let stored = json_of(&body);
    assert_eq!(stored["version"], 1);
    let etag = stored["etag"].as_str().expect("etag").to_owned();
    assert_eq!(header(&head, "etag"), Some(format!("\"{etag}\"").as_str()));

    let (status, head, body) = request("GET", "/v1/ui/profile", Some(&viewer), &[], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["profile"], json_of(&profile));
    assert_eq!(header(&head, "cache-control"), Some("private, no-cache"));
    let quoted = format!("\"{etag}\"");
    let (status, _, body) = request(
        "GET",
        "/v1/ui/profile",
        Some(&viewer),
        &[("If-None-Match", &quoted)],
        None,
    );
    assert_eq!(status, 304, "{body}");
    assert!(body.is_empty());

    // Another user has their own (none).
    assert_eq!(
        request("GET", "/v1/ui/profile", Some(&other), &[], None).0,
        404
    );

    // A bad profile: 422 with a path and a message per problem; the stored one stays.
    let bad = json!({
        "version": 1,
        "themes": { "pale": { "cssVars": { "light": { "muted-foreground": "#aaaaaa" } } } },
        "layouts": { "main": { "home": { "groups": [{ "id": "idle" }] } } },
        "commands": [{ "id": "x", "title": "X", "run": { "prompt": "use Bearer abcdefgh12345678" } }],
    })
    .to_string();
    let (status, _, body) = request("PUT", "/v1/ui/profile", Some(&viewer), &[], Some(&bad));
    assert_eq!(status, 422, "{body}");
    let rejected = json_of(&body);
    assert_eq!(rejected["error"], "invalid_profile");
    let paths: Vec<&str> = rejected["errors"]
        .as_array()
        .expect("errors")
        .iter()
        .map(|e| e["path"].as_str().expect("path"))
        .collect();
    assert!(
        paths.contains(&"/themes/pale/cssVars/light/muted-foreground"),
        "{paths:?}"
    );
    assert!(paths.contains(&"/layouts/main/home/groups"), "{paths:?}");
    assert!(paths.contains(&"/commands/0/run/prompt"), "{paths:?}");
    // The same answer from the check, which stores nothing.
    let (status, _, body) = request(
        "POST",
        "/v1/ui/profile/check",
        Some(&viewer),
        &[],
        Some(&bad),
    );
    assert_eq!(status, 422, "{body}");
    assert_eq!(json_of(&body)["errors"], rejected["errors"]);
    let (status, _, body) = request(
        "POST",
        "/v1/ui/profile/check",
        Some(&other),
        &[],
        Some(&profile),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["ok"], true);
    assert_eq!(
        request("GET", "/v1/ui/profile", Some(&other), &[], None).0,
        404
    );
    let (_, _, body) = request("GET", "/v1/ui/profile", Some(&viewer), &[], None);
    assert_eq!(json_of(&body)["version"], 1);

    // A stale If-Match: 412.
    let (status, _, body) = request(
        "PUT",
        "/v1/ui/profile",
        Some(&viewer),
        &[("If-Match", "\"0000\"")],
        Some(&profile),
    );
    assert_eq!(status, 412, "{body}");

    // Reset.
    let (status, _, body) = request("DELETE", "/v1/ui/profile", Some(&viewer), &[], None);
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["deleted"], true);
    assert_eq!(
        request("GET", "/v1/ui/profile", Some(&viewer), &[], None).0,
        404
    );
}

#[test]
fn the_schemas_are_public_static_files() {
    for name in ["settings", "keys", "theme", "layout", "commands", "profile"] {
        let (status, head, body) = request(
            "GET",
            &format!("/v1/ui/schema/{name}.json"),
            None,
            &[],
            None,
        );
        assert_eq!(status, 200, "{name}: {body}");
        assert!(
            header(&head, "content-type").is_some_and(|v| v.starts_with("application/json")),
            "{head}"
        );
        // Static assets carry an ETag, so a client revalidates instead of downloading again.
        assert!(header(&head, "etag").is_some(), "{head}");
        assert_eq!(
            json_of(&body)["$id"],
            format!("https://hub.howlerops.com/v1/ui/schema/{name}.json")
        );
    }
}
