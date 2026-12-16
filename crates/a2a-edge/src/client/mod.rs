//! The inbound side (M2-004): reaching BYO agents, which run anywhere on the internet.
//!
//! - [`registry`] checks an agent's URL (https, a public address, at add and on every fetch),
//!   fetches through a [`registry::Net`] that never follows redirects by itself (each `Location`
//!   is checked like the first URL), bounds size and time, and reads the Agent Card with its
//!   cache headers.
//! - [`ingest`] reads a BYO agent's A2A stream into a hub task (M2-005), resubscribing when it
//!   drops.
//! - [`push`] reads the task updates a BYO agent posts to the hub's webhook (M2-006).
//! - [`jws`] verifies a card's signatures (A2A §8.4): JWS over the RFC 8785 form of the card
//!   without `signatures`, with the key from a JWKS on the card's own origin.
//!
//! Pure like [`crate::server`]: the I/O is behind [`registry::Net`], so the Worker plugs in
//! `fetch` and DNS-over-HTTPS and the tests plug in a fake.

pub mod ingest;
pub mod jws;
pub mod push;
pub mod registry;
