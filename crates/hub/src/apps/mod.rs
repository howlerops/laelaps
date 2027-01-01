//! APP-003: seeing the app a cloud task built, before anything goes live (client-api.md §5.22).
//!
//! The agent calls the tool `app_show` with the folder of the built app, and the hub copies its files
//! out of the workspace as they are at that moment ([`folder`]). That copy is a view: it never changes,
//! and it is there when the workspace sleeps or is gone. A person opens it from the task ([`views`]).
//!
//! Going live is the next step, and a person's alone ([`live`]): the files of a view, as they are, on
//! the internet, with the way back.
//!
//! An app is code nobody has read, so nothing here serves it from the hub's address: the app Worker
//! (crates/app-worker) does, on an address of its own. It is private: an address of a view opens
//! nothing by itself. A press by somebody who is signed in makes a link that works once, and what it
//! leaves in their browser ends with their session.

pub mod cloudflare;
#[cfg(target_arch = "wasm32")]
pub mod cloudflare_net;
pub mod folder;
pub mod gate;
#[cfg(test)]
mod gate_tests;
pub mod kinds;
pub mod live;
#[cfg(test)]
mod live_tests;
pub mod people;
#[cfg(target_arch = "wasm32")]
pub mod routes;
#[cfg(test)]
mod tests;
pub mod tools;
pub mod views;

use crate::db::DbError;
use crate::threads::ApiError;

/// The var with the app Worker's address (`https://…`, no path), on the desk Worker. Without it no
/// task has the tool, and nothing can be opened.
pub const ADDRESS_VAR: &str = "APP_URL";

fn failed(error: DbError) -> ApiError {
    ApiError::internal(format!("apps: {error}"))
}
