//! M2-001 smoke test against a running hub (`wrangler dev --local`).
//!
//! Needs `HUB_URL` (for example `http://127.0.0.1:8787`). Without it every test fails with a
//! message saying so; nothing passes vacuously. Run it through `bash scripts/hub-test.sh smoke`,
//! which builds the Worker, starts wrangler and sets `HUB_URL`. The `live` feature (required by
//! `[[test]] smoke` in Cargo.toml) keeps this file out of a plain `cargo test -p hub`.
//!
//! The HTTP client is a few lines of `std::net` so the hub crate needs no HTTP dependency.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::Value;

/// One HTTP/1.1 response, parsed just enough for these checks.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// `HUB_URL`, or a panic that says how to run the test.
fn hub_url() -> String {
    match std::env::var("HUB_URL") {
        Ok(url) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_owned(),
        _ => panic!(
            "HUB_URL is not set: this test needs a running hub. \
             Run it with `bash scripts/hub-test.sh smoke`."
        ),
    }
}

/// `GET path` against `HUB_URL` with `Connection: close`.
fn get(path: &str, extra_headers: &[(&str, &str)]) -> Reply {
    send("GET", path, extra_headers, "")
}

/// One request against `HUB_URL` with `Connection: close` and a `body` (empty for none).
fn send(method: &str, path: &str, extra_headers: &[(&str, &str)], body: &str) -> Reply {
    let url = hub_url();
    let authority = url
        .strip_prefix("http://")
        .unwrap_or_else(|| panic!("HUB_URL must look like http://host:port, got {url}"));
    let mut stream = TcpStream::connect(authority)
        .unwrap_or_else(|error| panic!("cannot connect to HUB_URL {url}: {error}"));
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("set read timeout");

    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    stream.write_all(request.as_bytes()).expect("send request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    parse(&String::from_utf8_lossy(&raw))
}

fn parse(text: &str) -> Reply {
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {text:?}"));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("bad status line {status_line:?}"));
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(name, value)| name == "transfer-encoding" && value.eq_ignore_ascii_case("chunked"));
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_owned()
    };
    Reply {
        status,
        headers,
        body,
    }
}

/// Decodes a chunked body (`<hex size>\r\n<data>\r\n ... 0\r\n`).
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

#[test]
fn healthz_answers_200_with_json_build_info() {
    let reply = get("/healthz", &[]);
    assert_eq!(reply.status, 200, "GET /healthz body: {}", reply.body);
    assert!(
        reply
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "GET /healthz is not JSON: {:?}",
        reply.header("content-type")
    );
    let json: Value = serde_json::from_str(&reply.body)
        .unwrap_or_else(|error| panic!("GET /healthz body is not JSON ({error}): {}", reply.body));
    assert_eq!(json["name"], "hub", "healthz body: {json}");
    assert!(
        json["version"].as_str().is_some_and(|v| !v.is_empty()),
        "healthz body has no version: {json}"
    );
}

#[test]
fn unknown_route_is_a_json_404_in_the_client_api_shape() {
    let reply = get("/no-such-route", &[]);
    assert_eq!(reply.status, 404, "body: {}", reply.body);
    let json: Value = serde_json::from_str(&reply.body)
        .unwrap_or_else(|error| panic!("404 body is not JSON ({error}): {}", reply.body));
    assert_eq!(json["error"], "not_found", "404 body: {json}");
    assert!(
        json["message"].is_string(),
        "404 body has no message: {json}"
    );
}

/// The dev fixture routes (`/v1/dev/fixtures/*`, and the `/v1/dev/machines|threads` routes of
/// M2B-002) answer 404 when `DEV_FIXTURES` is unset, even with the dev token. `scripts/hub-test.sh`
/// sets `HUB_DEV_FIXTURES=0` for a hub started without it; the default run (`1`) checks the other
/// side: the same routes do answer with the var on, so the 404 is the gate and not a dead route.
#[test]
fn dev_fixture_routes_are_404_when_dev_fixtures_is_unset() {
    let dev_on = std::env::var("HUB_DEV_FIXTURES").map_or(true, |v| v.trim() != "0");
    let auth = [("authorization", "Bearer dev")];
    let probes = [
        ("POST", "/v1/dev/machines/mch_gate/credential", ""),
        ("POST", "/v1/dev/machines/mch_gate/commands", "{}"),
        ("GET", "/v1/dev/machines/mch_gate/state", ""),
        ("POST", "/v1/dev/threads/th_gate/init", "{}"),
        ("POST", "/v1/dev/threads/th_gate/host", "{}"),
        ("POST", "/v1/dev/fixtures/machines/mch_gate/presence", "{}"),
        ("POST", "/v1/dev/fixtures/threads", "{}"),
    ];
    for (method, path, body) in probes {
        let reply = send(method, path, &auth, body);
        if dev_on {
            assert_ne!(
                reply.status, 404,
                "{method} {path} with DEV_FIXTURES on: {}",
                reply.body
            );
        } else {
            assert_eq!(
                reply.status, 404,
                "{method} {path} with DEV_FIXTURES unset: {}",
                reply.body
            );
            let json: Value = serde_json::from_str(&reply.body)
                .unwrap_or_else(|error| panic!("404 body is not JSON ({error}): {}", reply.body));
            assert_eq!(json["error"], "not_found", "{method} {path}: {json}");
        }
    }
    if dev_on {
        // The gate itself: the credential route answers 201 with the var on.
        let reply = send("POST", "/v1/dev/machines/mch_gate/credential", &auth, "");
        assert_eq!(reply.status, 201, "dev credential: {}", reply.body);
    }
}

#[test]
fn responses_carry_x_request_id_generated_or_echoed() {
    let generated = get("/healthz", &[]);
    assert!(
        generated
            .header("x-request-id")
            .is_some_and(|id| !id.is_empty()),
        "x-request-id missing on a generated id: {:?}",
        generated.headers
    );

    let echoed = get("/healthz", &[("x-request-id", "smoke-test-42")]);
    assert_eq!(
        echoed.header("x-request-id"),
        Some("smoke-test-42"),
        "a valid caller x-request-id is echoed"
    );

    let not_found = get("/no-such-route", &[]);
    assert!(
        not_found.header("x-request-id").is_some(),
        "x-request-id missing on the 404"
    );
}

/// M7-009b7: the nsh app is at `/` (scripts/hub-assets.sh), `/pair` is the same page, the service
/// worker is at `/sw.js`, and the old `/app` addresses redirect to `/`. Without nsh where the hub was
/// built, `/` is a placeholder page; with `SM_EXPECT_APP=1` (the ui CI job, which has nsh) it must be
/// the packaged app. Unknown paths, even ones that look like the app's files under /v1, stay the
/// Worker's JSON 404.
#[test]
fn the_app_is_at_the_root() {
    let root = get("/", &[]);
    assert_eq!(root.status, 200, "GET /: {}", root.body);
    let packaged = root.body.contains("id=\"nsh-app\"");
    assert!(
        packaged || root.body.contains("built without the app"),
        "GET / is the app or its placeholder: {}",
        root.body
    );
    if std::env::var("SM_EXPECT_APP").as_deref() == Ok("1") {
        assert!(packaged, "SM_EXPECT_APP=1 but / is the placeholder");
    }

    let pair = get("/pair?code=abc", &[]);
    assert_eq!(pair.status, 200, "GET /pair: {}", pair.body);
    assert_eq!(pair.body, root.body, "/pair is the app's page");
    let device = get("/pair/device?user_code=ABCD-EFGH", &[]);
    assert_eq!(device.status, 200, "GET /pair/device: {}", device.body);
    assert_eq!(device.body, root.body, "/pair/device is the app's page");

    let worker = get("/sw.js", &[]);
    assert_eq!(worker.status, 200, "GET /sw.js: {}", worker.body);
    assert!(
        worker.body.contains("addEventListener('push'"),
        "GET /sw.js is the service worker: {}",
        worker.body
    );

    for old in ["/app", "/app/", "/app/index.html"] {
        let moved = get(old, &[]);
        assert_eq!(moved.status, 308, "GET {old}: {}", moved.body);
        assert_eq!(moved.header("location"), Some("/"), "GET {old}");
    }

    let api = get("/v1/no-such-route", &[]);
    assert_eq!(api.status, 404, "GET /v1/no-such-route: {}", api.body);
    assert!(
        api.body.starts_with("{"),
        "the Worker's JSON 404: {}",
        api.body
    );
}

/// M7-009b: with dev fixtures on, a page on a loopback origin may call the hub (a preflight gets
/// `204` and an answer is marked readable); any other origin, or a hub without dev fixtures, gets
/// no CORS headers.
#[test]
fn cors_is_for_loopback_pages_and_only_with_dev_fixtures() {
    let dev_on = std::env::var("HUB_DEV_FIXTURES").map_or(true, |v| v.trim() != "0");
    let page = "http://127.0.0.1:5173";

    let preflight = send(
        "OPTIONS",
        "/v1/threads",
        &[
            ("Origin", page),
            ("Access-Control-Request-Method", "POST"),
            (
                "Access-Control-Request-Headers",
                "authorization, content-type",
            ),
        ],
        "",
    );
    let answer = get("/healthz", &[("Origin", page)]);
    let other = get("/healthz", &[("Origin", "http://evil.example")]);
    assert_eq!(other.header("access-control-allow-origin"), None);

    if dev_on {
        assert_eq!(preflight.status, 204, "preflight: {}", preflight.body);
        assert_eq!(preflight.header("access-control-allow-origin"), Some(page));
        assert_eq!(
            preflight.header("access-control-allow-headers"),
            Some("authorization, content-type")
        );
        assert!(
            preflight
                .header("access-control-allow-methods")
                .is_some_and(|methods| methods.contains("POST"))
        );
        assert_eq!(answer.status, 200);
        assert_eq!(answer.header("access-control-allow-origin"), Some(page));
        assert!(
            answer
                .header("access-control-expose-headers")
                .is_some_and(|exposed| exposed.contains("x-request-id"))
        );
    } else {
        assert_ne!(preflight.status, 204);
        assert_eq!(preflight.header("access-control-allow-origin"), None);
        assert_eq!(answer.header("access-control-allow-origin"), None);
    }
}
