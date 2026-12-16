//! `send_prompt` (client-api.md §5.3) and `upload_attachment` (§5.6) against a local fake hub:
//! the routes, the bearer token (none on the signed PUT), the `Idempotency-Key`, the JSON
//! bodies, the bytes, the answers, the errors and the checks made before anything is sent.

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{post, put};
use axum::{Json, Router};
use client_core::{
    HubRequestError, MAX_ATTACHMENT_BYTES, Prompt, PromptAccepted, UploadError, send_prompt,
    upload_attachment,
};
use protocol::tunnel::ContentPart;
use serde_json::{Value, json};

/// One request the fake hub received.
#[derive(Debug, Clone)]
struct Seen {
    route: String,
    authorization: Option<String>,
    idempotency_key: Option<String>,
    body: Vec<u8>,
}

#[derive(Clone)]
struct Hub {
    base: Arc<Mutex<String>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    prompt_answer: Arc<Mutex<(StatusCode, Value)>>,
    put_status: Arc<Mutex<StatusCode>>,
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

impl Hub {
    fn record(&self, route: String, headers: &HeaderMap, body: &[u8]) {
        self.seen.lock().expect("lock").push(Seen {
            route,
            authorization: header(headers, "authorization"),
            idempotency_key: header(headers, "idempotency-key"),
            body: body.to_vec(),
        });
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("lock").clone()
    }
}

async fn prompts(
    State(hub): State<Hub>,
    Path(thread): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    hub.record(format!("POST prompts {thread}"), &headers, &body);
    let (status, answer) = hub.prompt_answer.lock().expect("lock").clone();
    (status, Json(answer))
}

async fn create(
    State(hub): State<Hub>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    hub.record("POST attachments".to_owned(), &headers, &body);
    let base = hub.base.lock().expect("lock").clone();
    let declared: Value = serde_json::from_slice(&body).expect("json");
    let url = format!("{base}/v1/attachments/org_1/att_1?exp=1&sig=get");
    (
        StatusCode::CREATED,
        Json(json!({
            "upload_url": format!("{base}/v1/attachments/org_1/att_1/upload?size={}&sig=put", declared["size"]),
            "url": url,
            "expires_at": "2026-12-17T04:00:00Z",
            "part": {
                "type": "file",
                "url": url,
                "name": declared["name"],
                "mime_type": declared["mime_type"],
                "size": declared["size"],
                "sha256": declared["sha256"],
            },
        })),
    )
}

async fn upload(State(hub): State<Hub>, headers: HeaderMap, body: Bytes) -> StatusCode {
    hub.record("PUT upload".to_owned(), &headers, &body);
    *hub.put_status.lock().expect("lock")
}

/// Starts the fake hub; returns the `…/v1` base URL and the hub.
async fn start() -> (String, Hub) {
    let hub = Hub {
        base: Arc::new(Mutex::new(String::new())),
        seen: Arc::new(Mutex::new(Vec::new())),
        prompt_answer: Arc::new(Mutex::new((
            StatusCode::ACCEPTED,
            json!({ "task_id": "tk_02", "status": "pending", "position": 1 }),
        ))),
        put_status: Arc::new(Mutex::new(StatusCode::NO_CONTENT)),
    };
    let app = Router::new()
        .route("/v1/threads/{thread}/prompts", post(prompts))
        .route("/v1/attachments", post(create))
        .route("/v1/attachments/{org}/{id}/upload", put(upload))
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    *hub.base.lock().expect("lock") = base.clone();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serves");
    });
    (format!("{base}/v1"), hub)
}

fn prompt() -> Prompt {
    Prompt {
        task_id: "tk_02".to_owned(),
        message_id: "msg_02".to_owned(),
        parts: vec![ContentPart::Text {
            text: "and the tests".to_owned(),
        }],
    }
}

#[tokio::test]
async fn send_prompt_posts_the_body_with_the_key_and_parses_the_202() {
    let (api, hub) = start().await;
    let accepted = send_prompt(&api, Some("dev"), "idk_prompt_1", "th_01", &prompt())
        .await
        .expect("accepted");
    assert_eq!(
        accepted,
        PromptAccepted {
            task_id: "tk_02".to_owned(),
            status: "pending".to_owned(),
            position: Some(1),
        }
    );
    let seen = hub.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].route, "POST prompts th_01");
    assert_eq!(seen[0].authorization.as_deref(), Some("Bearer dev"));
    assert_eq!(seen[0].idempotency_key.as_deref(), Some("idk_prompt_1"));
    let body: Value = serde_json::from_slice(&seen[0].body).expect("json");
    assert_eq!(
        body,
        json!({
            "task_id": "tk_02",
            "message_id": "msg_02",
            "parts": [{ "type": "text", "text": "and the tests" }],
        })
    );
}

#[tokio::test]
async fn send_prompt_surfaces_the_hub_error_body_and_refuses_a_bad_key() {
    let (api, hub) = start().await;
    *hub.prompt_answer.lock().expect("lock") = (
        StatusCode::CONFLICT,
        json!({ "error": "machine_offline", "message": "the machine is offline" }),
    );
    let refused = send_prompt(&api, None, "idk_prompt_2", "th_01", &prompt())
        .await
        .expect_err("409");
    match refused {
        HubRequestError::Refused { status, body, .. } => {
            assert_eq!(status, 409);
            assert_eq!(body["error"], "machine_offline");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert_eq!(
        hub.seen()[0].authorization,
        None,
        "no token, no bearer header"
    );

    let bad = send_prompt(&api, None, "has space", "th_01", &prompt())
        .await
        .expect_err("bad key");
    assert!(matches!(bad, HubRequestError::BadKey(_)));
    assert_eq!(hub.seen().len(), 1, "a bad key sends nothing");
}

#[tokio::test]
async fn upload_declares_the_file_then_puts_the_bytes_without_the_token() {
    let (api, hub) = start().await;
    let bytes = b"Shipping notes.\n";
    let uploaded = upload_attachment(
        &api,
        Some("dev"),
        "idk_att_1",
        "notes.txt",
        "Text/Plain",
        bytes,
    )
    .await
    .expect("uploaded");
    assert_eq!(uploaded.expires_at, "2026-12-17T04:00:00Z");
    match &uploaded.part {
        ContentPart::File {
            name,
            mime_type,
            url,
            size,
            sha256,
        } => {
            assert_eq!(
                sha256.as_deref(),
                Some("8ef75f3ac6e1a02a2a275e79c6e3bb04b40bb392e69cc30d7952e2ef008fdfe0")
            );
            assert_eq!(name, "notes.txt");
            assert_eq!(mime_type, "text/plain");
            assert_eq!(url, &uploaded.url);
            assert_eq!(*size, Some(bytes.len() as u64));
        }
        other => panic!("expected a file part, got {other:?}"),
    }

    let seen = hub.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].route, "POST attachments");
    assert_eq!(seen[0].authorization.as_deref(), Some("Bearer dev"));
    assert_eq!(seen[0].idempotency_key.as_deref(), Some("idk_att_1"));
    let declared: Value = serde_json::from_slice(&seen[0].body).expect("json");
    assert_eq!(
        declared,
        json!({
            "name": "notes.txt",
            "mime_type": "text/plain",
            "size": bytes.len(),
            "sha256": "8ef75f3ac6e1a02a2a275e79c6e3bb04b40bb392e69cc30d7952e2ef008fdfe0",
        })
    );
    assert_eq!(seen[1].route, "PUT upload");
    assert_eq!(
        seen[1].authorization, None,
        "the signed URL is the credential"
    );
    assert_eq!(seen[1].body, bytes);
}

#[tokio::test]
async fn a_refused_put_is_an_error_naming_the_put() {
    let (api, hub) = start().await;
    *hub.put_status.lock().expect("lock") = StatusCode::FORBIDDEN;
    let error = upload_attachment(&api, Some("dev"), "idk_att_2", "a.txt", "text/plain", b"x")
        .await
        .expect_err("403");
    match error {
        UploadError::Hub(HubRequestError::Refused { route, status, .. }) => {
            assert_eq!((route, status), ("PUT upload_url", 403));
        }
        other => panic!("expected the PUT refused, got {other:?}"),
    }
}

#[tokio::test]
async fn sizes_and_types_the_hub_would_refuse_are_refused_before_sending() {
    let (api, hub) = start().await;
    let empty = upload_attachment(&api, None, "idk_att_3", "a.txt", "text/plain", b"")
        .await
        .expect_err("empty");
    assert!(matches!(empty, UploadError::Size(0)));
    let big = vec![0u8; MAX_ATTACHMENT_BYTES as usize + 1];
    let over = upload_attachment(
        &api,
        None,
        "idk_att_4",
        "a.bin",
        "application/octet-stream",
        &big,
    )
    .await
    .expect_err("over 20 MB");
    assert!(matches!(over, UploadError::Size(n) if n == MAX_ATTACHMENT_BYTES + 1));
    let mime = upload_attachment(&api, None, "idk_att_5", "a.txt", "text", b"x")
        .await
        .expect_err("no subtype");
    assert!(matches!(mime, UploadError::MimeType(_)));
    assert!(hub.seen().is_empty(), "nothing was sent");
}
