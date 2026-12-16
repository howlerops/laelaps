//! The preset calls (client-api.md §5.10, M3-011b) against a local fake hub, and the preset an
//! `allow_always` answer asks for.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use client_core::{
    HubRequestError, NewPreset, add_preset, delete_preset, list_presets, preset_for_answer,
};
use protocol::turn_event::{Interrupt, ToolKind};
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct Hub {
    seen: Arc<Mutex<Vec<String>>>,
    presets: Arc<Mutex<Vec<Value>>>,
}

fn row(id: &str, body: &Value) -> Value {
    json!({
        "id": id, "workspace": body["workspace"], "machine_id": body.get("machine_id"),
        "tool_kind": body.get("tool_kind"), "title": body.get("title"), "decision": "allow",
        "created_by": "usr_1", "created_at_ms": 1,
    })
}

async fn list(State(hub): State<Hub>, RawQuery(query): RawQuery) -> Json<Value> {
    hub.seen
        .lock()
        .unwrap()
        .push(format!("GET {}", query.unwrap_or_default()));
    Json(json!({ "presets": *hub.presets.lock().unwrap() }))
}

async fn add(State(hub): State<Hub>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    hub.seen.lock().unwrap().push(format!("POST {body}"));
    let mut presets = hub.presets.lock().unwrap();
    if let Some(existing) = presets.iter().find(|p| p["workspace"] == body["workspace"]) {
        return (StatusCode::OK, Json(json!({ "preset": existing })));
    }
    let preset = row(&format!("prs_{}", presets.len() + 1), &body);
    presets.push(preset.clone());
    (StatusCode::CREATED, Json(json!({ "preset": preset })))
}

async fn remove(State(hub): State<Hub>, Path(id): Path<String>) -> (StatusCode, Json<Value>) {
    hub.seen.lock().unwrap().push(format!("DELETE {id}"));
    let mut presets = hub.presets.lock().unwrap();
    let before = presets.len();
    presets.retain(|p| p["id"] != id.as_str());
    if presets.len() == before {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"code": "not_found"}})),
        );
    }
    (StatusCode::OK, Json(json!({ "deleted": id })))
}

async fn start() -> (String, Hub) {
    let hub = Hub::default();
    let app = Router::new()
        .route("/v1/presets", get(list).post(add))
        .route("/v1/presets/{id}", delete(remove))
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
async fn presets_are_added_listed_and_deleted() {
    let (api, hub) = start().await;
    let new = NewPreset {
        workspace: "/src/app".to_owned(),
        machine_id: None,
        tool_kind: Some("read".to_owned()),
        title: None,
    };
    let first = add_preset(&api, Some("tok"), &new).await.expect("201");
    assert_eq!(first.id, "prs_1");
    assert_eq!(first.tool_kind.as_deref(), Some("read"));
    // The same preset again is the hub's 200, not an error.
    let again = add_preset(&api, Some("tok"), &new).await.expect("200");
    assert_eq!(again.id, "prs_1");

    let listed = list_presets(&api, Some("tok"), Some("/src/app"), Some("mch_1"))
        .await
        .expect("list");
    assert_eq!(listed, vec![first.clone()]);
    delete_preset(&api, Some("tok"), "prs_1")
        .await
        .expect("delete");
    match delete_preset(&api, Some("tok"), "prs_1").await {
        Err(HubRequestError::Refused { status: 404, .. }) => {}
        other => panic!("expected a 404, got {other:?}"),
    }
    let seen = hub.seen.lock().unwrap().clone();
    assert_eq!(seen[2], "GET workspace=%2Fsrc%2Fapp&machine_id=mch_1");
    assert_eq!(
        seen[0],
        r#"POST {"workspace":"/src/app","tool_kind":"read"}"#
    );
}

fn interrupt() -> Interrupt {
    serde_json::from_value(json!({
        "interrupt_id": "int_1", "kind": "approval", "title": "Run the tests",
        "expires_at": "2026-12-16T06:00:00.000Z", "tool_call_id": "call_1",
        "options": [
            {"option_id": "once", "name": "Allow", "kind": "allow_once"},
            {"option_id": "always", "name": "Always allow", "kind": "allow_always"},
            {"option_id": "no", "name": "Reject", "kind": "reject_once"},
        ],
    }))
    .expect("interrupt")
}

#[test]
fn only_an_allow_always_answer_asks_for_a_preset() {
    let interrupt = interrupt();
    assert_eq!(
        preset_for_answer(
            &interrupt,
            "always",
            Some(ToolKind::Execute),
            "/src/app",
            Some("mch_1")
        ),
        Some(NewPreset {
            workspace: "/src/app".to_owned(),
            machine_id: Some("mch_1".to_owned()),
            tool_kind: Some("execute".to_owned()),
            title: None,
        })
    );
    // Without the tool kind, the preset names the tool call's title.
    let by_title = preset_for_answer(&interrupt, "always", None, "/src/app", None).expect("some");
    assert_eq!(by_title.title.as_deref(), Some("Run the tests"));
    assert_eq!(by_title.tool_kind, None);
    for option in ["once", "no", "missing"] {
        assert_eq!(
            preset_for_answer(&interrupt, option, None, "/src/app", None),
            None
        );
    }
    assert_eq!(
        preset_for_answer(&interrupt, "always", None, "", None),
        None
    );
}
