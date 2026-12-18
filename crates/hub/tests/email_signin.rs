//! Live tests of the email sign-in (`auth::email`) against a running hub (`wrangler dev --local`,
//! which keeps the mail in a local file instead of sending it): the same `202` for every address,
//! the link (shown only with dev fixtures) redeemed once into a session that works, and a machine
//! paired with a device code that this session approves.
//!
//! Needs `HUB_URL`, a hub with `DEV_FIXTURES=1` and a `SIGNIN_EMAIL` var, and the same address in
//! this process's environment. `bash scripts/hub-test.sh email_signin` does all of that. Without
//! them every test fails with a message saying so; nothing passes vacuously. The `live` feature
//! keeps this file out of a plain `cargo test -p hub`. The 15-minute expiry and the rate limits
//! need a clock the live hub cannot move: they are native tests in `src/auth/email_tests.rs`.
//!
//! The first sign-in makes the hub's org and owner; it is done once, lazily, and shared.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const READ_TIMEOUT: Duration = Duration::from_secs(20);

// ---- plain HTTP -------------------------------------------------------------------------

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    /// A response header's value (name in any case).
    fn header(&self, name: &str) -> Option<String> {
        self.head.split("\r\n").skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {:?}", self.body))
    }
}

fn authority() -> String {
    let url = match std::env::var("HUB_URL") {
        Ok(url) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_owned(),
        _ => panic!(
            "HUB_URL is not set: this test needs a running hub. \
             Run it with `bash scripts/hub-test.sh email_signin`."
        ),
    };
    url.strip_prefix("http://")
        .unwrap_or_else(|| panic!("HUB_URL must look like http://host:port, got {url}"))
        .to_owned()
}

fn signin_email() -> String {
    match std::env::var("SIGNIN_EMAIL") {
        Ok(email) if !email.trim().is_empty() => email,
        _ => panic!(
            "SIGNIN_EMAIL is not set: run this test with `bash scripts/hub-test.sh email_signin`."
        ),
    }
}

fn connect() -> TcpStream {
    let authority = authority();
    let stream = TcpStream::connect(&authority)
        .unwrap_or_else(|error| panic!("cannot connect to HUB_URL {authority}: {error}"));
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .expect("set read timeout");
    stream
}

fn http(method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Reply {
    let mut stream = connect();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        authority()
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    let payload = body.map(Value::to_string).unwrap_or_default();
    if body.is_some() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!(
        "Content-Length: {}\r\n\r\n{payload}",
        payload.len()
    ));
    stream.write_all(request.as_bytes()).expect("send request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse_reply(&String::from_utf8_lossy(&raw))
}

fn parse_reply(text: &str) -> Reply {
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {text:?}"));
    let status_line = head.split("\r\n").next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("bad status line {status_line:?}"));
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_owned()
    };
    Reply {
        status,
        head: head.to_owned(),
        body,
    }
}

fn dechunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, after)) = rest.split_once("\r\n") {
        let size_hex = size_line.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        let Some(data) = after.get(..size) else {
            break;
        };
        out.push_str(data);
        rest = after.get(size + 2..).unwrap_or_default();
    }
    out
}

// ---- helpers ----------------------------------------------------------------------------

fn unique(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    format!(
        "{prefix}-{nanos:x}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Asks for a link for `email`; the link when the hub made one (dev fixtures show it).
fn start_signin(email: &str) -> Option<String> {
    let reply = http(
        "POST",
        "/v1/auth/email/start",
        None,
        Some(&json!({ "email": email })),
    );
    assert_eq!(reply.status, 202, "start: {}", reply.body);
    let body = reply.json();
    assert_eq!(body["status"], "sent");
    body.get("link").and_then(Value::as_str).map(str::to_owned)
}

fn token_of(link: &str) -> String {
    link.split_once("/signin#token=")
        .unwrap_or_else(|| panic!("not a sign-in link: {link}"))
        .1
        .to_owned()
}

fn redeem(token: &str) -> Reply {
    http(
        "POST",
        "/v1/auth/email/redeem",
        None,
        Some(&json!({ "token": token })),
    )
}

/// A fresh session from the email sign-in.
fn sign_in() -> Value {
    let link = start_signin(&signin_email()).expect("the allowed address gets a link");
    let reply = redeem(&token_of(&link));
    assert_eq!(reply.status, 201, "redeem: {}", reply.body);
    reply.json()
}

/// The owner's session token (the first sign-in makes the org, so it is done once).
fn owner() -> &'static str {
    static OWNER: OnceLock<String> = OnceLock::new();
    OWNER.get_or_init(|| sign_in()["token"].as_str().expect("owner token").to_owned())
}

fn threads_status(token: &str) -> u16 {
    http("GET", "/v1/threads", Some(token), None).status
}

#[test]
fn every_address_gets_the_same_answer_and_only_the_allowed_one_a_link() {
    for other in [
        unique("someone") + "@example.com",
        "not-you@example.org".to_owned(),
    ] {
        assert_eq!(start_signin(&other), None, "{other}");
    }
    let shouted = format!("  {}  ", signin_email().to_uppercase());
    let link = start_signin(&shouted).expect("trimmed, case-insensitive");
    assert!(
        link.starts_with(&std::env::var("HUB_URL").expect("HUB_URL")),
        "{link}"
    );
    let malformed = http(
        "POST",
        "/v1/auth/email/start",
        None,
        Some(&json!({ "email": "nope" })),
    );
    assert_eq!(malformed.status, 400, "{}", malformed.body);
}

#[test]
fn a_link_redeems_once_into_a_working_owner_session() {
    owner();
    let link = start_signin(&signin_email()).expect("link");
    let token = token_of(&link);
    let reply = redeem(&token);
    assert_eq!(reply.status, 201, "{}", reply.body);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.contains("json")),
        "{}",
        reply.head
    );
    let session = reply.json();
    assert_eq!(session["role"], "owner");
    assert_eq!(session["org"]["name"], "Howlerops");
    assert_eq!(
        session["user"]["email"],
        signin_email().trim().to_lowercase()
    );
    let session_token = session["token"].as_str().expect("token");
    assert_eq!(threads_status(session_token), 200);

    let again = redeem(&token);
    assert_eq!(again.status, 410, "{}", again.body);
    assert_eq!(again.json()["error"], "expired");
    assert_eq!(redeem("sml_bogus").status, 410);

    // It is a session like any other: it ends when revoked.
    let revoked = http(
        "DELETE",
        "/v1/auth/sessions/current",
        Some(session_token),
        None,
    );
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(threads_status(session_token), 401);
}

#[test]
fn the_removed_sign_ins_are_gone_and_the_bootstrap_is_taken() {
    owner();
    for (method, path) in [
        ("POST", "/v1/auth/device/code"),
        ("POST", "/v1/auth/device/token"),
        ("POST", "/v1/auth/device/approve"),
        ("POST", "/v1/auth/links/redeem"),
        ("POST", "/v1/devices/signin-links"),
        ("GET", "/v1/auth/github/authorize"),
        ("POST", "/v1/auth/github/token"),
        ("GET", "/auth/github/callback"),
    ] {
        let reply = http(method, path, None, Some(&json!({})));
        assert_eq!(reply.status, 404, "{method} {path}: {}", reply.body);
    }
    // The one-time bootstrap was the first sign-in's: the operator's fallback answers 409.
    let secret = std::env::var("BOOTSTRAP_OWNER_TOKEN")
        .expect("BOOTSTRAP_OWNER_TOKEN: run with `bash scripts/hub-test.sh email_signin`");
    let bootstrap = http(
        "POST",
        "/v1/auth/bootstrap",
        Some(&secret),
        Some(&json!({ "org_name": "X", "user_name": "Y" })),
    );
    assert_eq!(bootstrap.status, 409, "{}", bootstrap.body);
}

#[test]
fn a_machine_pairs_with_a_device_code_the_signed_in_owner_approves() {
    let started = http("POST", "/v1/devices/code", None, Some(&json!({})));
    assert_eq!(started.status, 200, "code: {}", started.body);
    let started = started.json();
    let user_code = started["user_code"].as_str().expect("user_code");
    let device_code = started["device_code"].as_str().expect("device_code");
    let pending = http(
        "POST",
        "/v1/devices/token",
        None,
        Some(&json!({ "device_code": device_code })),
    );
    assert_eq!(pending.status, 400, "{}", pending.body);
    assert_eq!(pending.json()["error"], "authorization_pending");

    let approved = http(
        "POST",
        "/v1/devices/approve",
        Some(owner()),
        Some(&json!({ "user_code": user_code, "name": unique("laptop") })),
    );
    assert_eq!(approved.status, 200, "{}", approved.body);
    // The poll interval (5 s) must pass before the next poll, or the hub says slow_down.
    std::thread::sleep(Duration::from_millis(5_300));
    let granted = http(
        "POST",
        "/v1/devices/token",
        None,
        Some(&json!({ "device_code": device_code })),
    );
    assert_eq!(granted.status, 200, "{}", granted.body);
    let granted = granted.json();
    assert!(granted["machine_id"].as_str().is_some(), "{granted}");
    assert!(granted["credential"].as_str().is_some(), "{granted}");
}
