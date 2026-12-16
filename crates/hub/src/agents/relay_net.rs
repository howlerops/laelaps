//! The A2A Worker's way to a relayed agent (M2B-018, wasm32 only): a [`RelayCall`] to the
//! agent's Machine DO (`POST /internal/machines/{id}/relay`), which sends it down the tunnel to
//! the machine's runner and streams back the agent's answer.

use std::net::IpAddr;

use a2a_edge::client::registry::{HttpResponse, Limits, Net, NetError};
use futures_util::StreamExt;
use worker::wasm_bindgen::JsValue;
use worker::{Env, Headers, Method, Request, RequestInit, Response};

use super::relay::{
    HEADERS_HEADER, RELAY_HEADER, Relay, RelayCall, STATUS_HEADER, parse_error, parse_head,
};
use crate::machines::internal::MACHINE_BINDING;

fn other(error: worker::Error) -> NetError {
    NetError::Other(error.to_string())
}

/// Sends `call` through machine `machine_id`: the agent's status, its headers (lower case) and
/// the DO's response, whose body is the agent's.
pub async fn send(
    env: &Env,
    machine_id: &str,
    call: &RelayCall,
) -> Result<(u16, Vec<(String, String)>, Response), NetError> {
    let namespace = env.durable_object(MACHINE_BINDING).map_err(other)?;
    let stub = namespace
        .id_from_name(machine_id)
        .and_then(|id| id.get_stub())
        .map_err(other)?;
    let body = serde_json::to_string(call).map_err(|e| NetError::Other(e.to_string()))?;
    let headers = Headers::new();
    headers
        .set("content-type", "application/json")
        .map_err(other)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&body)));
    let request = Request::new_with_init(
        &format!("https://do.internal/internal/machines/{machine_id}/relay"),
        &init,
    )
    .map_err(other)?;
    let mut response = stub.fetch_with_request(request).await.map_err(other)?;
    let head = |name: &str| response.headers().get(name).ok().flatten();
    if head(RELAY_HEADER).as_deref() != Some("ok") {
        let text = response.text().await.unwrap_or_default();
        return Err(parse_error(&text));
    }
    let (status, headers) = parse_head(
        head(STATUS_HEADER).as_deref(),
        head(HEADERS_HEADER).as_deref(),
    )?;
    Ok((status, headers, response))
}

/// The registry's network for one relayed agent: `GET` through its machine. Names are never
/// resolved here (the agent is on the machine's network); the registry checks each URL against
/// the machine's list instead.
pub struct RelayNet<'a> {
    pub env: &'a Env,
    pub machine_id: String,
}

impl Net for RelayNet<'_> {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        Err("a relayed agent is reached through its machine".to_owned())
    }

    async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        limits: &Limits,
    ) -> Result<HttpResponse, NetError> {
        let call = RelayCall {
            method: "GET".to_owned(),
            url: url.to_owned(),
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            body: None,
            timeout_ms: u64::from(limits.timeout_ms),
            max_bytes: limits.max_bytes as u64,
        };
        let (status, headers, mut response) = send(self.env, &self.machine_id, &call).await?;
        let mut body = Vec::new();
        let mut stream = response.stream().map_err(other)?;
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.map_err(other)?);
            if body.len() > limits.max_bytes {
                return Err(NetError::TooLarge);
            }
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// The Worker's [`Relay`]: each machine's Machine DO.
pub struct WorkerRelay<'a>(pub &'a Env);

impl<'a> Relay for WorkerRelay<'a> {
    type Net = RelayNet<'a>;
    fn net(&self, machine_id: &str) -> RelayNet<'a> {
        RelayNet {
            env: self.0,
            machine_id: machine_id.to_owned(),
        }
    }
}
