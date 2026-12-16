//! `SendStreamingMessage` and `SubscribeToTask` (M1A-005b): one task's TurnEvents as an A2A
//! server-sent event stream.
//!
//! The server reads a thread's events as NDJSON (the Thread DO's
//! `GET /internal/threads/{id}/tasks/{task}/stream`): first the task's stored envelopes, then
//! one `{"head": <seq>}` line, then every envelope the thread appends. [`TaskStream`] turns
//! that into SSE frames, each `data: <JSON-RPC response>`:
//!
//! 1. the task as it stands at the head line ([`project`]), always first;
//! 2. the status and artifact updates of every later envelope, in log order
//!    ([`TurnA2a`]), each with `metadata["ext/seq"]`;
//!
//! and it is done once the task reaches a final state (a task already final at the head line
//! answers the task alone), or its run pauses on interrupts after the head line. Every
//! subscriber has its own [`TaskStream`] over the same log, so they all see the same items.

use protocol::a2a::StreamResponse;
use protocol::a2a::rpc::{A2aError, Id, Method, RpcError, codes};
use protocol::mapping::turn_a2a::TurnA2a;
use protocol::turn_event::Envelope;
use serde_json::Value;

use super::rpc::{SendParams, check_version, error_body, parse, response};
use super::task::project;

/// Content type of a streaming answer.
pub const EVENT_STREAM: &str = "text/event-stream";

/// What a streaming request asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamCall {
    Send(SendParams),
    /// The task id.
    Subscribe(String),
}

/// `None` unless `body` is a `SendStreamingMessage` or `SubscribeToTask` request; then its id
/// and call, or the JSON-RPC error body to answer instead (bad version, bad params).
pub fn streaming_call(
    version: Option<&str>,
    body: &[u8],
) -> Option<Result<(Id, StreamCall), Value>> {
    let envelope = parse(body).ok()?;
    if !envelope.method.is_streaming() {
        return None;
    }
    let id = envelope.id;
    if let Err(error) = check_version(version) {
        return Some(Err(error_body(id, error)));
    }
    let call = match envelope.method {
        Method::SendStreamingMessage => {
            SendParams::from_params(&envelope.params).map(StreamCall::Send)
        }
        _ => match envelope.params.get("id").and_then(Value::as_str) {
            Some(task) if !task.is_empty() => Ok(StreamCall::Subscribe(task.to_owned())),
            _ => Err(RpcError::new(
                codes::INVALID_PARAMS,
                "invalid params for SubscribeToTask: id is a string",
            )),
        },
    };
    Some(match call {
        Ok(call) => Ok((id, call)),
        Err(error) => Err(error_body(id, error)),
    })
}

/// `TaskNotFoundError` for a subscribe to a task the caller cannot see.
pub fn task_not_found(task_id: &str) -> RpcError {
    RpcError::a2a(A2aError::TaskNotFound, format!("no task {task_id}"))
}

/// One SSE frame of a JSON-RPC result.
pub fn frame(id: &Id, item: &StreamResponse) -> String {
    let value = serde_json::to_value(item).unwrap_or(Value::Null);
    format!("data: {}\n\n", response(id.clone(), "result", value))
}

/// One SSE frame of a JSON-RPC error (a stream that cannot go on).
pub fn error_frame(id: &Id, error: RpcError) -> String {
    format!("data: {}\n\n", error_body(id.clone(), error))
}

/// One subscriber's stream of a task.
#[derive(Debug)]
pub struct TaskStream {
    id: Id,
    task_id: String,
    context_id: String,
    reference_task_ids: Vec<String>,
    history_length: Option<i32>,
    /// The client asked for our extension (`A2A-Extensions`, [`super::ext`]).
    extensions: bool,
    /// Bytes after the last newline.
    pending: Vec<u8>,
    /// The task's stored envelopes, until the head line.
    stored: Vec<Envelope>,
    /// After the head line.
    mapper: Option<TurnA2a>,
    done: bool,
}

impl TaskStream {
    pub fn new(
        id: Id,
        task_id: impl Into<String>,
        context_id: impl Into<String>,
        reference_task_ids: Vec<String>,
        history_length: Option<i32>,
    ) -> Self {
        Self {
            id,
            task_id: task_id.into(),
            context_id: context_id.into(),
            reference_task_ids,
            history_length,
            extensions: true,
            pending: Vec::new(),
            stored: Vec::new(),
            mapper: None,
            done: false,
        }
    }

    /// Leaves our extension's content out unless `on` ([`super::ext`]).
    pub fn with_extensions(mut self, on: bool) -> Self {
        self.extensions = on;
        self
    }

    /// `true` when the stream sends our extension's content.
    pub fn extensions(&self) -> bool {
        self.extensions
    }

    /// One item's frame, without extension content when the client did not ask for it.
    fn send(&self, item: StreamResponse) -> String {
        let item = if self.extensions {
            Some(item)
        } else {
            super::ext::item(item)
        };
        item.map(|item| frame(&self.id, &item)).unwrap_or_default()
    }

    /// The task the stream reads.
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// `true` once the stream has said all it will; the server then closes it.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Bytes of the thread's NDJSON in, the SSE text to send out (may be empty).
    pub fn feed(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        while !self.done {
            let Some(end) = self.pending.iter().position(|b| *b == b'\n') else {
                break;
            };
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            out.push_str(&self.line(&line[..end]));
        }
        out
    }

    fn line(&mut self, line: &[u8]) -> String {
        if line.iter().all(u8::is_ascii_whitespace) {
            return String::new();
        }
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            return String::new();
        };
        if value.get("head").is_some() && value.get("event").is_none() {
            return self.head();
        }
        let Ok(envelope) = serde_json::from_value::<Envelope>(value) else {
            return String::new();
        };
        match &mut self.mapper {
            None => {
                self.stored.push(envelope);
                String::new()
            }
            Some(mapper) => {
                let items = mapper.push(&envelope);
                if !items.is_empty() && mapper.ended() {
                    self.done = true;
                }
                items.into_iter().map(|item| self.send(item)).collect()
            }
        }
    }

    /// The leading task, and the mapper primed with what it covers.
    fn head(&mut self) -> String {
        if self.mapper.is_some() {
            return String::new();
        }
        let task = project(
            &self.task_id,
            &self.context_id,
            &self.stored,
            &self.reference_task_ids,
            self.history_length,
        );
        let mut mapper = TurnA2a::new(&self.task_id, &self.context_id);
        for envelope in &self.stored {
            mapper.push(envelope);
        }
        self.stored.clear();
        if task.status.state.is_terminal() {
            self.done = true;
        }
        self.mapper = Some(mapper);
        self.send(StreamResponse::Task(task))
    }
}
