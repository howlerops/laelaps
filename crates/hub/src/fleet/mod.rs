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
//!
//! Tokens to the runner (M5-014c): the Machine DO mints a thread token into each `prompt` /
//! `dispatch` command it sends ([`with_fleet_token`]); the runner hands it to the harness as
//! the `fleet` MCP server's bearer. A thread token names no task, so [`resolve`] fills in the
//! task running now and the thread's live depth and budget (`fleet-context`). A child's spend
//! is counted against its parent's budget: the child DO reports what it spent with its events
//! and the parent keeps it on the link (`threads::subagents`).

use fleet_mcp::token::{TaskClaims, mint};
use fleet_mcp::{AgentInfo, BackendError, Caller, ChildTask, TaskState};
use protocol::tunnel::Command;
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

/// The runner feature that says it can tell a delegated child's run from its parent's (PR 200).
pub const CHILD_DISPATCH: &str = "child_dispatch";

/// Why a task may not delegate on its machine, or `None` when it may (Dec 29): a cloud runner
/// (`host_mode` `sandbox`) whose `hello` does not list `child_dispatch` cannot tell a child's run
/// from its parent's, so a child that ended first would push the parent's unfinished work.
pub fn delegation_refusal(capabilities: Option<&str>) -> Option<String> {
    let caps: Value = serde_json::from_str(capabilities?).ok()?;
    let sandbox = caps.get("host_mode").and_then(Value::as_str) == Some("sandbox");
    let knows_children = caps
        .get("features")
        .and_then(Value::as_array)
        .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(CHILD_DISPATCH)));
    (sandbox && !knows_children).then(|| {
        "Delegating to another agent isn't available in this cloud workspace yet: its runner is \
         too old to keep a delegated task's run from pushing this task's unfinished work. Do the \
         work in this task instead; delegating works once the workspace runs a newer image."
            .to_owned()
    })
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

/// How long a thread token lasts. The Machine DO mints a fresh one with every prompt, so this
/// only has to outlast one task (and its children).
pub const TOKEN_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The caller as the thread is now: a token with no task speaks for the task running now; the
/// depth is the larger of the token's and the thread's; the budget the smaller of the token's
/// and what is left of the thread's. `context` is the Thread DO's `fleet-context` reply.
pub fn resolve(mut caller: Caller, context: &Value) -> Result<Caller, BackendError> {
    if caller.task_id.is_empty() {
        caller.task_id = context
            .get("running_task_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                BackendError::new("no_running_task", "this thread has no task running now")
            })?;
    }
    if caller.agent_id.is_empty()
        && let Some(agent) = context.get("agent").and_then(Value::as_str)
    {
        caller.agent_id = agent.to_owned();
    }
    let depth = context.get("depth").and_then(Value::as_u64).unwrap_or(0);
    caller.depth = caller.depth.max(u32::try_from(depth).unwrap_or(u32::MAX));
    let left = context.get("remaining_usd").and_then(Value::as_f64);
    caller.budget_usd = match (caller.budget_usd, left) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    Ok(caller)
}

/// `command` with a thread token for its thread, when it is a `prompt` or `dispatch`; other
/// commands come back as they were. `org_id` is the machine's org.
pub fn with_fleet_token(command: Command, key: &[u8], org_id: &str, now_ms: u64) -> Command {
    let claims = |thread_id: &str, agent_id: &str| TaskClaims {
        org_id: org_id.to_owned(),
        agent_id: agent_id.to_owned(),
        thread_id: thread_id.to_owned(),
        task_id: String::new(),
        run_id: String::new(),
        depth: 0,
        budget_usd: None,
        expires_ms: now_ms + TOKEN_TTL_MS,
    };
    let mut command = command;
    match &mut command {
        Command::Prompt {
            thread_id,
            fleet_token,
            ..
        } => *fleet_token = mint(key, &claims(thread_id, "")).ok(),
        Command::Dispatch {
            thread_id,
            agent,
            fleet_token,
            ..
        } => *fleet_token = mint(key, &claims(thread_id, agent)).ok(),
        _ => {}
    }
    command
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_cloud_runner_that_does_not_know_children_may_not_delegate() {
        let old_cloud = r#"{"host_mode":"sandbox","harnesses":["teumi"],"features":["steers"]}"#;
        let new_cloud =
            r#"{"host_mode":"sandbox","harnesses":["teumi"],"features":["child_dispatch"]}"#;
        let local = r#"{"host_mode":"local","harnesses":["claude"],"features":[]}"#;
        let refusal = delegation_refusal(Some(old_cloud)).expect("refused");
        assert!(refusal.contains("isn't available in this cloud workspace yet"));
        assert_eq!(delegation_refusal(Some(new_cloud)), None);
        // A runner on a person's computer has no pull request flow to set off.
        assert_eq!(delegation_refusal(Some(local)), None);
        assert_eq!(delegation_refusal(None), None);
        assert_eq!(delegation_refusal(Some("not json")), None);
    }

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

    fn thread_caller() -> Caller {
        Caller {
            org_id: "org_1".into(),
            agent_id: String::new(),
            thread_id: "th_1".into(),
            task_id: String::new(),
            run_id: String::new(),
            depth: 0,
            budget_usd: None,
        }
    }

    #[test]
    fn a_thread_token_speaks_for_the_running_task_with_what_is_left() {
        let context = json!({
            "agent": "omp",
            "running_task_id": "tk_7",
            "depth": 1,
            "budget_usd": 2.0,
            "spent_usd": 0.5,
            "remaining_usd": 1.5,
        });
        let caller = resolve(thread_caller(), &context).unwrap();
        assert_eq!(caller.task_id, "tk_7");
        assert_eq!(caller.agent_id, "omp");
        assert_eq!(caller.depth, 1);
        assert_eq!(caller.budget_usd, Some(1.5));
    }

    #[test]
    fn a_token_can_only_narrow_the_thread() {
        let mut caller = thread_caller();
        caller.task_id = "tk_1".into();
        caller.agent_id = "claude".into();
        caller.depth = 2;
        caller.budget_usd = Some(0.25);
        let context =
            json!({"agent": "omp", "running_task_id": "tk_9", "depth": 1, "remaining_usd": 1.0});
        let caller = resolve(caller, &context).unwrap();
        assert_eq!(caller.task_id, "tk_1");
        assert_eq!(caller.agent_id, "claude");
        assert_eq!(caller.depth, 2);
        assert_eq!(caller.budget_usd, Some(0.25));
        let open = resolve(
            Caller {
                budget_usd: Some(3.0),
                ..thread_caller()
            },
            &json!({"running_task_id": "tk_1", "remaining_usd": null}),
        )
        .unwrap();
        assert_eq!(open.budget_usd, Some(3.0));
    }

    #[test]
    fn a_thread_with_nothing_running_refuses_a_thread_token() {
        let error = resolve(thread_caller(), &json!({"running_task_id": null})).unwrap_err();
        assert_eq!(error.code, "no_running_task");
    }

    #[test]
    fn prompts_and_dispatches_carry_a_thread_token() {
        use fleet_mcp::token::verify;
        use protocol::tunnel::{Actor, ActorKind, ContentPart};

        let key = [7u8; 32];
        let author = Actor {
            kind: ActorKind::User,
            id: "usr_1".into(),
            name: None,
            device_id: None,
        };
        let prompt = Command::Prompt {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
            message_id: "msg_1".into(),
            parts: vec![ContentPart::Text { text: "hi".into() }],
            author: author.clone(),
            fleet_token: None,
        };
        let Command::Prompt {
            fleet_token: Some(token),
            ..
        } = with_fleet_token(prompt, &key, "org_1", 1_000)
        else {
            panic!("no token on the prompt");
        };
        let claims = verify(&key, &token, 2_000).unwrap();
        assert_eq!(
            (
                claims.org_id.as_str(),
                claims.thread_id.as_str(),
                claims.task_id.as_str()
            ),
            ("org_1", "th_1", "")
        );
        assert_eq!(claims.expires_ms, 1_000 + TOKEN_TTL_MS);

        let dispatch: Command = serde_json::from_value(json!({
            "kind": "dispatch", "thread_id": "th_2", "task_id": "tk_2", "agent": "omp",
            "workspace": {"path": "/w"},
            "permission_mode": "default", "message_id": "msg_2",
            "parts": [{"type": "text", "text": "go"}],
            "author": serde_json::to_value(&author).unwrap(),
        }))
        .unwrap();
        let Command::Dispatch {
            fleet_token: Some(token),
            ..
        } = with_fleet_token(dispatch, &key, "org_1", 1_000)
        else {
            panic!("no token on the dispatch");
        };
        assert_eq!(verify(&key, &token, 2_000).unwrap().agent_id, "omp");

        let cancel = Command::Cancel {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
        };
        assert_eq!(
            with_fleet_token(cancel.clone(), &key, "org_1", 1_000),
            cancel
        );
    }
}
