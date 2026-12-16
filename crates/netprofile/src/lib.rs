//! Network profiles (PLAN §4.7): a Loadout's `network` section becomes the egress
//! config the Workspace DO's outbound handler enforces, and the handler's decision log
//! becomes the egress view the apps show.
//!
//! Only the `public` profile is built: the sandbox starts with `enableInternet: false`
//! and the outbound handler lets through only allowlisted hostnames, checking `deny`
//! first. `tailnet` and `wireguard` wait on the M0-015 spike; `cloudflare-tunnel` and
//! `gateway` are later items.

use loadout::schema::{NetProfile, Network};
use serde::{Deserialize, Serialize};

pub mod log;
pub mod public;

pub use log::{DeniedHost, EgressView, parse_log};
pub use public::{Decision, DenyReason, HostPattern};

/// What the Workspace DO is given. Field names match the TypeScript side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressConfig {
    pub profile: Profile,
    /// Always false: every connection goes through the outbound handler.
    pub enable_internet: bool,
    /// Normalised patterns, sorted, without duplicates.
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    Public,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NetError {
    #[error("network profile {0} is not available yet; use public")]
    NotYet(&'static str),
    #[error("{list}: {pattern:?} is not a hostname pattern: {why}")]
    BadPattern {
        list: &'static str,
        pattern: String,
        why: &'static str,
    },
}

impl EgressConfig {
    /// The egress config for a merged Loadout's `network` (none means public with an
    /// empty allowlist: nothing leaves the sandbox).
    pub fn from_network(network: Option<&Network>) -> Result<Self, NetError> {
        let n = network.cloned().unwrap_or_default();
        match n.profile.unwrap_or(NetProfile::Public) {
            NetProfile::Public => {}
            NetProfile::Tailnet => return Err(NetError::NotYet("tailnet")),
            NetProfile::Wireguard => return Err(NetError::NotYet("wireguard")),
            NetProfile::CloudflareTunnel => return Err(NetError::NotYet("cloudflare-tunnel")),
            NetProfile::Gateway => return Err(NetError::NotYet("gateway")),
        }
        Ok(Self {
            profile: Profile::Public,
            enable_internet: false,
            allow: normalise("allow", n.allow.as_deref().unwrap_or_default())?,
            deny: normalise("deny", n.deny.as_deref().unwrap_or_default())?,
        })
    }

    /// Add hosts the platform itself needs (the hub, a credential's host). A host the
    /// Loadout denies stays denied.
    pub fn with_hosts<'a>(
        mut self,
        hosts: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, NetError> {
        let extra: Vec<String> = hosts.into_iter().map(str::to_owned).collect();
        self.allow.extend(normalise("allow", &extra)?);
        self.allow.sort();
        self.allow.dedup();
        Ok(self)
    }

    /// The outbound handler's decision for one host. `deny` wins over `allow`.
    pub fn decide(&self, host: &str) -> Decision {
        public::decide(&self.allow, &self.deny, host)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("egress config serialises")
    }
}

fn normalise(list: &'static str, patterns: &[String]) -> Result<Vec<String>, NetError> {
    let mut out = Vec::with_capacity(patterns.len());
    for p in patterns {
        let pat = HostPattern::parse(p).map_err(|why| NetError::BadPattern {
            list,
            pattern: p.clone(),
            why,
        })?;
        out.push(pat.to_string());
    }
    out.sort();
    out.dedup();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_network_means_nothing_leaves() {
        let c = EgressConfig::from_network(None).unwrap();
        assert!(!c.enable_internet);
        assert!(c.allow.is_empty());
        assert!(matches!(c.decide("example.com"), Decision::Deny { .. }));
    }
}
