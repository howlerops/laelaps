//! The A2A server our fleet agents answer through (M1A-005a).
//!
//! - [`card`]: one Agent Card per published fleet agent.
//! - [`rpc`]: JSON-RPC parsing, the `A2A-Version` check and dispatch to a [`rpc::Backend`].
//! - [`task`]: a Thread DO task's TurnEvents as an A2A `Task` (what `GetTask` answers).

pub mod card;
pub mod rpc;
pub mod task;

/// The extension that carries our TurnEvent details (reasoning, tools, diffs, approvals) on
/// messages and artifacts. Optional: a plain A2A client gets text without it.
pub const EXT_TURN_EVENT: &str =
    "https://github.com/howlerops/sprite-machine/a2a/ext/turn-event/v1";
