//! M2-004 live: the agent registry against `wrangler dev --local`. An outside (`byo`) agent is a
//! mock on a loopback port (loopback is allowed only because the hub runs with dev fixtures);
//! the A2A Worker fetches its card and verifies its signature with the key from the mock's own
//! JWKS, pins that key, keeps the card inside its `max-age`, refuses a card signed by another
//! key, and refuses private addresses (also behind a redirect) and plain http to a public name
//! before fetching anything. Local and managed agents have no URL.
//!
//! Run with `bash scripts/hub-test.sh agents`.

mod common;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use a2a_edge::client::jws::canonical;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{READ_TIMEOUT, find, http, serial, unique};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::{Value, json};

type Page = (u16, Vec<(String, String)>, String);

/// An outside agent on a loopback port: fixed pages by path, and a log of what was asked.
struct MockAgent {
    port: u16,
    pages: Arc<Mutex<HashMap<String, Page>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl MockAgent {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the mock agent");
        let port = listener.local_addr().expect("addr").port();
        let pages = Arc::new(Mutex::new(HashMap::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (served, log) = (Arc::clone(&pages), Arc::clone(&asked));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &served, &log);
            }
        });
        Self { port, pages, asked }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn page(&self, path: &str, status: u16, headers: &[(&str, &str)], body: &str) {
        self.pages.lock().unwrap().insert(
            path.to_owned(),
            (
                status,
                headers
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                body.to_owned(),
            ),
        );
    }

    fn json(&self, path: &str, value: &Value, headers: &[(&str, &str)]) {
        self.page(path, 200, headers, &value.to_string());
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn serve(mut stream: TcpStream, pages: &Mutex<HashMap<String, Page>>, asked: &Mutex<Vec<String>>) {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    while find(&buffer, b"\r\n\r\n").is_none() {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buffer).into_owned();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or_default()
        .to_owned();
    let if_none_match = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("if-none-match"))
        .map(|(_, value)| value.trim().to_owned());
    asked.lock().unwrap().push(match &if_none_match {
        Some(etag) => format!("{path} if-none-match {etag}"),
        None => path.clone(),
    });
    let page = pages.lock().unwrap().get(&path).cloned();
    let (mut status, headers, mut body) =
        page.unwrap_or_else(|| (404, Vec::new(), "{}".to_owned()));
    let etag = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
        .map(|(_, value)| value.clone());
    if if_none_match.is_some() && if_none_match == etag {
        status = 304;
        body.clear();
    }
    let mut answer = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
    for (name, value) in &headers {
        answer.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        answer.push_str("Content-Type: application/json\r\n");
    }
    answer.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(answer.as_bytes()).ok();
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn jwk(key: &SigningKey, kid: &str) -> Value {
    let point = key.verifying_key().to_encoded_point(false);
    json!({ "kty": "EC", "crv": "P-256", "kid": kid, "use": "sig", "alg": "ES256",
            "x": b64(point.x().unwrap()), "y": b64(point.y().unwrap()) })
}

fn card(origin: &str, description: &str) -> Value {
    json!({
        "name": "reviewer",
        "description": description,
        "supportedInterfaces": [{
            "url": format!("{origin}/agents/reviewer/a2a"),
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.0.0",
        "capabilities": { "streaming": false },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{ "id": "review", "name": "Review", "description": "Reviews.", "tags": [] }]
    })
}

fn signed(key: &SigningKey, kid: &str, mut card: Value) -> Value {
    let protected = b64(json!({ "alg": "ES256", "kid": kid }).to_string().as_bytes());
    let input = format!("{protected}.{}", b64(canonical(&card).as_bytes()));
    let signature: Signature = key.sign(input.as_bytes());
    card["signatures"] =
        json!([{ "protected": protected, "signature": b64(&signature.to_bytes()) }]);
    card
}

fn name(what: &str) -> String {
    unique("agent", what).to_ascii_lowercase()
}

fn add(body: &Value) -> common::Reply {
    http("POST", "/v1/agents", true, None, Some(body))
}

#[test]
fn a_signed_outside_agent_is_added_pinned_and_cached() {
    let _serial = serial();
    let mock = MockAgent::start();
    let origin = mock.origin();
    let (k1, k2) = (
        SigningKey::from_slice(&[11; 32]).unwrap(),
        SigningKey::from_slice(&[12; 32]).unwrap(),
    );
    let card_path = "/agents/reviewer/.well-known/agent-card.json";
    mock.json(
        "/.well-known/jwks.json",
        &json!({ "keys": [jwk(&k1, "k1"), jwk(&k2, "k2")] }),
        &[],
    );
    mock.json(
        card_path,
        &signed(&k1, "k1", card(&origin, "Reviews pull requests.")),
        &[("Cache-Control", "max-age=600"), ("ETag", "\"v1\"")],
    );

    let added = add(&json!({
        "kind": "byo",
        "name": name("reviewer"),
        "url": format!("{origin}/agents/reviewer/"),
    }));
    assert_eq!(added.status, 201, "add: {}", added.body);
    let agent = added.json()["agent"].clone();
    let id = agent["id"].as_str().expect("id").to_owned();
    assert_eq!(agent["kind"], "byo");
    assert_eq!(agent["card_url"], format!("{origin}{card_path}"));
    assert_eq!(agent["card"]["description"], "Reviews pull requests.");
    assert_eq!(agent["signed_by"], json!({ "kid": "k1", "alg": "ES256" }));
    assert!(mock.asked().contains(&"/.well-known/jwks.json".to_owned()));

    // Inside max-age: the kept card, nothing fetched.
    let before = mock.asked().len();
    let refresh = format!("/v1/agents/{id}/refresh");
    let kept = http("POST", &refresh, true, None, Some(&json!({})));
    assert_eq!(kept.status, 200, "refresh: {}", kept.body);
    assert_eq!(kept.json()["fetched"], false);
    assert_eq!(mock.asked().len(), before);

    // Forced: the ETag goes back, and the 304 keeps the card.
    let again = http(
        "POST",
        &refresh,
        true,
        None,
        Some(&json!({ "force": true })),
    );
    assert_eq!(again.status, 200, "forced: {}", again.body);
    assert_eq!(again.json()["changed"], false);
    assert!(
        mock.asked()
            .contains(&format!("{card_path} if-none-match \"v1\"")),
        "{:?}",
        mock.asked()
    );

    // The card is now signed by k2 (in the same JWKS): refused, the k1 card stands.
    mock.json(
        card_path,
        &signed(&k2, "k2", card(&origin, "Does something else.")),
        &[],
    );
    let changed = http(
        "POST",
        &refresh,
        true,
        None,
        Some(&json!({ "force": true })),
    );
    assert_eq!(changed.status, 422, "{}", changed.body);
    assert_eq!(changed.json()["error"], "signing_key_changed");
    let list = http("GET", "/v1/agents", true, None, None);
    assert_eq!(list.status, 200, "{}", list.body);
    let listed = list.json()["agents"]
        .as_array()
        .expect("agents")
        .iter()
        .find(|a| a["id"] == id.as_str())
        .cloned()
        .expect("listed");
    assert_eq!(listed["card"]["description"], "Reviews pull requests.");

    let deleted = http("DELETE", &format!("/v1/agents/{id}"), true, None, None);
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    assert_eq!(
        http("POST", &refresh, true, None, Some(&json!({}))).status,
        404
    );
}

#[test]
fn private_addresses_and_plain_http_are_refused_before_any_fetch() {
    let _serial = serial();
    let mock = MockAgent::start();
    let origin = mock.origin();
    // A redirect from the (allowed) loopback mock to a private address.
    mock.page(
        "/moved/.well-known/agent-card.json",
        302,
        &[("Location", "https://10.0.0.7/card")],
        "",
    );

    for (url, status, code) in [
        ("https://10.0.0.1".to_owned(), 400, "url_not_public"),
        (
            "https://192.168.1.20/agent".to_owned(),
            400,
            "url_not_public",
        ),
        (
            "https://169.254.169.254/latest/meta-data".to_owned(),
            400,
            "url_not_public",
        ),
        ("https://[fd00::1]/".to_owned(), 400, "url_not_public"),
        ("http://agent.example.com".to_owned(), 400, "bad_url"),
        (
            "https://user:pw@agent.example.com".to_owned(),
            400,
            "bad_url",
        ),
        (
            format!("http://localhost:{}/", mock.port),
            400,
            "url_not_public",
        ),
        (format!("{origin}/moved"), 400, "url_not_public"),
        (format!("{origin}/missing"), 502, "card_unavailable"),
    ] {
        let reply = add(&json!({ "kind": "byo", "name": name("refused"), "url": url }));
        assert_eq!(reply.status, status, "{url}: {}", reply.body);
        assert_eq!(reply.json()["error"], code, "{url}");
    }
    assert_eq!(
        mock.asked(),
        [
            "/moved/.well-known/agent-card.json",
            "/missing/.well-known/agent-card.json"
        ],
        "only the loopback mock was asked, and nothing behind the redirect"
    );
    let list = http("GET", "/v1/agents", true, None, None).json();
    assert!(
        !list["agents"]
            .as_array()
            .expect("agents")
            .iter()
            .any(|a| a["name"].as_str().unwrap_or_default().contains("refused")),
        "nothing refused was kept"
    );
}

#[test]
fn local_and_managed_agents_have_no_url() {
    let _serial = serial();
    let local = add(&json!({ "kind": "local", "name": name("laptop") }));
    assert_eq!(local.status, 201, "{}", local.body);
    assert_eq!(local.json()["agent"]["url"], Value::Null);
    let managed = add(&json!({
        "kind": "managed",
        "name": name("cloud"),
        "url": "https://agent.example.com",
    }));
    assert_eq!(managed.status, 400, "{}", managed.body);
    assert_eq!(
        http("GET", "/v1/agents", false, None, None).status,
        401,
        "a session is needed"
    );
}
