//! `POST /mcp/fleet` and its dev token route (wasm32 only); see the parent module.

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, header::AUTHORIZATION},
    response::Response,
    routing::post,
};
use fleet_mcp::{
    AgentInfo, Backend, BackendError, Caller, ChildRequest, ChildTask, FleetServer, FlowRequest,
    HttpRequest, Limits, TaskClaims,
};
use serde_json::{Value, json};
use worker::{Env, Method};

use crate::apps::routes::ask as app_tools;
use crate::auth::authenticate;
use crate::auth::dev_fixtures_enabled;
use crate::db::d1::D1;
use crate::db::{Role, queries};
use crate::ideas::agent_routes::ask as idea_tools;
use crate::machines::internal::{THREAD_BINDING, call};
use crate::threads::ApiError;
use crate::worker::AppState;

use super::{KEY_VAR, POLL_MS, agents, child_task, resolve};

/// How long a dev token lives (the live tests).
const DEV_TOKEN_TTL_MS: u64 = 60 * 60 * 1000;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/mcp/fleet", post(mcp).get(mcp))
        .route("/v1/dev/fleet/tokens", post(dev_token))
}

fn now_ms() -> u64 {
    worker::Date::now().as_millis()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

pub(crate) fn fleet_key(env: &Env) -> Option<Vec<u8>> {
    env.secret(KEY_VAR)
        .map(|secret| secret.to_string())
        .or_else(|_| env.var(KEY_VAR).map(|var| var.to_string()))
        .ok()
        .filter(|key| key.len() >= fleet_mcp::token::MIN_KEY_BYTES)
        .map(String::into_bytes)
}

fn json_response(status: u16, body: &Value) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap_or_default()
}

fn error_response(error: &ApiError) -> Response {
    json_response(error.status, &error.body())
}

/// The fleet MCP endpoint: one JSON-RPC message per `POST`, authorized by the task token.
#[worker::send]
async fn mcp(State(env): State<AppState>, req: Request) -> Response {
    let Some(key) = fleet_key(&env) else {
        return error_response(&ApiError::new(
            503,
            "not_configured",
            format!("the fleet is not configured: {KEY_VAR} is not set"),
        ));
    };
    let Ok(database) = env.d1("DB") else {
        return error_response(&ApiError::internal("no D1 binding DB"));
    };
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, fleet_mcp::server::MAX_BODY_BYTES).await else {
        return error_response(&ApiError::new(
            413,
            "too_large",
            "the request body is too large",
        ));
    };
    let headers = &parts.headers;
    let mut server = FleetServer::new(
        HubBackend {
            env: (*env).clone(),
            database,
        },
        key,
        Limits::default(),
    );
    let reply = server
        .handle_http(
            HttpRequest {
                method: parts.method.as_str(),
                authorization: header(headers, "authorization"),
                protocol_version: header(headers, "mcp-protocol-version"),
                accept: header(headers, "accept"),
                content_type: header(headers, "content-type"),
                body: &bytes,
            },
            now_ms(),
        )
        .await;
    let mut response = Response::builder().status(reply.status);
    for (name, value) in reply.headers {
        response = response.header(name, value);
    }
    response.body(Body::from(reply.body)).unwrap_or_default()
}

/// `POST /v1/dev/fleet/tokens {thread_id, task_id, run_id?, agent_id?, depth?}` (DEV_FIXTURES
/// only): a task token for a thread of the caller's org, as the runner will get one (M5-014c).
#[worker::send]
async fn dev_token(State(env): State<AppState>, req: Request) -> Response {
    match dev_token_inner(&env, req).await {
        Ok(body) => json_response(201, &body),
        Err(error) => error_response(&error),
    }
}

async fn dev_token_inner(env: &Env, req: Request) -> Result<Value, ApiError> {
    let enabled = dev_fixtures_enabled(
        env.var("DEV_FIXTURES")
            .ok()
            .map(|value| value.to_string())
            .as_deref(),
    );
    if !enabled {
        return Err(ApiError::not_found(
            "no route for POST /v1/dev/fleet/tokens",
        ));
    }
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, 16 * 1024)
        .await
        .map_err(|_| ApiError::invalid_request("request body is too large or unreadable"))?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|error| ApiError::invalid_request(format!("body is not JSON: {error}")))?;
    let database = env
        .d1("DB")
        .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))?;
    let db = D1::new(&database);
    let principal = authenticate(&db, header(&parts.headers, AUTHORIZATION.as_str()), true).await?;
    principal.require(Role::Member)?;
    let field = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_owned);
    let thread_id =
        field("thread_id").ok_or_else(|| ApiError::invalid_request("thread_id is required"))?;
    let task_id =
        field("task_id").ok_or_else(|| ApiError::invalid_request("task_id is required"))?;
    let org = queries::live_thread_org(&db, &thread_id)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    if org.as_deref() != Some(principal.org_id.as_str()) {
        return Err(ApiError::not_found(format!("no thread {thread_id}")));
    }
    let key = fleet_key(env)
        .ok_or_else(|| ApiError::new(503, "not_configured", format!("{KEY_VAR} is not set")))?;
    let claims = TaskClaims {
        org_id: principal.org_id.clone(),
        agent_id: field("agent_id").unwrap_or_else(|| "claude".to_owned()),
        thread_id,
        task_id,
        run_id: field("run_id").unwrap_or_default(),
        depth: body
            .get("depth")
            .and_then(Value::as_u64)
            .and_then(|d| u32::try_from(d).ok())
            .unwrap_or(0),
        budget_usd: None,
        expires_ms: now_ms() + DEV_TOKEN_TTL_MS,
    };
    let token = fleet_mcp::token::mint(&key, &claims)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(json!({ "token": token, "expires_ms": claims.expires_ms }))
}

/// The hub side of the fleet tools, over the Thread Durable Objects and D1.
struct HubBackend {
    env: Env,
    database: worker::D1Database,
}

fn backend_error(code: &str, message: impl Into<String>) -> BackendError {
    BackendError::new(code, message)
}

impl HubBackend {
    /// One internal Thread DO call; a 2xx answer as JSON, anything else as a tool error.
    async fn thread(
        &self,
        thread_id: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, BackendError> {
        let (status, text) = call(&self.env, THREAD_BINDING, thread_id, method, path, body)
            .await
            .map_err(|error| backend_error("unavailable", error.to_string()))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            return Ok(value);
        }
        let code = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or(if status == 404 { "not_found" } else { "error" })
            .to_owned();
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("the hub answered {status}"));
        Err(backend_error(&code, message))
    }

    fn db(&self) -> Result<D1<'_>, BackendError> {
        Ok(D1::new(&self.database))
    }

    /// The caller's thread must belong to the caller's org.
    async fn check_org(&self, caller: &Caller) -> Result<(), BackendError> {
        let db = self.db()?;
        let org = queries::live_thread_org(&db, &caller.thread_id)
            .await
            .map_err(|error| backend_error("unavailable", error.to_string()))?;
        if org.as_deref() != Some(caller.org_id.as_str()) {
            return Err(backend_error(
                "not_found",
                "the caller's thread is not in its org",
            ));
        }
        Ok(())
    }

    /// The agents the caller may delegate to, its fleet context, and its machine's stored
    /// `hello` capabilities.
    async fn agents_for(
        &self,
        caller: &Caller,
    ) -> Result<(Vec<AgentInfo>, Value, Option<String>), BackendError> {
        self.check_org(caller).await?;
        let context = self
            .thread(
                &caller.thread_id,
                Method::Get,
                &format!("/internal/threads/{}/fleet-context", caller.thread_id),
                None,
            )
            .await?;
        let machine = context.get("machine_id").and_then(Value::as_str);
        let capabilities = match machine {
            Some(machine) => {
                crate::dispatch::machine_capabilities(&self.db()?, machine, &caller.org_id)
                    .await
                    .map_err(|error| backend_error("unavailable", error.message))?
            }
            None => None,
        };
        let own = context.get("agent").and_then(Value::as_str);
        Ok((agents(capabilities.as_deref(), own), context, capabilities))
    }

    async fn link(&self, caller: &Caller, task_id: &str) -> Result<Option<Value>, BackendError> {
        let list = self
            .thread(
                &caller.thread_id,
                Method::Get,
                &format!(
                    "/internal/threads/{}/subagents?task_id={}",
                    caller.thread_id, caller.task_id
                ),
                None,
            )
            .await?;
        Ok(list
            .get("subagents")
            .and_then(Value::as_array)
            .and_then(|links| {
                links
                    .iter()
                    .find(|l| l.get("child_task_id").and_then(Value::as_str) == Some(task_id))
                    .cloned()
            }))
    }

    async fn task(&self, caller: &Caller, link: &Value) -> Result<ChildTask, BackendError> {
        let thread = link
            .get("child_thread_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let task = link
            .get("child_task_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let state = self
            .thread(
                thread,
                Method::Get,
                &format!("/internal/threads/{thread}/tasks/{task}/state"),
                None,
            )
            .await
            .ok();
        Ok(child_task(
            &caller.thread_id,
            &caller.task_id,
            link,
            state.as_ref(),
        ))
    }
}

impl Backend for HubBackend {
    fn offers_context(&self) -> bool {
        let dev = self.env.var("DEV_FIXTURES").ok().map(|v| v.to_string());
        crate::context::on(&self.env, dev_fixtures_enabled(dev.as_deref()))
    }

    async fn search_context(
        &mut self,
        caller: &Caller,
        query: &str,
    ) -> Result<Value, BackendError> {
        let ask = serde_json::json!({
            "op": "search",
            "org_id": caller.org_id,
            "thread_id": caller.thread_id,
            "query": query,
        });
        crate::context::routes::ask(&self.env, &ask)
            .await
            .map_err(|error| backend_error("unavailable", error.message))
    }

    /// A thread token (the one the runner gets, M5-014c) has no task: it speaks for the task
    /// running now. Depth and budget come from the thread as it is now; a token can only narrow
    /// them (the larger depth, the smaller budget).
    async fn resolve_caller(&mut self, caller: Caller) -> Result<Caller, BackendError> {
        self.check_org(&caller).await?;
        let context = self
            .thread(
                &caller.thread_id,
                Method::Get,
                &format!("/internal/threads/{}/fleet-context", caller.thread_id),
                None,
            )
            .await?;
        resolve(caller, &context)
    }

    async fn list_agents(&mut self, caller: &Caller) -> Result<Vec<AgentInfo>, BackendError> {
        Ok(self.agents_for(caller).await?.0)
    }

    async fn delegate(
        &mut self,
        caller: &Caller,
        request: ChildRequest,
    ) -> Result<ChildTask, BackendError> {
        let (agents, _, capabilities) = self.agents_for(caller).await?;
        // Dec 29: a cloud runner too old to know a child (PR 200) would open the parent's pull
        // request with its unfinished work when the child ends first.
        if let Some(reason) = super::delegation_refusal(capabilities.as_deref()) {
            return Err(backend_error("delegation_unavailable", reason));
        }
        if !agents.iter().any(|a| a.id == request.agent_id) {
            return Err(backend_error(
                "unknown_agent",
                format!(
                    "no fleet agent {}; list_agents shows the ones this task may use",
                    request.agent_id
                ),
            ));
        }
        let parent = &caller.thread_id;
        let answer = self
            .thread(
                parent,
                Method::Post,
                &format!("/internal/threads/{parent}/delegate"),
                Some(&json!({
                    "task_id": caller.task_id,
                    "agent_id": request.agent_id,
                    "name": request.name,
                    "description": request.description,
                    "prompt": [{ "type": "text", "text": request.prompt }],
                    "wait": request.wait,
                    "budget_usd": request.budget_usd,
                })),
            )
            .await?;
        let text = |key: &str| {
            answer
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let child = text("child_thread_id");
        let run = text("subagent_run_id");
        let created = self.create_child(caller, &answer, &child).await;
        if let Err(error) = created {
            let _ = self
                .thread(
                    parent,
                    Method::Post,
                    &format!("/internal/threads/{parent}/subagents/{run}/fail"),
                    Some(&json!({ "message": error.message })),
                )
                .await;
            return Err(error);
        }
        let link = json!({
            "subagent_run_id": run,
            "child_thread_id": child,
            "child_task_id": text("child_task_id"),
            "agent_id": text("agent_id"),
            "status": "open",
        });
        self.task(caller, &link).await
    }

    async fn get_task(
        &mut self,
        caller: &Caller,
        task_id: &str,
    ) -> Result<Option<ChildTask>, BackendError> {
        match self.link(caller, task_id).await? {
            Some(link) => Ok(Some(self.task(caller, &link).await?)),
            None => Ok(None),
        }
    }

    async fn wait_task(
        &mut self,
        caller: &Caller,
        task: &ChildTask,
        timeout_ms: u64,
    ) -> Result<ChildTask, BackendError> {
        let deadline = now_ms() + timeout_ms;
        let mut current = task.clone();
        loop {
            if current.status.is_final() || current.status == fleet_mcp::TaskState::Paused {
                return Ok(current);
            }
            let now = now_ms();
            if now >= deadline {
                return Ok(current);
            }
            let pause = POLL_MS.min(deadline - now);
            worker::Delay::from(std::time::Duration::from_millis(pause)).await;
            if let Some(next) = self.get_task(caller, &task.task_id).await? {
                current = next;
            }
        }
    }

    async fn cancel_task(
        &mut self,
        caller: &Caller,
        task: &ChildTask,
    ) -> Result<ChildTask, BackendError> {
        let thread = &task.thread_id;
        self.thread(
            thread,
            Method::Post,
            &format!("/internal/threads/{thread}/tasks/{}/cancel", task.task_id),
            None,
        )
        .await?;
        Ok(self
            .get_task(caller, &task.task_id)
            .await?
            .unwrap_or_else(|| task.clone()))
    }

    async fn start_flow(
        &mut self,
        _caller: &Caller,
        request: FlowRequest,
    ) -> Result<ChildTask, BackendError> {
        Err(backend_error(
            "unsupported",
            format!("flows are not available yet; cannot start {}", request.flow),
        ))
    }

    /// The idea tools of a task about an idea (IDEA-003), and the one of a cloud task that shows an app
    /// (APP-003); a failure leaves the fleet's own.
    async fn more_tools(&mut self, caller: &Caller) -> Vec<Value> {
        let ask = json!({ "org_id": caller.org_id, "thread_id": caller.thread_id });
        match self.tools_beside(&ask).await {
            Ok(answer) => answer
                .and_then(|answer| answer["tools"].as_array().cloned())
                .unwrap_or_default(),
            Err(error) => {
                worker::console_error!("more tools of {}: {error}", caller.thread_id);
                Vec::new()
            }
        }
    }

    async fn call_more(
        &mut self,
        caller: &Caller,
        name: &str,
        arguments: &Value,
    ) -> Result<Option<Value>, BackendError> {
        let ask = json!({
            "org_id": caller.org_id,
            "thread_id": caller.thread_id,
            "agent": caller.agent_id,
            "name": name,
            "arguments": arguments,
        });
        self.tools_beside(&ask)
            .await
            .map_err(|error| backend_error("unavailable", error.to_string()))
    }
}

impl HubBackend {
    /// The tools other Workers have for a task, or a call of one.
    async fn tools_beside(&self, ask: &Value) -> worker::Result<Option<Value>> {
        match idea_tools(&self.env, ask).await? {
            Some(answer) => Ok(Some(answer)),
            None => app_tools(&self.env, ask).await,
        }
    }

    /// Maps the child thread to the caller's org and machine, then creates it in its DO.
    async fn create_child(
        &self,
        caller: &Caller,
        answer: &Value,
        child: &str,
    ) -> Result<(), BackendError> {
        let machine = answer
            .get("machine_id")
            .and_then(Value::as_str)
            .ok_or_else(|| backend_error("unavailable", "the caller's thread has no machine"))?;
        let mapped = queries::claim_thread_host(&self.db()?, child, &caller.org_id, machine)
            .await
            .map_err(|error| backend_error("unavailable", error.to_string()))?;
        if !mapped {
            return Err(backend_error(
                "conflict",
                format!("thread {child} is taken"),
            ));
        }
        self.thread(
            child,
            Method::Post,
            &format!("/internal/threads/{child}/create-child"),
            Some(&json!({
                "create": answer.get("create"),
                "parent": answer.get("parent"),
                "actor": {
                    "kind": "agent",
                    "id": caller.agent_id,
                    "name": format!("{} (delegated)", caller.agent_id),
                },
            })),
        )
        .await
        .map(drop)
    }
}
