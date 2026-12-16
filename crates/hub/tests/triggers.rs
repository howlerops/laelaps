//! M5C-013 live: flow triggers against `wrangler dev --local --test-scheduled` and the Flow DO.
//! A GitHub trigger's signed `issues/labeled` delivery starts a flow with inputs mapped from the
//! issue, a redelivery starts nothing new and a bad signature is `401`; a manual run starts one;
//! a `* * * * *` schedule fires from the Cron Trigger (`/__scheduled?cron=*/5 * * * *`), a second
//! sweep of the same minute starts nothing, and the next minute is skipped while the run is
//! still paused at its gate (`overlap: skip`).
//!
//! Run with `bash scripts/hub-test.sh triggers`.

mod common;

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use common::{Reply, connect, http, http_as, parse_reply, serial, unique};
use hub::triggers::github::sign;
use serde_json::{Value, json};

/// Pauses at a gate for an hour, so its run stays active.
const FLOW: &str = r#"
flow: live-trigger
inputs:
  number: { type: number }
  title: { type: string }
steps:
  - id: look
    human: { prompt: 'Look at #{{inputs.number}}: {{inputs.title}}', timeout: 1h, on_timeout: reject }
"#;

fn session(role: &str) -> String {
    let body = json!({ "role": role, "display_name": unique("usr", role) });
    let reply = http("POST", "/v1/auth/sessions", true, None, Some(&body));
    assert_eq!(reply.status, 201, "issue {role}: {}", reply.body);
    reply.json()["session"]["token"]
        .as_str()
        .expect("token")
        .to_owned()
}

fn deliver(path: &str, event: &str, delivery: &str, signature: &str, body: &str) -> Reply {
    let mut stream = connect();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\
         X-GitHub-Event: {event}\r\nX-GitHub-Delivery: {delivery}\r\nX-Hub-Signature-256: {signature}\r\n\
         Content-Length: {}\r\n\r\n{body}",
        common::authority(),
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("send");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    parse_reply(&String::from_utf8_lossy(&raw))
}

fn run_state(run: &str) -> Value {
    let reply = http("GET", &format!("/v1/dev/flows/{run}"), true, None, None);
    assert_eq!(reply.status, 200, "state {run}: {}", reply.body);
    reply.json()
}

fn trigger(admin: &str, name: &str) -> Value {
    let list = http_as("GET", "/v1/triggers", Some(admin), None, None);
    assert_eq!(list.status, 200, "list: {}", list.body);
    list.json()["triggers"]
        .as_array()
        .expect("triggers")
        .iter()
        .find(|t| t["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("{name} not listed: {}", list.body))
}

fn sweep() {
    let ran = http("GET", "/__scheduled?cron=*/5+*+*+*+*", false, None, None);
    assert_eq!(ran.status, 200, "scheduled run: {}", ran.body);
}

#[test]
fn a_signed_github_delivery_starts_a_flow_once_with_mapped_inputs() {
    let _serial = serial();
    let admin = session("admin");
    let member = session("member");
    let name = unique("gh", "triage");
    let repo = format!("howlerops/{}", unique("r", "demo"));
    let body = json!({
        "kind": "github",
        "flow": FLOW,
        "inputs": { "number": "{{event.number}}", "title": "{{event.title}}" },
        "github": { "repo": repo, "on": ["issue_labelled"], "label": "agent" },
    });
    let refused = http_as(
        "PUT",
        &format!("/v1/triggers/{name}"),
        Some(&member),
        None,
        Some(&body),
    );
    assert_eq!(refused.status, 403, "member put: {}", refused.body);
    let created = http_as(
        "PUT",
        &format!("/v1/triggers/{name}"),
        Some(&admin),
        None,
        Some(&body),
    );
    assert_eq!(created.status, 201, "put: {}", created.body);
    let created = created.json();
    let secret = created["webhook_secret"]
        .as_str()
        .expect("secret")
        .to_owned();
    let hook = created["trigger"]["webhook_path"]
        .as_str()
        .expect("path")
        .to_owned();
    assert!(!trigger(&admin, &name).to_string().contains(&secret));

    let payload = json!({
        "action": "labeled",
        "repository": { "full_name": repo },
        "label": { "name": "agent" },
        "issue": { "number": 42, "title": "It crashes", "body": "", "html_url": "u" },
        "sender": { "login": "someone" },
    })
    .to_string();
    let signature = sign(secret.as_bytes(), payload.as_bytes());
    let delivery = unique("d", "1");

    let bad = deliver(
        &hook,
        "issues",
        &delivery,
        &sign(b"wrong", payload.as_bytes()),
        &payload,
    );
    assert_eq!(bad.status, 401, "bad signature: {}", bad.body);

    let ping = deliver(
        &hook,
        "ping",
        &unique("d", "ping"),
        &sign(secret.as_bytes(), b"{}"),
        "{}",
    );
    assert_eq!(ping.status, 200, "ping: {}", ping.body);

    let started = deliver(&hook, "issues", &delivery, &signature, &payload);
    assert_eq!(started.status, 202, "deliver: {}", started.body);
    let run = started.json()["run_id"]
        .as_str()
        .expect("run_id")
        .to_owned();
    let state = run_state(&run);
    assert_eq!(
        state["inputs"],
        json!({ "number": 42, "title": "It crashes" }),
        "{state}"
    );
    assert_eq!(state["status"], "running", "waiting at its gate: {state}");
    assert_eq!(
        state["interrupts"][0]["title"], "Look at #42: It crashes",
        "{state}"
    );

    let again = deliver(&hook, "issues", &delivery, &signature, &payload);
    assert_eq!(again.status, 200, "redelivery: {}", again.body);
    assert_eq!(again.json()["run_id"], run.as_str());
    assert_eq!(again.json()["duplicate"], true);
    assert_eq!(trigger(&admin, &name)["last_run_id"], run.as_str());

    let unknown = deliver(
        "/v1/hooks/github/trg_nope",
        "issues",
        &delivery,
        &signature,
        &payload,
    );
    assert_eq!(unknown.status, 404, "unknown hook: {}", unknown.body);

    // A manual run of the same trigger, inputs given by hand.
    let manual = http_as(
        "POST",
        &format!("/v1/triggers/{name}/run"),
        Some(&member),
        None,
        Some(&json!({ "inputs": { "number": 7, "title": "by hand" } })),
    );
    assert_eq!(manual.status, 201, "manual: {}", manual.body);
    let manual_run = manual.json()["run_id"].as_str().expect("run").to_owned();
    assert_eq!(run_state(&manual_run)["inputs"]["title"], "by hand");

    for run in [&run, &manual_run] {
        http(
            "POST",
            &format!("/v1/dev/flows/{run}/cancel"),
            true,
            None,
            Some(&json!({})),
        );
    }
    let deleted = http_as(
        "DELETE",
        &format!("/v1/triggers/{name}"),
        Some(&admin),
        None,
        None,
    );
    assert_eq!(deleted.status, 200, "delete: {}", deleted.body);
}

#[test]
fn a_schedule_fires_from_the_cron_trigger_and_skips_while_its_run_goes() {
    let _serial = serial();
    let admin = session("admin");
    let name = unique("sch", "minutely");
    let body = json!({
        "kind": "schedule",
        "flow": FLOW,
        "inputs": { "number": 1, "title": "at {{event.scheduled_at_ms}}" },
        "schedule": { "cron": "* * * * *", "overlap": "skip" },
    });
    let created = http_as(
        "PUT",
        &format!("/v1/triggers/{name}"),
        Some(&admin),
        None,
        Some(&body),
    );
    assert_eq!(created.status, 201, "put: {}", created.body);
    let first_at = created.json()["trigger"]["next_at_ms"]
        .as_i64()
        .expect("next_at_ms");

    // Sweep until the first minute fires.
    let deadline = Instant::now() + Duration::from_secs(90);
    let run = loop {
        sweep();
        let current = trigger(&admin, &name);
        if let Some(run) = current["last_run_id"].as_str() {
            break run.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "the schedule never fired: {current}"
        );
        std::thread::sleep(Duration::from_secs(2));
    };
    let state = run_state(&run);
    assert_eq!(
        state["inputs"]["title"],
        format!("at {first_at}"),
        "{state}"
    );
    let fired = trigger(&admin, &name);
    let second_at = fired["next_at_ms"].as_i64().expect("next");
    assert!(second_at > first_at, "{fired}");

    // The same minute again starts nothing; the next one is skipped while the run is paused.
    sweep();
    assert_eq!(trigger(&admin, &name)["last_run_id"], run.as_str());
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        sweep();
        let current = trigger(&admin, &name);
        if current["next_at_ms"].as_i64() > Some(second_at) {
            assert_eq!(
                current["last_run_id"],
                run.as_str(),
                "overlap skip: {current}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the second minute never came: {current}"
        );
        std::thread::sleep(Duration::from_secs(2));
    }

    http(
        "POST",
        &format!("/v1/dev/flows/{run}/cancel"),
        true,
        None,
        Some(&json!({})),
    );
    let deleted = http_as(
        "DELETE",
        &format!("/v1/triggers/{name}"),
        Some(&admin),
        None,
        None,
    );
    assert_eq!(deleted.status, 200, "delete: {}", deleted.body);
}
