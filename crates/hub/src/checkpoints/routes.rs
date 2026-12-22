//! The checkpoint routes (wasm32 only), merged into the A2A Worker's router like the other
//! workspace routes (`workspace_do::routes`): the hub's bundle has no room for them.

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::{get, post},
};
use serde_json::Value;

use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::machines::routes::{database, read_body, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;
use crate::workspace_do::binding::WorkspaceDoBinding;
use crate::workspace_do::credential::workspace_object;

/// The checkpoint routes.
pub fn checkpoint_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace_id}/checkpoints",
            get(checkpoints).post(checkpoints),
        )
        .route(
            "/v1/workspaces/{workspace_id}/checkpoints/{checkpoint_id}/restore",
            post(restore),
        )
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn reply(result: Result<(u16, Value), ApiError>) -> Response {
    match result {
        Ok((status, body)) => respond(
            Ok(body),
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        ),
        Err(error) => respond(Err(error), StatusCode::OK),
    }
}

/// `GET` (viewer) and `POST` (the runner's turn checkpoint, or an admin's named one).
#[worker::send]
async fn checkpoints(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let post = req.method() == axum::http::Method::POST;
    let result = async {
        let (headers, body) = if post {
            read_body(req).await?
        } else {
            (req.headers().clone(), Value::Null)
        };
        let database = database(&env)?;
        let db = D1::new(&database);
        let authorization = header(&headers, AUTHORIZATION.as_str());
        let machine = crate::auth::bearer_token(authorization.as_deref())
            .is_some_and(|token| token.starts_with(crate::machines::credential::CREDENTIAL_PREFIX));
        if post && machine {
            let caller =
                crate::checkpoints::machine_caller(&db, authorization.as_deref(), &workspace_id)
                    .await?;
            let object = workspace_object(&caller.org_id, &workspace_id);
            let workspace = WorkspaceDoBinding::new(&env, &object);
            return crate::checkpoints::record_turn(&db, &workspace, &caller, &workspace_id, &body)
                .await;
        }
        let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
        let caller = authenticate(&db, authorization.as_deref(), dev).await?;
        if !post {
            return crate::checkpoints::list(&db, &caller, &workspace_id)
                .await
                .map(|v| (200, v));
        }
        let object = workspace_object(&caller.org_id, &workspace_id);
        let workspace = WorkspaceDoBinding::new(&env, &object);
        crate::checkpoints::create_named(
            &db,
            &workspace,
            &caller,
            &workspace_id,
            &body,
            &request_id_of(&headers),
        )
        .await
    }
    .await;
    reply(result)
}

/// `POST /v1/workspaces/{id}/checkpoints/{checkpoint_id}/restore` (admin).
#[worker::send]
async fn restore(
    State(env): State<AppState>,
    Path((workspace_id, checkpoint_id)): Path<(String, String)>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
        let caller = authenticate(
            &db,
            header(&headers, AUTHORIZATION.as_str()).as_deref(),
            dev,
        )
        .await?;
        let object = workspace_object(&caller.org_id, &workspace_id);
        let workspace = WorkspaceDoBinding::new(&env, &object);
        crate::checkpoints::restore(
            &db,
            &workspace,
            &caller,
            &workspace_id,
            &checkpoint_id,
            &request_id_of(&headers),
        )
        .await
        .map(|v| (200, v))
    }
    .await;
    reply(result)
}
