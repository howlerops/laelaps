//! UX-005: what the app's TSX imports from `sm-mods` (docs/ux/standard.md §11.4).
//!
//! Each mod runs in a QuickJS runtime of its own (`mod_sandbox::Sandbox`): no host bindings, a
//! memory limit and a time limit per call. TSX hands a mod its source once (`Mods.load`), then a
//! JSON snapshot per render (`Mods.call`), and gets JSON data back, which the app draws with its
//! own components. The app's TSX runtime and a mod's share nothing else.

use std::{cell::RefCell, collections::HashMap};

use mod_sandbox::{Limits, Sandbox};
use nsh_core::prelude::*;

#[native_module("sm-mods")]
fn native(registry: &mut Registry) {
    registry.module::<Mods>();
}

thread_local! {
    // Calls come from the app's engine thread; each sandbox stays on it.
    static LOADED: RefCell<HashMap<String, Sandbox>> = RefCell::new(HashMap::new());
}

/// Runs UI mods, each in a sandbox of its own.
#[module]
pub struct Mods;

#[module]
impl Mods {
    /// Loads (or reloads) the mod `id` from its source: an ES module whose default export is a
    /// function. Throws with the reason when it does not load.
    pub fn load(id: String, source: String) -> Result<(), String> {
        let sandbox = Sandbox::load(&id, &source, Limits::default()).map_err(|e| e.to_string())?;
        LOADED.with(|loaded| loaded.borrow_mut().insert(id, sandbox));
        Ok(())
    }

    /// Calls the mod `id` with `input` (JSON); its result as JSON. Throws when the mod threw,
    /// ran too long, used too much memory or returned something that is not data.
    pub fn call(id: String, input: String) -> Result<String, String> {
        LOADED.with(|loaded| match loaded.borrow().get(&id) {
            Some(sandbox) => sandbox.call(&input).map_err(|e| e.to_string()),
            None => Err("is not loaded".to_owned()),
        })
    }

    /// Unloads the mod `id`, freeing its runtime.
    pub fn unload(id: String) {
        LOADED.with(|loaded| loaded.borrow_mut().remove(&id));
    }

    /// Whether mods can run here: true wherever this module is linked.
    pub fn available() -> bool {
        true
    }
}
