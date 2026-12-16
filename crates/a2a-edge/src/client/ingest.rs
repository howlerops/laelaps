//! Reading a BYO agent's A2A stream into a hub task (M2-005).
//!
//! [`ingest`] sends `SendStreamingMessage` with `A2A-Version: 1.0` and `A2A-Extensions` naming
//! our TurnEvent extension, reads the server-sent events, maps each item with
//! [`A2aTurn`](protocol::mapping::a2a_turn::A2aTurn) and hands the events to a [`Sink`] in
//! order. When the stream drops before the task ends or pauses, it resubscribes
//! (`SubscribeToTask`) at most [`Request::max_resubscribes`] times; the new stream's leading
//! `Task` and anything sent again are deduplicated by the mapper, so nothing is appended twice.
//!
//! Pure like the rest of the client: the HTTP is behind [`Transport`] (the Worker's `fetch`
//! after the SSRF check, a fake in tests) and the append behind [`Sink`].

use std::future::Future;

use protocol::a2a::rpc::VERSION_HEADER;
use protocol::a2a::{Message, PROTOCOL_VERSION, StreamResponse};
use protocol::mapping::a2a_turn::{A2aTurn, Ingested};
use protocol::mapping::turn_a2a::EXT_TURN_EVENT;
use serde_json::{Value, json};

use super::registry::NetError;

/// The header that names the extensions a client wants (A2A §3.2.6).
pub const EXTENSIONS_HEADER: &str = "A2A-Extensions";
/// The largest one server-sent event may be (bytes).
pub const MAX_EVENT_BYTES: usize = 1024 * 1024;

/// The body of one answer, chunk by chunk.
#[allow(async_fn_in_trait)]
pub trait Body {
    /// The next chunk, `None` at the end.
    fn chunk(&mut self) -> impl Future<Output = Result<Option<Vec<u8>>, NetError>>;
}

/// One answer's head and its body.
pub struct Answer<B> {
    pub status: u16,
    /// `content-type`, if any.
    pub content_type: Option<String>,
    pub body: B,
}

/// HTTP for the ingest: one `POST`, never following redirects.
#[allow(async_fn_in_trait)]
pub trait Transport {
    type Body: Body;
    fn post(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: String,
    ) -> impl Future<Output = Result<Answer<Self::Body>, NetError>>;
}

/// Where the events go (the Thread DO's exact-once append in the hub).
#[allow(async_fn_in_trait)]
pub trait Sink {
    fn append(&mut self, events: Vec<Ingested>) -> impl Future<Output = Result<(), String>>;
}

/// One ingest.
pub struct Request<'a> {
    /// The agent's JSON-RPC URL, already checked.
    pub url: &'a str,
    /// More headers, such as the agent's credentials.
    pub headers: &'a [(&'a str, &'a str)],
    /// The user's message to the agent.
    pub message: Message,
    pub max_resubscribes: u8,
    /// The card says it streams: `SendStreamingMessage`; else one `SendMessage`, whose answer
    /// is taken as it is (a task not done yet is left to push notifications, M2-006).
    pub streaming: bool,
    /// Where the agent posts later updates (M2-006), sent as
    /// `configuration.taskPushNotificationConfig`.
    pub push: Option<protocol::a2a::TaskPushNotificationConfig>,
}

/// Why an ingest stopped before the task ended or paused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestError {
    Transport(NetError),
    /// A non-2xx answer.
    Status(u16),
    /// A JSON-RPC error from the agent.
    Rpc {
        code: i64,
        message: String,
    },
    /// An answer that is neither a stream nor JSON-RPC, or an event too large.
    Malformed(String),
    /// The stream dropped and resubscribing did not bring it back.
    Dropped {
        resubscribes: u8,
    },
    Sink(String),
}

impl IngestError {
    /// The API error code (client-api.md §5.15).
    pub fn code(&self) -> &'static str {
        match self {
            IngestError::Transport(NetError::Timeout) => "agent_timeout",
            IngestError::Transport(_) | IngestError::Status(_) => "agent_unreachable",
            IngestError::Rpc { .. } => "agent_error",
            IngestError::Malformed(_) => "agent_bad_answer",
            IngestError::Dropped { .. } => "agent_stream_dropped",
            IngestError::Sink(_) => "append_failed",
        }
    }
}

/// How an ingest went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub remote_task_id: Option<String>,
    pub ended: bool,
    pub paused: bool,
    pub resubscribes: u8,
    /// Events handed to the sink.
    pub appended: usize,
}

/// Server-sent events, fed in chunks split anywhere: each event's `data`, lines joined by `\n`.
#[derive(Debug, Default)]
pub struct SseReader {
    line: Vec<u8>,
    data: Option<String>,
    size: usize,
}

impl SseReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// The events this chunk completes, or an error once one grows past [`MAX_EVENT_BYTES`].
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, IngestError> {
        let mut events = Vec::new();
        for &byte in bytes {
            if byte != b'\n' {
                self.line.push(byte);
                self.size += 1;
                if self.size > MAX_EVENT_BYTES {
                    return Err(IngestError::Malformed("an event is too large".into()));
                }
                continue;
            }
            let mut line = std::mem::take(&mut self.line);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if let Some(data) = self.data.take() {
                    events.push(data);
                }
                self.size = 0;
                continue;
            }
            let line = String::from_utf8_lossy(&line);
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (line.as_ref(), ""),
            };
            if field == "data" {
                let data = self.data.get_or_insert_with(String::new);
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value);
            }
        }
        Ok(events)
    }
}

/// One event's data: an item, a JSON-RPC error, or nothing we read.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Item(Box<StreamResponse>),
    Error { code: i64, message: String },
    Other,
}

/// Reads one JSON-RPC response (an event's data, or a whole JSON answer).
pub fn read_frame(data: &str) -> Frame {
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return Frame::Other;
    };
    if let Some(error) = value.get("error") {
        return Frame::Error {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_owned(),
        };
    }
    match value.get("result").cloned().map(serde_json::from_value) {
        Some(Ok(item)) => Frame::Item(Box::new(item)),
        _ => Frame::Other,
    }
}

/// The JSON-RPC body of a call.
pub fn call_body(id: u64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// Sends the message, reads the stream into `sink` through `mapper`, resubscribing on drops.
pub async fn ingest(
    transport: &impl Transport,
    sink: &mut impl Sink,
    mapper: &mut A2aTurn,
    request: Request<'_>,
) -> Result<Report, IngestError> {
    let mut headers: Vec<(&str, &str)> = vec![
        (VERSION_HEADER, PROTOCOL_VERSION),
        (EXTENSIONS_HEADER, EXT_TURN_EVENT),
        ("content-type", "application/json"),
        ("accept", "text/event-stream"),
    ];
    headers.extend_from_slice(request.headers);
    let mut report = Report {
        remote_task_id: None,
        ended: false,
        paused: false,
        resubscribes: 0,
        appended: 0,
    };
    let method = if request.streaming {
        "SendStreamingMessage"
    } else {
        "SendMessage"
    };
    let mut params = json!({ "message": request.message });
    if let Some(push) = &request.push {
        params["configuration"] = json!({ "taskPushNotificationConfig": push });
    }
    let mut body = call_body(1, method, params);
    loop {
        let read = read_stream(
            transport,
            sink,
            mapper,
            request.url,
            &headers,
            body,
            &mut report,
        )
        .await;
        report.remote_task_id = mapper.remote_task_id().map(str::to_owned);
        report.ended = mapper.ended();
        report.paused = mapper.paused();
        match read {
            Ok(()) if report.ended || report.paused || !request.streaming => return Ok(report),
            // A dropped stream (it ended early, or the transport broke mid-way).
            Ok(()) | Err(Drop::Broken(_)) => {}
            Err(Drop::Fatal(error)) => return Err(error),
        }
        let Some(remote) = report.remote_task_id.clone() else {
            // Nothing named the task, so there is nothing to resubscribe to.
            return Err(match read {
                Err(Drop::Broken(error)) => IngestError::Transport(error),
                _ => IngestError::Malformed("the stream ended before naming a task".into()),
            });
        };
        if report.resubscribes >= request.max_resubscribes {
            return Err(IngestError::Dropped {
                resubscribes: report.resubscribes,
            });
        }
        report.resubscribes += 1;
        body = call_body(
            u64::from(report.resubscribes) + 1,
            "SubscribeToTask",
            json!({ "id": remote }),
        );
    }
}

enum Drop {
    /// Try again (resubscribe).
    Broken(NetError),
    /// Stop.
    Fatal(IngestError),
}

async fn read_stream(
    transport: &impl Transport,
    sink: &mut impl Sink,
    mapper: &mut A2aTurn,
    url: &str,
    headers: &[(&str, &str)],
    body: String,
    report: &mut Report,
) -> Result<(), Drop> {
    let answer = match transport.post(url, headers, body).await {
        Ok(answer) => answer,
        // Before anything came back: a broken resubscribe is retried, a broken first call not.
        Err(error) if report.resubscribes > 0 => return Err(Drop::Broken(error)),
        Err(error) => return Err(Drop::Fatal(IngestError::Transport(error))),
    };
    if !(200..300).contains(&answer.status) {
        return Err(Drop::Fatal(IngestError::Status(answer.status)));
    }
    let streaming = answer
        .content_type
        .as_deref()
        .is_some_and(|value| value.starts_with("text/event-stream"));
    let mut body = answer.body;
    let mut reader = SseReader::new();
    let mut whole = Vec::new();
    loop {
        let chunk = match body.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) if streaming => return Err(Drop::Broken(error)),
            Err(error) => return Err(Drop::Fatal(IngestError::Transport(error))),
        };
        if !streaming {
            whole.extend_from_slice(&chunk);
            if whole.len() > MAX_EVENT_BYTES {
                return Err(Drop::Fatal(IngestError::Malformed(
                    "the answer is too large".into(),
                )));
            }
            continue;
        }
        for data in reader.feed(&chunk).map_err(Drop::Fatal)? {
            take(sink, mapper, &data, report).await?;
            if mapper.ended() || mapper.paused() {
                return Ok(());
            }
        }
    }
    if !streaming {
        // An agent that answers one JSON-RPC response instead of a stream.
        let data = String::from_utf8_lossy(&whole);
        if matches!(read_frame(&data), Frame::Other) {
            return Err(Drop::Fatal(IngestError::Malformed(
                "the answer is neither a stream nor a JSON-RPC response".into(),
            )));
        }
        take(sink, mapper, &data, report).await?;
    }
    Ok(())
}

async fn take(
    sink: &mut impl Sink,
    mapper: &mut A2aTurn,
    data: &str,
    report: &mut Report,
) -> Result<(), Drop> {
    match read_frame(data) {
        Frame::Item(item) => {
            let events = mapper.push(&item);
            if !events.is_empty() {
                report.appended += events.len();
                sink.append(events)
                    .await
                    .map_err(|error| Drop::Fatal(IngestError::Sink(error)))?;
            }
            Ok(())
        }
        Frame::Error { code, message } => Err(Drop::Fatal(IngestError::Rpc { code, message })),
        Frame::Other => Ok(()),
    }
}
