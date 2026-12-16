//! Native tests of flow triggers over the real migrations, with a fake flow runner (the HTTP and
//! Cron Trigger surface is `tests/triggers.rs`).

use std::cell::RefCell;
use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};
use crate::auth::service::issue_session;
use crate::secrets::envelope::MasterKey;

const FLOW: &str = "name: triage\ninputs:\n  number: { type: number }\nsteps: []\n";

fn keys(byte: u8, previous: Option<u8>) -> Keyring {
    Keyring {
        current: MasterKey::from_bytes([byte; 32]),
        previous: previous.map(|b| MasterKey::from_bytes([b; 32])),
    }
}

/// Records each start; `active` says which runs still go; `refuse` makes starts fail.
#[derive(Default)]
struct Runs {
    started: RefCell<Vec<(String, String, Value)>>,
    active: RefCell<BTreeMap<String, bool>>,
    refuse: RefCell<bool>,
}

impl FlowRuns for Runs {
    async fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &Value,
    ) -> Result<(), ApiError> {
        assert!(
            org_id.starts_with("org_"),
            "a run starts for the trigger's org"
        );
        if *self.refuse.borrow() {
            return Err(ApiError::invalid_request("flow: bad YAML"));
        }
        self.started
            .borrow_mut()
            .push((run_id.to_owned(), flow.to_owned(), inputs.clone()));
        self.active.borrow_mut().insert(run_id.to_owned(), true);
        Ok(())
    }

    async fn is_active(&self, run_id: &str) -> Result<bool, ApiError> {
        Ok(self.active.borrow().get(run_id).copied().unwrap_or(false))
    }
}

impl Runs {
    fn count(&self) -> usize {
        self.started.borrow().len()
    }
    fn last(&self) -> (String, String, Value) {
        self.started.borrow().last().cloned().expect("a start")
    }
    fn finish_all(&self) {
        for active in self.active.borrow_mut().values_mut() {
            *active = false;
        }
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

struct World {
    db: Fake,
    keys: Keyring,
    runs: Runs,
    admin: String,
    member: String,
}

fn world() -> World {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let member = session(&db, &owner, "member");
    World {
        db,
        keys: keys(1, None),
        runs: Runs::default(),
        admin,
        member,
    }
}

impl World {
    fn call(
        &self,
        bearer: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> Result<(u16, Value), ApiError> {
        self.call_at(bearer, method, path, body, T0)
    }

    fn call_at(
        &self,
        bearer: &str,
        method: &str,
        path: &str,
        body: Value,
        now: i64,
    ) -> Result<(u16, Value), ApiError> {
        block_on(async {
            let (caller, policy) = gate(&self.db, Some(bearer), false, method, path).await?;
            handle(
                &self.db,
                Some(&self.keys),
                &self.runs,
                &caller,
                &policy,
                method,
                &body,
                now,
                "req_x",
            )
            .await
        })
    }

    fn hook(
        &self,
        id: &str,
        event: &str,
        delivery: &str,
        secret: &[u8],
        payload: &Value,
    ) -> Result<(u16, Value), ApiError> {
        let body = payload.to_string();
        let signature = github::sign(secret, body.as_bytes());
        block_on(webhook(
            &self.db,
            Some(&self.keys),
            &self.runs,
            id,
            Some(event),
            Some(delivery),
            Some(&signature),
            body.as_bytes(),
            T0,
        ))
    }

    fn sweep(&self, now: i64) -> Swept {
        block_on(sweep(&self.db, Some(&self.keys), &self.runs, now)).expect("sweep")
    }

    fn dump(&self, table: &str) -> String {
        block_on(self.db.query(&format!("SELECT * FROM {table}"), &[]))
            .expect("dump")
            .iter()
            .map(|row| serde_json::to_string(row).expect("row"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn github_body() -> Value {
    json!({
        "kind": "github",
        "flow": FLOW,
        "inputs": { "number": "{{event.number}}", "title": "Issue #{{event.number}}: {{event.title}}" },
        "github": { "repo": "howlerops/demo", "on": ["issue_labelled", "pr_comment"], "label": "agent" },
    })
}

fn labelled(number: i64, label: &str) -> Value {
    json!({
        "action": "labeled",
        "repository": { "full_name": "howlerops/demo" },
        "label": { "name": label },
        "issue": { "number": number, "title": "Crash", "body": "", "html_url": "u" },
        "sender": { "login": "jacob" },
    })
}

#[test]
fn routes_and_roles() {
    let w = world();
    let manual = json!({ "kind": "manual", "flow": FLOW });
    assert_eq!(
        w.call(&w.member, "PUT", "/v1/triggers/nightly", manual.clone())
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        w.call(&w.admin, "PUT", "/v1/triggers/nightly", manual.clone())
            .unwrap()
            .0,
        201
    );
    assert_eq!(
        w.call(&w.admin, "PUT", "/v1/triggers/nightly", manual)
            .unwrap()
            .0,
        200
    );
    let (_, listed) = w.call(&w.member, "GET", "/v1/triggers", json!({})).unwrap();
    assert_eq!(listed["triggers"][0]["name"], "nightly");
    assert_eq!(
        w.call(&w.member, "DELETE", "/v1/triggers/nightly", json!({}))
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        w.call(&w.admin, "DELETE", "/v1/triggers/nightly", json!({}))
            .unwrap()
            .1,
        json!({ "deleted": "nightly" })
    );
    assert_eq!(
        w.call(&w.admin, "DELETE", "/v1/triggers/nightly", json!({}))
            .unwrap_err()
            .status,
        404
    );
    assert!(trigger_policy("PATCH", "/v1/triggers/x").is_none());
    let audit = w.dump("audit_log");
    assert!(audit.contains("flow_trigger.set") && audit.contains("flow_trigger.delete"));
}

#[test]
fn bad_bodies_say_what_is_wrong() {
    let w = world();
    let bad = |body: Value| {
        w.call(&w.admin, "PUT", "/v1/triggers/t", body)
            .unwrap_err()
            .message
    };
    assert!(bad(json!({ "kind": "cron", "flow": FLOW })).contains("kind"));
    assert!(bad(json!({ "kind": "manual" })).contains("flow"));
    assert!(bad(json!({ "kind": "manual", "flow": FLOW, "extra": 1 })).contains("unknown"));
    assert!(bad(json!({ "kind": "manual", "flow": FLOW, "inputs": [] })).contains("inputs"));
    assert!(
        bad(json!({ "kind": "manual", "flow": FLOW, "schedule": { "cron": "* * * * *" } }))
            .contains("schedule only goes")
    );
    assert!(bad(json!({ "kind": "github", "flow": FLOW })).contains("github"));
    assert!(
        bad(json!({ "kind": "github", "flow": FLOW, "github": { "repo": "nope", "on": ["ci_failed"] } }))
            .contains("owner/name")
    );
    assert!(
        bad(json!({ "kind": "github", "flow": FLOW, "github": { "repo": "a/b", "on": ["push"] } }))
            .contains("push")
    );
    assert!(
        bad(json!({ "kind": "github", "flow": FLOW, "github": { "repo": "a/b", "on": ["ci_failed"], "label": "x" } }))
            .contains("label")
    );
    assert!(
        bad(json!({ "kind": "schedule", "flow": FLOW, "schedule": { "cron": "61 * * * *" } }))
            .contains("minute")
    );
    assert!(
        bad(json!({ "kind": "schedule", "flow": FLOW, "schedule": { "cron": "0 0 31 2 *" } }))
            .contains("never")
    );
    assert!(
        bad(json!({ "kind": "schedule", "flow": FLOW, "schedule": { "cron": "* * * * *", "jitter": 4000 } }))
            .contains("jitter")
    );
    assert!(
        bad(json!({ "kind": "schedule", "flow": FLOW, "schedule": { "cron": "* * * * *", "overlap": "queue" } }))
            .contains("overlap")
    );
    assert!(
        w.call(
            &w.admin,
            "PUT",
            "/v1/triggers/Bad Name",
            json!({ "kind": "manual", "flow": FLOW })
        )
        .unwrap_err()
        .message
        .contains("name")
    );
    w.call(
        &w.admin,
        "PUT",
        "/v1/triggers/t",
        json!({ "kind": "manual", "flow": FLOW }),
    )
    .unwrap();
    assert_eq!(
        w.call(&w.admin, "PUT", "/v1/triggers/t", github_body())
            .unwrap_err()
            .status,
        409
    );
}

#[test]
fn github_triggers_keep_their_secret_sealed_and_show_it_once() {
    let w = world();
    let (status, created) = w
        .call(&w.admin, "PUT", "/v1/triggers/triage", github_body())
        .unwrap();
    assert_eq!(status, 201);
    let secret = created["webhook_secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("whsec_") && secret.len() == 6 + 64);
    let id = created["trigger"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["trigger"]["webhook_path"], webhook_path(&id));
    assert!(!w.dump("flow_triggers").contains(&secret));
    assert!(!w.dump("audit_log").contains(&secret));
    let (_, listed) = w.call(&w.member, "GET", "/v1/triggers", json!({})).unwrap();
    assert!(!listed.to_string().contains(&secret));

    // Saving again keeps the secret; rotating replaces it.
    let (_, again) = w
        .call(&w.admin, "PUT", "/v1/triggers/triage", github_body())
        .unwrap();
    assert!(again.get("webhook_secret").is_none());
    assert_eq!(
        w.hook(
            &id,
            "issues",
            "d-0",
            secret.as_bytes(),
            &labelled(1, "agent")
        )
        .unwrap()
        .0,
        202
    );
    let mut rotate = github_body();
    rotate["rotate_secret"] = json!(true);
    let (_, rotated) = w
        .call(&w.admin, "PUT", "/v1/triggers/triage", rotate)
        .unwrap();
    let fresh = rotated["webhook_secret"].as_str().unwrap();
    assert_ne!(fresh, secret);
    assert_eq!(
        w.hook(
            &id,
            "issues",
            "d-1",
            secret.as_bytes(),
            &labelled(1, "agent")
        )
        .unwrap_err()
        .status,
        401
    );
    assert_eq!(
        w.hook(
            &id,
            "issues",
            "d-1",
            fresh.as_bytes(),
            &labelled(1, "agent")
        )
        .unwrap()
        .0,
        202
    );

    // No master key: a GitHub trigger cannot be made.
    let error = block_on(async {
        let (caller, policy) = gate(&w.db, Some(&w.admin), false, "PUT", "/v1/triggers/other")
            .await
            .unwrap();
        handle(
            &w.db,
            None,
            &w.runs,
            &caller,
            &policy,
            "PUT",
            &github_body(),
            T0,
            "req",
        )
        .await
    })
    .unwrap_err();
    assert_eq!(error.status, 503);
}

#[test]
fn webhooks_start_flows_with_mapped_inputs_once_per_delivery() {
    let w = world();
    let (_, created) = w
        .call(&w.admin, "PUT", "/v1/triggers/triage", github_body())
        .unwrap();
    let secret = created["webhook_secret"]
        .as_str()
        .unwrap()
        .as_bytes()
        .to_vec();
    let id = created["trigger"]["id"].as_str().unwrap().to_owned();

    let (status, body) = w
        .hook(&id, "issues", "delivery-1", &secret, &labelled(42, "agent"))
        .unwrap();
    assert_eq!(status, 202);
    let (run_id, flow, inputs) = w.runs.last();
    assert_eq!(body["run_id"], run_id);
    assert_eq!(flow, FLOW);
    assert_eq!(inputs, json!({ "number": 42, "title": "Issue #42: Crash" }));

    // GitHub redelivers: nothing new starts.
    let (status, again) = w
        .hook(&id, "issues", "delivery-1", &secret, &labelled(42, "agent"))
        .unwrap();
    assert_eq!((status, again["duplicate"].clone()), (200, json!(true)));
    assert_eq!(again["run_id"], run_id);
    assert_eq!(w.runs.count(), 1);

    // Another label, a ping, a bad signature, an unknown hook.
    assert_eq!(
        w.hook(&id, "issues", "delivery-2", &secret, &labelled(42, "bug"))
            .unwrap(),
        (202, json!({ "ignored": "another label" }))
    );
    assert_eq!(
        w.hook(&id, "ping", "delivery-3", &secret, &json!({}))
            .unwrap()
            .0,
        200
    );
    assert_eq!(
        w.hook(&id, "issues", "delivery-4", b"wrong", &labelled(1, "agent"))
            .unwrap_err()
            .status,
        401
    );
    assert_eq!(
        w.hook("trg_nope", "issues", "d", &secret, &labelled(1, "agent"))
            .unwrap_err()
            .status,
        404
    );
    let missing_delivery = block_on(webhook(
        &w.db,
        Some(&w.keys),
        &w.runs,
        &id,
        Some("issues"),
        None,
        Some(&github::sign(&secret, b"{}")),
        b"{}",
        T0,
    ))
    .unwrap_err();
    assert_eq!(missing_delivery.status, 400);

    // A start the flow engine refuses lets go of the delivery, so a redelivery retries it.
    *w.runs.refuse.borrow_mut() = true;
    assert_eq!(
        w.hook(&id, "issues", "delivery-5", &secret, &labelled(7, "agent"))
            .unwrap_err()
            .status,
        400
    );
    *w.runs.refuse.borrow_mut() = false;
    assert_eq!(
        w.hook(&id, "issues", "delivery-5", &secret, &labelled(7, "agent"))
            .unwrap()
            .0,
        202
    );
    assert_eq!(w.runs.count(), 2);

    // A trigger that is off answers but starts nothing.
    let mut off = github_body();
    off["enabled"] = json!(false);
    w.call(&w.admin, "PUT", "/v1/triggers/triage", off).unwrap();
    assert_eq!(
        w.hook(&id, "issues", "delivery-6", &secret, &labelled(8, "agent"))
            .unwrap()
            .0,
        202
    );
    assert_eq!(w.runs.count(), 2);
}

#[test]
fn manual_runs_render_inputs_and_take_overrides() {
    let w = world();
    w.call(
        &w.admin,
        "PUT",
        "/v1/triggers/ask",
        json!({
            "kind": "manual",
            "flow": FLOW,
            "inputs": { "who": "{{event.by_name}}", "number": 1, "missing": "{{event.nope}}" },
        }),
    )
    .unwrap();
    let (status, body) = w
        .call(
            &w.member,
            "POST",
            "/v1/triggers/ask/run",
            json!({ "inputs": { "number": 5 } }),
        )
        .unwrap();
    assert_eq!(status, 201);
    let (run_id, _, inputs) = w.runs.last();
    assert_eq!(body["run_id"], run_id);
    assert_eq!(inputs["number"], 5);
    assert_eq!(inputs["who"], "member");
    assert_eq!(inputs["missing"], Value::Null);
    assert_eq!(
        w.call(&w.member, "POST", "/v1/triggers/nope/run", json!({}))
            .unwrap_err()
            .status,
        404
    );
    let (_, listed) = w.call(&w.member, "GET", "/v1/triggers", json!({})).unwrap();
    assert_eq!(listed["triggers"][0]["last_run_id"], run_id);
    assert!(w.dump("audit_log").contains("flow_trigger.run"));
}

#[test]
fn templates_keep_types_and_fill_text() {
    let context = json!({ "event": { "n": 3, "t": "x", "list": [1, { "k": "v" }], "nil": null } });
    let rendered = render(
        &json!({
            "n": "{{event.n}}",
            "spaced": "{{ event.n }}",
            "text": "#{{event.n}} {{event.t}}",
            "deep": "{{event.list.1.k}}",
            "missing": "{{event.x}}",
            "missing_text": "a{{event.x}}b",
            "nil_text": "[{{event.nil}}]",
            "obj": "{{event.list}}",
            "nested": { "a": ["{{event.t}}", 2] },
            "unclosed": "{{event.t",
        }),
        &context,
    );
    assert_eq!(
        rendered,
        json!({
            "n": 3, "spaced": 3, "text": "#3 x", "deep": "v", "missing": null,
            "missing_text": "ab", "nil_text": "[]", "obj": [1, { "k": "v" }],
            "nested": { "a": ["x", 2] }, "unclosed": "{{event.t",
        })
    );
}

const MINUTE: i64 = 60_000;

fn schedule(w: &World, name: &str, cron: &str, jitter: u64, overlap: &str) -> Value {
    w.call(
        &w.admin,
        "PUT",
        &format!("/v1/triggers/{name}"),
        json!({
            "kind": "schedule",
            "flow": FLOW,
            "inputs": { "at": "{{event.scheduled_at_ms}}" },
            "schedule": { "cron": cron, "jitter": jitter, "overlap": overlap },
        }),
    )
    .unwrap()
    .1["trigger"]
        .clone()
}

#[test]
fn schedules_fire_when_due_skip_overlaps_and_do_not_catch_up() {
    let w = world();
    let hourly = schedule(&w, "hourly", "0 * * * *", 0, "skip");
    let next = hourly["next_at_ms"].as_i64().unwrap();
    assert!(next > T0 && next % (60 * MINUTE) == 0);
    assert_eq!(hourly["next_due_ms"].as_i64(), Some(next));

    // Not due yet.
    assert_eq!(w.sweep(next - 1).started, 0);
    // Due: starts, and moves to the next hour.
    let swept = w.sweep(next + 2 * MINUTE);
    assert_eq!(swept.started, 1);
    assert_eq!(w.runs.last().2, json!({ "at": next }));
    // The same minute swept twice starts nothing new.
    assert_eq!(w.sweep(next + 3 * MINUTE).started, 0);

    // Next hour while the run still goes: skipped.
    let swept = w.sweep(next + 60 * MINUTE);
    assert_eq!((swept.started, swept.skipped), (0, 1));
    assert!(w.dump("flow_trigger_fires").contains("skipped"));

    // The run finishes; three hours pass: one fire, not three.
    w.runs.finish_all();
    let swept = w.sweep(next + 4 * 60 * MINUTE + 5 * MINUTE);
    assert_eq!(swept.started, 1);
    assert_eq!(w.runs.count(), 2);
    let (_, listed) = w.call(&w.member, "GET", "/v1/triggers", json!({})).unwrap();
    assert_eq!(
        listed["triggers"][0]["next_at_ms"].as_i64(),
        Some(next + 5 * 60 * MINUTE)
    );

    // overlap allow starts while the last one runs.
    let every = schedule(&w, "every", "* * * * *", 0, "allow");
    let at = every["next_at_ms"].as_i64().unwrap();
    w.sweep(at);
    w.sweep(at + MINUTE);
    assert_eq!(w.runs.count(), 4);

    // Off schedules never fire; old fires are purged.
    let mut off = json!({ "kind": "schedule", "flow": FLOW, "enabled": false,
                          "schedule": { "cron": "* * * * *" } });
    w.call(&w.admin, "PUT", "/v1/triggers/every", off.take())
        .unwrap();
    w.call(&w.admin, "DELETE", "/v1/triggers/hourly", json!({}))
        .unwrap();
    let later = at + FIRE_RETENTION_MS + 10 * MINUTE;
    let swept = w.sweep(later);
    assert_eq!(swept.started, 0);
    assert!(swept.purged > 0);
    assert!(w.dump("flow_trigger_fires").is_empty());
}

#[test]
fn jitter_delays_the_due_time_within_bounds() {
    let w = world();
    let t = schedule(&w, "j", "*/10 * * * *", 600, "skip");
    let at = t["next_at_ms"].as_i64().unwrap();
    let due = t["next_due_ms"].as_i64().unwrap();
    assert!((at..=at + 600_000).contains(&due));
    let id = t["id"].as_str().unwrap();
    assert_eq!(due, at + cron::jitter_ms(id, at, 600));
    if due > at {
        assert_eq!(w.sweep(due - 1).started, 0);
    }
    assert_eq!(w.sweep(due).started, 1);
}

#[test]
fn sweeps_rewrap_webhook_secrets_after_a_key_rotation() {
    let mut w = world();
    w.keys = keys(1, None);
    let (_, created) = w
        .call(&w.admin, "PUT", "/v1/triggers/triage", github_body())
        .unwrap();
    let secret = created["webhook_secret"]
        .as_str()
        .unwrap()
        .as_bytes()
        .to_vec();
    let id = created["trigger"]["id"].as_str().unwrap().to_owned();
    w.keys = keys(2, Some(1));
    assert_eq!(w.sweep(T0).rewrapped, 1);
    assert_eq!(w.sweep(T0).rewrapped, 0);
    w.keys = keys(2, None);
    assert_eq!(
        w.hook(&id, "issues", "d", &secret, &labelled(3, "agent"))
            .unwrap()
            .0,
        202
    );
}
