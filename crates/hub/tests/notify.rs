//! M2-011 live tests of Web Push notifications against a running hub (`wrangler dev --local`):
//! a thread event leads, through the NOTIFY queue, to one encrypted and VAPID-signed POST at a
//! fake push service served by this test process, whose body the test decrypts with the
//! subscription's private key.
//!
//! Needs `HUB_URL` and a hub started with `DEV_FIXTURES=1` and a `VAPID_PRIVATE_KEY` var, a P-256
//! key that `scripts/hub-test.sh` generates for each run. `bash scripts/hub-test.sh notify` does
//! all of that. Without
//! `HUB_URL` every test fails with a message saying so; nothing passes vacuously. The `live`
//! feature (required by `[[test]] notify`) keeps this file out of a plain `cargo test -p hub`.
//!
//! All tests act as the dev user, and every thread event of the dev org notifies all of that
//! user's subscriptions, so the tests run one at a time (`serial()`) and remove their
//! subscriptions and prefs when they start.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};

use hub::notify::webpush::b64_decode;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};

const SECRET_TITLE: &str = "Run rm -rf /home/ada/secret-plans.txt?";

use common::push::*;
use common::*;

fn unique(name: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{name}_{}_{:x}_{}",
        std::process::id(),
        now_ms(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// A thread mapped to the dev org (as thread creation would).
fn unique_thread(name: &str) -> String {
    let thread = format!("th_{}", unique(name));
    let hosted = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/host"),
        true,
        None,
        Some(&json!({ "machine_id": "mch_notify" })),
    );
    assert_eq!(hosted.status, 200, "host thread: {}", hosted.body);
    thread
}

fn runner_event(thread: &str, task: &str, event: Value) {
    let envelope = json!({
        "v": 1, "seq": 0, "thread_id": thread, "task_id": task, "run_id": "run_1",
        "ts": format_timestamp(now_ms()), "event": event,
    });
    let reply = http(
        "POST",
        &format!("/v1/dev/threads/{thread}/events"),
        true,
        None,
        Some(&envelope),
    );
    assert_eq!(reply.status, 200, "dev append: {}", reply.body);
}

/// A prompt, which opens the run, then `RunStarted`.
fn start_run(thread: &str, task: &str) {
    let reply = http(
        "POST",
        &format!("/v1/threads/{thread}/prompts"),
        true,
        Some(&unique("idk")),
        Some(
            &json!({ "task_id": task, "parts": [{ "type": "text", "text": "do the secret thing" }] }),
        ),
    );
    assert_eq!(reply.status, 202, "prompt: {}", reply.body);
    runner_event(
        thread,
        task,
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
}

fn raise_interrupt(thread: &str, task: &str, interrupt: &str) {
    runner_event(
        thread,
        task,
        json!({
            "type": "Interrupt", "interrupt_id": interrupt, "kind": "approval",
            "title": SECRET_TITLE, "message": "it will read secret-plans.txt",
            "expires_at": format_timestamp(now_ms() + 10 * 60 * 1000),
            "options": [
                { "option_id": "allow", "name": "Allow", "kind": "allow_once" },
                { "option_id": "reject", "name": "Reject", "kind": "reject_once" },
            ],
        }),
    );
}

fn finish_run(thread: &str, task: &str) {
    runner_event(
        thread,
        task,
        json!({ "type": "RunFinished", "outcome": { "type": "success", "stop_reason": "end_turn" } }),
    );
}

// ---- tests ------------------------------------------------------------------------------

#[test]
fn an_interrupt_leads_to_one_encrypted_vapid_signed_push_with_ids_only() {
    let _serial = serial();
    let (service, browser, endpoint) = setup("interrupt");
    let thread = unique_thread("int");
    let task = "tk_notify_1";

    start_run(&thread, task);
    raise_interrupt(&thread, task, "int_1");
    let request = service.wait_for(0);

    // Web Push headers (RFC 8030, 8291, 8292).
    assert_eq!(request.path, "/push/interrupt");
    assert_eq!(request.header("content-encoding"), "aes128gcm");
    assert_eq!(
        request.header("topic"),
        task,
        "one pending notification per task"
    );
    assert_eq!(request.header("urgency"), "high");
    assert_eq!(request.header("ttl"), "86400");
    let authorization = request.header("authorization");
    let rest = authorization
        .strip_prefix("vapid t=")
        .expect("vapid scheme");
    let (jwt, k) = rest.split_once(", k=").expect("k parameter");
    let parts: Vec<&str> = jwt.split('.').collect();
    let claims: Value = serde_json::from_slice(&b64_decode(parts[1]).unwrap()).unwrap();
    assert_eq!(
        claims["aud"],
        format!("http://127.0.0.1:{}", service.port),
        "aud is the push service origin"
    );
    let verifying =
        VerifyingKey::from_sec1_bytes(&b64_decode(k).unwrap()).expect("k is a P-256 key");
    verifying
        .verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &Signature::from_slice(&b64_decode(parts[2]).unwrap()).unwrap(),
        )
        .expect("the VAPID JWT is signed by k");
    // The hub serves that same key to clients that subscribe.
    let served = http("GET", "/v1/push/vapid-public-key", true, None, None);
    assert_eq!(served.status, 200, "{}", served.body);
    assert_eq!(served.json()["public_key"], k);

    // The body is ciphertext; the browser's key opens it, and it holds ids and a generic title.
    let raw = String::from_utf8_lossy(&request.body).into_owned();
    assert!(!raw.contains(&thread) && !raw.contains("int_1"));
    let payload = browser.open(&request);
    assert_eq!(payload["kind"], "approval_needed");
    assert_eq!(payload["title"], "Approval needed");
    assert_eq!(payload["thread_id"], thread.as_str());
    assert_eq!(payload["task_id"], task);
    assert_eq!(payload["interrupt_id"], "int_1");
    let text = payload.to_string();
    for leaked in ["rm -rf", "secret", "do the"] {
        assert!(!text.contains(leaked), "payload leaks {leaked:?}: {text}");
    }

    // Actionable approval: the action answers through the existing, authenticated route.
    let allow = payload["actions"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["action"] == "allow"))
        .expect("allow action");
    assert_eq!(payload["actions"][1]["action"], "deny");
    let answer = http(
        "POST",
        &format!("/v1/threads/{thread}/interrupts/int_1"),
        true,
        Some(&unique("idk")),
        Some(&json!({ "outcome": { "type": "selected", "option_id": allow["option_id"] } })),
    );
    assert_eq!(
        answer.status, 200,
        "answer from the notification: {}",
        answer.body
    );
    assert_eq!(answer.json()["interrupt_id"], "int_1");
    let unauthenticated = http(
        "POST",
        &format!("/v1/threads/{thread}/interrupts/int_1"),
        false,
        Some(&unique("idk")),
        Some(&json!({ "outcome": { "type": "selected", "option_id": "allow" } })),
    );
    assert_eq!(unauthenticated.status, 401, "no new unauthenticated route");

    service.assert_no_more_than(1);
    unsubscribe(&endpoint);
}

#[test]
fn a_gone_endpoint_is_deleted_and_a_5xx_is_retried_by_the_queue() {
    let _serial = serial();
    let (service, _browser, endpoint) = setup("flaky");

    // 503 first: the consumer asks the queue to retry, and the retry is delivered.
    service.answer_next(&[503]);
    let thread = unique_thread("retry");
    start_run(&thread, "tk_notify_2");
    finish_run(&thread, "tk_notify_2");
    let first = service.wait_for(0);
    let retried = service.wait_for(1);
    assert_eq!(first.path, retried.path);
    assert_eq!(retried.header("topic"), "tk_notify_2");
    service.assert_no_more_than(2);

    // 410: the subscription is deleted. Registering the endpoint again creates a new row (201),
    // where an existing row would answer 200.
    service.answer_next(&[410]);
    let thread = unique_thread("gone");
    start_run(&thread, "tk_notify_3");
    finish_run(&thread, "tk_notify_3");
    service.wait_for(2);
    service.assert_no_more_than(3);
    let again = subscribe(&Browser::new(), &endpoint);
    assert_eq!(
        again.status, 201,
        "the 410 deleted the subscription: {}",
        again.body
    );

    // 404 behaves the same.
    service.answer_next(&[404]);
    let thread = unique_thread("gone404");
    start_run(&thread, "tk_notify_4");
    finish_run(&thread, "tk_notify_4");
    service.wait_for(3);
    service.assert_no_more_than(4);
    let again = subscribe(&Browser::new(), &endpoint);
    assert_eq!(
        again.status, 201,
        "the 404 deleted the subscription: {}",
        again.body
    );
    unsubscribe(&endpoint);
}

#[test]
fn a_partly_failed_job_is_retried_for_its_failed_subscription_only() {
    let _serial = serial();
    reset_prefs();
    let service = PushService::start();
    let (ok, flaky) = (
        service.endpoint("partial_ok"),
        service.endpoint("partial_flaky"),
    );
    let (ok_browser, flaky_browser) = (Browser::new(), Browser::new());
    assert_eq!(subscribe(&ok_browser, &ok).status, 201);
    assert_eq!(subscribe(&flaky_browser, &flaky).status, 201);

    // One subscription answers 503 once; the other answers 201 and must not be sent to again.
    service.answer_for("partial_flaky", &[503]);
    let thread = unique_thread("partial");
    start_run(&thread, "tk_partial");
    finish_run(&thread, "tk_partial");

    // Three requests in all: the 201 subscription once, the 503 one twice (the retry is a new job).
    service.wait_for(2);
    service.assert_no_more_than(3);
    assert_eq!(
        service.count_for("partial_ok"),
        1,
        "the delivered subscription gets exactly one push"
    );
    assert_eq!(service.count_for("partial_flaky"), 2);
    let received = service.received.lock().unwrap().clone();
    for request in received.iter().filter(|r| r.path == "/push/partial_flaky") {
        assert_eq!(request.header("topic"), "tk_partial");
        assert_eq!(flaky_browser.open(request)["kind"], "task_done");
    }
    for request in received.iter().filter(|r| r.path == "/push/partial_ok") {
        assert_eq!(ok_browser.open(request)["kind"], "task_done");
    }

    unsubscribe(&ok);
    unsubscribe(&flaky);
}

#[test]
fn prefs_class_thread_mute_and_quiet_hours_suppress_deliveries() {
    let _serial = serial();
    let (service, browser, endpoint) = setup("prefs");
    let (muted, open) = (unique_thread("muted"), unique_thread("open"));

    let prefs = http(
        "PUT",
        "/v1/push/prefs",
        true,
        None,
        Some(&json!({
            "classes": { "task_failed": false },
            "muted_threads": [muted],
        })),
    );
    assert_eq!(prefs.status, 200, "put prefs: {}", prefs.body);
    assert_eq!(
        http("GET", "/v1/push/prefs", true, None, None).json(),
        prefs.json()
    );

    // A muted thread and a switched-off class are both skipped.
    start_run(&muted, "tk_muted");
    finish_run(&muted, "tk_muted");
    start_run(&open, "tk_failed");
    runner_event(
        &open,
        "tk_failed",
        json!({ "type": "RunError", "reason": "error", "message": "boom" }),
    );
    service.assert_no_more_than(0);

    // The same open thread still notifies for a class that is on.
    start_run(&open, "tk_done");
    finish_run(&open, "tk_done");
    let request = service.wait_for(0);
    let payload = browser.open(&request);
    assert_eq!(payload["kind"], "task_done");
    assert_eq!(payload["title"], "Task finished");
    assert_eq!(request.header("urgency"), "normal");
    service.assert_no_more_than(1);

    // Quiet hours around now (in UTC) skip everything; a window elsewhere does not.
    let minute_now = (now_ms() / 60_000) % (24 * 60);
    let hhmm = |minute: u64| format!("{:02}:{:02}", (minute / 60) % 24, minute % 60);
    let around_now = json!({ "quiet_hours": {
        "start": hhmm(minute_now + 24 * 60 - 120), "end": hhmm(minute_now + 120), "tz": "UTC" } });
    assert_eq!(
        http("PUT", "/v1/push/prefs", true, None, Some(&around_now)).status,
        200
    );
    start_run(&open, "tk_quiet");
    finish_run(&open, "tk_quiet");
    service.assert_no_more_than(1);
    let elsewhere = json!({ "quiet_hours": {
        "start": hhmm(minute_now + 240), "end": hhmm(minute_now + 300), "tz": "UTC" } });
    assert_eq!(
        http("PUT", "/v1/push/prefs", true, None, Some(&elsewhere)).status,
        200
    );
    start_run(&open, "tk_loud");
    finish_run(&open, "tk_loud");
    service.wait_for(1);

    reset_prefs();
    unsubscribe(&endpoint);
}

#[test]
fn the_push_routes_validate_and_authenticate() {
    let _serial = serial();
    reset_prefs();
    let browser = Browser::new();
    let service = PushService::start();
    let endpoint = service.endpoint("routes");

    // 401 without a token, on every route.
    for (method, path) in [
        ("POST", "/v1/push/subscriptions"),
        ("DELETE", "/v1/push/subscriptions"),
        ("GET", "/v1/push/prefs"),
        ("PUT", "/v1/push/prefs"),
        ("GET", "/v1/push/vapid-public-key"),
    ] {
        let body = json!({});
        let reply = http(method, path, false, None, Some(&body));
        assert_eq!(reply.status, 401, "{method} {path}: {}", reply.body);
    }

    // Idempotent per endpoint: 201 then 200 with the same id.
    let first = subscribe(&browser, &endpoint);
    assert_eq!(first.status, 201, "{}", first.body);
    let again = subscribe(&browser, &endpoint);
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(first.json()["id"], again.json()["id"]);

    // Bad input is 400 in the client-api error shape.
    for body in [
        json!({}),
        json!({ "endpoint": endpoint }),
        json!({ "endpoint": "http://example.com/x", "keys": browser.subscription("x")["keys"] }),
        json!({ "endpoint": "https://push.example.net/x", "keys": { "p256dh": "AAAA", "auth": "AAAA" } }),
    ] {
        let reply = http("POST", "/v1/push/subscriptions", true, None, Some(&body));
        assert_eq!(reply.status, 400, "{body}: {}", reply.body);
        assert_eq!(reply.json()["error"], "invalid_request");
    }
    for body in [
        json!({ "classes": { "nope": true } }),
        json!({ "quiet_hours": { "start": "22:00", "end": "07:00", "tz": "Mars/Base" } }),
        json!({ "quiet_hours": { "start": "22:00", "end": "22:00", "tz": "UTC" } }),
    ] {
        let reply = http("PUT", "/v1/push/prefs", true, None, Some(&body));
        assert_eq!(reply.status, 400, "{body}: {}", reply.body);
    }
    // An IANA zone resolves on the Worker (the runtime's tz database).
    let berlin =
        json!({ "quiet_hours": { "start": "22:00", "end": "07:00", "tz": "Europe/Berlin" } });
    let reply = http("PUT", "/v1/push/prefs", true, None, Some(&berlin));
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.json()["quiet_hours"]["tz"], "Europe/Berlin");

    // DELETE removes the subscription (a re-subscribe is new again) and is safe to repeat.
    unsubscribe(&endpoint);
    unsubscribe(&endpoint);
    let fresh = subscribe(&browser, &endpoint);
    assert_eq!(fresh.status, 201, "{}", fresh.body);
    unsubscribe(&endpoint);
    reset_prefs();
}
