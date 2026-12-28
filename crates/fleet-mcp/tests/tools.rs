//! The fleet MCP server end to end over a fake hub: MCP over HTTP, the five tools, and the
//! checks that bind every call to the calling task.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use fleet_mcp::token::{self, TaskClaims};
use fleet_mcp::{
    AgentInfo, Backend, BackendError, Caller, ChildRequest, ChildTask, FleetServer, FlowRequest,
    HttpReply, HttpRequest, Limits, TaskState,
};
use serde_json::{Value, json};

const KEY: &[u8] = b"fleet-test-key-fleet-test-key-00";
const NOW: u64 = 1_793_138_403_000;

/// The backend never really waits, so a no-op waker is enough.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// A fake hub: agents, tasks, and a record of what it was asked.
#[derive(Default)]
struct Hub {
    tasks: BTreeMap<String, ChildTask>,
    delegated: Vec<(Caller, ChildRequest)>,
    flows: Vec<FlowRequest>,
    cancelled: Vec<String>,
    /// What a child answers when it is waited for; `None` keeps it running.
    answers: BTreeMap<String, Option<String>>,
    next: u32,
    /// For tokens with no task: the thread's running task, its depth and budget left.
    running: Option<(String, u32, Option<f64>)>,
    /// What people keep for the project; `None` is a hub without shared context.
    kept: Option<Vec<Value>>,
    /// A tool that only this thread has (IDEA-003), and what it was called with.
    more: Option<&'static str>,
    more_calls: Vec<(String, Value)>,
}

impl Hub {
    fn child(&mut self, caller: &Caller, agent: &str) -> ChildTask {
        self.next += 1;
        let task = ChildTask {
            task_id: format!("tk_c{}", self.next),
            thread_id: format!("th_c{}", self.next),
            agent_id: agent.into(),
            subagent_run_id: Some(format!("sub_c{}", self.next)),
            parent_thread_id: caller.thread_id.clone(),
            parent_task_id: caller.task_id.clone(),
            status: TaskState::Running,
            text: None,
            error: None,
        };
        self.tasks.insert(task.task_id.clone(), task.clone());
        task
    }
}

impl Backend for Hub {
    async fn more_tools(&mut self, _caller: &Caller) -> Vec<Value> {
        let tool = |name| json!({"name": name, "inputSchema": {"type": "object"}});
        self.more.into_iter().map(tool).collect()
    }

    async fn call_more(
        &mut self,
        caller: &Caller,
        name: &str,
        arguments: &Value,
    ) -> Result<Option<Value>, BackendError> {
        if self.more != Some(name) {
            return Ok(None);
        }
        self.more_calls
            .push((caller.task_id.clone(), arguments.clone()));
        Ok(Some(json!({"content": [], "isError": false})))
    }

    async fn resolve_caller(&mut self, mut caller: Caller) -> Result<Caller, BackendError> {
        if caller.task_id.is_empty() {
            let Some((task, depth, budget)) = self.running.clone() else {
                return Err(BackendError::new("no_running_task", "nothing is running"));
            };
            caller.task_id = task;
            caller.depth = depth;
            caller.budget_usd = budget;
        }
        Ok(caller)
    }

    async fn list_agents(&mut self, _caller: &Caller) -> Result<Vec<AgentInfo>, BackendError> {
        Ok(vec![
            AgentInfo {
                id: "reviewer".into(),
                name: "Reviewer".into(),
                description: Some("Reviews diffs".into()),
                skills: vec!["review".into()],
            },
            AgentInfo {
                id: "coder".into(),
                name: "Coder".into(),
                description: None,
                skills: vec![],
            },
        ])
    }

    async fn delegate(
        &mut self,
        caller: &Caller,
        request: ChildRequest,
    ) -> Result<ChildTask, BackendError> {
        if request.agent_id == "ghost" {
            return Err(BackendError::new("unknown_agent", "no agent ghost"));
        }
        if self.delegated.len() >= 8 {
            return Err(BackendError::new(
                "limit_exceeded",
                "a task may start at most 8 subagents",
            ));
        }
        let task = self.child(caller, &request.agent_id);
        self.delegated.push((caller.clone(), request));
        Ok(task)
    }

    async fn get_task(
        &mut self,
        _caller: &Caller,
        task_id: &str,
    ) -> Result<Option<ChildTask>, BackendError> {
        Ok(self.tasks.get(task_id).cloned())
    }

    async fn wait_task(
        &mut self,
        _caller: &Caller,
        task: &ChildTask,
        _timeout_ms: u64,
    ) -> Result<ChildTask, BackendError> {
        let agent = task.agent_id.clone();
        let stored = self.tasks.get_mut(&task.task_id).unwrap();
        if let Some(Some(answer)) = self.answers.get(&agent) {
            stored.status = TaskState::Succeeded;
            stored.text = Some(answer.clone());
        }
        Ok(stored.clone())
    }

    async fn cancel_task(
        &mut self,
        _caller: &Caller,
        task: &ChildTask,
    ) -> Result<ChildTask, BackendError> {
        self.cancelled.push(task.task_id.clone());
        let stored = self.tasks.get_mut(&task.task_id).unwrap();
        stored.status = TaskState::Cancelled;
        Ok(stored.clone())
    }

    async fn start_flow(
        &mut self,
        caller: &Caller,
        request: FlowRequest,
    ) -> Result<ChildTask, BackendError> {
        let task = self.child(caller, &format!("flow:{}", request.flow));
        self.flows.push(request);
        Ok(task)
    }
    fn offers_context(&self) -> bool {
        self.kept.is_some()
    }
    async fn search_context(
        &mut self,
        _caller: &Caller,
        query: &str,
    ) -> Result<Value, BackendError> {
        let kept = self.kept.clone().unwrap_or_default();
        let entries: Vec<Value> = kept
            .into_iter()
            .filter(|e| e["title"].as_str().unwrap().contains(query))
            .collect();
        Ok(json!({ "entries": entries }))
    }
}

fn claims(task: &str, depth: u32, budget: Option<f64>) -> TaskClaims {
    TaskClaims {
        org_id: "org_1".into(),
        agent_id: "planner".into(),
        thread_id: "th_p".into(),
        task_id: task.into(),
        run_id: "run_p".into(),
        depth,
        budget_usd: budget,
        expires_ms: NOW + 3_600_000,
    }
}

fn server() -> FleetServer<Hub> {
    let mut hub = Hub::default();
    hub.answers
        .insert("reviewer".into(), Some("LGTM, one nit".into()));
    hub.answers.insert("coder".into(), None);
    FleetServer::new(hub, KEY, Limits::default())
}

fn post(server: &mut FleetServer<Hub>, token: &str, body: Value) -> HttpReply {
    let body = serde_json::to_vec(&body).unwrap();
    let auth = format!("Bearer {token}");
    block_on(server.handle_http(
        HttpRequest {
            method: "POST",
            authorization: Some(&auth),
            protocol_version: Some("2025-11-25"),
            accept: Some("application/json, text/event-stream"),
            content_type: Some("application/json"),
            body: &body,
        },
        NOW,
    ))
}

fn tool(server: &mut FleetServer<Hub>, token: &str, name: &str, arguments: Value) -> Value {
    let reply = post(
        server,
        token,
        json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": arguments}}),
    );
    assert_eq!(reply.status, 200);
    let body = reply.json_body().unwrap();
    assert_eq!(body["id"], 7);
    body["result"].clone()
}

fn top() -> String {
    token::mint(KEY, &claims("tk_p", 0, Some(5.0))).unwrap()
}

#[test]
fn initialize_ping_and_tools_list() {
    let mut server = server();
    let reply = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "omp", "version": "1"}
        }}),
    );
    assert_eq!(reply.status, 200);
    assert!(
        reply
            .headers
            .contains(&("content-type", "application/json".into()))
    );
    let result = &reply.json_body().unwrap()["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(result["serverInfo"]["name"], "sm-fleet");

    // An unknown version gets the newest.
    let reply = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "id": "a", "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}),
    );
    assert_eq!(
        reply.json_body().unwrap()["result"]["protocolVersion"],
        "2025-11-25"
    );

    let initialized = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    assert_eq!(
        (initialized.status, initialized.body.is_empty()),
        (202, true)
    );

    let ping = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    );
    assert_eq!(ping.json_body().unwrap()["result"], json!({}));

    let list = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    );
    let tools = list.json_body().unwrap()["result"]["tools"].clone();
    let names: Vec<_> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_agents",
            "delegate",
            "await_task",
            "cancel_task",
            "start_flow"
        ]
    );
    for t in tools.as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
        assert!(t["description"].as_str().unwrap().len() > 20);
    }
}

#[test]
fn http_rules() {
    let mut server = server();
    let ping = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})).unwrap();
    let base = HttpRequest {
        method: "POST",
        authorization: None,
        protocol_version: None,
        accept: None,
        content_type: None,
        body: &ping,
    };
    let get = block_on(server.handle_http(
        HttpRequest {
            method: "GET",
            ..base
        },
        NOW,
    ));
    assert_eq!(get.status, 405);
    assert!(get.headers.contains(&("allow", "POST".into())));

    let no_token = block_on(server.handle_http(base, NOW));
    assert_eq!(no_token.status, 401);
    assert!(
        no_token
            .headers
            .iter()
            .any(|(n, _)| *n == "www-authenticate")
    );

    let expired = token::mint(
        KEY,
        &TaskClaims {
            expires_ms: NOW,
            ..claims("tk_p", 0, None)
        },
    )
    .unwrap();
    let auth = format!("Bearer {expired}");
    let reply = block_on(server.handle_http(
        HttpRequest {
            authorization: Some(&auth),
            ..base
        },
        NOW,
    ));
    assert_eq!(reply.status, 401);
    assert!(String::from_utf8_lossy(&reply.body).contains("expired"));

    let other_key = token::mint(
        b"some-other-hub-key-some-other-hub",
        &claims("tk_p", 0, None),
    )
    .unwrap();
    let auth = format!("Bearer {other_key}");
    let reply = block_on(server.handle_http(
        HttpRequest {
            authorization: Some(&auth),
            ..base
        },
        NOW,
    ));
    assert_eq!(reply.status, 401);

    let auth = format!("Bearer {}", top());
    let ok = HttpRequest {
        authorization: Some(&auth),
        ..base
    };
    assert_eq!(block_on(server.handle_http(ok, NOW)).status, 200);
    let old = HttpRequest {
        protocol_version: Some("2024-11-05"),
        ..ok
    };
    assert_eq!(block_on(server.handle_http(old, NOW)).status, 400);
    let html = HttpRequest {
        accept: Some("text/html"),
        ..ok
    };
    assert_eq!(block_on(server.handle_http(html, NOW)).status, 406);
    let form = HttpRequest {
        content_type: Some("text/plain"),
        ..ok
    };
    assert_eq!(block_on(server.handle_http(form, NOW)).status, 415);
    let junk = HttpRequest {
        body: b"{nope",
        ..ok
    };
    let reply = block_on(server.handle_http(junk, NOW));
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json_body().unwrap()["error"]["code"], -32700);

    let batch =
        serde_json::to_vec(&json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}])).unwrap();
    let reply = block_on(server.handle_http(HttpRequest { body: &batch, ..ok }, NOW));
    assert_eq!(reply.json_body().unwrap()["error"]["code"], -32600);

    let unknown =
        serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 9, "method": "resources/list"}))
            .unwrap();
    let reply = block_on(server.handle_http(
        HttpRequest {
            body: &unknown,
            ..ok
        },
        NOW,
    ));
    assert_eq!(reply.json_body().unwrap()["error"]["code"], -32601);
}

#[test]
fn list_agents() {
    let mut server = server();
    let result = tool(&mut server, &top(), "list_agents", json!({}));
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["agents"][0]["id"], "reviewer");
    assert_eq!(result["content"][0]["type"], "text");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("- reviewer: Reviews diffs")
    );
}

#[test]
fn delegate_and_wait_returns_the_childs_answer() {
    let mut server = server();
    let result = tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "reviewer", "prompt": "review the diff", "name": "review", "budget_usd": 2.0}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let out = &result["structuredContent"];
    assert_eq!(out["status"], "succeeded");
    assert_eq!(out["text"], "LGTM, one nit");
    assert_eq!(result["content"][0]["text"], "LGTM, one nit");

    // The child is linked to the calling task, one level deeper, with the budget asked for.
    let (caller, request) = &server.backend().delegated[0];
    assert_eq!(
        (caller.thread_id.as_str(), caller.task_id.as_str()),
        ("th_p", "tk_p")
    );
    assert_eq!(request.depth, 1);
    assert_eq!(request.budget_usd, Some(2.0));
    assert!(request.wait);
    assert_eq!(request.name.as_deref(), Some("review"));
}

#[test]
fn a_child_never_gets_more_budget_than_its_parent() {
    let mut server = server();
    tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "coder", "prompt": "x", "wait": false, "budget_usd": 50.0}),
    );
    tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "coder", "prompt": "y", "wait": false}),
    );
    let unbudgeted = token::mint(KEY, &claims("tk_p", 0, None)).unwrap();
    tool(
        &mut server,
        &unbudgeted,
        "delegate",
        json!({"agent": "coder", "prompt": "z", "wait": false}),
    );
    let budgets: Vec<_> = server
        .backend()
        .delegated
        .iter()
        .map(|(_, r)| r.budget_usd)
        .collect();
    assert_eq!(budgets, [Some(5.0), Some(5.0), None]);

    let broke = token::mint(KEY, &claims("tk_p", 0, Some(0.0))).unwrap();
    let result = tool(
        &mut server,
        &broke,
        "delegate",
        json!({"agent": "coder", "prompt": "x"}),
    );
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "budget_exhausted"
    );

    let result = tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "coder", "prompt": "x", "budget_usd": -1}),
    );
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "invalid_arguments"
    );
    assert_eq!(server.backend().delegated.len(), 3);
}

#[test]
fn depth_is_inherited_and_limited() {
    let mut server = server();
    let deep = token::mint(KEY, &claims("tk_p", 2, None)).unwrap();
    let result = tool(
        &mut server,
        &deep,
        "delegate",
        json!({"agent": "coder", "prompt": "x", "wait": false}),
    );
    assert_eq!(result["isError"], false);
    assert_eq!(server.backend().delegated[0].1.depth, 3);

    let deepest = token::mint(KEY, &claims("tk_p", 3, None)).unwrap();
    for (name, args) in [
        ("delegate", json!({"agent": "coder", "prompt": "x"})),
        ("start_flow", json!({"flow": "fix-tests"})),
    ] {
        let result = tool(&mut server, &deepest, name, args);
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["structuredContent"]["error"]["code"], "limit_exceeded",
            "{name}"
        );
    }
    assert_eq!(server.backend().delegated.len(), 1);
    assert!(server.backend().flows.is_empty());
}

#[test]
fn a_running_child_can_be_awaited_and_cancelled_by_its_parent_only() {
    let mut server = server();
    let result = tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "coder", "prompt": "fix it", "timeout_seconds": 5}),
    );
    let out = &result["structuredContent"];
    assert_eq!(out["status"], "running");
    let task_id = out["task_id"].as_str().unwrap().to_owned();
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("await_task")
    );

    let awaited = tool(
        &mut server,
        &top(),
        "await_task",
        json!({"task_id": task_id, "timeout_seconds": 0}),
    );
    assert_eq!(awaited["structuredContent"]["status"], "running");

    // Another task, even in the same thread, cannot see or cancel it.
    let stranger = token::mint(KEY, &claims("tk_other", 0, None)).unwrap();
    for name in ["await_task", "cancel_task"] {
        let result = tool(&mut server, &stranger, name, json!({"task_id": task_id}));
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["structuredContent"]["error"]["code"], "not_found",
            "{name}"
        );
    }
    assert!(server.backend().cancelled.is_empty());

    let cancelled = tool(
        &mut server,
        &top(),
        "cancel_task",
        json!({"task_id": task_id}),
    );
    assert_eq!(cancelled["structuredContent"]["status"], "cancelled");
    // Cancelling again is a no-op.
    tool(
        &mut server,
        &top(),
        "cancel_task",
        json!({"task_id": task_id}),
    );
    assert_eq!(server.backend().cancelled, std::slice::from_ref(&task_id));

    let missing = tool(
        &mut server,
        &top(),
        "await_task",
        json!({"task_id": "tk_nope"}),
    );
    assert_eq!(missing["structuredContent"]["error"]["code"], "not_found");
}

#[test]
fn start_flow_inherits_depth_and_budget() {
    let mut server = server();
    let result = tool(
        &mut server,
        &top(),
        "start_flow",
        json!({"flow": "test-fix-review", "inputs": {"issue": 42}, "budget_usd": 1.5}),
    );
    assert_eq!(result["isError"], false);
    assert_eq!(result["structuredContent"]["agent"], "flow:test-fix-review");
    let flow = &server.backend().flows[0];
    assert_eq!(
        (flow.depth, flow.budget_usd, flow.wait),
        (1, Some(1.5), false)
    );
    assert_eq!(flow.inputs["issue"], 42);
}

#[test]
fn bad_arguments_and_backend_refusals_are_tool_errors() {
    let mut server = server();
    for (name, args, code) in [
        ("delegate", json!({"agent": "coder"}), "invalid_arguments"),
        (
            "delegate",
            json!({"agent": "coder", "prompt": "  "}),
            "invalid_arguments",
        ),
        (
            "delegate",
            json!({"agent": "coder", "prompt": "x", "colour": "red"}),
            "invalid_arguments",
        ),
        (
            "delegate",
            json!({"agent": "coder", "prompt": "x", "timeout_seconds": 3600}),
            "invalid_arguments",
        ),
        (
            "delegate",
            json!({"agent": "ghost", "prompt": "x"}),
            "unknown_agent",
        ),
        ("list_agents", json!({"all": true}), "invalid_arguments"),
    ] {
        let result = tool(&mut server, &top(), name, args.clone());
        assert_eq!(result["isError"], true, "{args}");
        assert_eq!(result["structuredContent"]["error"]["code"], code, "{args}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with(code)
        );
    }
    // Fan-out is the hub's limit; its refusal reaches the agent as a tool error.
    for _ in 0..8 {
        tool(
            &mut server,
            &top(),
            "delegate",
            json!({"agent": "coder", "prompt": "x", "wait": false}),
        );
    }
    let result = tool(
        &mut server,
        &top(),
        "delegate",
        json!({"agent": "coder", "prompt": "x"}),
    );
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "limit_exceeded"
    );

    // An unknown tool is a protocol error.
    let reply = post(
        &mut server,
        &top(),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "rm_rf"}}),
    );
    assert_eq!(reply.json_body().unwrap()["error"]["code"], -32602);
}

#[test]
fn a_thread_token_speaks_for_the_running_task_with_its_live_budget() {
    let mut server = server();
    let thread_token = token::mint(KEY, &claims("", 0, None)).unwrap();
    let result = tool(&mut server, &thread_token, "list_agents", json!({}));
    assert_eq!(result["isError"], true);
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "no_running_task"
    );

    server.backend_mut().running = Some(("tk_live".into(), 1, Some(2.5)));
    tool(
        &mut server,
        &thread_token,
        "delegate",
        json!({"agent": "coder", "prompt": "x", "wait": false}),
    );
    let (caller, request) = server.backend().delegated.last().unwrap().clone();
    assert_eq!(caller.task_id, "tk_live");
    assert_eq!(request.depth, 2);
    assert_eq!(request.budget_usd, Some(2.5));

    server.backend_mut().running = Some(("tk_live".into(), 1, Some(0.0)));
    let result = tool(
        &mut server,
        &thread_token,
        "delegate",
        json!({"agent": "coder", "prompt": "x"}),
    );
    assert_eq!(
        result["structuredContent"]["error"]["code"],
        "budget_exhausted"
    );
}

#[test]
fn context_search_is_offered_only_where_the_hub_keeps_context() {
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "context_search", "arguments": {}}});
    let mut without = server();
    let refused = post(&mut without, &top(), call).json_body().unwrap();
    assert!(refused["error"].is_object(), "{refused}");

    let mut with = server();
    with.backend_mut().kept = Some(vec![
        json!({"kind": "decision", "title": "Teumi first", "body": "Faster.", "date": "2026-12-24"}),
        json!({"kind": "idea", "title": "Save points", "body": "", "date": "2026-12-23"}),
    ]);
    let tools = post(&mut with, &top(), list).json_body().unwrap()["result"]["tools"].clone();
    let tools = tools.as_array().unwrap();
    assert_eq!(tools.len(), 6);
    assert_eq!(tools[5]["annotations"]["readOnlyHint"], true);

    let found = tool(
        &mut with,
        &top(),
        "context_search",
        json!({"query": " Teumi "}),
    );
    assert_eq!(
        found["content"][0]["text"],
        "Teumi first (decision, 2026-12-24)\nFaster."
    );
    let ideas = tool(
        &mut with,
        &top(),
        "context_search",
        json!({"query": "Save"}),
    );
    assert_eq!(
        ideas["content"][0]["text"],
        "Save points (idea, not agreed, 2026-12-23)"
    );
    let none = tool(&mut with, &top(), "context_search", json!({"query": "zzz"}));
    assert_eq!(
        none["content"][0]["text"],
        "Nothing people kept for this project matches."
    );
    let long = tool(
        &mut with,
        &top(),
        "context_search",
        json!({"query": "x".repeat(201)}),
    );
    assert_eq!(long["isError"], true);
}

#[test]
fn a_thread_can_have_tools_of_its_own() {
    let mut server = server();
    let token = token::mint(KEY, &claims("", 0, None)).unwrap();
    let call = |name: &str| {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": name, "arguments": {"a": 1}}})
    };
    server.backend_mut().running = Some(("tk_now".into(), 0, None));
    let none = post(&mut server, &token, call("idea_read"));
    assert_eq!(none.json_body().unwrap()["error"]["code"], -32602);

    server.backend_mut().more = Some("idea_read");
    let list = post(
        &mut server,
        &token,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    );
    let list = list.json_body().unwrap()["result"]["tools"].clone();
    // After the fleet's own five, which are always there.
    assert_eq!(list[5]["name"], "idea_read");
    let done = post(&mut server, &token, call("idea_read"));
    assert_eq!(done.json_body().unwrap()["result"]["isError"], false);
    // It speaks for the task running now, like the fleet's own tools.
    assert_eq!(
        server.backend().more_calls,
        [("tk_now".to_owned(), json!({"a": 1}))]
    );
    server.backend_mut().running = None;
    let idle = post(&mut server, &token, call("idea_read"));
    let idle = idle.json_body().unwrap()["result"].clone();
    assert_eq!(
        idle["structuredContent"]["error"]["code"],
        "no_running_task"
    );
}
