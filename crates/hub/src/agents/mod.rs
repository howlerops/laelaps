//! Agents that the hub reaches through a machine (M2B-018). See [`relay`].

pub mod relay;

#[cfg(target_arch = "wasm32")]
pub mod relay_net;
