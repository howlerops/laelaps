//! MCP over streamable HTTP, stateless with JSON replies: each `POST /mcp/fleet` carries
//! one JSON-RPC message and its bearer token. Requests get `200 application/json`,
//! notifications and responses `202`. No server-initiated stream, so `GET` is `405`.

use serde_json::{Value, json};

use crate::token::{self, TokenError};
use crate::tools::{self, Backend, BackendError, Caller, Limits};

/// Protocol versions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
/// The largest request body taken.
pub const MAX_BODY_BYTES: usize = 1 << 20;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// The parts of an HTTP request the server reads.
#[derive(Debug, Clone, Copy)]
pub struct HttpRequest<'a> {
    pub method: &'a str,
    pub authorization: Option<&'a str>,
    /// The `MCP-Protocol-Version` header.
    pub protocol_version: Option<&'a str>,
    pub accept: Option<&'a str>,
    pub content_type: Option<&'a str>,
    pub body: &'a [u8],
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl HttpReply {
    fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json".into())],
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// The body as JSON, for tests and logs.
    pub fn json_body(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

fn http_error(status: u16, message: &str) -> HttpReply {
    HttpReply::json(
        status,
        &json!({"jsonrpc": "2.0", "id": null, "error": {"code": INVALID_REQUEST, "message": message}}),
    )
}

fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

/// The fleet MCP server over a [`Backend`].
pub struct FleetServer<B: Backend> {
    backend: B,
    key: Vec<u8>,
    limits: Limits,
}

impl<B: Backend> FleetServer<B> {
    /// `key` is the hub's task-token key (at least 32 bytes).
    pub fn new(backend: B, key: impl Into<Vec<u8>>, limits: Limits) -> Self {
        Self {
            backend,
            key: key.into(),
            limits,
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// One HTTP request to the MCP endpoint.
    pub async fn handle_http(&mut self, request: HttpRequest<'_>, now_ms: u64) -> HttpReply {
        if request.method != "POST" {
            return HttpReply::new(405).header("allow", "POST");
        }
        let Some(token) = request.authorization.and_then(|h| {
            h.strip_prefix("Bearer ")
                .or_else(|| h.strip_prefix("bearer "))
        }) else {
            return http_error(401, "a task token is required")
                .header("www-authenticate", "Bearer realm=\"sm-fleet\"");
        };
        let caller: Caller = match token::verify(&self.key, token.trim(), now_ms) {
            Ok(claims) => claims.into(),
            Err(error) => {
                let message = match error {
                    TokenError::Expired => "the task token has expired",
                    _ => "the task token is not valid",
                };
                return http_error(401, message).header(
                    "www-authenticate",
                    "Bearer realm=\"sm-fleet\", error=\"invalid_token\"",
                );
            }
        };
        if let Some(version) = request.protocol_version
            && !PROTOCOL_VERSIONS.contains(&version)
        {
            return http_error(400, &format!("unsupported MCP-Protocol-Version {version}"));
        }
        if let Some(accept) = request.accept
            && !["application/json", "*/*", "application/*"]
                .iter()
                .any(|t| accept.contains(t))
        {
            return http_error(406, "this server replies with application/json");
        }
        if let Some(content_type) = request.content_type
            && !content_type.starts_with("application/json")
        {
            return http_error(415, "send application/json");
        }
        if request.body.len() > MAX_BODY_BYTES {
            return http_error(413, "the request body is too large");
        }
        let message: Value = match serde_json::from_slice(request.body) {
            Ok(message) => message,
            Err(error) => {
                return HttpReply::json(
                    400,
                    &rpc_error(Value::Null, PARSE_ERROR, format!("not JSON: {error}")),
                );
            }
        };
        match self.handle_message(&caller, message).await {
            Some(reply) => HttpReply::json(200, &reply),
            None => HttpReply::new(202),
        }
    }

    /// One JSON-RPC message from `caller`; `None` for a notification or a response.
    pub async fn handle_message(&mut self, caller: &Caller, message: Value) -> Option<Value> {
        let Value::Object(message) = message else {
            // Batches were removed from MCP in 2025-06-18.
            return Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                "send one JSON-RPC object",
            ));
        };
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(rpc_error(
                message.get("id").cloned().unwrap_or(Value::Null),
                INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response to something we never sent; nothing to do.
            return None;
        };
        let Some(id) = message.get("id").cloned() else {
            // Notifications (`notifications/initialized`, `notifications/cancelled`, …).
            return None;
        };
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                "id must be a string or an integer",
            ));
        }
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let mut all = tools::offered(self.backend.offers_context());
                if let Some(all) = all.as_array_mut() {
                    all.extend(self.backend.more_tools(caller).await);
                }
                Ok(json!({ "tools": all }))
            }
            "tools/call" => self.tools_call(caller, &params).await,
            other => Err((METHOD_NOT_FOUND, format!("no method {other}"))),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => rpc_error(id, code, message),
        })
    }

    async fn tools_call(
        &mut self,
        caller: &Caller,
        params: &Value,
    ) -> Result<Value, (i64, String)> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "params.name is required".into()));
        };
        let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
        let own = tools::offered(self.backend.offers_context())
            .as_array()
            .is_some_and(|all| all.iter().any(|t| t["name"] == name));
        if !own {
            return match self.call_more(caller, name, &arguments).await {
                Ok(Some(result)) => Ok(result),
                Ok(None) => Err((INVALID_PARAMS, format!("no tool named {name}"))),
                Err(error) => Ok(tool_error(&error.code, &error.message)),
            };
        }
        Ok(
            match tools::call(&mut self.backend, self.limits, caller, name, &arguments).await {
                Ok(value) => json!({
                    "content": [{"type": "text", "text": tools::summary(&value)}],
                    "structuredContent": value,
                    "isError": false,
                }),
                Err(error) => tool_error(&error.code, &error.message),
            },
        )
    }

    async fn call_more(
        &mut self,
        caller: &Caller,
        name: &str,
        arguments: &Value,
    ) -> Result<Option<Value>, BackendError> {
        let caller = self.backend.resolve_caller(caller.clone()).await?;
        self.backend.call_more(&caller, name, arguments).await
    }
}

fn tool_error(code: &str, message: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("{code}: {message}")}],
        "structuredContent": {"error": {"code": code, "message": message}},
        "isError": true,
    })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "sm-fleet", "title": "Laelaps fleet", "version": env!("CARGO_PKG_VERSION")},
        "instructions": "Hand work to other fleet agents: list_agents, then delegate. Children count against this task's depth and budget; await_task and cancel_task work on the tasks this task started.",
    })
}
