//! The hub's side of the A2A Worker (M2-004a, wasm32 only): the A2A routes and the agent registry
//! (M2-004) are served by `sm-hub-a2a` (crates/a2a-worker), and the hub hands every such request
//! on through the service binding `A2A`, untouched but for one header. Redirects are handed back
//! as they are, never followed.
//!
//! The A2A Worker has no public URL (no workers.dev, no routes), so the hub is its only caller.
//! It cannot read the hub's vars, so the hub says in [`DEV_FIXTURES_HEADER`] whether dev fixtures
//! are on, and hands the GitHub sign-in routes (M2-003i) its `SIGNIN_EMAIL` in
//! [`SIGNIN_EMAIL_HEADER`]; a client's own copy of either header is always dropped first.

use axum::{
    Router,
    extract::{Request, State},
    http::HeaderValue,
    response::{IntoResponse, Response},
    routing::any,
};

use worker::Env;

use crate::auth::dev_fixtures_enabled;
use crate::auth::github::{CALLBACK_PATH, SIGNIN_EMAIL_HEADER};
use crate::auth::routes::error_response;
use crate::threads::ApiError;
use crate::worker::AppState;

/// The service binding to the A2A Worker.
pub const A2A_BINDING: &str = "A2A";
/// The service binding to the desk Worker (crates/desk-worker, APP-003), which has the apps that tasks
/// built. Like the A2A Worker it has no public URL, and gets its requests the same way.
pub const DESK_BINDING: &str = "DESK";
/// The service binding to the page Worker (crates/page-worker, IDEA-044), where people write on an idea's
/// page at once. Without it the two routes are `404`, and the page is saved by one person at a time.
pub const PAGE_BINDING: &str = crate::ideas::live::PAGE_BINDING;
/// Set by the hub (to `1`) when its dev fixtures are on; read by the A2A Worker only.
pub const DEV_FIXTURES_HEADER: &str = "x-sm-dev-fixtures";
/// Set by the hub (to `1`) on the calls its fleet MCP server makes for a task (IDEA-003,
/// `ideas::agent_routes`), and taken off every request handed on here.
pub const FLEET_HEADER: &str = "x-sm-fleet";

/// The key that links to an idea's files are signed with (IDEA-010, `ideas::files::link_key`), set
/// by the hub on the requests about them. The name has `key` in it so that logs leave it out.
pub const FILE_KEY_HEADER: &str = "x-sm-file-key";

/// The A2A, agent registry, UI profile, workspace (runner, credentials, checkpoints) and thread
/// link paths, handed to the A2A Worker.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/a2a/{*rest}", any(forward))
        .route("/a2a/{*rest}", any(forward))
        // The registry of agents (M2-004).
        .route("/v1/agents", any(forward))
        .route("/v1/agents/{*rest}", any(forward))
        // The UI profile (M7-016, `uiprofile`): its check is too big for the hub's bundle and
        // the A2A Worker's, so the desk Worker has it.
        .route("/v1/ui/profile", any(forward_desk))
        .route("/v1/ui/profile/{*rest}", any(forward_desk))
        // The workspace runner routes (M1A-016, M0-011, `workspace_do::routes`), for room. Named
        // one by one, not `/v1/workspaces/{*rest}`: the hub serves `/v1/workspaces/{id}/image`.
        .route("/v1/workspaces/{workspace_id}/runner", any(forward))
        .route("/v1/workspaces/{workspace_id}/runner/wake", any(forward))
        // Cloud workspaces (M4-002, `workspaces`).
        .route("/v1/workspaces", any(forward))
        .route("/v1/workspaces/{workspace_id}", any(forward))
        .route("/v1/workspaces/{workspace_id}/start", any(forward))
        // The workspace terminal (M4-008b): a WebSocket, handed on like any other request.
        .route("/v1/workspaces/{workspace_id}/terminal", any(forward))
        .route(
            "/v1/workspaces/{workspace_id}/terminal-ticket",
            any(forward),
        )
        // Which sign-ins a workspace holds (M7-012c, `workspaces::login::signins`).
        .route("/v1/workspaces/{workspace_id}/signins", any(forward))
        // Workspace checkpoints (M1A-012, `checkpoints`).
        .route("/v1/workspaces/{workspace_id}/checkpoints", any(forward))
        .route(
            "/v1/workspaces/{workspace_id}/checkpoints/{checkpoint_id}/restore",
            any(forward),
        )
        // A thread's links, its pull requests (M6-001, `github`).
        .route("/v1/threads/{thread_id}/links", any(forward))
        // How they stand on GitHub, and merging one (APP-005, `github::pulls`).
        .route("/v1/threads/{thread_id}/pulls", any(forward))
        .route("/v1/threads/{thread_id}/pulls/merge", any(forward))
        // The apps a task shows (APP-003, `apps`), from the desk Worker.
        .route("/v1/threads/{thread_id}/apps", any(forward_desk))
        .route("/v1/apps/{*rest}", any(forward_desk))
        .route("/v1/live", any(forward_desk))
        .route("/v1/live/{*rest}", any(forward_desk))
        // Shared context (CTX-001, `context`).
        .route("/v1/context", any(forward))
        .route("/v1/context/{*rest}", any(forward))
        .route("/v1/threads/{thread_id}/context", any(forward))
        // Ideas (IDEA-001, `ideas`).
        .route("/v1/ideas", any(forward))
        .route("/v1/ideas/{*rest}", any(forward_idea))
        // Connected GitHub accounts, their repos and branches (M6-001c, `github::accounts`).
        .route("/v1/github/{*rest}", any(forward))
        // A yes to one CI change where a repo's switch is off (M1A-017f, `github::ci_files`).
        .route("/v1/workspaces/{workspace_id}/ci-files", any(forward))
        // Credential bindings (M4-004, `credentials`).
        .route("/v1/workspaces/{workspace_id}/credentials", any(forward))
        .route(
            "/v1/workspaces/{workspace_id}/credentials/{binding_id}",
            any(forward),
        )
        // The GitHub sign-in (M2-003i, `auth::github_routes`) and the sign-ins to offer.
        .route("/v1/auth/options", any(forward_signin))
        .route("/v1/auth/github/authorize", any(forward_signin))
        .route("/v1/auth/github/link", any(forward_signin))
        .route("/v1/auth/github/token", any(forward_signin))
        .route(CALLBACK_PATH, any(forward_signin))
}

#[worker::send]
async fn forward(State(env): State<AppState>, req: Request) -> Response {
    pass(&env, req, A2A_BINDING, false).await
}

#[worker::send]
async fn forward_desk(State(env): State<AppState>, req: Request) -> Response {
    pass(&env, req, DESK_BINDING, false).await
}

/// An idea's routes, but for the room of its page (IDEA-044): a ticket for it, and its WebSocket. The router
/// takes no `/v1/ideas/{id}/live` beside `/v1/ideas/{*rest}`.
#[worker::send]
async fn forward_idea(State(env): State<AppState>, req: Request) -> Response {
    if !crate::ideas::live::of_the_room(req.uri().path()) {
        return pass(&env, req, A2A_BINDING, false).await;
    }
    if env.service(PAGE_BINDING).is_err() {
        return error_response(&ApiError::not_found("nobody writes together here"));
    }
    pass(&env, req, PAGE_BINDING, false).await
}

/// The sign-in routes also carry the hub's `SIGNIN_EMAIL`: the GitHub sign-in links the account
/// whose verified primary email it is, and the options say whether email sign-in is on.
#[worker::send]
async fn forward_signin(State(env): State<AppState>, req: Request) -> Response {
    pass(&env, req, A2A_BINDING, true).await
}

async fn pass(env: &Env, mut req: Request, binding: &str, signin: bool) -> Response {
    req.headers_mut().remove(DEV_FIXTURES_HEADER);
    req.headers_mut().remove(SIGNIN_EMAIL_HEADER);
    req.headers_mut().remove(FLEET_HEADER);
    req.headers_mut().remove(FILE_KEY_HEADER);
    if req.uri().path().starts_with("/v1/ideas/")
        && let Some(key) = crate::attachments::routes::signing_key(env)
        && let Ok(value) = HeaderValue::from_str(&crate::ideas::files::link_key(key.as_bytes()))
    {
        req.headers_mut().insert(FILE_KEY_HEADER, value);
    }
    if signin
        && let Ok(email) = env.var("SIGNIN_EMAIL")
        && let Ok(value) = HeaderValue::from_str(email.to_string().trim())
    {
        req.headers_mut().insert(SIGNIN_EMAIL_HEADER, value);
    }
    let dev = dev_fixtures_enabled(
        env.var("DEV_FIXTURES")
            .ok()
            .map(|v| v.to_string())
            .as_deref(),
    );
    if dev {
        req.headers_mut()
            .insert(DEV_FIXTURES_HEADER, HeaderValue::from_static("1"));
    }
    let answer = async {
        let fetcher = env.service(binding)?;
        let req = worker::Request::try_from(req)?;
        // A `302` from the A2A Worker goes back to the client, never followed here.
        let init = worker::web_sys::RequestInit::new();
        init.set_redirect(worker::web_sys::RequestRedirect::Manual);
        let req = worker::web_sys::Request::new_with_request_and_init(req.inner(), &init)?;
        fetcher.fetch_request(worker::Request::from(req)).await
    }
    .await;
    match answer {
        Ok(response) => response.map(axum::body::Body::new).into_response(),
        Err(error) => error_response(&ApiError::new(
            502,
            if binding == A2A_BINDING {
                "a2a_unavailable"
            } else {
                "desk_unavailable"
            },
            format!("the {binding} Worker did not answer: {error}"),
        )),
    }
}
