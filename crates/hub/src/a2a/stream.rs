//! The A2A streaming answer (M1A-005b, wasm32 only): the Thread DO's NDJSON task stream,
//! turned into `text/event-stream` by `a2a_edge::server::stream::TaskStream`. It ends when the
//! task is final (or pauses on interrupts) or the thread's stream ends; the client resumes with
//! `SubscribeToTask`.

use axum::response::Response;
use futures_util::StreamExt;
use worker::{Env, Method, RequestInit};

use a2a_edge::server::stream::{EVENT_STREAM, TaskStream};

use crate::machines::internal::THREAD_BINDING;
use crate::threads::ApiError;

/// Opens the task's stream on its thread and answers with the SSE response.
pub async fn open(env: &Env, thread_id: &str, stream: TaskStream) -> Result<Response, ApiError> {
    let internal = |error: worker::Error| ApiError::internal(format!("thread stream: {error}"));
    let namespace = env.durable_object(THREAD_BINDING).map_err(internal)?;
    let stub = namespace
        .id_from_name(thread_id)
        .and_then(|id| id.get_stub())
        .map_err(internal)?;
    let task_id = stream.task_id().to_owned();
    let extensions = stream.extensions();
    let mut init = RequestInit::new();
    init.with_method(Method::Get);
    let url = format!("https://do.internal/internal/threads/{thread_id}/tasks/{task_id}/stream");
    let request = worker::Request::new_with_init(&url, &init).map_err(internal)?;
    let mut upstream = stub.fetch_with_request(request).await.map_err(internal)?;
    if !(200..300).contains(&upstream.status_code()) {
        let text = upstream.text().await.unwrap_or_default();
        return Err(ApiError::internal(format!(
            "thread stream: status {}: {text}",
            upstream.status_code()
        )));
    }
    let bytes = upstream.stream().map_err(internal)?;
    let body =
        futures_util::stream::unfold((bytes, stream), |(mut bytes, mut stream)| async move {
            while !stream.done() {
                match bytes.next().await {
                    Some(Ok(chunk)) => {
                        let text = stream.feed(&chunk);
                        if !text.is_empty() {
                            return Some((
                                Ok::<Vec<u8>, worker::Error>(text.into_bytes()),
                                (bytes, stream),
                            ));
                        }
                    }
                    _ => return None,
                }
            }
            None
        });
    let mut response = worker::Response::from_stream(body).map_err(internal)?;
    let headers = response.headers_mut();
    headers
        .set("Content-Type", EVENT_STREAM)
        .map_err(internal)?;
    headers.set("Cache-Control", "no-store").map_err(internal)?;
    headers.set("X-Accel-Buffering", "no").map_err(internal)?;
    if extensions {
        // The extensions this answer uses (A2A §3.2.6).
        headers
            .set(
                a2a_edge::server::ext::EXTENSIONS_HEADER,
                a2a_edge::server::EXT_TURN_EVENT,
            )
            .map_err(internal)?;
    }
    Ok(response.into())
}
