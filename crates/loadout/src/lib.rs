//! Loadouts: YAML model, org/workspace/task merge, per-harness renderers.

pub mod merge;
pub mod render;
pub mod schema;

pub use merge::{Layer, MergeError, merge};
pub use schema::{Loadout, LoadoutError, json_schema};

/// The default Loadout: the v1 setup (Claude plugins, pi packages) plus the fleet MCP
/// server, with omp as the default harness. See `defaults/v1.yaml`.
pub fn default_loadout() -> Loadout {
    Loadout::from_yaml(include_str!("../defaults/v1.yaml")).expect("defaults/v1.yaml is valid")
}

/// Crate name, used by the skeleton smoke test.
pub const CRATE: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "loadout");
    }
}
