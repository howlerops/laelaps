//! The Workers side of [`super::classify`] (wasm32 only).

use worker::Env;

use super::Limiter;

/// `true` when `key` may go on. A missing binding or a limiter error lets the request through
/// (logged), so the hub stays up when the limiter does not.
pub async fn check(env: &Env, limiter: Limiter, key: String) -> bool {
    let binding = match env.rate_limiter(limiter.binding()) {
        Ok(binding) => binding,
        Err(_) => return true,
    };
    match binding.limit(key).await {
        Ok(outcome) => outcome.success,
        Err(error) => {
            worker::console_log!(
                "rate limit {}: {error}; letting the request through",
                limiter.name()
            );
            true
        }
    }
}
