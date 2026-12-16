//! Merging Loadout layers: org, then workspace, then task. A later layer wins.
//!
//! - Scalars (`harness`, `version`) and each field of `network` / `policy`: a later value
//!   replaces an earlier one; leaving it out keeps the earlier one.
//! - Named collections, `harness_plugins` and `env`: merged by key. A later entry replaces
//!   the whole earlier entry with the same name (entries are not deep-merged); `null`
//!   removes it.
//! - Lists inside `network` and `policy` replace, never append, so a later layer can
//!   tighten an allowlist.
//! - A layer that sets `network.locked` or `policy.locked` freezes that section: a later
//!   layer that sets it at all is an error, not a silent override.
//!
//! The result has no `null` entries left, and is validated.

use std::collections::BTreeMap;
use std::fmt;

use crate::schema::{Loadout, LoadoutError, Network, Policy};

/// Where a layer comes from, in precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    Org,
    Workspace,
    Task,
}

impl fmt::Display for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Layer::Org => "org",
            Layer::Workspace => "workspace",
            Layer::Task => "task",
        })
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MergeError {
    #[error("layers out of order: {later} comes after {earlier}")]
    Order { earlier: Layer, later: Layer },
    #[error("the {layer} layer changes {section}, which the {locked_by} layer locked")]
    Locked {
        section: &'static str,
        layer: Layer,
        locked_by: Layer,
    },
    #[error(transparent)]
    Invalid(#[from] LoadoutError),
}

/// Merge layers given in precedence order (org first). Missing layers are fine.
pub fn merge(layers: &[(Layer, &Loadout)]) -> Result<Loadout, MergeError> {
    for pair in layers.windows(2) {
        if pair[1].0 <= pair[0].0 {
            return Err(MergeError::Order {
                earlier: pair[0].0,
                later: pair[1].0,
            });
        }
    }
    let mut out = Loadout::default();
    let mut network_locked: Option<Layer> = None;
    let mut policy_locked: Option<Layer> = None;

    for (layer, l) in layers {
        let l = *l;
        if l.version.is_some() {
            out.version = l.version;
        }
        if l.harness.is_some() {
            out.harness.clone_from(&l.harness);
        }
        by_key(&mut out.harnesses, &l.harnesses);
        by_key(&mut out.skills, &l.skills);
        by_key(&mut out.mcp_servers, &l.mcp_servers);
        by_key(&mut out.commands, &l.commands);
        by_key(&mut out.prompts, &l.prompts);
        by_key(&mut out.subagents, &l.subagents);
        by_key(&mut out.hooks, &l.hooks);
        by_key(&mut out.harness_plugins, &l.harness_plugins);
        by_key(&mut out.env, &l.env);

        if let Some(n) = &l.network {
            if let Some(by) = network_locked {
                return Err(MergeError::Locked {
                    section: "network",
                    layer: *layer,
                    locked_by: by,
                });
            }
            out.network = Some(merge_network(out.network.take().unwrap_or_default(), n));
            if n.locked {
                network_locked = Some(*layer);
            }
        }
        if let Some(p) = &l.policy {
            if let Some(by) = policy_locked {
                return Err(MergeError::Locked {
                    section: "policy",
                    layer: *layer,
                    locked_by: by,
                });
            }
            out.policy = Some(merge_policy(out.policy.take().unwrap_or_default(), p));
            if p.locked {
                policy_locked = Some(*layer);
            }
        }
    }
    out.validate()?;
    Ok(out)
}

/// Later entries replace earlier ones by key; `None` removes. The result keeps no `None`.
fn by_key<T: Clone>(out: &mut BTreeMap<String, Option<T>>, later: &BTreeMap<String, Option<T>>) {
    for (k, v) in later {
        match v {
            Some(v) => {
                out.insert(k.clone(), Some(v.clone()));
            }
            None => {
                out.remove(k);
            }
        }
    }
}

fn merge_network(mut base: Network, n: &Network) -> Network {
    if n.profile.is_some() {
        base.profile = n.profile;
    }
    if n.allow.is_some() {
        base.allow.clone_from(&n.allow);
    }
    if n.deny.is_some() {
        base.deny.clone_from(&n.deny);
    }
    if n.settings.is_some() {
        base.settings.clone_from(&n.settings);
    }
    base.locked |= n.locked;
    base
}

fn merge_policy(mut base: Policy, p: &Policy) -> Policy {
    if p.preset.is_some() {
        base.preset = p.preset;
    }
    if p.allow.is_some() {
        base.allow.clone_from(&p.allow);
    }
    if p.deny.is_some() {
        base.deny.clone_from(&p.deny);
    }
    base.locked |= p.locked;
    base
}
