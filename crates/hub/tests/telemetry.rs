//! M2-013 live test of the per-caller rate limits against a running hub (`wrangler dev
//! --local`, whose Rate Limiting bindings are simulated): one session's subscribe attempts past
//! 30 a minute get `429 rate_limited`, and another session is not affected. The Analytics Engine
//! points are checked natively (`telemetry::tests`); a local run accepts the writes.
//!
//! Needs `HUB_URL`. `bash scripts/hub-test.sh telemetry` starts the hub and sets it.

mod common;

use serde_json::json;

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

#[test]
fn subscribe_attempts_past_the_limit_get_429_for_that_caller_only() {
    let hammer = session("viewer");
    let other = session("viewer");
    let path = "/v1/threads/th_no_such_thread/subscribe";
    let mut statuses = Vec::new();
    let mut limited = None;
    for _ in 0..45 {
        let reply = http_as("GET", path, Some(&hammer), None, None);
        statuses.push(reply.status);
        if reply.status == 429 {
            limited = Some(reply);
            break;
        }
    }
    let limited = limited.unwrap_or_else(|| panic!("no 429 after 45 attempts: {statuses:?}"));
    assert_eq!(limited.json()["error"], "rate_limited", "{}", limited.body);
    assert!(
        statuses.len() > 30,
        "the first 30 are let through: {statuses:?}"
    );

    let fine = http_as("GET", path, Some(&other), None, None);
    assert_ne!(fine.status, 429, "another caller has its own budget");
    let health = http("GET", "/healthz", false, None, None);
    assert_eq!(health.status, 200, "health is never limited");
}
