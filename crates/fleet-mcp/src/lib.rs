//! The fleet MCP server (PLAN-v2 §4.9 "Agent-initiated delegation"): the tools a managed
//! agent uses to hand work to other fleet agents mid-turn — `list_agents`,
//! `delegate(agent, prompt, wait)`, `await_task`, `cancel_task` and `start_flow`.
//!
//! Every Loadout lists it as `fleet: { type: http, url: "${SM_HUB_URL}/mcp/fleet" }`. The
//! hub Worker serves it with [`FleetServer::handle_http`] (MCP streamable HTTP, JSON
//! replies, stateless). Like `hub::threads::ThreadCore` the crate does no IO and reads no
//! clock: the hub implements [`Backend`] over its Delegator and task index.
//!
//! **Auth is bound to the calling task.** The runner gets a [`token::TaskClaims`] token
//! for each task it runs and puts it in the MCP server's `Authorization` header. The
//! server only acts for that task: children it starts are linked to it, it can only await
//! or cancel its own children, and depth and budget come from the token, so a child can
//! never have more room than its parent.

pub mod server;
pub mod token;
pub mod tools;

pub use server::{FleetServer, HttpReply, HttpRequest, PROTOCOL_VERSIONS};
pub use token::{TaskClaims, TokenError};
pub use tools::{
    AgentInfo, Backend, BackendError, Caller, ChildRequest, ChildTask, FlowRequest, Limits,
    TaskState,
};
