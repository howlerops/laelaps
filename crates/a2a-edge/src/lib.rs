//! A2A 1.0 edge adapter: client for BYO agents (in) and server for our agents and flows (out).
//!
//! [`server`] is the outbound side (M1A-005a): Agent Cards, the JSON-RPC envelope with the
//! `A2A-Version` check, and the projection of a Thread DO task's TurnEvents into an A2A `Task`.
//! Everything here is pure (no runtime, no I/O) so the hub Worker uses it on wasm32 and the
//! tests run natively.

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
