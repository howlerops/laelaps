//! Relayed agents (M2B-018, PLAN §4.10 "Private agents", tunnel.md §3.9).
//!
//! The user lists the A2A agents on their LAN or VPN that the hub may reach through this runner
//! (`sm relay add <url>`, kept in `<state dir>/relays.json`). The list goes up in `hello`, so the
//! hub lets an admin register those agents and relaxes its SSRF guard for them alone; each
//! `relay_request` the hub sends down is checked again here ([`Relays`]): a URL that is not at or
//! under a listed one is refused and audited, whatever the hub asked. Adding and removing a URL
//! is audited too, and the audit log reaches the hub's (`tunnel::ship_audit`).

mod list;
mod serve;

pub use list::{FILE, add, load, remove};
pub use serve::{Relays, client};
