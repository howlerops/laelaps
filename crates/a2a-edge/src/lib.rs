//! A2A 1.0 edge adapter: client for BYO agents (in) and server for our agents and flows (out).
//!
//! [`server`] is the outbound side (M1A-005a): Agent Cards, the JSON-RPC envelope with the
//! `A2A-Version` check, and the projection of a Thread DO task's TurnEvents into an A2A `Task`.
//! [`client`] is the inbound side (M2-004): the SSRF guard for BYO agent URLs, card fetches and
//! card signatures. Everything here is pure (no runtime; I/O behind a trait) so the Workers use
//! it on wasm32 and the tests run natively.

pub mod client;
pub mod server;

/// Crate name, used by the skeleton smoke test.
pub const CRATE: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "a2a-edge");
    }
}
