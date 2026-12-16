//! A fake Web Push service on a loopback port and a browser's subscription keys, for the suites
//! that check what the hub pushes (`notify`, `presence_notify`).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub::notify::webpush::{b64_encode, decrypt};
use p256::SecretKey;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use serde_json::{Value, json};

use super::{READ_TIMEOUT, Reply, dechunk, find, http};

/// How long to wait for a push that must arrive (the queue batches for about a second).
pub const PUSH_WAIT: Duration = Duration::from_secs(25);
/// How long to wait to be sure a push does not arrive.
pub const QUIET_WAIT: Duration = Duration::from_secs(4);

// ---- the fake push service --------------------------------------------------------------

/// One request the fake push service received.
#[derive(Clone)]
pub struct Received {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("push request has no {name} header: {:?}", self.headers))
    }
}

/// A push service on a loopback port: records every POST and answers with the next status of
/// the endpoint's own script (`answer_for`), else of `script` (`answer_next`), else 201.
pub struct PushService {
    pub port: u16,
    pub received: Arc<Mutex<Vec<Received>>>,
    pub script: Arc<Mutex<VecDeque<u16>>>,
    pub by_path: Arc<Mutex<HashMap<String, VecDeque<u16>>>>,
}

impl PushService {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake push service");
        let port = listener.local_addr().expect("addr").port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(VecDeque::new()));
        let by_path = Arc::new(Mutex::new(HashMap::new()));
        let (log, answers, paths) = (
            Arc::clone(&received),
            Arc::clone(&script),
            Arc::clone(&by_path),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, answers, paths) =
                    (Arc::clone(&log), Arc::clone(&answers), Arc::clone(&paths));
                std::thread::spawn(move || serve(stream, &log, &answers, &paths));
            }
        });
        Self {
            port,
            received,
            script,
            by_path,
        }
    }

    pub fn endpoint(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}/push/{name}", self.port)
    }

    pub fn answer_next(&self, statuses: &[u16]) {
        self.script.lock().unwrap().extend(statuses.iter().copied());
    }

    /// The next statuses of the endpoint `name` only, before the shared script.
    pub fn answer_for(&self, name: &str, statuses: &[u16]) {
        self.by_path
            .lock()
            .unwrap()
            .entry(format!("/push/{name}"))
            .or_default()
            .extend(statuses.iter().copied());
    }

    pub fn count(&self) -> usize {
        self.received.lock().unwrap().len()
    }

    /// How many requests reached the endpoint `name`.
    pub fn count_for(&self, name: &str) -> usize {
        let path = format!("/push/{name}");
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.path == path)
            .count()
    }

    /// The `n`th request (0-based), waiting up to [`PUSH_WAIT`] for it.
    pub fn wait_for(&self, n: usize) -> Received {
        let deadline = Instant::now() + PUSH_WAIT;
        loop {
            if let Some(request) = self.received.lock().unwrap().get(n) {
                return request.clone();
            }
            assert!(
                Instant::now() < deadline,
                "no push request #{n} reached the fake push service in {PUSH_WAIT:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Asserts that no more than `expected` requests arrive within [`QUIET_WAIT`].
    pub fn assert_no_more_than(&self, expected: usize) {
        std::thread::sleep(QUIET_WAIT);
        assert_eq!(self.count(), expected, "unexpected push requests");
    }
}

pub fn serve(
    mut stream: TcpStream,
    log: &Mutex<Vec<Received>>,
    answers: &Mutex<VecDeque<u16>>,
    by_path: &Mutex<HashMap<String, VecDeque<u16>>>,
) {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok();
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(end) = find(&buffer, b"\r\n\r\n") {
            break end;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let mut body = buffer[head_end + 4..].to_vec();
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok());
    let chunked = headers
        .iter()
        .any(|(n, v)| n == "transfer-encoding" && v.contains("chunked"));
    if let Some(length) = length {
        while body.len() < length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
    } else if chunked {
        while !body.ends_with(b"0\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
            }
        }
        body = dechunk(&body);
    }
    let status = by_path
        .lock()
        .unwrap()
        .get_mut(&path)
        .and_then(VecDeque::pop_front)
        .or_else(|| answers.lock().unwrap().pop_front())
        .unwrap_or(201);
    log.lock().unwrap().push(Received {
        path,
        headers,
        body,
    });
    let reply = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(reply.as_bytes()).ok();
}

/// A browser's push subscription keys; the private half stays in the test.
pub struct Browser {
    pub secret: SecretKey,
    pub auth: [u8; 16],
}

impl Browser {
    pub fn new() -> Self {
        let mut auth = [0_u8; 16];
        getrandom::getrandom(&mut auth).expect("random");
        loop {
            let mut scalar = [0_u8; 32];
            getrandom::getrandom(&mut scalar).expect("random");
            if let Ok(secret) = SecretKey::from_slice(&scalar) {
                return Self { secret, auth };
            }
        }
    }

    pub fn subscription(&self, endpoint: &str) -> Value {
        let public = self.secret.public_key().to_encoded_point(false);
        json!({
            "endpoint": endpoint,
            "keys": { "p256dh": b64_encode(public.as_bytes()), "auth": b64_encode(&self.auth) },
        })
    }

    pub fn open(&self, request: &Received) -> Value {
        let plain = decrypt(&request.body, &self.secret, &self.auth)
            .expect("the push body decrypts with the subscription's private key");
        serde_json::from_slice(&plain).expect("payload is JSON")
    }
}

// ---- the subscriptions ------------------------------------------------------------------

pub fn subscribe(browser: &Browser, endpoint: &str) -> Reply {
    http(
        "POST",
        "/v1/push/subscriptions",
        true,
        None,
        Some(&browser.subscription(endpoint)),
    )
}

pub fn unsubscribe(endpoint: &str) {
    let reply = http(
        "DELETE",
        "/v1/push/subscriptions",
        true,
        None,
        Some(&json!({ "endpoint": endpoint })),
    );
    assert_eq!(reply.status, 204, "unsubscribe: {}", reply.body);
}

pub fn reset_prefs() {
    let reply = http("PUT", "/v1/push/prefs", true, None, Some(&json!({})));
    assert_eq!(reply.status, 200, "reset prefs: {}", reply.body);
}

/// A fresh service, a fresh browser subscribed to it, default prefs.
pub fn setup(name: &str) -> (PushService, Browser, String) {
    reset_prefs();
    let service = PushService::start();
    let browser = Browser::new();
    let endpoint = service.endpoint(name);
    let reply = subscribe(&browser, &endpoint);
    assert_eq!(reply.status, 201, "subscribe: {}", reply.body);
    (service, browser, endpoint)
}
