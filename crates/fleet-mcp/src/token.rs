//! The per-task bearer token: `smt1.<claims>.<mac>`, both parts base64url without padding,
//! the MAC an HMAC-SHA256 over `smt1.<claims>` with the hub's key. Comparison is
//! constant-time (`hmac`'s `verify_slice`).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// The token prefix; changing it invalidates every outstanding token.
pub const PREFIX: &str = "smt1";
/// The shortest key accepted: 256 bits.
pub const MIN_KEY_BYTES: usize = 32;

/// Who the token speaks for: one task in one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskClaims {
    pub org_id: String,
    /// The fleet agent running the task.
    pub agent_id: String,
    pub thread_id: String,
    pub task_id: String,
    pub run_id: String,
    /// 0 for a task a person started, 1 for its children, and so on.
    pub depth: u32,
    /// What is left of the task's budget in USD; `None` when it has no budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<f64>,
    /// Unix milliseconds; the token is refused from this instant on.
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("the signing key must be at least {MIN_KEY_BYTES} bytes")]
    WeakKey,
    #[error("the token is malformed")]
    Malformed,
    #[error("the token signature does not match")]
    BadSignature,
    #[error("the token has expired")]
    Expired,
}

fn mac(key: &[u8]) -> Result<HmacSha256, TokenError> {
    if key.len() < MIN_KEY_BYTES {
        return Err(TokenError::WeakKey);
    }
    HmacSha256::new_from_slice(key).map_err(|_| TokenError::WeakKey)
}

/// Mints a token for `claims`.
pub fn mint(key: &[u8], claims: &TaskClaims) -> Result<String, TokenError> {
    let body =
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(|_| TokenError::Malformed)?);
    let signed = format!("{PREFIX}.{body}");
    let mut mac = mac(key)?;
    mac.update(signed.as_bytes());
    let tag = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("{signed}.{tag}"))
}

/// Checks a token and returns its claims.
pub fn verify(key: &[u8], token: &str, now_ms: u64) -> Result<TaskClaims, TokenError> {
    let mut mac = mac(key)?;
    let (signed, tag) = token.rsplit_once('.').ok_or(TokenError::Malformed)?;
    let (prefix, body) = signed.split_once('.').ok_or(TokenError::Malformed)?;
    if prefix != PREFIX {
        return Err(TokenError::Malformed);
    }
    let tag = URL_SAFE_NO_PAD
        .decode(tag)
        .map_err(|_| TokenError::Malformed)?;
    mac.update(signed.as_bytes());
    mac.verify_slice(&tag)
        .map_err(|_| TokenError::BadSignature)?;
    let body = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| TokenError::Malformed)?;
    let claims: TaskClaims = serde_json::from_slice(&body).map_err(|_| TokenError::Malformed)?;
    if now_ms >= claims.expires_ms {
        return Err(TokenError::Expired);
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

    fn claims() -> TaskClaims {
        TaskClaims {
            org_id: "org_1".into(),
            agent_id: "planner".into(),
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
            run_id: "run_1".into(),
            depth: 0,
            budget_usd: Some(5.0),
            expires_ms: 2_000,
        }
    }

    #[test]
    fn round_trip_tamper_expiry_and_key() {
        let token = mint(KEY, &claims()).unwrap();
        assert!(token.starts_with("smt1."));
        assert_eq!(verify(KEY, &token, 1_000).unwrap(), claims());
        assert_eq!(verify(KEY, &token, 2_000), Err(TokenError::Expired));
        assert_eq!(
            verify(b"another-key-another-key-another-k", &token, 1_000),
            Err(TokenError::BadSignature)
        );
        // A raised depth or budget breaks the signature.
        let mut bigger = claims();
        bigger.budget_usd = Some(500.0);
        let forged = mint(KEY, &bigger).unwrap();
        let spliced = format!(
            "{}.{}",
            forged.rsplit_once('.').unwrap().0,
            token.rsplit_once('.').unwrap().1
        );
        assert_eq!(verify(KEY, &spliced, 1_000), Err(TokenError::BadSignature));
        assert_eq!(verify(KEY, "nope", 1_000), Err(TokenError::Malformed));
        assert_eq!(mint(b"short", &claims()), Err(TokenError::WeakKey));
    }
}
