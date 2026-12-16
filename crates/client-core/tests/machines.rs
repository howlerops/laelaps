//! `fetch_machines` (client-api.md §5.1, M3-004b) against a local fake hub: the route, the bearer
//! token, the typed rows (with and without capabilities) and the error body.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use client_core::{FetchMachinesError, fetch_machines};
use serde_json::{Value, json};

#[derive(Clone)]
struct Hub {
    bearers: Arc<Mutex<Vec<Option<String>>>>,
    answer: Arc<(StatusCode, Value)>,
}

async fn list(State(hub): State<Hub>, headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    hub.bearers.lock().expect("lock").push(bearer);
    (hub.answer.0, Json(hub.answer.1.clone()))
}

async fn start(status: StatusCode, answer: Value) -> (String, Hub) {
    let hub = Hub {
        bearers: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new((status, answer)),
    };
    let app = Router::new()
        .route("/v1/machines", get(list))
        .with_state(hub.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let api = format!("http://{}/v1", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serves");
    });
    (api, hub)
}

#[tokio::test]
async fn lists_the_machines_with_presence_and_capabilities() {
    let (api, hub) = start(
        StatusCode::OK,
        json!({ "machines": [
            {
                "machine_id": "mch_laptop",
                "name": "laptop",
                "kind": "local",
                "presence": { "state": "online", "since": "2026-12-16T10:00:00.000Z" },
                "capabilities": {
                    "harnesses": ["omp", "claude"],
                    "spawn": ["same_dir", "worktree"],
                    "max_sessions": 4,
                    "permission_mode": "default"
                }
            },
            {
                "machine_id": "mch_new",
                "name": "new box",
                "kind": "local",
                "presence": { "state": "offline", "since": "2026-12-16T09:00:00.000Z" },
                "capabilities": null
            }
        ] }),
    )
    .await;

    let machines = fetch_machines(&api, Some("sst_abc")).await.expect("lists");

    assert_eq!(
        hub.bearers.lock().expect("lock").as_slice(),
        [Some("Bearer sst_abc".to_owned())]
    );
    assert_eq!(machines.len(), 2);
    let laptop = &machines[0];
    assert!(laptop.is_online());
    assert_eq!(laptop.harnesses(), ["omp", "claude"]);
    let capabilities = laptop.capabilities.as_ref().expect("capabilities");
    assert_eq!(capabilities.max_sessions, Some(4));
    assert_eq!(capabilities.permission_mode.as_deref(), Some("default"));
    let fresh = &machines[1];
    assert!(!fresh.is_online());
    assert!(fresh.capabilities.is_none());
    assert!(fresh.harnesses().is_empty());
}

#[tokio::test]
async fn a_refusal_carries_the_status_and_the_error_body() {
    let (api, _) = start(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "code": "unauthorized", "message": "sign in" } }),
    )
    .await;
    match fetch_machines(&api, None).await {
        Err(FetchMachinesError::Refused { status, body }) => {
            assert_eq!(status, 401);
            assert_eq!(body["error"]["code"], "unauthorized");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_without_a_list_is_malformed() {
    let (api, _) = start(StatusCode::OK, json!({ "rows": [] })).await;
    assert!(matches!(
        fetch_machines(&api, None).await,
        Err(FetchMachinesError::Malformed(_))
    ));
}
