//! The A2A server our fleet agents answer through (M1A-005a).
//!
//! - [`card`]: one Agent Card per published fleet agent.
//! - [`rpc`]: JSON-RPC parsing, the `A2A-Version` check and dispatch to a [`rpc::Backend`].
//! - [`task`]: a Thread DO task's TurnEvents as an A2A `Task` (what `GetTask` answers).
//! - [`stream`]: a task's TurnEvents as an SSE stream (`SendStreamingMessage`,
//!   `SubscribeToTask`, M1A-005b).
//! - [`list`], [`cancel`]: `ListTasks` paging and filters, and what `CancelTask` does (M1A-005c).
//! - [`ext`]: extension negotiation: our extension's parts only for clients that ask for it.
//! - [`push`]: push notification configs and what a notification carries (M1A-008).

pub mod cancel;
pub mod card;
pub mod ext;
pub mod list;
pub mod push;
pub mod rpc;
pub mod stream;
pub mod task;

/// The extension that carries our TurnEvent details (reasoning, tools, diffs, approvals) on
/// messages and artifacts. Optional: a plain A2A client gets text without it.
pub use protocol::mapping::turn_a2a::EXT_TURN_EVENT;
