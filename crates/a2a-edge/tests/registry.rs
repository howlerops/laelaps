//! M2-004: the A2A edge in, client side. The SSRF guard on BYO agent URLs (https, public
//! addresses at add and on every fetch, redirects checked again), size and time bounds, card
//! decoding with cache headers, and card signatures (RFC 8785 + JWS, jku on the card's origin,
//! kid pinning).

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use a2a_edge::client::jws::{Verified, canonical};
use a2a_edge::client::registry::{
    CachePolicy, CardFetch, CardRequest, DEFAULT_MAX_AGE_S, HttpResponse, Limits, MAX_AGE_CAP_S,
    Net, NetError, RegistryError, UrlPolicy, card_url, check_url, fetch_card, get_checked,
    is_public,
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

/// Polls a future that never waits (the fake net answers at once).
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

const STRICT: UrlPolicy = UrlPolicy {
    relayed: None,
    allow_loopback: false,
};
const AGENT: &str = "https://agent.example.com";
const PUBLIC_IP: &str = "93.184.215.14";

/// DNS answers and HTTP answers by URL; every requested URL is recorded.
#[derive(Default)]
struct FakeNet {
    dns: HashMap<String, Vec<IpAddr>>,
    pages: HashMap<String, Result<HttpResponse, NetError>>,
    asked: RefCell<Vec<String>>,
    resolved: RefCell<Vec<String>>,
}

impl FakeNet {
    fn new() -> Self {
        let mut net = Self::default();
        net.name("agent.example.com", &[PUBLIC_IP]);
        net
    }

    fn name(&mut self, host: &str, ips: &[&str]) {
        self.dns.insert(
            host.to_owned(),
            ips.iter().map(|ip| ip.parse().unwrap()).collect(),
        );
    }

    fn page(&mut self, url: &str, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        self.pages.insert(
            url.to_owned(),
            Ok(HttpResponse {
                status,
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned()))
                    .collect(),
                body: body.to_vec(),
            }),
        );
    }

    fn json(&mut self, url: &str, value: &Value, headers: &[(&str, &str)]) {
        self.page(url, 200, headers, value.to_string().as_bytes());
    }

    fn redirect(&mut self, from: &str, to: &str) {
        self.page(from, 302, &[("location", to)], b"");
    }
}

impl Net for FakeNet {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        self.resolved.borrow_mut().push(host.to_owned());
        Ok(self.dns.get(host).cloned().unwrap_or_default())
    }

    async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        _limits: &Limits,
    ) -> Result<HttpResponse, NetError> {
        self.asked.borrow_mut().push(url.to_owned());
        if let Some((_, etag)) = headers.iter().find(|(k, _)| *k == "if-none-match")
            && let Some(Ok(page)) = self.pages.get(url)
            && page.header("etag") == Some(etag)
        {
            return Ok(HttpResponse {
                status: 304,
                headers: page.headers.clone(),
                body: Vec::new(),
            });
        }
        self.pages
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(NetError::Other(format!("no page {url}"))))
    }
}

fn card(name: &str) -> Value {
    json!({
        "name": name,
        "description": "Reviews pull requests.",
        "supportedInterfaces": [{
            "url": "https://agent.example.com/a2a",
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "version": "1.2.0",
        "capabilities": { "streaming": true },
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{ "id": "review", "name": "Review", "description": "Reviews.", "tags": [] }]
    })
}

fn card_page() -> String {
    format!("{AGENT}/.well-known/agent-card.json")
}

fn jwks_page() -> String {
    format!("{AGENT}/.well-known/jwks.json")
}

// ---- signing (test side) ---------------------------------------------------------------------

enum Key {
    Es256(p256::ecdsa::SigningKey),
    Ed(ed25519_dalek::SigningKey),
    Rs(Box<rsa::RsaPrivateKey>),
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

impl Key {
    fn es256() -> Self {
        Self::Es256(p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap())
    }

    fn ed() -> Self {
        Self::Ed(ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]))
    }

    fn rs() -> Self {
        use rand::SeedableRng;
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        Self::Rs(Box::new(rsa::RsaPrivateKey::new(&mut rng, 2048).unwrap()))
    }

    fn alg(&self) -> &'static str {
        match self {
            Self::Es256(_) => "ES256",
            Self::Ed(_) => "EdDSA",
            Self::Rs(_) => "RS256",
        }
    }

    fn jwk(&self, kid: &str) -> Value {
        match self {
            Self::Es256(key) => {
                let point = key.verifying_key().to_encoded_point(false);
                json!({ "kty": "EC", "crv": "P-256", "kid": kid, "use": "sig", "alg": "ES256",
                        "x": b64(point.x().unwrap()), "y": b64(point.y().unwrap()) })
            }
            Self::Ed(key) => json!({ "kty": "OKP", "crv": "Ed25519", "kid": kid,
                                     "x": b64(key.verifying_key().as_bytes()) }),
            Self::Rs(key) => {
                use rsa::traits::PublicKeyParts;
                let public = key.to_public_key();
                json!({ "kty": "RSA", "kid": kid, "alg": "RS256",
                        "n": b64(&public.n().to_bytes_be()), "e": b64(&public.e().to_bytes_be()) })
            }
        }
    }

    fn sign(&self, input: &[u8]) -> Vec<u8> {
        match self {
            Self::Es256(key) => {
                use p256::ecdsa::signature::Signer;
                let signature: p256::ecdsa::Signature = key.sign(input);
                signature.to_bytes().to_vec()
            }
            Self::Ed(key) => {
                use ed25519_dalek::Signer;
                key.sign(input).to_bytes().to_vec()
            }
            Self::Rs(key) => {
                use rsa::signature::{SignatureEncoding, Signer};
                let signer = rsa::pkcs1v15::SigningKey::<sha2::Sha256>::new((**key).clone());
                signer.sign(input).to_vec()
            }
        }
    }
}

/// A signature entry over `card` (its `signatures` left out) with this protected header.
fn signature(key: &Key, card: &Value, header: Value) -> Value {
    let protected = b64(header.to_string().as_bytes());
    let mut payload = card.clone();
    payload.as_object_mut().unwrap().remove("signatures");
    let input = format!("{protected}.{}", b64(canonical(&payload).as_bytes()));
    json!({ "protected": protected, "signature": b64(&key.sign(input.as_bytes())) })
}

fn signed(key: &Key, kid: &str, card: Value) -> Value {
    let entry = signature(
        key,
        &card,
        json!({ "alg": key.alg(), "kid": kid, "typ": "JOSE" }),
    );
    let mut card = card;
    card["signatures"] = json!([entry]);
    card
}

fn fetch(net: &FakeNet, pinned: Option<&str>) -> Result<CardFetch, RegistryError> {
    block_on(fetch_card(
        net,
        &CardRequest {
            url: AGENT,
            etag: None,
            pinned_kid: pinned,
        },
        &STRICT,
        &Limits::default(),
    ))
}

fn fresh(result: Result<CardFetch, RegistryError>) -> a2a_edge::client::registry::FetchedCard {
    match result {
        Ok(CardFetch::Fresh(card)) => *card,
        other => panic!("expected a fresh card, got {other:?}"),
    }
}

// ---- addresses and URLs ----------------------------------------------------------------------

#[test]
fn only_public_unicast_addresses_are_public() {
    for ip in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.8",
        "192.0.2.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.51.100.7",
        "203.0.113.9",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:8.8.8.8",
        "::127.0.0.1",
        "64:ff9b::a00:1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "ff02::1",
        "2001::1",
        "2001:db8::1",
        "2002:a00:1::1",
        "3fff::1",
    ] {
        assert!(!is_public(ip.parse().unwrap()), "{ip} is not public");
    }
    for ip in [
        "8.8.8.8",
        "1.1.1.1",
        PUBLIC_IP,
        "172.32.0.1",
        "100.128.0.1",
        "2606:4700:4700::1111",
        "2a00:1450::1",
    ] {
        assert!(is_public(ip.parse().unwrap()), "{ip} is public");
    }
}

#[test]
fn an_agent_url_must_be_https_with_a_public_host() {
    assert!(check_url("https://agent.example.com/a2a", &STRICT).is_ok());
    assert!(check_url("https://8.8.8.8/card.json", &STRICT).is_ok());
    let refused = [
        ("http://agent.example.com", "bad_url"),
        ("ftp://agent.example.com", "bad_url"),
        ("https://user:pw@agent.example.com", "bad_url"),
        ("not a url", "bad_url"),
        ("https://localhost/", "url_not_public"),
        ("https://api.localhost/", "url_not_public"),
        ("https://build.internal/", "url_not_public"),
        ("https://printer.local/", "url_not_public"),
        ("https://intranet/", "url_not_public"),
        ("https://127.0.0.1/", "url_not_public"),
        ("https://2130706433/", "url_not_public"),
        ("https://0x7f.1/", "url_not_public"),
        ("https://[::1]/", "url_not_public"),
        ("https://[::ffff:169.254.169.254]/", "url_not_public"),
        ("https://169.254.169.254/latest/meta-data", "url_not_public"),
        ("https://10.0.0.5:8443/", "url_not_public"),
    ];
    for (url, code) in refused {
        let error = check_url(url, &STRICT).expect_err(url);
        assert_eq!(error.code(), code, "{url}: {error}");
    }
}

#[test]
fn local_runs_allow_loopback_literals_only() {
    let dev = UrlPolicy {
        allow_loopback: true,
        relayed: None,
    };
    assert!(check_url("http://127.0.0.1:8787/agent", &dev).is_ok());
    assert!(check_url("http://[::1]:8787/agent", &dev).is_ok());
    for url in [
        "http://localhost:8787/",
        "http://10.0.0.1/",
        "http://agent.example.com/",
    ] {
        assert!(check_url(url, &dev).is_err(), "{url}");
    }
}

#[test]
fn a_name_must_resolve_to_public_addresses_only() {
    let mut net = FakeNet::new();
    net.name("mixed.example.com", &[PUBLIC_IP, "10.0.0.7"]);
    net.name("rebind.example.com", &["127.0.0.1"]);
    net.page("https://agent.example.com/x", 200, &[], b"ok");
    let get = |url: &str| block_on(get_checked(&net, url, &[], &STRICT, &Limits::default()));
    assert!(get("https://agent.example.com/x").is_ok());
    for (url, code) in [
        ("https://mixed.example.com/", "url_not_public"),
        ("https://rebind.example.com/", "url_not_public"),
        ("https://nowhere.example.com/", "dns_failed"),
    ] {
        assert_eq!(get(url).expect_err(url).code(), code, "{url}");
    }
    assert!(
        !net.asked
            .borrow()
            .iter()
            .any(|url| url.contains("mixed") || url.contains("rebind") || url.contains("nowhere")),
        "nothing is fetched from a refused name"
    );
}

#[test]
fn every_redirect_is_checked_like_the_first_url() {
    let mut net = FakeNet::new();
    net.name("evil.example.com", &["192.168.0.10"]);
    net.redirect("https://agent.example.com/a", "/b");
    net.page("https://agent.example.com/b", 200, &[], b"fine");
    net.redirect(
        "https://agent.example.com/meta",
        "https://169.254.169.254/latest/",
    );
    net.redirect(
        "https://agent.example.com/http",
        "http://agent.example.com/b",
    );
    net.redirect(
        "https://agent.example.com/name",
        "https://evil.example.com/",
    );
    net.redirect("https://agent.example.com/r0", "/r1");
    net.redirect("https://agent.example.com/r1", "/r2");
    net.redirect("https://agent.example.com/r2", "/r3");
    net.redirect("https://agent.example.com/r3", "/r4");
    let get = |url: &str| block_on(get_checked(&net, url, &[], &STRICT, &Limits::default()));

    let (target, response) = get("https://agent.example.com/a").unwrap();
    assert_eq!(target.url.as_str(), "https://agent.example.com/b");
    assert_eq!(response.body, b"fine");
    for (url, code) in [
        ("https://agent.example.com/meta", "url_not_public"),
        ("https://agent.example.com/http", "bad_url"),
        ("https://agent.example.com/name", "url_not_public"),
        ("https://agent.example.com/r0", "too_many_redirects"),
    ] {
        assert_eq!(get(url).expect_err(url).code(), code, "{url}");
    }
    let asked = net.asked.borrow();
    assert!(
        !asked
            .iter()
            .any(|url| url.contains("169.254") || url.contains("evil"))
    );
    assert!(!asked.iter().any(|url| url.starts_with("http:")));
    assert!(
        !asked.iter().any(|url| url.ends_with("/r4")),
        "3 redirects at most"
    );
}

#[test]
fn size_and_time_are_bounded() {
    let mut net = FakeNet::new();
    let limits = Limits::default();
    net.page(
        "https://agent.example.com/big",
        200,
        &[],
        &vec![b'x'; limits.max_bytes + 1],
    );
    net.pages.insert(
        "https://agent.example.com/slow".into(),
        Err(NetError::Timeout),
    );
    let get = |url: &str| block_on(get_checked(&net, url, &[], &STRICT, &limits));
    assert_eq!(
        get("https://agent.example.com/big").unwrap_err(),
        RegistryError::TooLarge
    );
    assert_eq!(
        get("https://agent.example.com/slow").unwrap_err(),
        RegistryError::Timeout
    );
}

#[test]
fn the_card_url_is_the_well_known_path_unless_given() {
    let url = |raw: &str| card_url(raw, &STRICT).unwrap().url.to_string();
    assert_eq!(url("https://agent.example.com"), card_page());
    assert_eq!(
        url("https://agent.example.com/team/reviewer/?x=1#top"),
        "https://agent.example.com/team/reviewer/.well-known/agent-card.json"
    );
    assert_eq!(
        url("https://agent.example.com/cards/reviewer.agent-card.json"),
        "https://agent.example.com/cards/reviewer.agent-card.json"
    );
}

// ---- cards -----------------------------------------------------------------------------------

#[test]
fn an_unsigned_card_is_read_with_its_cache_headers() {
    let mut net = FakeNet::new();
    net.json(
        &card_page(),
        &card("reviewer"),
        &[("cache-control", "public, max-age=600"), ("etag", "\"v1\"")],
    );
    let got = fresh(fetch(&net, None));
    assert_eq!(got.name, "reviewer");
    assert_eq!(got.url, card_page());
    assert_eq!(got.cache, CachePolicy { max_age_s: 600 });
    assert_eq!(got.etag.as_deref(), Some("\"v1\""));
    assert_eq!(got.signature, None);
    assert_eq!(got.card, card("reviewer"));

    // The ETag is sent back; a 304 keeps the card.
    let again = block_on(fetch_card(
        &net,
        &CardRequest {
            url: AGENT,
            etag: Some("\"v1\""),
            pinned_kid: None,
        },
        &STRICT,
        &Limits::default(),
    ));
    assert_eq!(
        again.unwrap(),
        CardFetch::NotModified {
            cache: CachePolicy { max_age_s: 600 }
        }
    );
}

#[test]
fn cache_control_sets_freshness() {
    let of = |header: Option<&str>| CachePolicy::from_header(header).max_age_s;
    assert_eq!(of(None), DEFAULT_MAX_AGE_S);
    assert_eq!(of(Some("max-age=120")), 120);
    assert_eq!(of(Some("no-store")), 0);
    assert_eq!(of(Some("private, no-cache")), 0);
    assert_eq!(of(Some("max-age=99999999")), MAX_AGE_CAP_S);
}

#[test]
fn a_card_must_be_an_agent_card_with_public_interfaces() {
    for (body, why) in [
        (json!([1, 2]), "not an object"),
        (json!({ "description": "x" }), "no name"),
        (
            {
                let mut c = card("reviewer");
                c["supportedInterfaces"] = json!([]);
                c
            },
            "no interfaces",
        ),
        (
            {
                let mut c = card("reviewer");
                c["supportedInterfaces"][0]["url"] = json!("http://10.0.0.3/a2a");
                c
            },
            "a private interface",
        ),
    ] {
        let mut net = FakeNet::new();
        net.json(&card_page(), &body, &[]);
        assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_card", "{why}");
    }
    let mut net = FakeNet::new();
    net.page(&card_page(), 404, &[], b"");
    assert_eq!(fetch(&net, None).unwrap_err(), RegistryError::Status(404));
}

#[test]
fn signed_cards_verify_with_each_algorithm() {
    for key in [Key::es256(), Key::ed(), Key::rs()] {
        let mut net = FakeNet::new();
        net.json(&card_page(), &signed(&key, "k1", card("reviewer")), &[]);
        net.json(
            &jwks_page(),
            &json!({ "keys": [key.jwk("other"), key.jwk("k1")] }),
            &[],
        );
        let got = fresh(fetch(&net, None));
        assert_eq!(
            got.signature,
            Some(Verified {
                kid: "k1".into(),
                alg: key.alg().into(),
                jku: jwks_page(),
            }),
            "{}",
            key.alg()
        );
        // Pinned to the same kid: still fine.
        assert!(fresh(fetch(&net, Some("k1"))).signature.is_some());
    }
}

#[test]
fn a_changed_card_or_wrong_key_does_not_verify() {
    let key = Key::es256();
    let jwks = json!({ "keys": [key.jwk("k1")] });

    let mut tampered = signed(&key, "k1", card("reviewer"));
    tampered["description"] = json!("Now does something else.");
    let mut net = FakeNet::new();
    net.json(&card_page(), &tampered, &[]);
    net.json(&jwks_page(), &jwks, &[]);
    assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_signature");

    // Signed by another key under the same kid.
    let mut net = FakeNet::new();
    net.json(
        &card_page(),
        &signed(&Key::ed(), "k1", card("reviewer")),
        &[],
    );
    net.json(&jwks_page(), &jwks, &[]);
    assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_signature");

    // A key whose alg differs from the header's.
    let mut net = FakeNet::new();
    let mut entry = signed(&key, "k1", card("reviewer"));
    entry["signatures"] = json!([signature(
        &key,
        &card("reviewer"),
        json!({ "alg": "RS256", "kid": "k1" })
    )]);
    net.json(&card_page(), &entry, &[]);
    net.json(&jwks_page(), &jwks, &[]);
    assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_signature");
}

#[test]
fn the_jwks_must_be_on_the_cards_origin() {
    let key = Key::es256();
    let mut net = FakeNet::new();
    net.name("keys.example.net", &["8.8.4.4"]);
    let base = card("reviewer");
    let mut other_host = base.clone();
    other_host["signatures"] = json!([signature(
        &key,
        &base,
        json!({ "alg": "ES256", "kid": "k1", "jku": "https://keys.example.net/jwks.json" })
    )]);
    net.json(&card_page(), &other_host, &[]);
    net.json(
        "https://keys.example.net/jwks.json",
        &json!({ "keys": [key.jwk("k1")] }),
        &[],
    );
    assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_signature");
    assert!(
        !net.asked
            .borrow()
            .iter()
            .any(|url| url.contains("keys.example.net"))
    );

    // A jku on the card's origin (relative is fine) is used.
    let mut same = base.clone();
    same["signatures"] = json!([signature(
        &key,
        &base,
        json!({ "alg": "ES256", "kid": "k1", "jku": "/keys/a2a.json" })
    )]);
    net.json(&card_page(), &same, &[]);
    net.json(
        "https://agent.example.com/keys/a2a.json",
        &json!({ "keys": [key.jwk("k1")] }),
        &[],
    );
    assert_eq!(
        fresh(fetch(&net, None)).signature.unwrap().jku,
        "https://agent.example.com/keys/a2a.json"
    );

    // crit is refused; the unprotected header is not trusted.
    let mut crit = base.clone();
    crit["signatures"] = json!([signature(
        &key,
        &base,
        json!({ "alg": "ES256", "kid": "k1", "crit": ["exp"], "exp": 1 })
    )]);
    net.json(&card_page(), &crit, &[]);
    net.json(&jwks_page(), &json!({ "keys": [key.jwk("k1")] }), &[]);
    assert_eq!(fetch(&net, None).unwrap_err().code(), "bad_signature");
}

#[test]
fn a_pinned_key_must_keep_signing() {
    let key = Key::es256();
    let mut net = FakeNet::new();
    net.json(
        &jwks_page(),
        &json!({ "keys": [key.jwk("k1"), key.jwk("k2")] }),
        &[],
    );

    net.json(&card_page(), &signed(&key, "k2", card("reviewer")), &[]);
    assert_eq!(
        fetch(&net, Some("k1")).unwrap_err(),
        RegistryError::KidChanged {
            pinned: "k1".into(),
            got: vec!["k2".into()]
        }
    );

    net.json(&card_page(), &card("reviewer"), &[]);
    assert_eq!(
        fetch(&net, Some("k1")).unwrap_err(),
        RegistryError::Unsigned
    );
}

// ---- RFC 8785 ----------------------------------------------------------------------------------

#[test]
fn canonical_json_matches_rfc_8785() {
    // RFC 8785 §3.2.4 (the example input and its canonical form).
    let input: Value = serde_json::from_str(
        r#"{
          "numbers": [333333333.33333329, 1E30, 4.50, 2e-3, 0.000000000000000000000000001],
          "string": "\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/",
          "literals": [null, true, false]
        }"#,
    )
    .unwrap();
    assert_eq!(
        canonical(&input),
        r#"{"literals":[null,true,false],"numbers":[333333333.3333333,1e+30,4.5,0.002,1e-27],"string":"€$\u000f\nA'B\"\\\\\"/"}"#
    );
    // §3.2.3: members sorted by UTF-16 code units.
    let sorted: Value = serde_json::from_str(
        r#"{"€":"Euro Sign","\r":"Carriage Return","דּ":"Hebrew Letter Dalet With Dagesh","1":"One","😀":"Emoji: Grinning Face","\u0080":"Control","ö":"Latin Small Letter O With Diaeresis"}"#,
    )
    .unwrap();
    let keys: Vec<String> = canonical(&sorted)
        .split("\":\"")
        .map(|part| part.rsplit('"').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        &keys[..7],
        &["\\r", "1", "\u{80}", "ö", "€", "😀", "\u{fb33}"]
    );
    assert_eq!(canonical(&json!(-0.0)), "0");
    assert_eq!(canonical(&json!(1e21)), "1e+21");
    assert_eq!(canonical(&json!(1e-7)), "1e-7");
    assert_eq!(canonical(&json!(0.000001)), "0.000001");
}
