//! Native tests of the agent registry (M2-004) over the real migrations, with a fake network
//! (the HTTP surface is `tests/agents.rs`; the guard itself is a2a-edge's `tests/registry.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::IpAddr;
use std::rc::Rc;

use a2a_edge::client::jws::canonical;
use a2a_edge::client::registry::{HttpResponse, Limits, Net, NetError, UrlPolicy};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::Signer;
use serde_json::{Value, json};

use super::a2a_policy;
use super::registry::{handle, is_registry_path};
use crate::agents::relay::Relay;
use crate::auth::Principal;
use crate::auth::github_tests::{Fake, block_on, seed_org};
use crate::db::Role;
use crate::threads::ApiError;

const T0: i64 = 1_800_000_000_000;
const CARD: &str = "https://agent.example.com/.well-known/agent-card.json";
const JWKS: &str = "https://agent.example.com/.well-known/jwks.json";
const STRICT: UrlPolicy = UrlPolicy {
    relayed: None,
    allow_loopback: false,
};

#[derive(Default)]
struct FakeNet {
    pages: RefCell<HashMap<String, HttpResponse>>,
    asked: RefCell<Vec<String>>,
}

impl FakeNet {
    fn page(&self, url: &str, body: &Value, headers: &[(&str, &str)]) {
        self.pages.borrow_mut().insert(
            url.to_owned(),
            HttpResponse {
                status: 200,
                headers: headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                body: body.to_string().into_bytes(),
            },
        );
    }

    fn fetches(&self) -> usize {
        self.asked.borrow().len()
    }
}

impl Net for FakeNet {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        Ok(match host {
            "agent.example.com" => vec!["93.184.215.14".parse().unwrap()],
            "inside.example.com" => vec!["10.1.2.3".parse().unwrap()],
            _ => Vec::new(),
        })
    }

    async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        _limits: &Limits,
    ) -> Result<HttpResponse, NetError> {
        self.asked.borrow_mut().push(url.to_owned());
        let pages = self.pages.borrow();
        let page = pages
            .get(url)
            .ok_or_else(|| NetError::Other(format!("no page {url}")))?;
        let etag = headers.iter().find(|(k, _)| *k == "if-none-match");
        if let Some((_, etag)) = etag
            && page.header("etag") == Some(etag)
        {
            return Ok(HttpResponse {
                status: 304,
                headers: page.headers.clone(),
                body: Vec::new(),
            });
        }
        Ok(page.clone())
    }
}

/// The network through a machine (M2B-018): the LAN pages, and which machine was asked.
#[derive(Default)]
struct FakeRelay {
    lan: Rc<FakeNet>,
    machines: RefCell<Vec<String>>,
}

struct Through(Rc<FakeNet>);

impl Net for Through {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Err("a relayed agent is never resolved".to_owned())
    }

    async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        limits: &Limits,
    ) -> Result<HttpResponse, NetError> {
        self.0.get(url, headers, limits).await
    }
}

impl Relay for FakeRelay {
    type Net = Through;
    fn net(&self, machine_id: &str) -> Through {
        self.machines.borrow_mut().push(machine_id.to_owned());
        Through(Rc::clone(&self.lan))
    }
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_slice(&[seed; 32]).unwrap()
}

fn jwk(key: &SigningKey, kid: &str) -> Value {
    let point = key.verifying_key().to_encoded_point(false);
    json!({ "kty": "EC", "crv": "P-256", "kid": kid,
            "x": b64(point.x().unwrap()), "y": b64(point.y().unwrap()) })
}

fn card(description: &str) -> Value {
    json!({
        "name": "reviewer",
        "description": description,
        "supportedInterfaces": [{
            "url": "https://agent.example.com/a2a",
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.0.0",
        "capabilities": {},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": []
    })
}

fn signed(key: &SigningKey, kid: &str, mut card: Value) -> Value {
    let protected = b64(json!({ "alg": "ES256", "kid": kid }).to_string().as_bytes());
    let input = format!("{protected}.{}", b64(canonical(&card).as_bytes()));
    let signature: p256::ecdsa::Signature = key.sign(input.as_bytes());
    card["signatures"] =
        json!([{ "protected": protected, "signature": b64(&signature.to_bytes()) }]);
    card
}

struct World {
    db: Fake,
    net: FakeNet,
    relay: FakeRelay,
    owner: Principal,
}

impl World {
    fn new() -> Self {
        let db = Fake::new();
        let owner = seed_org(&db, "org_a", "usr_owner");
        Self {
            db,
            net: FakeNet::default(),
            relay: FakeRelay::default(),
            owner,
        }
    }

    fn call_as(
        &self,
        caller: &Principal,
        method: &str,
        path: &str,
        body: Value,
        now: i64,
    ) -> Result<(u16, Value), ApiError> {
        assert!(is_registry_path(path));
        let policy = a2a_policy(method, path)
            .ok_or_else(|| ApiError::not_found(format!("no route {method} {path}")))?;
        caller.require(policy.role)?;
        block_on(handle(
            &self.db,
            &self.net,
            &self.relay,
            &STRICT,
            caller,
            &policy,
            method,
            path,
            &body,
            now,
            "req_1",
        ))
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: Value,
        now: i64,
    ) -> Result<(u16, Value), ApiError> {
        self.call_as(&self.owner, method, path, body, now)
    }

    fn add_byo(&self) -> Value {
        let (status, answer) = self
            .call(
                "POST",
                "/v1/agents",
                json!({ "kind": "byo", "name": "reviewer", "url": "https://agent.example.com" }),
                T0,
            )
            .expect("added");
        assert_eq!(status, 201);
        answer["agent"].clone()
    }
}

fn code(result: Result<(u16, Value), ApiError>) -> (u16, String) {
    let error = result.expect_err("refused");
    (error.status, error.code.to_owned())
}

#[test]
fn the_routes_and_their_roles() {
    let member = |method, path| a2a_policy(method, path).map(|p| (p.role, p.action, p.target));
    assert_eq!(
        member("GET", "/v1/agents"),
        Some((Role::Member, None, None))
    );
    assert_eq!(
        member("POST", "/v1/agents"),
        Some((Role::Admin, Some("agent.create"), None))
    );
    assert_eq!(
        member("DELETE", "/v1/agents/agt_1"),
        Some((Role::Admin, Some("agent.delete"), Some("agt_1".into())))
    );
    assert_eq!(
        member("POST", "/v1/agents/agt_1/refresh"),
        Some((Role::Admin, Some("agent.refresh"), Some("agt_1".into())))
    );
    assert_eq!(member("PUT", "/v1/agents/agt_1"), None);
    assert!(is_registry_path("/v1/agents") && is_registry_path("/v1/agents/x/refresh"));
    assert!(!is_registry_path("/v1/a2a/agents") && !is_registry_path("/v1/agentsx"));
    // The A2A admin handler never serves these.
    let w = World::new();
    let policy = a2a_policy("GET", "/v1/agents").unwrap();
    let error = block_on(super::handle(
        &w.db,
        &w.owner,
        &policy,
        "GET",
        "/v1/agents",
        &json!({}),
        "https://hub",
        T0,
        "r",
    ))
    .unwrap_err();
    assert_eq!(error.status, 404);
}

#[test]
fn local_and_managed_agents_have_no_url_and_skip_the_network() {
    let w = World::new();
    let (status, local) = w
        .call(
            "POST",
            "/v1/agents",
            json!({ "kind": "local", "name": "laptop-omp", "device_id": "dev_usr_owner" }),
            T0,
        )
        .unwrap();
    assert_eq!(status, 201);
    assert_eq!(local["agent"]["kind"], "local");
    assert_eq!(local["agent"]["device_id"], "dev_usr_owner");
    assert_eq!(local["agent"]["url"], Value::Null);
    w.call(
        "POST",
        "/v1/agents",
        json!({ "kind": "managed", "name": "cloud" }),
        T0,
    )
    .unwrap();
    assert_eq!(w.net.fetches(), 0);

    for (body, why) in [
        (
            json!({ "kind": "local", "name": "x", "url": "https://agent.example.com" }),
            "url",
        ),
        (
            json!({ "kind": "managed", "name": "x", "url": "https://agent.example.com" }),
            "url",
        ),
        (json!({ "kind": "byo", "name": "x" }), "no url"),
        (json!({ "kind": "robot", "name": "x" }), "kind"),
        (
            json!({ "kind": "managed", "name": "x", "device_id": "dev_usr_owner" }),
            "device",
        ),
        (json!({ "kind": "local", "name": "Bad Name" }), "name"),
        (json!({ "kind": "local", "name": "x", "extra": 1 }), "field"),
    ] {
        assert_eq!(
            code(w.call("POST", "/v1/agents", body, T0)),
            (400, "invalid_request".into()),
            "{why}"
        );
    }
    assert_eq!(
        code(w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "local", "name": "x", "device_id": "dev_nope" }),
            T0
        )),
        (404, "not_found".into())
    );
    assert_eq!(
        code(w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "managed", "name": "cloud" }),
            T0
        )),
        (409, "conflict".into())
    );
}

#[test]
fn a_byo_url_is_checked_before_anything_is_kept() {
    let w = World::new();
    for (url, expected) in [
        ("http://agent.example.com", (400, "bad_url")),
        ("https://localhost", (400, "url_not_public")),
        ("https://10.0.0.1", (400, "url_not_public")),
        (
            "https://169.254.169.254/latest/meta-data",
            (400, "url_not_public"),
        ),
        ("https://inside.example.com", (400, "url_not_public")),
        ("https://gone.example.com", (502, "dns_failed")),
    ] {
        let answer = w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "byo", "name": "x", "url": url }),
            T0,
        );
        let (status, got) = code(answer);
        assert_eq!((status, got.as_str()), expected, "{url}");
    }
    // No card at the URL: refused too.
    assert_eq!(
        code(w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "byo", "name": "x", "url": "https://agent.example.com" }),
            T0
        ))
        .1,
        "fetch_failed"
    );
    assert_eq!(w.db.count("SELECT COUNT(*) AS n FROM agents"), 0);
    assert_eq!(w.net.fetches(), 1, "only the public name was fetched");
}

#[test]
fn a_signed_card_pins_its_key_and_refresh_respects_the_cache() {
    let w = World::new();
    let k1 = key(3);
    w.net.page(
        JWKS,
        &json!({ "keys": [jwk(&k1, "k1"), jwk(&key(4), "k2")] }),
        &[],
    );
    w.net.page(
        CARD,
        &signed(&k1, "k1", card("Reviews pull requests.")),
        &[("cache-control", "max-age=300"), ("etag", "\"v1\"")],
    );
    let agent = w.add_byo();
    let id = agent["id"].as_str().unwrap().to_owned();
    assert_eq!(agent["url"], "https://agent.example.com/");
    assert_eq!(agent["card_url"], CARD);
    assert_eq!(agent["card"]["description"], "Reviews pull requests.");
    assert_eq!(agent["signed_by"], json!({ "kid": "k1", "alg": "ES256" }));
    assert_eq!(agent["card_expires_at_ms"], T0 + 300_000);
    let after_add = w.net.fetches();

    // Inside max-age: the kept card, no fetch.
    let path = format!("/v1/agents/{id}/refresh");
    let (_, answer) = w.call("POST", &path, json!({}), T0 + 1_000).unwrap();
    assert_eq!(answer["fetched"], false);
    assert_eq!(w.net.fetches(), after_add);

    // Stale: the ETag goes back and a 304 keeps the card, fresh again.
    let (_, answer) = w.call("POST", &path, json!({}), T0 + 400_000).unwrap();
    assert_eq!(
        (answer["fetched"].clone(), answer["changed"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(answer["agent"]["card_expires_at_ms"], T0 + 700_000);

    // A new card, still signed by k1: taken.
    w.net.page(
        CARD,
        &signed(&k1, "k1", card("Reviews and merges.")),
        &[("etag", "\"v2\"")],
    );
    let (_, answer) = w
        .call("POST", &path, json!({ "force": true }), T0 + 401_000)
        .unwrap();
    assert_eq!(answer["changed"], true);
    assert_eq!(
        answer["agent"]["card"]["description"],
        "Reviews and merges."
    );

    // Signed by another key of the same JWKS: refused, and the kept card stands.
    w.net
        .page(CARD, &signed(&key(4), "k2", card("Something else.")), &[]);
    let refused = w.call("POST", &path, json!({ "force": true }), T0 + 402_000);
    assert_eq!(code(refused), (422, "signing_key_changed".into()));
    // Unsigned now: refused as well.
    w.net.page(CARD, &card("Something else."), &[]);
    let refused = w.call("POST", &path, json!({ "force": true }), T0 + 403_000);
    assert_eq!(code(refused), (422, "card_unsigned".into()));
    let (_, list) = w.call("GET", "/v1/agents", json!({}), T0).unwrap();
    assert_eq!(
        list["agents"][0]["card"]["description"],
        "Reviews and merges."
    );
    assert_eq!(list["agents"][0]["signed_by"]["kid"], "k1");

    let actions: Vec<String> =
        w.db.rows("SELECT action FROM audit_log WHERE action LIKE 'agent.%' ORDER BY rowid")
            .iter()
            .map(|row| row["action"].as_str().unwrap().to_owned())
            .collect();
    // Audited: the add and the two refreshes that fetched; not the cached one or the refusals,
    // which changed nothing.
    assert_eq!(actions, ["agent.create", "agent.refresh", "agent.refresh"]);
}

#[test]
fn an_unsigned_card_is_kept_and_the_first_signature_pins() {
    let w = World::new();
    w.net.page(CARD, &card("Unsigned."), &[]);
    let agent = w.add_byo();
    assert_eq!(agent["signed_by"], Value::Null);
    assert_eq!(
        agent["card_expires_at_ms"],
        T0 + 3_600_000,
        "the default max-age"
    );
    let id = agent["id"].as_str().unwrap();
    let k1 = key(5);
    w.net.page(JWKS, &json!({ "keys": [jwk(&k1, "k9")] }), &[]);
    w.net
        .page(CARD, &signed(&k1, "k9", card("Signed now.")), &[]);
    let (_, answer) = w
        .call(
            "POST",
            &format!("/v1/agents/{id}/refresh"),
            json!({ "force": true }),
            T0,
        )
        .unwrap();
    assert_eq!(answer["agent"]["signed_by"]["kid"], "k9");
}

#[test]
fn members_list_admins_change_and_orgs_stay_apart() {
    let w = World::new();
    w.net.page(CARD, &card("Unsigned."), &[]);
    let id = w.add_byo()["id"].as_str().unwrap().to_owned();
    w.db.exec(
        "INSERT INTO users (id, display_name) VALUES ('usr_m', 'M');
         INSERT INTO members (org_id, user_id, role) VALUES ('org_a', 'usr_m', 'member');",
    );
    let member = Principal {
        user_id: "usr_m".into(),
        role: Role::Member,
        ..w.owner.clone()
    };
    let (_, list) = w
        .call_as(&member, "GET", "/v1/agents", json!({}), T0)
        .unwrap();
    assert_eq!(list["agents"].as_array().unwrap().len(), 1);
    let forbidden = w.call_as(
        &member,
        "DELETE",
        &format!("/v1/agents/{id}"),
        json!({}),
        T0,
    );
    assert_eq!(code(forbidden).0, 403);

    let other = seed_org(&w.db, "org_b", "usr_b");
    let (_, list) = w
        .call_as(&other, "GET", "/v1/agents", json!({}), T0)
        .unwrap();
    assert_eq!(list["agents"], json!([]));
    let elsewhere = w.call_as(&other, "DELETE", &format!("/v1/agents/{id}"), json!({}), T0);
    assert_eq!(code(elsewhere).0, 404);

    let (_, deleted) = w
        .call("DELETE", &format!("/v1/agents/{id}"), json!({}), T0)
        .unwrap();
    assert_eq!(deleted["deleted"], id);
    assert_eq!(w.db.count("SELECT COUNT(*) AS n FROM agents"), 0);
    let gone = w.call("POST", &format!("/v1/agents/{id}/refresh"), json!({}), T0);
    assert_eq!(code(gone).0, 404);
}

const LAN: &str = "http://10.0.0.5:8080/a2a";
const LAN_CARD: &str = "http://10.0.0.5:8080/a2a/.well-known/agent-card.json";

impl World {
    /// Machine `id` of org `org` that relays `relays` (its last hello, as D1 mirrors it).
    fn machine(&self, org: &str, id: &str, relays: &[&str]) {
        let capabilities = json!({ "harnesses": [], "relays": relays }).to_string();
        self.db.exec(&format!(
            "INSERT INTO machines (id, org_id, name, kind, credential_hash, capabilities) \
             VALUES ('{id}', '{org}', '{id}', 'local', '{}', '{capabilities}');",
            "0".repeat(64)
        ));
    }

    fn lan_card(&self, description: &str) {
        let mut lan = card(description);
        lan["supportedInterfaces"][0]["url"] = json!(LAN);
        self.relay.lan.page(LAN_CARD, &lan, &[]);
    }

    fn add_relayed(&self, url: &str, machine: &str) -> Result<(u16, Value), ApiError> {
        self.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "byo", "name": "lan", "url": url, "via_machine_id": machine }),
            T0,
        )
    }
}

#[test]
fn a_relayed_agent_is_reached_through_its_machine_and_only_at_listed_urls() {
    let w = World::new();
    w.machine("org_a", "mch_lan", &[LAN]);
    w.lan_card("on the LAN");
    // Without its machine, a private address is refused as ever.
    assert_eq!(
        code(w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "byo", "name": "lan", "url": LAN }),
            T0
        )),
        (400, "bad_url".to_owned())
    );
    // Through it, only at or under a listed URL.
    for url in [
        "http://10.0.0.5:8080/other",
        "http://10.0.0.5:8080/a2ab",
        "http://10.0.0.6:8080/a2a",
        "https://10.0.0.5:8080/a2a",
    ] {
        assert_eq!(
            code(w.add_relayed(url, "mch_lan")),
            (403, "not_relayed".to_owned()),
            "{url}"
        );
    }
    assert_eq!(w.relay.lan.fetches(), 0, "nothing unlisted was fetched");
    let (status, answer) = w.add_relayed(LAN, "mch_lan").expect("added");
    assert_eq!(status, 201);
    assert_eq!(answer["agent"]["relay_machine_id"], "mch_lan");
    assert_eq!(answer["agent"]["card"]["description"], "on the LAN");
    assert_eq!(w.relay.lan.fetches(), 1);
    assert_eq!(w.net.fetches(), 0, "the hub's own network was not used");
    assert_eq!(*w.relay.machines.borrow(), vec!["mch_lan".to_owned()]);
    let audited = w.db.count(
        "SELECT COUNT(*) AS n FROM audit_log WHERE action = 'agent.create' \
         AND json_extract(detail_json, '$.relay_machine_id') = 'mch_lan' \
         AND json_extract(detail_json, '$.relayed') = 'http://10.0.0.5:8080/a2a'",
    );
    assert_eq!(audited, 1);

    // A refresh goes through the machine while it lists the URL, and stops once it does not.
    let id = answer["agent"]["id"].as_str().unwrap().to_owned();
    w.lan_card("moved desks");
    let path = format!("/v1/agents/{id}/refresh");
    let (_, refreshed) = w
        .call("POST", &path, json!({ "force": true }), T0 + 1)
        .expect("refreshed");
    assert_eq!(refreshed["changed"], true);
    w.db.exec("UPDATE machines SET capabilities = '{\"harnesses\":[]}' WHERE id = 'mch_lan';");
    assert_eq!(
        code(w.call("POST", &path, json!({ "force": true }), T0 + 2)),
        (403, "not_relayed".to_owned())
    );
}

#[test]
fn a_relaying_machine_is_the_orgs_own_and_not_revoked() {
    let w = World::new();
    seed_org(&w.db, "org_b", "usr_b");
    w.machine("org_b", "mch_other", &[LAN]);
    w.machine("org_a", "mch_gone", &[LAN]);
    w.db.exec("UPDATE machines SET revoked_at = '2026-12-01T00:00:00Z' WHERE id = 'mch_gone';");
    w.lan_card("x");
    assert_eq!(code(w.add_relayed(LAN, "mch_other")).0, 404);
    assert_eq!(code(w.add_relayed(LAN, "mch_none")).0, 404);
    assert_eq!(
        code(w.add_relayed(LAN, "mch_gone")),
        (409, "machine_revoked".to_owned())
    );
    // Only byo agents are relayed.
    assert_eq!(
        code(w.call(
            "POST",
            "/v1/agents",
            json!({ "kind": "managed", "name": "m", "via_machine_id": "mch_gone" }),
            T0
        ))
        .0,
        400
    );
    assert_eq!(w.relay.lan.fetches(), 0);
    assert_eq!(w.db.count("SELECT COUNT(*) AS n FROM agents"), 0);
}
