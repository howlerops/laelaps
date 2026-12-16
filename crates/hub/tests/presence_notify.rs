//! M2B-014 live tests: a machine that comes back online while commands are queued for it sends
//! one "machine back" push to each of the org's subscriptions, and a comeback inside the debounce
//! window sends none.
//!
//! The runner side is the hand-written tunnel client and the push side the fake push service,
//! both shared with `machine_do.rs` and `notify.rs` in `tests/common`. Needs `HUB_URL` and the per-run VAPID key that
//! `bash scripts/hub-test.sh presence_notify` sets up. The `live` feature (required by
//! `[[test]] presence_notify` in Cargo.toml) keeps this file out of a plain `cargo test -p hub`.
//!
//! Every notification of the dev org reaches the dev user's subscriptions, so the tests run one at
//! a time (`serial()`), reset the prefs and remove their subscriptions at the end.

mod common;

use serde_json::json;

use common::push::*;
use common::tunnel::*;
use common::*;

/// A named machine through the admin API (its row gives the push title its name): `(id, credential)`.
fn named_machine(name: &str) -> (String, String) {
    let reply = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({"name": name, "kind": "local"})),
    );
    assert_eq!(reply.status, 201, "create machine: {}", reply.body);
    let body = reply.json();
    (
        body["machine"]["id"].as_str().expect("id").to_owned(),
        body["credential"].as_str().expect("credential").to_owned(),
    )
}

// ---- tests ------------------------------------------------------------------------------

#[test]
fn a_machine_back_with_queued_work_sends_one_push_with_ids_and_a_generic_title() {
    let _serial = serial();
    let (service, browser, endpoint) = setup("back");
    // A named machine: its name must not reach the push (the phone looks it up itself).
    let (machine, credential) = named_machine("Garage Mac");
    let thread = unique("th", "back");
    init_thread(&thread, &machine);

    // The machine is offline, so the prompt waits in its outbox.
    let reply = prompt(&thread, "tk_1", &unique("idk", "back"));
    assert_eq!(reply.status, 202, "prompt: {}", reply.body);
    assert_eq!(machine_state(&machine)["outbox_len"], 1);

    // The runner comes back with the prompt still unacked: one push.
    let mut runner = Runner::first(&machine, &credential);
    runner.read_commands(1);
    let payload = browser.open(&service.wait_for(0));
    assert_eq!(payload["kind"], "machine_back");
    assert_eq!(payload["title"], "Machine back online");
    assert_eq!(payload["thread_id"], thread.as_str());
    assert_eq!(payload["machine_id"], machine.as_str());
    let text = payload.to_string();
    assert!(!text.contains("do it"), "prompt text in a push: {text}");
    assert!(
        !text.contains("Garage Mac"),
        "machine name in a push: {text}"
    );
    service.assert_no_more_than(1);

    unsubscribe(&endpoint);
    drop(runner);
}

#[test]
fn a_quick_reconnect_within_the_window_sends_no_second_push() {
    let _serial = serial();
    let (service, _browser, endpoint) = setup("flap");
    let machine = unique("mch", "flap");
    let thread = unique("th", "flap");
    let credential = dev_credential(&machine);
    init_thread(&thread, &machine);
    let reply = prompt(&thread, "tk_1", &unique("idk", "flap"));
    assert_eq!(reply.status, 202, "prompt: {}", reply.body);

    let mut runner = Runner::first(&machine, &credential);
    runner.read_commands(1);
    service.wait_for(0);

    // The socket drops and the runner is back at once, still with the prompt unacked. The
    // comeback is inside the debounce window, so it sends nothing.
    let saved = runner.crash(None);
    wait_state(&machine, "offline", |s| s["presence"] == "offline");
    let _again = Runner::connect(&machine, &credential, saved);
    wait_state(&machine, "online", |s| s["presence"] == "online");
    service.assert_no_more_than(1);

    unsubscribe(&endpoint);
}

#[test]
fn a_machine_back_with_nothing_queued_sends_no_push() {
    let _serial = serial();
    let (service, _browser, endpoint) = setup("idle");
    let machine = unique("mch", "idle");
    let thread = unique("th", "idle");
    let credential = dev_credential(&machine);
    init_thread(&thread, &machine);

    let _runner = Runner::first(&machine, &credential);
    wait_state(&machine, "online", |s| s["presence"] == "online");
    service.assert_no_more_than(0);

    unsubscribe(&endpoint);
}

#[test]
fn a_machine_back_goes_to_every_subscription_of_the_user() {
    let _serial = serial();
    let (service, browser, endpoint) = setup("device-a");
    // The same user's second device (a second endpoint of the same browser keys).
    let second = service.endpoint("device-b");
    let reply = subscribe(&browser, &second);
    assert_eq!(reply.status, 201, "second subscribe: {}", reply.body);
    let machine = unique("mch", "devices");
    let thread = unique("th", "devices");
    let credential = dev_credential(&machine);
    init_thread(&thread, &machine);
    let reply = prompt(&thread, "tk_1", &unique("idk", "devices"));
    assert_eq!(reply.status, 202, "prompt: {}", reply.body);

    let mut runner = Runner::first(&machine, &credential);
    runner.read_commands(1);
    // One push on each of the two subscriptions, both with the machine id.
    for n in 0..2 {
        let payload = browser.open(&service.wait_for(n));
        assert_eq!(payload["kind"], "machine_back");
        assert_eq!(payload["machine_id"], machine.as_str());
        assert_eq!(payload["title"], "Machine back online");
    }
    service.assert_no_more_than(2);

    unsubscribe(&endpoint);
    unsubscribe(&second);
    drop(runner);
}
