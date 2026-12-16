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

/// How often a flow's stream reads the run, and for how long at most (M5C-012).
const FLOW_READ_EVERY_MS: u64 = 1_000;
const FLOW_MAX_READS: u32 = 600;
/// An SSE comment after this many quiet reads, so nothing between closes an idle stream.
const FLOW_KEEPALIVE_READS: u32 = 15;

/// A published flow's streaming answer: the run's state read from its Flow DO about once a
/// second, through [`super::flows::FlowStream`]. It ends when the run ends or waits on a gate,
/// or after ten minutes; the client resumes with `SubscribeToTask`.
pub async fn open_flow(env: &Env, stream: super::flows::FlowStream) -> Result<Response, ApiError> {
    let internal = |error: worker::Error| ApiError::internal(format!("flow stream: {error}"));
    let extensions_on = stream.extensions();
    let first = {
        let mut stream = stream;
        let host = super::routes::FlowDo(env);
        let state = super::flows::FlowHost::state(&host, stream.run_id()).await?;
        let text = stream
            .read_value(state)
            .map_err(|error| ApiError::internal(error.message))?;
        (text, stream)
    };
    let env = env.clone();
    let body = futures_util::stream::unfold(
        (Some(first.0), first.1, env, 0u32, 0u32),
        |(mut pending, mut stream, env, mut reads, mut quiet)| async move {
            loop {
                if let Some(text) = pending.take()
                    && !text.is_empty()
                {
                    return Some((
                        Ok::<Vec<u8>, worker::Error>(text.into_bytes()),
                        (None, stream, env, reads, 0),
                    ));
                }
                if stream.done() || reads >= FLOW_MAX_READS {
                    return None;
                }
                worker::Delay::from(std::time::Duration::from_millis(FLOW_READ_EVERY_MS)).await;
                reads += 1;
                let host = super::routes::FlowDo(&env);
                let state = super::flows::FlowHost::state(&host, stream.run_id()).await;
                let text = match state.map(|state| stream.read_value(state)) {
                    Ok(Ok(text)) => text,
                    _ => return None,
                };
                if text.is_empty() {
                    quiet += 1;
                    if quiet >= FLOW_KEEPALIVE_READS {
                        quiet = 0;
                        pending = Some(": keepalive\n\n".to_owned());
                    }
                } else {
                    pending = Some(text);
                }
            }
        },
    );
    let mut response = worker::Response::from_stream(body).map_err(internal)?;
    let headers = response.headers_mut();
    headers
        .set("Content-Type", EVENT_STREAM)
        .map_err(internal)?;
    headers.set("Cache-Control", "no-store").map_err(internal)?;
    headers.set("X-Accel-Buffering", "no").map_err(internal)?;
    if extensions_on {
        headers
            .set(
                a2a_edge::server::ext::EXTENSIONS_HEADER,
                a2a_edge::server::EXT_TURN_EVENT,
            )
            .map_err(internal)?;
    }
    Ok(response.into())
}
