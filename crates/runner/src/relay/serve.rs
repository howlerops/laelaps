//! Serving `relay_request` frames (tunnel.md §3.9): one HTTP request each to a listed agent,
//! answered by `relay_head`, `relay_body` chunks and `relay_end`, or by one `relay_error`.
//! Redirects are passed back, never followed, so the hub checks each hop against the list.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use protocol::tunnel::relay::{
    MAX_CHUNK, MAX_LIVE, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, MAX_TIMEOUT_MS, METHODS,
    REQUEST_HEADERS, RESPONSE_HEADERS, filter_headers, listed_for,
};
use protocol::tunnel::{Frame, RelayErrorCode};
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::trust::Audit;

/// The HTTP client for relayed requests: no redirects, a connect time limit, and no proxy, since
/// the listed agents are on this machine's own network.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// The relayed requests of this runner. Frames for the hub come out of [`Relays::recv`].
pub struct Relays {
    list: Vec<String>,
    audit: Option<Audit>,
    http: reqwest::Client,
    live: HashMap<String, AbortHandle>,
    up_tx: mpsc::UnboundedSender<Frame>,
    up_rx: mpsc::UnboundedReceiver<Frame>,
}

/// One checked request.
struct Job {
    request_id: String,
    method: reqwest::Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_bytes: u64,
}

impl Relays {
    /// Relays to `list` (normalized URLs; empty relays nothing). Refusals go to `audit`.
    pub fn new(list: Vec<String>, audit: Option<Audit>, http: reqwest::Client) -> Self {
        let (up_tx, up_rx) = mpsc::unbounded_channel();
        Self {
            list,
            audit,
            http,
            live: HashMap::new(),
            up_tx,
            up_rx,
        }
    }

    /// The listed URLs (what `hello` reports).
    pub fn list(&self) -> &[String] {
        &self.list
    }

    /// The next frame for the hub. A request's last frame (`relay_end`, `relay_error`) also
    /// forgets it.
    pub async fn recv(&mut self) -> Frame {
        loop {
            // `up_tx` lives in `self`, so the channel never closes.
            let Some(frame) = self.up_rx.recv().await else {
                std::future::pending::<()>().await;
                continue;
            };
            if let Frame::RelayEnd { request_id } | Frame::RelayError { request_id, .. } = &frame {
                self.live.remove(request_id);
            }
            return frame;
        }
    }

    /// One down `relay_*` frame.
    pub fn handle(&mut self, frame: Frame) {
        match frame {
            Frame::RelayCancel { request_id } => {
                if let Some(task) = self.live.remove(&request_id) {
                    task.abort();
                }
            }
            Frame::RelayRequest {
                request_id,
                method,
                url,
                headers,
                body,
                timeout_ms,
                max_bytes,
            } => {
                let checked = self.check(&request_id, &method, &url, body.as_deref());
                let body = match checked {
                    Ok(body) => body,
                    Err((code, message)) => return self.fail(&request_id, code, &message),
                };
                let method = if method == "POST" {
                    reqwest::Method::POST
                } else {
                    reqwest::Method::GET
                };
                let headers = filter_headers(
                    headers.iter().map(|(n, v)| (n.as_str(), v.as_str())),
                    REQUEST_HEADERS,
                );
                let job = Job {
                    request_id: request_id.clone(),
                    method,
                    url,
                    headers,
                    body,
                    timeout: Duration::from_millis(timeout_ms.clamp(1, MAX_TIMEOUT_MS)),
                    max_bytes: max_bytes.min(MAX_RESPONSE_BYTES),
                };
                let task = tokio::spawn(run(self.http.clone(), job, self.up_tx.clone()));
                self.live.insert(request_id, task.abort_handle());
            }
            _ => {}
        }
    }

    /// The tunnel connection ended: every request stops with it.
    pub fn abort_all(&mut self) {
        for (_, task) in self.live.drain() {
            task.abort();
        }
    }

    fn check(
        &mut self,
        request_id: &str,
        method: &str,
        url: &str,
        body: Option<&str>,
    ) -> Result<Option<Vec<u8>>, (RelayErrorCode, String)> {
        if self.list.is_empty() {
            return Err((
                RelayErrorCode::RelayOff,
                "this runner relays no agents; list one with `sm relay add <url>`".into(),
            ));
        }
        if listed_for(&self.list, url).is_none() {
            if let Some(audit) = &self.audit {
                audit.record(
                    "relay_refused",
                    json!({ "request_id": request_id, "url": url, "reason": "not_listed" }),
                );
            }
            return Err((
                RelayErrorCode::NotListed,
                format!("{url} is not at or under a URL this runner relays"),
            ));
        }
        if self.live.contains_key(request_id) {
            return Err((
                RelayErrorCode::Protocol,
                "this request is already open".into(),
            ));
        }
        if self.live.len() >= MAX_LIVE {
            return Err((RelayErrorCode::TooMany, "too many relayed requests".into()));
        }
        if !METHODS.contains(&method) {
            return Err((RelayErrorCode::Protocol, format!("method {method}")));
        }
        match body {
            None => Ok(None),
            Some(data) => match B64.decode(data.as_bytes()) {
                Ok(bytes) if bytes.len() <= MAX_REQUEST_BYTES => Ok(Some(bytes)),
                Ok(_) => Err((
                    RelayErrorCode::Protocol,
                    "the request body is too large".into(),
                )),
                Err(_) => Err((
                    RelayErrorCode::Protocol,
                    "the request body is not base64".into(),
                )),
            },
        }
    }

    fn fail(&self, request_id: &str, code: RelayErrorCode, message: &str) {
        let _ = self.up_tx.send(error(request_id, code, message));
    }
}

fn error(request_id: &str, code: RelayErrorCode, message: &str) -> Frame {
    Frame::RelayError {
        request_id: request_id.to_owned(),
        code,
        message: message.to_owned(),
    }
}

async fn run(http: reqwest::Client, job: Job, up: mpsc::UnboundedSender<Frame>) {
    let id = job.request_id.clone();
    let timeout = job.timeout;
    let frame = match tokio::time::timeout(timeout, exchange(http, job, &up)).await {
        Ok(Ok(())) => Frame::RelayEnd { request_id: id },
        Ok(Err((code, message))) => error(&id, code, &message),
        Err(_) => error(&id, RelayErrorCode::Timeout, "the agent took too long"),
    };
    let _ = up.send(frame);
}

async fn exchange(
    http: reqwest::Client,
    job: Job,
    up: &mpsc::UnboundedSender<Frame>,
) -> Result<(), (RelayErrorCode, String)> {
    let mut request = http.request(job.method, &job.url);
    for (name, value) in &job.headers {
        request = request.header(name, value);
    }
    if let Some(body) = job.body {
        request = request.body(body);
    }
    let mut response = request.send().await.map_err(|error| {
        let code = if error.is_timeout() {
            RelayErrorCode::Timeout
        } else {
            RelayErrorCode::Unreachable
        };
        (code, error.without_url().to_string())
    })?;
    let headers = filter_headers(
        response
            .headers()
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?))),
        RESPONSE_HEADERS,
    );
    if response
        .content_length()
        .is_some_and(|length| length > job.max_bytes)
    {
        return Err((RelayErrorCode::TooLarge, "the answer is too large".into()));
    }
    let _ = up.send(Frame::RelayHead {
        request_id: job.request_id.clone(),
        status: response.status().as_u16(),
        headers,
    });
    let mut sent: u64 = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| (RelayErrorCode::Unreachable, error.without_url().to_string()))?
    {
        sent += chunk.len() as u64;
        if sent > job.max_bytes {
            return Err((RelayErrorCode::TooLarge, "the answer is too large".into()));
        }
        for piece in chunk.chunks(MAX_CHUNK) {
            let _ = up.send(Frame::RelayBody {
                request_id: job.request_id.clone(),
                data: B64.encode(piece),
            });
        }
    }
    Ok(())
}
