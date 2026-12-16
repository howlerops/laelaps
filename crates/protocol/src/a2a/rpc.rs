//! A2A 1.0 JSON-RPC 2.0 binding: envelopes, methods and error codes.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    AgentCard, GetExtendedAgentCardRequest, GetTaskRequest, ListPushConfigsRequest,
    ListPushConfigsResponse, ListTasksRequest, ListTasksResponse, PushConfigRequest,
    SendMessageRequest, SendMessageResponse, StreamResponse, Task, TaskIdRequest,
    TaskPushNotificationConfig,
};

/// HTTP header (or query parameter) that names the A2A version a client speaks. An empty
/// or missing value means 0.3, which this edge does not serve.
pub const VERSION_HEADER: &str = "A2A-Version";

/// `domain` of the `ErrorInfo` detail on every A2A-specific error.
pub const ERROR_DOMAIN: &str = "a2a-protocol.org";

/// `@type` of the `ErrorInfo` detail.
pub const ERROR_INFO_TYPE: &str = "type.googleapis.com/google.rpc.ErrorInfo";

/// The JSON-RPC methods of A2A 1.0. Names are PascalCase; 0.3's `message/send` style is
/// not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Method {
    SendMessage,
    SendStreamingMessage,
    GetTask,
    ListTasks,
    CancelTask,
    SubscribeToTask,
    CreateTaskPushNotificationConfig,
    GetTaskPushNotificationConfig,
    ListTaskPushNotificationConfigs,
    DeleteTaskPushNotificationConfig,
    GetExtendedAgentCard,
}

impl Method {
    pub const ALL: [Method; 11] = [
        Method::SendMessage,
        Method::SendStreamingMessage,
        Method::GetTask,
        Method::ListTasks,
        Method::CancelTask,
        Method::SubscribeToTask,
        Method::CreateTaskPushNotificationConfig,
        Method::GetTaskPushNotificationConfig,
        Method::ListTaskPushNotificationConfigs,
        Method::DeleteTaskPushNotificationConfig,
        Method::GetExtendedAgentCard,
    ];

    /// The wire name, e.g. `SendMessage`.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::SendMessage => "SendMessage",
            Method::SendStreamingMessage => "SendStreamingMessage",
            Method::GetTask => "GetTask",
            Method::ListTasks => "ListTasks",
            Method::CancelTask => "CancelTask",
            Method::SubscribeToTask => "SubscribeToTask",
            Method::CreateTaskPushNotificationConfig => "CreateTaskPushNotificationConfig",
            Method::GetTaskPushNotificationConfig => "GetTaskPushNotificationConfig",
            Method::ListTaskPushNotificationConfigs => "ListTaskPushNotificationConfigs",
            Method::DeleteTaskPushNotificationConfig => "DeleteTaskPushNotificationConfig",
            Method::GetExtendedAgentCard => "GetExtendedAgentCard",
        }
    }

    /// The method answers with a stream of [`StreamResponse`] items (SSE).
    pub fn is_streaming(self) -> bool {
        matches!(self, Method::SendStreamingMessage | Method::SubscribeToTask)
    }
}

/// A JSON-RPC request id: a string, a number or null.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Str(String),
    Num(i64),
    Null,
}

/// A typed A2A call: the method and its params.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    SendMessage(SendMessageRequest),
    SendStreamingMessage(SendMessageRequest),
    GetTask(GetTaskRequest),
    ListTasks(ListTasksRequest),
    CancelTask(TaskIdRequest),
    SubscribeToTask(TaskIdRequest),
    CreateTaskPushNotificationConfig(TaskPushNotificationConfig),
    GetTaskPushNotificationConfig(PushConfigRequest),
    ListTaskPushNotificationConfigs(ListPushConfigsRequest),
    DeleteTaskPushNotificationConfig(PushConfigRequest),
    GetExtendedAgentCard(GetExtendedAgentCardRequest),
}

impl Call {
    pub fn method(&self) -> Method {
        match self {
            Call::SendMessage(_) => Method::SendMessage,
            Call::SendStreamingMessage(_) => Method::SendStreamingMessage,
            Call::GetTask(_) => Method::GetTask,
            Call::ListTasks(_) => Method::ListTasks,
            Call::CancelTask(_) => Method::CancelTask,
            Call::SubscribeToTask(_) => Method::SubscribeToTask,
            Call::CreateTaskPushNotificationConfig(_) => Method::CreateTaskPushNotificationConfig,
            Call::GetTaskPushNotificationConfig(_) => Method::GetTaskPushNotificationConfig,
            Call::ListTaskPushNotificationConfigs(_) => Method::ListTaskPushNotificationConfigs,
            Call::DeleteTaskPushNotificationConfig(_) => Method::DeleteTaskPushNotificationConfig,
            Call::GetExtendedAgentCard(_) => Method::GetExtendedAgentCard,
        }
    }
}

/// The `"2.0"` version marker; any other value fails to parse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct V2;

impl Serialize for V2 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("2.0")
    }
}

impl<'de> Deserialize<'de> for V2 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = String::deserialize(d)?;
        if v == "2.0" {
            Ok(V2)
        } else {
            Err(serde::de::Error::custom(format!(
                "jsonrpc must be \"2.0\", got {v:?}"
            )))
        }
    }
}

/// A JSON-RPC request carrying a typed A2A call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: V2,
    pub id: Id,
    #[serde(flatten)]
    pub call: Call,
}

impl Request {
    pub fn new(id: Id, call: Call) -> Self {
        Self {
            jsonrpc: V2,
            id,
            call,
        }
    }
}

/// A JSON-RPC response: exactly one of `result` or `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response<T> {
    pub jsonrpc: V2,
    pub id: Id,
    #[serde(flatten)]
    pub outcome: Outcome<T>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome<T> {
    Result(T),
    Error(RpcError),
}

impl<T> Response<T> {
    pub fn ok(id: Id, result: T) -> Self {
        Self {
            jsonrpc: V2,
            id,
            outcome: Outcome::Result(result),
        }
    }
    pub fn err(id: Id, error: RpcError) -> Self {
        Self {
            jsonrpc: V2,
            id,
            outcome: Outcome::Error(error),
        }
    }
}

/// Result types by method, for typed responses.
pub type SendMessageResult = Response<SendMessageResponse>;
pub type StreamItem = Response<StreamResponse>;
pub type GetTaskResult = Response<Task>;
pub type ListTasksResult = Response<ListTasksResponse>;
pub type PushConfigResult = Response<TaskPushNotificationConfig>;
pub type ListPushConfigsResult = Response<ListPushConfigsResponse>;
pub type AgentCardResult = Response<AgentCard>;

/// A JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// JSON-RPC 2.0 standard error codes.
pub mod codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
}

/// The A2A-specific errors and their JSON-RPC codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum A2aError {
    TaskNotFound,
    TaskNotCancelable,
    PushNotificationNotSupported,
    UnsupportedOperation,
    ContentTypeNotSupported,
    InvalidAgentResponse,
    ExtendedAgentCardNotConfigured,
    ExtensionSupportRequired,
    VersionNotSupported,
}

impl A2aError {
    pub const ALL: [A2aError; 9] = [
        A2aError::TaskNotFound,
        A2aError::TaskNotCancelable,
        A2aError::PushNotificationNotSupported,
        A2aError::UnsupportedOperation,
        A2aError::ContentTypeNotSupported,
        A2aError::InvalidAgentResponse,
        A2aError::ExtendedAgentCardNotConfigured,
        A2aError::ExtensionSupportRequired,
        A2aError::VersionNotSupported,
    ];

    pub fn code(self) -> i64 {
        match self {
            A2aError::TaskNotFound => -32001,
            A2aError::TaskNotCancelable => -32002,
            A2aError::PushNotificationNotSupported => -32003,
            A2aError::UnsupportedOperation => -32004,
            A2aError::ContentTypeNotSupported => -32005,
            A2aError::InvalidAgentResponse => -32006,
            A2aError::ExtendedAgentCardNotConfigured => -32007,
            A2aError::ExtensionSupportRequired => -32008,
            A2aError::VersionNotSupported => -32009,
        }
    }

    /// The `ErrorInfo.reason`, e.g. `TASK_NOT_FOUND`.
    pub fn reason(self) -> &'static str {
        match self {
            A2aError::TaskNotFound => "TASK_NOT_FOUND",
            A2aError::TaskNotCancelable => "TASK_NOT_CANCELABLE",
            A2aError::PushNotificationNotSupported => "PUSH_NOTIFICATION_NOT_SUPPORTED",
            A2aError::UnsupportedOperation => "UNSUPPORTED_OPERATION",
            A2aError::ContentTypeNotSupported => "CONTENT_TYPE_NOT_SUPPORTED",
            A2aError::InvalidAgentResponse => "INVALID_AGENT_RESPONSE",
            A2aError::ExtendedAgentCardNotConfigured => "EXTENDED_CARD_NOT_CONFIGURED",
            A2aError::ExtensionSupportRequired => "EXTENSION_SUPPORT_REQUIRED",
            A2aError::VersionNotSupported => "VERSION_NOT_SUPPORTED",
        }
    }

    pub fn from_code(code: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.code() == code)
    }
}

impl RpcError {
    /// A standard JSON-RPC error with no details.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// An A2A error with its `ErrorInfo` detail.
    pub fn a2a(kind: A2aError, message: impl Into<String>) -> Self {
        Self {
            code: kind.code(),
            message: message.into(),
            data: Some(json!([{
                "@type": ERROR_INFO_TYPE,
                "reason": kind.reason(),
                "domain": ERROR_DOMAIN,
            }])),
        }
    }

    /// The A2A error this is, if its code is one.
    pub fn a2a_kind(&self) -> Option<A2aError> {
        A2aError::from_code(self.code)
    }
}
