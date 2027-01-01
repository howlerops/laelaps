//! Cloud workspaces (M4-002): `POST /v1/workspaces` stores a workspace in D1 with its image
//! version, sandbox size and egress allowlist, admits it against the account's container limits
//! ([`admission`]) and starts its sandbox with the runner ([`crate::workspace_do::credential`]).
//! A workspace may be made from GitHub repos ([`repos`], M4-003) and launched with a task, the
//! first task of a thread on its sandbox machine ([`launch`], M4-007b). Its owner can sign in to
//! Claude Code with their own account in its terminal ([`terminal`], M4-008b), and a new workspace can
//! start with a copy of that login, which tasks then run Claude Code on ([`login`], M4-008c).
//! oh-my-pi and Teumi can instead run Claude models on a Claude API key, never beside the Claude
//! plan's sign-in ([`claude_key`], M4-009d).
//! The routes are served by the A2A Worker (`workspace_do::routes`), for the hub's bundle size.

pub mod admission;
pub mod claude_key;
pub mod create;
pub mod early;
pub mod launch;
pub mod login;
pub mod no_questions;
pub mod repos;
pub mod terminal;

pub use admission::Limits;
pub use create::{Created, create, get, list, start, stop};
