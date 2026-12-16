//! The fleet MCP endpoint (M5-014b): `POST /mcp/fleet` serves [`fleet_mcp::FleetServer`] over
//! the hub. A task's harness calls it with the task's bearer token (`smt1.…`, signed with the
//! Worker secret `FLEET_TOKEN_KEY`); the token names the org, thread, task and depth.
//!
//! The hub's [`fleet_mcp::Backend`] (`routes::HubBackend`, wasm32) works through the Thread
//! Durable Objects (`threads::subagents`):
//!
//! - `list_agents`: the harnesses the caller's machine advertised in its `hello`
//!   ([`agents`]); a machine that advertised none offers the caller's own harness. The fleet
//!   is local for now: a child runs on the same machine, in the same workspace.
//! - `delegate`: the parent DO records the link and appends `SubagentStarted`, the Worker maps
//!   the child thread to the org and machine (D1 `thread_hosts`) and creates it in its own DO.
//! - `get_task` / `await_task`: the parent's link (text so far) and the child DO's task state
//!   ([`child_task`]); waiting polls every [`POLL_MS`].
//! - `cancel_task`: the child DO cancels the task as the hub (`System` actor).
//! - `start_flow`: refused until the flow engine (M5C-002) is in.
//!
//! Not here yet (M5-014c): minting the token into each task's `prompt` / `dispatch` command so
//! a harness gets it, and counting a child's spend against its parent's budget.

use fleet_mcp::{AgentInfo, ChildTask, TaskState};
use serde_json::Value;

#[cfg(target_arch = "wasm32")]
pub mod routes;

/// The Worker secret that signs task tokens.
pub const KEY_VAR: &str = "FLEET_TOKEN_KEY";
/// How often `await_task` asks the child again.
pub const POLL_MS: u64 = 1_500;

/// What each known harness is for, as `list_agents` shows it.
const HARNESSES: &[(&str, &str, &str)] = &[
    (
        "omp",
        "oh-my-pi",
        "The default coding agent: plans, edits and runs code.",
    ),
    ("claude", "Claude Code", "Anthropic's coding agent."),
    ("codex", "Codex", "OpenAI's coding agent."),
    ("gemini", "Gemini CLI", "Google's coding agent."),
    ("opencode", "opencode", "An open-source coding agent."),
    ("goose", "goose", "Block's open-source agent."),
];

/// The agents a task may delegate to: the harnesses its machine advertised (`capabilities`
/// is the stored `hello` JSON), or the task's own harness when the machine advertised none.
pub fn agents(capabilities: Option<&str>, own_agent: Option<&str>) -> Vec<AgentInfo> {
    let advertised: Vec<String> = capabilities
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|caps| caps.get("harnesses").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|h| h.as_str().map(str::to_owned))
        .filter(|h| protocol::turn_event::is_valid_id(h))
        .collect();
    let ids: Vec<String> = if advertised.is_empty() {
        own_agent.map(str::to_owned).into_iter().collect()
    } else {
        advertised
    };
    let mut out: Vec<AgentInfo> = Vec::new();
    for id in ids {
        if out.iter().any(|a| a.id == id) {
            continue;
        }
        let known = HARNESSES.iter().find(|(h, _, _)| *h == id);
        out.push(AgentInfo {
            name: known.map_or_else(|| id.clone(), |(_, name, _)| (*name).to_owned()),
            description: known.map(|(_, _, what)| (*what).to_owned()),
            skills: Vec::new(),
            id,
        });
    }
    out
}

/// A Thread DO task state (`GET /internal/threads/{id}/tasks/{task}/state`) as a tool state.
pub fn task_state(status: &str) -> TaskState {
    match status {
        "pending" => TaskState::Pending,
        "paused" => TaskState::Paused,
        "succeeded" => TaskState::Succeeded,
        "failed" => TaskState::Failed,
        "cancelled" => TaskState::Cancelled,
        _ => TaskState::Running,
    }
}

/// A child task from the parent's link (`GET /internal/threads/{p}/subagents`) and, when the
/// child DO answered, its state. Without a state the link decides: an open link is running.
pub fn child_task(
    parent_thread_id: &str,
    parent_task_id: &str,
    link: &Value,
    state: Option<&Value>,
) -> ChildTask {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let status = match state.and_then(|s| text(s, "status")) {
        Some(status) => task_state(&status),
        None => match text(link, "status").as_deref() {
            Some("open") | Some("closing") | None => TaskState::Running,
            _ => TaskState::Succeeded,
        },
    };
    let answer = text(link, "text").filter(|t| !t.is_empty());
    ChildTask {
        task_id: text(link, "child_task_id").unwrap_or_default(),
        thread_id: text(link, "child_thread_id").unwrap_or_default(),
        agent_id: text(link, "agent_id").unwrap_or_default(),
        subagent_run_id: text(link, "subagent_run_id"),
        parent_thread_id: parent_thread_id.to_owned(),
        parent_task_id: parent_task_id.to_owned(),
        status,
        text: answer,
        error: state.and_then(|s| text(s, "error")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn agents_are_the_advertised_harnesses_or_the_callers_own() {
        let caps = r#"{"harnesses":["omp","codex","omp","bad id"],"spawn":["same_dir"]}"#;
        let list = agents(Some(caps), Some("claude"));
        let ids: Vec<&str> = list.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["omp", "codex"]);
        assert_eq!(list[0].name, "oh-my-pi");
        assert!(list[0].description.is_some());

        let own = agents(Some(r#"{"spawn":[]}"#), Some("claude"));
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].name, "Claude Code");
        assert!(agents(None, None).is_empty());

        let custom = agents(Some(r#"{"harnesses":["mine"]}"#), None);
        assert_eq!(custom[0].name, "mine");
        assert_eq!(custom[0].description, None);
    }

    #[test]
    fn a_child_task_reads_the_state_first_and_the_link_second() {
        let link = json!({
            "subagent_run_id": "sar_1",
            "child_thread_id": "th_c",
            "child_task_id": "tk_c",
            "agent_id": "codex",
            "status": "closed",
            "text": "done it",
        });
        let task = child_task(
            "th_p",
            "tk_p",
            &link,
            Some(&json!({"status": "failed", "error": "boom"})),
        );
        assert_eq!(task.status, TaskState::Failed);
        assert_eq!(task.error.as_deref(), Some("boom"));
        assert_eq!(task.text.as_deref(), Some("done it"));
        assert_eq!(task.parent_task_id, "tk_p");

        let open = json!({"child_task_id": "tk_c", "status": "open", "text": ""});
        let task = child_task("th_p", "tk_p", &open, None);
        assert_eq!(task.status, TaskState::Running);
        assert_eq!(task.text, None);
        assert_eq!(task_state("paused"), TaskState::Paused);
        assert_eq!(task_state("pending"), TaskState::Pending);
        assert_eq!(task_state("cancelled"), TaskState::Cancelled);
        assert_eq!(task_state("succeeded"), TaskState::Succeeded);
    }
}
