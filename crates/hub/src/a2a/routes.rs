//! The A2A routes (wasm32 only); the logic is in `mod.rs`. They run in the A2A Worker
//! (crates/a2a-worker, M2-004a), which the hub forwards to (`forward.rs`).

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use protocol::a2a::rpc::VERSION_HEADER;
use protocol::tunnel::Actor;
use protocol::turn_event::Envelope;
use serde_json::Value;
use worker::wasm_bindgen::JsValue;
use worker::{Env, Headers, Method, RequestInit};

use a2a_edge::client::registry::UrlPolicy;

use super::forward::DEV_FIXTURES_HEADER;
use super::push_in;
use super::registry;
use super::registry_net::WorkerNet;
use super::stream;
use super::{AgentBackend, TaskLog, Threads, agent_for, authenticate_key, gate, handle};
use crate::auth::dev_fixtures_enabled;
use crate::auth::github_routes::hub_origin;
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::db::d1::D1;
use crate::machines::internal::THREAD_BINDING;
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;
const ACTOR_HEADER: &str = "x-sm-actor";

/// The A2A admin and agent routes; merged into the Worker router by `worker.rs`.
pub fn a2a_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/a2a/keys", get(run).post(run))
        .route("/v1/a2a/keys/{id}", delete(run))
        .route("/v1/a2a/agents", get(run))
        .route("/v1/a2a/agents/{name}", put(run).delete(run))
        .route("/a2a/agents/{id}/.well-known/agent-card.json", get(run))
        .route("/a2a/agents/{id}", post(run))
        // Flows as A2A agents (M5C-012, `flows.rs`).
        .route("/v1/a2a/flows", get(run))
        .route("/v1/a2a/flows/{name}", put(run).delete(run))
        .route("/a2a/flows/{id}/.well-known/agent-card.json", get(run))
        .route("/a2a/flows/{id}", post(run))
        // Saved output schemas of flow agent steps (M5C-003b, `flow_steps.rs`).
        .route("/v1/a2a/schemas", get(run))
        .route("/v1/a2a/schemas/{name}", put(run).delete(run))
        // The Flow DOs' agent steps (M5C-003b): only their service binding reaches this
        // Worker's /internal routes (the hub forwards none).
        .route("/internal/flow-agents/{action}", post(flow_agents))
        // Push webhooks from outside agents (M2-006, `push_in.rs`).
        .route("/a2a/push/{id}", post(run))
        // The registry of agents (M2-004, `registry.rs`).
        .route("/v1/agents", get(run).post(run))
        .route("/v1/agents/{id}", delete(run))
        .route("/v1/agents/{id}/refresh", post(run))
        .route("/v1/agents/{id}/messages", post(run))
}

/// The Flow DOs (crates/flows-worker), through their stubs (M5C-012).
pub(crate) struct FlowDo<'a>(pub(crate) &'a Env);

/// The Flow DO a flow file is checked on: `check` touches no storage.
const CHECK_RUN: &str = "fr_check";

fn flow_answer(status: u16, text: String) -> Result<String, ApiError> {
    match status {
        200..=299 => Ok(text),
        _ => Err(answer_error(status, &text)),
    }
}

impl FlowDo<'_> {
    async fn call(
        &self,
        run_id: &str,
        method: Method,
        rest: &str,
        body: Option<&Value>,
    ) -> Result<(u16, String), ApiError> {
        crate::machines::internal::call(
            self.0,
            crate::flows::FLOW_BINDING,
            run_id,
            method,
            &format!("/internal/flows/{run_id}{rest}"),
            body,
        )
        .await
        .map_err(|error| ApiError::internal(format!("flow run: {error}")))
    }
}

impl super::flows::FlowHost for FlowDo<'_> {
    async fn check(&self, flow: &str) -> Result<Value, ApiError> {
        let body = serde_json::json!({ "flow": flow });
        let (status, text) = self
            .call(CHECK_RUN, Method::Post, "/check", Some(&body))
            .await?;
        let text = flow_answer(status, text)?;
        serde_json::from_str(&text)
            .map_err(|error| ApiError::internal(format!("flow check: {error}")))
    }

    async fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &serde_json::Map<String, Value>,
    ) -> Result<(), ApiError> {
        let body = serde_json::json!({ "flow": flow, "inputs": inputs, "org_id": org_id });
        let (status, text) = self
            .call(run_id, Method::Post, "/start", Some(&body))
            .await?;
        match status {
            // 409: it has started already (a retried message).
            409 => Ok(()),
            _ => flow_answer(status, text).map(|_| ()),
        }
    }

    async fn state(&self, run_id: &str) -> Result<Option<Value>, ApiError> {
        let (status, text) = self.call(run_id, Method::Get, "", None).await?;
        if status == 404 {
            return Ok(None);
        }
        let text = flow_answer(status, text)?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| ApiError::internal(format!("flow state: {error}")))
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ApiError> {
        let (status, text) = self.call(run_id, Method::Post, "/cancel", None).await?;
        match status {
            // 409: it has ended.
            409 => Ok(()),
            _ => flow_answer(status, text).map(|_| ()),
        }
    }
}

/// The Thread DOs, through their stubs (the push notification consumer reads tasks with it too).
pub(crate) struct ThreadDo<'a>(pub(crate) &'a Env);

impl ThreadDo<'_> {
    async fn send(
        &self,
        thread_id: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
        actor: Option<&Actor>,
        idempotency_key: Option<&str>,
    ) -> Result<(u16, String), ApiError> {
        let internal = |error: worker::Error| ApiError::internal(format!("thread: {error}"));
        let namespace = self.0.durable_object(THREAD_BINDING).map_err(internal)?;
        let stub = namespace
            .id_from_name(thread_id)
            .and_then(|id| id.get_stub())
            .map_err(internal)?;
        let headers = Headers::new();
        if let Some(actor) = actor {
            let actor = serde_json::to_string(actor)
                .map_err(|error| ApiError::internal(error.to_string()))?;
            headers.set(ACTOR_HEADER, &actor).map_err(internal)?;
        }
        if let Some(key) = idempotency_key {
            headers.set("Idempotency-Key", key).map_err(internal)?;
        }
        let mut init = RequestInit::new();
        init.with_method(method);
        if let Some(body) = body {
            headers
                .set("content-type", "application/json")
                .map_err(internal)?;
            init.with_body(Some(JsValue::from_str(&body.to_string())));
        }
        init.with_headers(headers);
        let request = worker::Request::new_with_init(&format!("https://do.internal{path}"), &init)
            .map_err(internal)?;
        let mut response = stub.fetch_with_request(request).await.map_err(internal)?;
        let status = response.status_code();
        let text = response.text().await.map_err(internal)?;
        Ok((status, text))
    }
}

/// The DO's error as ours: its status, code and message.
fn answer_error(status: u16, text: &str) -> ApiError {
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .map_or_else(|| format!("thread: status {status}"), str::to_owned);
    let code = match status {
        404 => "not_found",
        409 => "conflict",
        400..=499 => "invalid_request",
        _ => "internal",
    };
    ApiError::new(status, code, message)
}

impl ThreadDo<'_> {
    /// A POST to the thread's DO that answers 2xx or the DO's error.
    async fn post(
        &self,
        thread_id: &str,
        path: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        let (status, text) = self
            .send(
                thread_id,
                Method::Post,
                path,
                Some(body),
                Some(actor),
                Some(idempotency_key),
            )
            .await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(answer_error(status, &text))
        }
    }
}

impl Threads for ThreadDo<'_> {
    async fn create(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        let path = format!("/internal/threads/{thread_id}/create");
        self.post(thread_id, &path, body, actor, idempotency_key)
            .await
    }

    async fn prompt(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        let path = format!("/v1/threads/{thread_id}/prompts");
        self.post(thread_id, &path, body, actor, idempotency_key)
            .await
    }

    async fn task_events(&self, thread_id: &str, task_id: &str) -> Result<TaskLog, ApiError> {
        let (status, text) = self
            .send(
                thread_id,
                Method::Get,
                &format!("/internal/threads/{thread_id}/tasks/{task_id}/events"),
                None,
                None,
                None,
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(answer_error(status, &text));
        }
        #[derive(serde::Deserialize)]
        struct Events {
            events: Vec<Envelope>,
            #[serde(default)]
            dropped: bool,
        }
        serde_json::from_str::<Events>(&text)
            .map(|answer| TaskLog {
                events: answer.events,
                dropped: answer.dropped,
            })
            .map_err(|error| ApiError::internal(format!("thread events: {error}")))
    }

    async fn spend(&self, thread_id: &str) -> Result<f64, ApiError> {
        let (status, text) = self
            .send(
                thread_id,
                Method::Get,
                &format!("/internal/threads/{thread_id}/spend"),
                None,
                None,
                None,
            )
            .await?;
        if status == 404 {
            return Ok(0.0);
        }
        if !(200..300).contains(&status) {
            return Err(answer_error(status, &text));
        }
        let answer: Value = serde_json::from_str(&text)
            .map_err(|error| ApiError::internal(format!("thread spend: {error}")))?;
        Ok(answer["usd"].as_f64().unwrap_or(0.0))
    }

    async fn cancel(
        &self,
        thread_id: &str,
        task_id: &str,
        actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        let path = format!("/v1/threads/{thread_id}/cancel");
        let body = serde_json::json!({ "task_id": task_id });
        self.post(thread_id, &path, &body, actor, idempotency_key)
            .await
    }
}

fn now_ms() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

fn db(env: &Env) -> Result<worker::D1Database, ApiError> {
    env.d1("DB")
        .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))
}

fn authorization(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
}

/// One handler for every A2A route: it reads the body once and picks the route from the
/// method and path (one handler keeps the Worker bundle small).
#[worker::send]
async fn run(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let (parts, body) = req.into_parts();
    let result = async {
        let push_config = push_in::push_target(&method, &path);
        let limit = if push_config.is_some() {
            push_in::MAX_PUSH_BYTES
        } else {
            MAX_BODY_BYTES
        };
        let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| {
            ApiError::new(
                413,
                "too_large",
                format!("the request is over {limit} bytes"),
            )
        })?;
        let database = db(&env)?;
        let db = D1::new(&database);
        let headers = &parts.headers;
        let origin = hub_origin(&env, headers);
        let now = now_ms();
        // The hub forwards every A2A request and says whether its dev fixtures are on
        // (`forward.rs`); this Worker has no public URL of its own.
        let dev = dev_fixtures_enabled(
            headers
                .get(DEV_FIXTURES_HEADER)
                .and_then(|value| value.to_str().ok()),
        );
        if let Some(config_id) = push_config {
            // An outside agent's push: checked here, read into its task by the Queue consumer.
            let token = headers
                .get(a2a_edge::client::push::TOKEN_HEADER)
                .and_then(|value| value.to_str().ok());
            let accepted = push_in::accept(&db, config_id, token, &bytes).await?;
            if !crate::ratelimit::check(
                &env,
                crate::ratelimit::Limiter::A2aPush,
                format!("agent:{}", accepted.agent_id),
            )
            .await
            {
                return Ok(rate_limited());
            }
            env.queue(push_in::QUEUE_BINDING)
                .map_err(|error| ApiError::internal(format!("queue binding: {error}")))?
                .send(&accepted.queued)
                .await
                .map_err(|error| ApiError::new(503, "unavailable", format!("queue: {error}")))?;
            return Ok(json(202, push_in::accepted_body()));
        }
        if let Some(rest) = path.strip_prefix("/a2a/flows/") {
            // A published flow (M5C-012): its card or one JSON-RPC request.
            let (id, card) = match rest.strip_suffix("/.well-known/agent-card.json") {
                Some(id) => (id, true),
                None => (rest, false),
            };
            let key = authenticate_key(&db, authorization(headers), now).await?;
            let flow = super::flows::flow_for(&db, &key, id).await?;
            if card {
                return Ok(json(200, flow.card(&origin)));
            }
            let version = headers
                .get(VERSION_HEADER)
                .and_then(|value| value.to_str().ok());
            let host = FlowDo(&env);
            let mut backend = super::flows::FlowBackend {
                db: &db,
                host: &host,
                key: &key,
                flow: &flow,
                now_ms: now,
            };
            let extensions = a2a_edge::server::ext::requested(
                headers
                    .get(a2a_edge::server::ext::EXTENSIONS_HEADER)
                    .and_then(|value| value.to_str().ok()),
            );
            if let Some(call) = a2a_edge::server::stream::streaming_call(version, &bytes) {
                let (id, call) = match call {
                    Ok(call) => call,
                    Err(body) => return Ok(json(200, body)),
                };
                let target: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                    Box::pin(backend.stream_target(id.clone(), call));
                return Ok(match target.await {
                    Ok(stream) => {
                        match stream::open_flow(&env, stream.with_extensions(extensions)).await {
                            Ok(response) => response,
                            Err(error) => json(200, rpc_error_body(id, error)),
                        }
                    }
                    Err(error) => json(200, a2a_edge::server::rpc::error_body(id, error)),
                });
            }
            let answer: std::pin::Pin<Box<dyn std::future::Future<Output = Value> + '_>> =
                Box::pin(a2a_edge::server::rpc::handle(&mut backend, version, &bytes));
            let mut answer = answer.await;
            if !extensions {
                a2a_edge::server::ext::answer(&mut answer);
            }
            return Ok(json(200, answer));
        }
        if let Some(rest) = path.strip_prefix("/a2a/agents/") {
            // A client with an A2A key: the card or one JSON-RPC request.
            let (id, card) = match rest.strip_suffix("/.well-known/agent-card.json") {
                Some(id) => (id, true),
                None => (rest, false),
            };
            let key = authenticate_key(&db, authorization(headers), now).await?;
            let agent = agent_for(&db, &key, id).await?;
            if card {
                return Ok(json(200, agent.card(&origin)));
            }
            let version = headers
                .get(VERSION_HEADER)
                .and_then(|value| value.to_str().ok());
            let threads = ThreadDo(&env);
            let mut backend = AgentBackend {
                db: &db,
                threads: &threads,
                key: &key,
                agent: &agent,
                now_ms: now,
                // Loopback webhooks only in dev runs (M1A-008).
                urls: &UrlPolicy {
                    allow_loopback: dev,
                    relayed: None,
                },
            };
            // Our extension's parts only for a client that names it (M1A-005c).
            let extensions = a2a_edge::server::ext::requested(
                headers
                    .get(a2a_edge::server::ext::EXTENSIONS_HEADER)
                    .and_then(|value| value.to_str().ok()),
            );
            if let Some(call) = a2a_edge::server::stream::streaming_call(version, &bytes) {
                // SendStreamingMessage, SubscribeToTask (M1A-005b): an SSE answer.
                let (id, call) = match call {
                    Ok(call) => call,
                    Err(body) => return Ok(json(200, body)),
                };
                let target: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                    Box::pin(backend.stream_target(id.clone(), call));
                return Ok(match target.await {
                    Ok((thread_id, stream)) => {
                        match stream::open(&env, &thread_id, stream.with_extensions(extensions))
                            .await
                        {
                            Ok(response) => response,
                            Err(error) => json(200, rpc_error_body(id, error)),
                        }
                    }
                    Err(error) => json(200, a2a_edge::server::rpc::error_body(id, error)),
                });
            }
            // Boxed, so its state machine is not inlined into this one (bundle size).
            let answer: std::pin::Pin<Box<dyn std::future::Future<Output = Value> + '_>> =
                Box::pin(a2a_edge::server::rpc::handle(&mut backend, version, &bytes));
            let mut answer = answer.await;
            if !extensions {
                a2a_edge::server::ext::answer(&mut answer);
            }
            return Ok(json(200, answer));
        }
        // An admin route with a session.
        let body: Value = parse_body(&bytes)?;
        let (caller, policy) = gate(&db, authorization(headers), dev, &method, &path).await?;
        let incoming = headers
            .get(REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok());
        let request_id = request_id(incoming, worker::Date::now().as_millis());
        // Loopback agents only in dev runs (the live tests' mock agents).
        let urls = UrlPolicy {
            allow_loopback: dev,
            relayed: None,
        };
        if let Some(agent_id) = super::ingest::messages_target(&method, &path) {
            // Asking an outside agent into a thread (M2-005).
            let answer: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                Box::pin(super::ingest::run(
                    &env,
                    &db,
                    &urls,
                    &origin,
                    &caller,
                    agent_id,
                    &body,
                    now,
                    &request_id,
                ));
            return answer.await.map(|(status, body)| json(status, body));
        }
        if super::flows::is_flows_path(&path) {
            let host = FlowDo(&env);
            let answer: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                Box::pin(super::flows::handle(
                    &db,
                    &host,
                    &caller,
                    &policy,
                    &method,
                    &body,
                    &origin,
                    now,
                    &request_id,
                ));
            return answer.await.map(|(status, body)| json(status, body));
        }
        if registry::is_registry_path(&path) {
            let relay = crate::agents::relay_net::WorkerRelay(&env);
            let answer: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                Box::pin(registry::handle(
                    &db,
                    &WorkerNet,
                    &relay,
                    &urls,
                    &caller,
                    &policy,
                    &method,
                    &path,
                    &body,
                    now,
                    &request_id,
                ));
            return answer.await.map(|(status, body)| json(status, body));
        }
        let admin: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> = Box::pin(handle(
            &db,
            &caller,
            &policy,
            &method,
            &path,
            &body,
            &origin,
            now,
            &request_id,
        ));
        admin.await.map(|(status, body)| json(status, body))
    }
    .await;
    match result {
        Ok(response) => response,
        Err(error) => error_response(&error),
    }
}

/// `429 rate_limited` with `Retry-After` (client-api.md §4).
fn rate_limited() -> Response {
    let mut response = error_response(&ApiError::new(
        429,
        "rate_limited",
        "too many pushes from this agent; retry later",
    ));
    if let Ok(value) =
        axum::http::HeaderValue::from_str(&crate::ratelimit::RETRY_AFTER_SECONDS.to_string())
    {
        response.headers_mut().insert("retry-after", value);
    }
    response
}

fn json(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        Json(body),
    )
        .into_response()
}

/// A stream that could not open, as a JSON-RPC internal error.
fn rpc_error_body(id: protocol::a2a::rpc::Id, error: ApiError) -> Value {
    let error =
        protocol::a2a::rpc::RpcError::new(protocol::a2a::rpc::codes::INTERNAL_ERROR, error.message);
    a2a_edge::server::rpc::error_body(id, error)
}

/// The Flow DOs' agent steps (M5C-003b, `flow_steps.rs`): `POST /internal/flow-agents/{action}`.
/// Only the Flow Worker's service binding reaches it; a run the hub's dev route started says so
/// (`x-sm-dev-fixtures`), and only then may its outside agents be on loopback.
#[worker::send]
async fn flow_agents(State(env): State<AppState>, req: Request) -> Response {
    let action = req
        .uri()
        .path()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let (parts, body) = req.into_parts();
    let result = async {
        let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
            .await
            .map_err(|_| ApiError::new(413, "too_large", "the request is too large"))?;
        let body: Value = parse_body(&bytes)?;
        let database = db(&env)?;
        let db = D1::new(&database);
        let dev = dev_fixtures_enabled(
            parts
                .headers
                .get(DEV_FIXTURES_HEADER)
                .and_then(|value| value.to_str().ok()),
        );
        let answer: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
            Box::pin(flow_agent(&env, &db, &parts.headers, &action, &body, dev));
        answer.await
    }
    .await;
    match result {
        Ok(body) => json(200, body),
        Err(error) => error_response(&error),
    }
}

async fn flow_agent(
    env: &Env,
    db: &D1<'_>,
    headers: &HeaderMap,
    action: &str,
    body: &Value,
    dev: bool,
) -> Result<Value, ApiError> {
    use super::flow_steps::{self, ChildRequest, StartRequest};
    let field = |name: &str| {
        body.get(name)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| ApiError::invalid_request(format!("{name} is required")))
    };
    let threads = ThreadDo(env);
    let parse = |what: &str| -> Result<ChildRequest, ApiError> {
        serde_json::from_value(body.clone())
            .map_err(|error| ApiError::invalid_request(format!("{what}: {error}")))
    };
    match action {
        "candidates" => {
            let list = flow_steps::candidates(db, field("org_id")?).await?;
            Ok(serde_json::json!({ "candidates": list }))
        }
        "schema" => match flow_steps::saved_schema(db, field("org_id")?, field("name")?).await? {
            Some(schema) => Ok(serde_json::json!({ "schema": schema })),
            None => Err(ApiError::not_found("no saved schema of that name")),
        },
        "start" => {
            let request: StartRequest = serde_json::from_value(body.clone())
                .map_err(|error| ApiError::invalid_request(format!("start: {error}")))?;
            let child = flow_steps::start(db, &threads, &request).await?;
            Ok(serde_json::json!({ "child": child }))
        }
        "run" => {
            let request = parse("run")?;
            flow_steps::check_child(db, &request.org_id, &request.child).await?;
            let child = &request.child;
            let ask = super::ingest::Ask {
                thread_id: child.thread_id.clone(),
                message_id: child.message_id.clone(),
                text: child.prompt.clone().unwrap_or_default(),
            };
            if ask.text.trim().is_empty() {
                return Err(ApiError::invalid_request("child.prompt is the ask"));
            }
            let outside =
                super::ingest::prepare_for(db, &request.org_id, &child.agent_id, &ask).await?;
            let author = protocol::tunnel::Actor {
                kind: protocol::tunnel::ActorKind::System,
                id: "flow".to_owned(),
                name: Some("flow run".to_owned()),
                device_id: None,
            };
            let asker = super::ingest::Asker {
                org_id: &request.org_id,
                author,
                audit: None,
            };
            let urls = UrlPolicy {
                allow_loopback: dev,
                relayed: None,
            };
            let origin = hub_origin(env, headers);
            let asked: std::pin::Pin<Box<dyn std::future::Future<Output = _> + '_>> =
                Box::pin(super::ingest::ask_outside(
                    env,
                    db,
                    &urls,
                    &origin,
                    &asker,
                    &outside,
                    &ask,
                    &child.task_id,
                    now_ms(),
                ));
            asked.await?;
            let log = threads
                .task_events(&child.thread_id, &child.task_id)
                .await?;
            Ok(flow_steps::status(&log))
        }
        "status" => {
            let request = parse("status")?;
            flow_steps::check_child(db, &request.org_id, &request.child).await?;
            let child = &request.child;
            let log = threads
                .task_events(&child.thread_id, &child.task_id)
                .await?;
            Ok(flow_steps::status(&log))
        }
        "spend" => {
            let request: flow_steps::SpendRequest = serde_json::from_value(body.clone())
                .map_err(|error| ApiError::invalid_request(format!("spend: {error}")))?;
            flow_steps::spend(db, &threads, &request).await
        }
        "cancel" => {
            let request = parse("cancel")?;
            flow_steps::check_child(db, &request.org_id, &request.child).await?;
            let child = &request.child;
            if child.kind == "local" {
                let actor = protocol::tunnel::Actor {
                    kind: protocol::tunnel::ActorKind::System,
                    id: "flow".to_owned(),
                    name: Some("flow run".to_owned()),
                    device_id: None,
                };
                let key = format!("flow.cancel.{}", child.task_id);
                threads
                    .cancel(&child.thread_id, &child.task_id, &actor, &key)
                    .await?;
            }
            Ok(serde_json::json!({}))
        }
        _ => Err(ApiError::not_found(format!(
            "no flow-agents action {action}"
        ))),
    }
}
