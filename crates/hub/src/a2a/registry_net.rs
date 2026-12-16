//! The A2A Worker's network for the registry (M2-004, wasm32 only): names resolved by
//! DNS-over-HTTPS, so every address can be checked before anything is fetched, and fetches that
//! never follow a redirect, give up after the time limit, and stop reading past the size limit.
//!
//! The Workers runtime resolves the name again for its own fetch; it cannot be given an address.
//! A name that answers a public address to us and a private one to the runtime still meets the
//! runtime's own refusal of private destinations, so the check here is the first of two.

use std::net::IpAddr;
use std::pin::pin;
use std::time::Duration;

use a2a_edge::client::registry::{HttpResponse, Limits, Net, NetError};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use worker::{
    AbortController, Delay, Fetch, Headers, Method, Request, RequestInit, RequestRedirect,
};

/// The DNS-over-HTTPS resolver (JSON API).
pub const DOH_URL: &str = "https://cloudflare-dns.com/dns-query";
/// An answer from the resolver is small.
const DOH_LIMITS: Limits = Limits {
    max_bytes: 16 * 1024,
    timeout_ms: 3_000,
    max_redirects: 0,
};

/// The Worker's fetch and DNS-over-HTTPS.
pub struct WorkerNet;

fn other(error: worker::Error) -> NetError {
    NetError::Other(error.to_string())
}

async fn send(
    url: &str,
    headers: &[(&str, &str)],
    limits: &Limits,
) -> Result<HttpResponse, NetError> {
    let controller = AbortController::default();
    let signal = controller.signal();
    let work = async {
        let sent = Headers::new();
        for (name, value) in headers {
            sent.set(name, value).map_err(other)?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Get)
            .with_headers(sent)
            .with_redirect(RequestRedirect::Manual);
        let request = Request::new_with_init(url, &init).map_err(other)?;
        let mut response = Fetch::Request(request)
            .send_with_signal(&signal)
            .await
            .map_err(other)?;
        let headers: Vec<(String, String)> = response
            .headers()
            .entries()
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        let declared = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.trim().parse::<usize>().ok());
        if declared.is_some_and(|length| length > limits.max_bytes) {
            return Err(NetError::TooLarge);
        }
        let status = response.status_code();
        let mut body = Vec::new();
        if !(300..400).contains(&status) {
            let mut stream = response.stream().map_err(other)?;
            while let Some(chunk) = stream.next().await {
                body.extend_from_slice(&chunk.map_err(other)?);
                if body.len() > limits.max_bytes {
                    return Err(NetError::TooLarge);
                }
            }
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    };
    let timer = Delay::from(Duration::from_millis(u64::from(limits.timeout_ms)));
    match select(pin!(work), pin!(timer)).await {
        Either::Left((answer, _)) => answer,
        Either::Right(_) => {
            controller.abort();
            Err(NetError::Timeout)
        }
    }
}

/// One record type's addresses (`1` A, `28` AAAA); NXDOMAIN and no data are an empty list.
async fn lookup(host: &str, kind: &str, code: u64) -> Result<Vec<IpAddr>, String> {
    let url = format!("{DOH_URL}?name={host}&type={kind}");
    let answer = send(&url, &[("accept", "application/dns-json")], &DOH_LIMITS)
        .await
        .map_err(|error| format!("DNS-over-HTTPS: {error:?}"))?;
    if answer.status != 200 {
        return Err(format!("DNS-over-HTTPS: status {}", answer.status));
    }
    let body: serde_json::Value =
        serde_json::from_slice(&answer.body).map_err(|error| format!("DNS-over-HTTPS: {error}"))?;
    match body.get("Status").and_then(serde_json::Value::as_u64) {
        // NOERROR, NXDOMAIN: the answers there are (none for NXDOMAIN).
        Some(0 | 3) => {}
        status => return Err(format!("DNS-over-HTTPS: rcode {status:?}")),
    }
    let records = body
        .get("Answer")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    Ok(records
        .iter()
        .filter(|record| record.get("type").and_then(serde_json::Value::as_u64) == Some(code))
        .filter_map(|record| record.get("data")?.as_str()?.parse().ok())
        .collect())
}

impl Net for WorkerNet {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        // The URL parser gives an ASCII name; anything else is not sent to the resolver.
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(format!("not a name to look up: {host}"));
        }
        let mut addresses = lookup(host, "A", 1).await?;
        addresses.extend(lookup(host, "AAAA", 28).await?);
        Ok(addresses)
    }

    async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        limits: &Limits,
    ) -> Result<HttpResponse, NetError> {
        send(url, headers, limits).await
    }
}
