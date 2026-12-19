//! The workspace runner routes (wasm32 only), served by the A2A Worker (`sm-hub-a2a`) like the
//! UI profile: the hub's bundle has no room for them (docs/spikes/hub-size.md), so the hub hands
//! `/v1/workspaces/...` on unchanged (`a2a::forward`).
//!
//! | Route                                            | Auth                                         |
//! | ------------------------------------------------ | -------------------------------------------- |
//! | `POST /v1/workspaces/{id}/runner` `{image?, instance?, sleep_after_ms?}` | session token, admin; audited: starts the sandbox runner with a new short-lived credential (M1A-016) |
//! | `DELETE /v1/workspaces/{id}/runner`              | session token, admin; audited: stops it and revokes its credential |
//! | `POST /v1/workspaces/{id}/runner/wake`           | session token, admin; audited: wakes a sleeping workspace with a new credential, keeping the runner's resume token (M0-011) |

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::post,
};
use serde_json::Value;

use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::machines::internal::DoControl;
use crate::machines::routes::{database, read_body, request_id_of, respond};
use crate::threads::ApiError;
use crate::worker::AppState;

/// The workspace routes, merged into the A2A Worker's router.
pub fn workspace_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace_id}/runner",
            post(runner).delete(runner),
        )
        .route("/v1/workspaces/{workspace_id}/runner/wake", post(runner))
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[derive(Clone, Copy)]
enum RunnerAction {
    Start,
    Wake,
    Stop,
}

/// The three runner routes share one body, so the Worker carries their code once.
async fn runner_action(
    env: &AppState,
    workspace_id: &str,
    req: Request,
    action: RunnerAction,
) -> Result<Value, ApiError> {
    let (headers, body) = match action {
        RunnerAction::Start => read_body(req).await?,
        RunnerAction::Wake | RunnerAction::Stop => (req.headers().clone(), Value::Null),
    };
    let database = database(env)?;
    let db = D1::new(&database);
    // The A2A Worker cannot read the hub's vars: the hub says in a header whether dev fixtures
    // are on, and drops a client's own copy of it (`a2a::forward`).
    let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
    let caller = authenticate(
        &db,
        header(&headers, AUTHORIZATION.as_str()).as_deref(),
        dev,
    )
    .await?;
    // Each org has its own Workspace DOs: two orgs' `ws_1` are two workspaces.
    let object = crate::workspace_do::credential::workspace_object(&caller.org_id, workspace_id);
    let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(env, &object);
    let machines = DoControl { env };
    let request_id = request_id_of(&headers);
    let now_ms = worker::Date::now().as_millis();
    match action {
        RunnerAction::Start => {
            // No image: the org's default version.
            let image = body
                .get("image")
                .and_then(Value::as_str)
                .filter(|image| !image.is_empty());
            let instance = match body.get("instance") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    serde_json::from_value(value.clone())
                        .map_err(|_| ApiError::invalid_request("instance is not a sandbox size"))?,
                ),
            };
            let sleep_after_ms = match body.get("sleep_after_ms") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.as_u64().ok_or_else(|| {
                    ApiError::invalid_request(
                        "sleep_after_ms must be a whole number of milliseconds",
                    )
                })?),
            };
            crate::workspace_do::credential::start_runner(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                image,
                instance,
                sleep_after_ms,
                now_ms,
                &request_id,
            )
            .await
            .map(|started| started.to_json())
        }
        RunnerAction::Wake => crate::workspace_do::credential::wake_runner(
            &db,
            &machines,
            &workspace,
            &caller,
            workspace_id,
            now_ms,
            &request_id,
        )
        .await
        .map(|woken| woken.to_json()),
        RunnerAction::Stop => {
            crate::workspace_do::credential::stop_runner(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                &request_id,
            )
            .await
        }
    }
}

/// The runner routes (M1A-016, M0-011), one handler for all three so the Worker carries one:
///
/// - `POST /v1/workspaces/{id}/runner` `{image?, instance?, sleep_after_ms?}` starts the
///   workspace with `sm --host sandbox` as its main process and a new short-lived machine
///   credential;
/// - `POST /v1/workspaces/{id}/runner/wake` wakes a workspace that went to sleep when idle: its
///   state comes back from the sleep backup, and the runner signs in with a new credential but
///   keeps its resume token;
/// - `DELETE /v1/workspaces/{id}/runner` stops the workspace and revokes its credential.
///
/// A start or wake answers with the sandbox machine and when its credential expires; no answer
/// holds the credential.
#[worker::send]
async fn runner(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let action = if req.method() == axum::http::Method::DELETE {
        RunnerAction::Stop
    } else if req.uri().path().ends_with("/wake") {
        RunnerAction::Wake
    } else {
        RunnerAction::Start
    };
    let result = runner_action(&env, &workspace_id, req, action).await;
    respond(result, StatusCode::OK)
}
