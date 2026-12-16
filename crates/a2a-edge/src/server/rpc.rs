//! The JSON-RPC side of the server: one request body in, one response body out.
//!
//! [`handle`] checks the `A2A-Version` header (missing or anything but `1.0` is
//! `VersionNotSupportedError`), parses the envelope, and hands the typed params of a served method to a
//! [`Backend`]. Standard JSON-RPC errors (`-32700` parse, `-32600` request, `-32601` method,
//! `-32602` params) come from here; A2A errors come from the backend. Methods a server does not
//! offer answer `UnsupportedOperationError` (push configs on a backend without them:
//! `PushNotificationNotSupported`; the extended card: `ExtendedAgentCardNotConfigured`). Every answer is HTTP 200, as JSON-RPC
//! over HTTP expects.

use std::future::Future;

use protocol::a2a::rpc::{A2aError, Id, Method, RpcError, VERSION_HEADER, codes};
use protocol::a2a::{
    GetTaskRequest, ListPushConfigsRequest, ListPushConfigsResponse, ListTasksRequest,
    ListTasksResponse, PROTOCOL_VERSION, PushConfigRequest, SendMessageResponse, Task,
    TaskIdRequest, TaskPushNotificationConfig,
};
use serde_json::Value;

/// The fields of a `SendMessage` request a server reads. The full `SendMessageRequest` also
/// carries push-notification configs, their authentication, metadata and typed parts; decoding
/// all of that put about 16 KB of serde code into the hub Worker for fields no served method
/// reads, so [`SendParams::from_params`] reads these fields by hand and a server checks the
/// message's parts itself ([`part_text`]). Unknown fields are ignored, as with the full type.
#[derive(Debug, Clone, PartialEq)]
pub struct SendParams {
    pub message_id: String,
    /// The wire string, e.g. `ROLE_USER`.
    pub role: String,
    pub context_id: Option<String>,
    pub task_id: Option<String>,
    /// The message's parts, as JSON.
    pub parts: Vec<Value>,
    /// `configuration.historyLength`.
    pub history_length: Option<i32>,
    /// `configuration.taskPushNotificationConfig`, as JSON (M1A-008).
    pub push: Option<Value>,
}

impl SendParams {
    /// The `SendMessage` params, or `-32602` naming the field that is missing or of the wrong
    /// type.
    pub fn from_params(params: &Value) -> Result<Self, RpcError> {
        let invalid = |what: &str| {
            RpcError::new(
                codes::INVALID_PARAMS,
                format!("invalid params for SendMessage: {what}"),
            )
        };
        let message = params
            .get("message")
            .filter(|m| m.is_object())
            .ok_or_else(|| invalid("message is an object"))?;
        let string = |key: &str| -> Result<String, RpcError> {
            message
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| invalid(&format!("message.{key} is a string")))
        };
        let optional = |key: &str| -> Result<Option<String>, RpcError> {
            match message.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(text)) => Ok(Some(text.clone())),
                Some(_) => Err(invalid(&format!("message.{key} is a string"))),
            }
        };
        let parts = message
            .get("parts")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| invalid("message.parts is a list"))?;
        let history_length = match params.pointer("/configuration/historyLength") {
            None | Some(Value::Null) => None,
            Some(n) => Some(
                n.as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or_else(|| invalid("configuration.historyLength is an integer"))?,
            ),
        };
        Ok(Self {
            message_id: string("messageId")?,
            role: string("role")?,
            context_id: optional("contextId")?,
            task_id: optional("taskId")?,
            parts,
            history_length,
            push: params
                .pointer("/configuration/taskPushNotificationConfig")
                .filter(|value| !value.is_null())
                .cloned(),
        })
    }
}

/// The text of one part, `Ok(None)` for a file or data part, `Err` for a part that is not
/// exactly one of `text`, `raw`, `url` or `data` (as protocol's `Part` decodes them).
pub fn part_text(part: &Value) -> Result<Option<&str>, RpcError> {
    let invalid = || {
        RpcError::new(
            codes::INVALID_PARAMS,
            "a part is an object with exactly one of text, raw, url or data",
        )
    };
    let object = part.as_object().ok_or_else(invalid)?;
    let kinds = ["text", "raw", "url", "data"]
        .iter()
        .filter(|kind| object.contains_key(**kind))
        .count();
    if kinds != 1 {
        return Err(invalid());
    }
    match object.get("text") {
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(invalid()),
        None => Ok(None),
    }
}

/// What a server's methods do. Methods a server does not offer answer
/// `UnsupportedOperationError` from [`handle`].
pub trait Backend {
    fn send_message(
        &mut self,
        request: SendParams,
    ) -> impl Future<Output = Result<SendMessageResponse, RpcError>>;
    fn get_task(&mut self, request: GetTaskRequest)
    -> impl Future<Output = Result<Task, RpcError>>;
    /// `ListTasks` (M1A-005c; [`super::list`]).
    fn list_tasks(
        &mut self,
        request: ListTasksRequest,
    ) -> impl Future<Output = Result<ListTasksResponse, RpcError>>;
    /// `CancelTask` (M1A-005c; [`super::cancel`]).
    fn cancel_task(
        &mut self,
        request: TaskIdRequest,
    ) -> impl Future<Output = Result<Task, RpcError>>;
    /// `CreateTaskPushNotificationConfig` (M1A-008; [`super::push`]). Unsupported unless the
    /// backend sends push notifications.
    fn create_push_config(
        &mut self,
        request: TaskPushNotificationConfig,
    ) -> impl Future<Output = Result<TaskPushNotificationConfig, RpcError>> {
        let _ = request;
        async { Err(no_push()) }
    }
    /// `GetTaskPushNotificationConfig`.
    fn get_push_config(
        &mut self,
        request: PushConfigRequest,
    ) -> impl Future<Output = Result<TaskPushNotificationConfig, RpcError>> {
        let _ = request;
        async { Err(no_push()) }
    }
    /// `ListTaskPushNotificationConfigs`.
    fn list_push_configs(
        &mut self,
        request: ListPushConfigsRequest,
    ) -> impl Future<Output = Result<ListPushConfigsResponse, RpcError>> {
        let _ = request;
        async { Err(no_push()) }
    }
    /// `DeleteTaskPushNotificationConfig`.
    fn delete_push_config(
        &mut self,
        request: PushConfigRequest,
    ) -> impl Future<Output = Result<(), RpcError>> {
        let _ = request;
        async { Err(no_push()) }
    }
}

fn no_push() -> RpcError {
    RpcError::a2a(
        A2aError::PushNotificationNotSupported,
        "this agent does not send push notifications",
    )
}

/// `Err` unless the `A2A-Version` header is `1.0` (surrounding spaces ignored).
pub fn check_version(header: Option<&str>) -> Result<(), RpcError> {
    match header.map(str::trim) {
        Some(PROTOCOL_VERSION) => Ok(()),
        Some(other) => Err(RpcError::a2a(
            A2aError::VersionNotSupported,
            format!(
                "A2A version {other:?} is not supported; this server speaks {PROTOCOL_VERSION}"
            ),
        )),
        None => Err(RpcError::a2a(
            A2aError::VersionNotSupported,
            format!(
                "the {VERSION_HEADER} header is required; this server speaks {PROTOCOL_VERSION}"
            ),
        )),
    }
}

/// The request id of a body, when it has a usable one (for error answers).
fn id_of(value: &Value) -> Id {
    match value.get("id") {
        Some(Value::String(s)) => Id::Str(s.clone()),
        Some(Value::Number(n)) => n.as_i64().map_or(Id::Null, Id::Num),
        _ => Id::Null,
    }
}

/// A request's envelope: its id, its method and its params (still JSON). Only the params of
/// the methods a server serves are parsed further, so the types of the rest stay out of the
/// Worker bundle.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    pub id: Id,
    pub method: Method,
    pub params: Value,
}

/// A parsed envelope, or the error answer to send instead.
pub fn parse(body: &[u8]) -> Result<Envelope, Box<(Id, RpcError)>> {
    parse_inner(body).map_err(Box::new)
}

// Boxed by `parse` straight away.
#[allow(clippy::result_large_err)]
fn parse_inner(body: &[u8]) -> Result<Envelope, (Id, RpcError)> {
    let value: Value = serde_json::from_slice(body).map_err(|error| {
        (
            Id::Null,
            RpcError::new(codes::PARSE_ERROR, format!("the body is not JSON: {error}")),
        )
    })?;
    let id = id_of(&value);
    let Value::Object(mut object) = value else {
        return Err((
            Id::Null,
            RpcError::new(
                codes::INVALID_REQUEST,
                "a request is a JSON object (no batches)",
            ),
        ));
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err((
            id,
            RpcError::new(codes::INVALID_REQUEST, "jsonrpc must be \"2.0\""),
        ));
    }
    if !matches!(
        object.get("id"),
        Some(Value::String(_) | Value::Number(_) | Value::Null)
    ) {
        return Err((
            id,
            RpcError::new(
                codes::INVALID_REQUEST,
                "id must be a string, a number or null",
            ),
        ));
    }
    let Some(name) = object.get("method").and_then(Value::as_str) else {
        return Err((
            id,
            RpcError::new(codes::INVALID_REQUEST, "method is required"),
        ));
    };
    let Some(method) = Method::ALL.iter().copied().find(|m| m.as_str() == name) else {
        return Err((
            id,
            RpcError::new(codes::METHOD_NOT_FOUND, format!("no method {name:?}")),
        ));
    };
    let params = object
        .remove("params")
        .unwrap_or_else(|| Value::Object(Default::default()));
    if !params.is_object() {
        return Err((
            id,
            RpcError::new(
                codes::INVALID_PARAMS,
                format!("params of {} must be an object", method.as_str()),
            ),
        ));
    }
    Ok(Envelope { id, method, params })
}

fn params<T: serde::de::DeserializeOwned>(method: Method, params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|error| {
        RpcError::new(
            codes::INVALID_PARAMS,
            format!("invalid params for {}: {error}", method.as_str()),
        )
    })
}

/// The response body for one request.
pub async fn handle(backend: &mut impl Backend, version: Option<&str>, body: &[u8]) -> Value {
    let request = match parse(body) {
        Ok(request) => request,
        Err(refused) => {
            let (id, error) = *refused;
            return error_body(id, error);
        }
    };
    let Envelope {
        id,
        method,
        params: raw,
    } = request;
    if let Err(error) = check_version(version) {
        return error_body(id, error);
    }
    let unsupported = |kind: A2aError, why: &str| {
        RpcError::a2a(kind, format!("{} is not served: {why}", method.as_str()))
    };
    let answer = match method {
        Method::SendMessage => match SendParams::from_params(&raw) {
            Ok(request) => backend
                .send_message(request)
                .await
                .map(|result| to_value(&result)),
            Err(error) => Err(error),
        },
        Method::GetTask => match params(method, raw) {
            Ok(request) => backend.get_task(request).await.map(|task| to_value(&task)),
            Err(error) => Err(error),
        },
        Method::SendStreamingMessage | Method::SubscribeToTask => Err(unsupported(
            A2aError::UnsupportedOperation,
            "this agent does not stream yet",
        )),
        Method::ListTasks => match params(method, raw) {
            Ok(request) => backend
                .list_tasks(request)
                .await
                .map(|answer| to_value(&answer)),
            Err(error) => Err(error),
        },
        Method::CancelTask => match params(method, raw) {
            Ok(request) => backend
                .cancel_task(request)
                .await
                .map(|task| to_value(&task)),
            Err(error) => Err(error),
        },
        Method::CreateTaskPushNotificationConfig => match params(method, raw) {
            Ok(request) => backend
                .create_push_config(request)
                .await
                .map(|config| to_value(&config)),
            Err(error) => Err(error),
        },
        Method::GetTaskPushNotificationConfig => match params(method, raw) {
            Ok(request) => backend
                .get_push_config(request)
                .await
                .map(|config| to_value(&config)),
            Err(error) => Err(error),
        },
        Method::ListTaskPushNotificationConfigs => match params(method, raw) {
            Ok(request) => backend
                .list_push_configs(request)
                .await
                .map(|answer| to_value(&answer)),
            Err(error) => Err(error),
        },
        Method::DeleteTaskPushNotificationConfig => match params(method, raw) {
            Ok(request) => backend
                .delete_push_config(request)
                .await
                .map(|()| Value::Null),
            Err(error) => Err(error),
        },
        Method::GetExtendedAgentCard => Err(unsupported(
            A2aError::ExtendedAgentCardNotConfigured,
            "this agent has no extended card",
        )),
    };
    match answer {
        Ok(result) => response(id, "result", result),
        Err(error) => error_body(id, error),
    }
}

/// An error response body.
pub fn error_body(id: Id, error: RpcError) -> Value {
    response(id, "error", to_value(&error))
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// A response body, built by hand: the same JSON as `protocol::a2a::rpc::Response`, whose
/// flattened outcome costs the Worker bundle a serializer per result type.
pub fn response(id: Id, key: &str, value: Value) -> Value {
    let id = match id {
        Id::Str(text) => Value::String(text),
        Id::Num(n) => Value::from(n),
        Id::Null => Value::Null,
    };
    let mut object = serde_json::Map::new();
    object.insert("jsonrpc".to_owned(), Value::from("2.0"));
    object.insert("id".to_owned(), id);
    object.insert(key.to_owned(), value);
    Value::Object(object)
}
