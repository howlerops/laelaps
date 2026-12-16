//! M2B-018 live: an agent on the runner's network, registered `via_machine_id`, against
//! `wrangler dev --local`. The runner (a fake on the tunnel) lists one agent URL in its `hello`;
//! the hub mirrors that list into D1, the A2A Worker reaches the hub's Machine DO through its
//! `MACHINE` binding, and the card fetch goes down the tunnel as a `relay_request` that the fake
//! runner answers. A URL the runner does not list is refused before anything goes down the
//! tunnel, and once the runner is gone the fetch fails with `machine_offline`.
//!
//! Run with `bash scripts/hub-test.sh relay_live`.

mod common;

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use common::tunnel::*;
use common::*;

/// A private address: never reachable from the Worker, only through the runner.
const LISTED: &str = "http://10.77.0.5:8080/agents/reviewer/";
const CARD: &str = "http://10.77.0.5:8080/agents/reviewer/.well-known/agent-card.json";

fn card(description: &str) -> Value {
    json!({
        "name": "reviewer",
        "description": description,
        "supportedInterfaces": [{
            "url": "http://10.77.0.5:8080/agents/reviewer/a2a",
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.0.0",
        "capabilities": { "streaming": false },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": []
    })
}

/// A machine row in the dev org and its tunnel, with `relays` in its `hello`.
fn relaying_machine(relays: &[&str]) -> (String, Ws) {
    let created = http(
        "POST",
        "/v1/machines",
        true,
        None,
        Some(&json!({"name": unique("laptop", "relay"), "kind": "local"})),
    );
    assert_eq!(created.status, 201, "create: {}", created.body);
    let created = created.json();
    let machine = created["machine"]["id"].as_str().expect("id").to_owned();
    let credential = created["credential"].as_str().expect("credential");
    let mut ws = open_tunnel(&machine, Some(credential)).expect("tunnel");
    let mut hello = hello(&machine, None, 0);
    hello["capabilities"]["relays"] = json!(relays);
    ws.send_text(&hello.to_string());
    let welcome = ws.json();
    assert_eq!(welcome["t"], "welcome", "{welcome}");
    // The list reaches D1 (and the machine list) with the hello.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let listed = http("GET", "/v1/machines", true, None, None).json();
        let row = listed["machines"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["machine_id"] == machine.as_str())
            })
            .cloned()
            .unwrap_or(Value::Null);
        if row["capabilities"]["relays"] == json!(relays) {
            break;
        }
        assert!(Instant::now() < deadline, "relays never listed: {row}");
        std::thread::sleep(Duration::from_millis(200));
    }
    (machine, ws)
}

/// Answers the next `relay_request` with `status` and `body`, and returns the request.
fn answer(ws: &mut Ws, status: u16, body: &Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "no relay_request");
        let Some(Msg::Json(frame)) = ws.recv_within(Duration::from_millis(500)) else {
            continue;
        };
        if frame["t"] != "relay_request" {
            continue; // pings, acks and the like
        }
        let id = frame["request_id"].as_str().expect("request_id").to_owned();
        let text = body.to_string();
        ws.send_text(
            &json!({"t": "relay_head", "request_id": id, "status": status,
                    "headers": [["content-type", "application/json"]]})
            .to_string(),
        );
        ws.send_text(
            &json!({"t": "relay_body", "request_id": id, "data": STANDARD.encode(text.as_bytes())})
                .to_string(),
        );
        ws.send_text(&json!({"t": "relay_end", "request_id": id}).to_string());
        return frame;
    }
}

fn add(body: Value) -> std::thread::JoinHandle<Reply> {
    std::thread::spawn(move || http("POST", "/v1/agents", true, None, Some(&body)))
}

#[test]
fn an_agent_behind_a_runner_is_reached_through_its_tunnel() {
    let _serial = serial();
    let (machine, mut ws) = relaying_machine(&[LISTED]);
    let name = unique("agent", "lan").to_ascii_lowercase();

    // Without the machine, a private address is refused as ever.
    let direct = http(
        "POST",
        "/v1/agents",
        true,
        None,
        Some(&json!({"kind": "byo", "name": name, "url": LISTED})),
    );
    assert_eq!(direct.status, 400, "{}", direct.body);

    // A URL the runner does not list: refused here, nothing goes down the tunnel.
    let unlisted = http(
        "POST",
        "/v1/agents",
        true,
        None,
        Some(&json!({"kind": "byo", "name": name,
                     "url": "http://10.77.0.6:8080/", "via_machine_id": machine})),
    );
    assert_eq!(unlisted.status, 403, "{}", unlisted.body);
    assert_eq!(unlisted.json()["error"], "not_relayed");
    assert!(
        ws.recv_within(Duration::from_millis(500))
            .is_none_or(|msg| !matches!(&msg, Msg::Json(f) if f["t"] == "relay_request")),
        "a request went down for an unlisted URL"
    );

    // Through the machine: the card fetch is a relay_request the runner answers.
    let pending =
        add(json!({"kind": "byo", "name": name, "url": LISTED, "via_machine_id": machine}));
    let request = answer(&mut ws, 200, &card("On the LAN."));
    assert_eq!(request["method"], "GET", "{request}");
    assert_eq!(request["url"], CARD, "{request}");
    let added = pending.join().expect("add");
    assert_eq!(added.status, 201, "add: {}", added.body);
    let agent = added.json()["agent"].clone();
    let id = agent["id"].as_str().expect("id").to_owned();
    assert_eq!(agent["relay_machine_id"], machine.as_str());
    assert_eq!(agent["card"]["description"], "On the LAN.");

    // A forced refresh goes the same way.
    let refresh = format!("/v1/agents/{id}/refresh");
    let pending = {
        let refresh = refresh.clone();
        std::thread::spawn(move || {
            http("POST", &refresh, true, None, Some(&json!({"force": true})))
        })
    };
    answer(&mut ws, 200, &card("Still on the LAN."));
    let refreshed = pending.join().expect("refresh");
    assert_eq!(refreshed.status, 200, "refresh: {}", refreshed.body);
    assert_eq!(refreshed.json()["changed"], true, "{}", refreshed.body);

    // The runner goes away: the fetch fails, the kept card stands.
    ws.drop_abruptly();
    wait_state(&machine, "offline", |s| s["presence"] != "online");
    let gone = http("POST", &refresh, true, None, Some(&json!({"force": true})));
    assert_ne!(gone.status, 200, "{}", gone.body);
    assert!(gone.body.contains("machine_offline"), "{}", gone.body);
    let listed = http("GET", "/v1/agents", true, None, None).json();
    let row = listed["agents"]
        .as_array()
        .expect("agents")
        .iter()
        .find(|a| a["id"] == id.as_str())
        .cloned()
        .expect("listed");
    assert_eq!(row["card"]["description"], "Still on the LAN.");

    let deleted = http("DELETE", &format!("/v1/agents/{id}"), true, None, None);
    assert_eq!(deleted.status, 200, "{}", deleted.body);
}
