//! Per-caller rate limits on the API and on subscriptions (M2-013), with the Workers Rate
//! Limiting bindings (wrangler.toml `[[ratelimits]]`): `RATE_LIMIT_API` (600 requests per 60 s)
//! for every `/v1/...` request, `RATE_LIMIT_SUBSCRIBE` (30 per 60 s) for the WebSocket
//! subscribe, `RATE_LIMIT_UI_PROFILE` (30 per 60 s) for `PUT /v1/ui/profile` and
//! `POST /v1/ui/profile/check` (each parses and checks up to 256 KB). A refused request is `429 rate_limited` with `Retry-After: 60`. The A2A Worker
//! has `RATE_LIMIT_A2A_PUSH` (600 per 60 s per outside agent) for push webhooks (M2-006).
//!
//! The key is the caller: a hash of the bearer token when there is one (so a token never
//! reaches the limiter, and two sessions of one user are limited apart), else the client IP
//! (`CF-Connecting-IP`). A request with neither is not limited. With `DEV_FIXTURES=1` the shared
//! dev token (`Bearer dev`) is not limited, so the live suites can drive the hub.
//!
//! The limiter is per Cloudflare location and eventually consistent, so the numbers are a
//! ceiling against abuse, not an exact quota. The device pairing routes keep their own
//! D1-backed windows (`devices::limits`).

#[cfg(target_arch = "wasm32")]
mod check;
#[cfg(target_arch = "wasm32")]
pub use check::check;

#[cfg(test)]
mod tests;

use sha2::{Digest, Sha256};

/// Which limiter a request counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limiter {
    Api,
    Subscribe,
    /// Push webhooks from outside agents, per agent (M2-006; in the A2A Worker).
    A2aPush,
    /// `PUT /v1/ui/profile` and `POST /v1/ui/profile/check`: each parses and walks up to 256 KB.
    UiProfile,
}

impl Limiter {
    /// The wrangler binding.
    pub fn binding(self) -> &'static str {
        match self {
            Self::Api => "RATE_LIMIT_API",
            Self::Subscribe => "RATE_LIMIT_SUBSCRIBE",
            Self::A2aPush => "RATE_LIMIT_A2A_PUSH",
            Self::UiProfile => "RATE_LIMIT_UI_PROFILE",
        }
    }

    /// The name in metrics and logs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Subscribe => "subscribe",
            Self::A2aPush => "a2a_push",
            Self::UiProfile => "ui_profile",
        }
    }
}

/// Seconds a refused caller is told to wait (the limiters' period).
pub const RETRY_AFTER_SECONDS: u32 = 60;

/// The limiter and key for a request, or `None` when it is not limited.
pub fn classify(
    method: &str,
    path: &str,
    authorization: Option<&str>,
    client_ip: Option<&str>,
    dev_fixtures: bool,
) -> Option<(Limiter, String)> {
    if !path.starts_with("/v1/") {
        return None;
    }
    let limiter = if method == "GET" && path.trim_end_matches('/').ends_with("/subscribe") {
        Limiter::Subscribe
    } else if matches!(method, "PUT" | "POST")
        && matches!(
            path.trim_end_matches('/'),
            "/v1/ui/profile" | "/v1/ui/profile/check"
        )
    {
        Limiter::UiProfile
    } else {
        Limiter::Api
    };
    let token = authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty());
    let key = match token {
        Some("dev") if dev_fixtures => return None,
        Some(token) => format!("tok:{}", short_hash(token)),
        None => format!("ip:{}", client_ip.filter(|ip| !ip.is_empty())?),
    };
    Some((limiter, key))
}

/// The first 16 bytes of SHA-256, hex.
fn short_hash(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
