//! Flow runs (M5C-002). The Flow Durable Object lives in its own Worker, `sm-hub-flows`
//! (crates/flows-worker), so the flow engine, its YAML parser and CEL interpreter stay out of the
//! hub's bundle; the hub binds the class by `script_name` and its dev routes (`routes.rs`)
//! forward to the DO's internal routes.

#[cfg(target_arch = "wasm32")]
pub mod routes;

/// The Durable Object binding of flow runs (class `Flow` in the `sm-hub-flows` Worker).
pub const FLOW_BINDING: &str = "FLOW";

/// Run ids name Durable Objects: letters, digits, `_` and `-`, 1 to 128.
pub fn is_valid_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_ids_are_durable_object_names() {
        assert!(is_valid_run_id("fr_1-a"));
        assert!(!is_valid_run_id("a/b"));
        assert!(!is_valid_run_id(""));
        assert!(!is_valid_run_id(&"a".repeat(129)));
    }
}
