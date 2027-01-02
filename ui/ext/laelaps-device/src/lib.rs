//! APPS-001: what the app's TSX imports from `laelaps-device` on a Mac and an iPhone. In a browser
//! the page's host module (`ui/web-host.js`) does the same for the web page, under the same words.
//!
//! [`Recorder`] is the microphone: one recording at a time, in a file of the app's own, which the
//! app reads a part at a time and sends to the hub while somebody talks. [`Vault`] keeps the sign-in
//! in the Keychain.

mod recorder;
mod vault;

use nsh_core::prelude::*;

#[native_module("laelaps-device")]
fn native(registry: &mut Registry) {
    registry.module::<recorder::Recorder>();
    registry.module::<vault::Vault>();
}
