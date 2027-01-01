//! The workspace runner routes (wasm32 only), served by the A2A Worker (`sm-hub-a2a`) like the
//! UI profile: the hub's bundle has no room for them (docs/spikes/hub-size.md), so the hub hands
//! `/v1/workspaces/...` on unchanged (`a2a::forward`).
//!
//! | Route                                            | Auth                                         |
//! | ------------------------------------------------ | -------------------------------------------- |
//! | `POST /v1/workspaces/{id}/runner` `{image?, instance?, sleep_after_ms?}` | session token, admin; audited: starts the sandbox runner with a new short-lived credential (M1A-016) |
//! | `DELETE /v1/workspaces/{id}/runner`              | session token, admin; audited: stops it and revokes its credential |
//! | `POST /v1/workspaces/{id}/runner/wake`           | session token, admin; audited: wakes a sleeping workspace with a new credential, keeping the runner's resume token (M0-011) |
//! | `POST /v1/workspaces` `{name, image?, instance?, egress?, sleep_after_ms?, credentials?, repos?, github?, task?}` | session token, admin; audited: stores a cloud workspace (from GitHub repos, M4-003) and starts it, or `429` with its queue place (M4-002); with a `task`, its first task once it runs (M4-007b) |
//! | `POST /v1/workspaces/early` (a create's body, no task) | session token, admin; audited: starts the workspace of a task its person still types, which the create then takes (M7-020, `workspaces::early`) |
//! | `DELETE /v1/workspaces/early`                    | session token, admin: lets go of it |
//! | `POST /v1/workspaces/{id}/early-wake`            | session token, the workspace's owner: wakes it, if asleep, for a message they still type, as the message would (M7-020) |
//! | `GET /v1/workspaces`                             | session token, viewer: the org's cloud workspaces |
//! | `GET /v1/workspaces/{id}`                        | session token, viewer                        |
//! | `POST /v1/workspaces/{id}/start`                 | session token, admin: starts a queued or stopped workspace (admission first), and its pending task (M4-007b) |
//! | `DELETE /v1/workspaces/{id}`                     | session token, admin; audited: stops it, revokes its credential, archives it |
//! | `GET /v1/workspaces/{id}/credentials`            | session token, admin: the workspace's credential bindings, never a value (M4-004) |
//! | `GET /v1/workspaces/{id}/credentials/{binding}`  | session token, admin                         |
//! | `PUT /v1/workspaces/{id}/credentials/{binding}` `{host, paths, header, format?, source}` | session token, admin; audited: binds a credential for the outbound handler to inject |
//! | `DELETE /v1/workspaces/{id}/credentials/{binding}` | session token, admin; audited              |
//!
//! | `POST /v1/workspaces/{id}/terminal-ticket`     | session token, the workspace's owner: a one-use ticket for the terminal below (M4-008b) |
//! | `GET /v1/workspaces/{id}/terminal?program=&cols=&rows=[&ticket=]` (WebSocket) | session token or ticket, the workspace's owner; audited: Claude Code's own sign-in and sessions in a pseudo-terminal as `harness` (M4-008b, `workspaces::terminal`) |
//! | `GET /v1/workspaces/{id}/signins`             | session token, the workspace's owner: `{claude, chatgpt, checked_at}`, yes or no only (M7-012c, `workspaces::login::signins`) |
//!
//! | `POST /internal/workspaces/{id}/wake` `{org_id, machine_id}` | none: only the hub's Machine DO reaches it (this Worker has no public URL and the hub forwards no `/internal` path); wakes the sleeping workspace of a sandbox machine a command was queued for, as its owner (M1A-010b) |
//! | `POST /internal/workspaces/{id}/borrow` `{org_id, copy, wake}` | none: only the Workspace Worker's DOs reach it (its `A2A` binding); whether `copy` may borrow this workspace's ChatGPT session now, and with `wake` wakes it if asleep (M4-009b, `workspaces::login::borrow_check`) |
//! | `POST /internal/workspaces/{id}/credentials/refresh` `{orgId, workspaceId, expiresMs, grant}` | the refresh grant of the workspace's last start or wake; only the Workspace Worker's outbound handler reaches it (its `A2A` service binding): fresh GitHub App tokens (M6-001b, `credentials::refresh`) |
//!
//! Starts and wakes resolve the workspace's credential bindings (`credentials::resolve`); an org
//! credential needs this Worker's master key (`MASTER_KEY`, as the hub's), a `github_app` binding
//! its GitHub App (`GITHUB_APP_ID`, `GITHUB_APP_PRIVATE_KEY`; `github::app_worker`).

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::{get, post, put},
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
        .route(
            "/internal/workspaces/{workspace_id}/wake",
            post(wake_for_message),
        )
        .route(
            "/internal/workspaces/{workspace_id}/credentials/refresh",
            post(refresh_credentials),
        )
        .route(
            "/internal/workspaces/{workspace_id}/credentials/push",
            post(push_credentials),
        )
        .route(
            "/v1/workspaces/{workspace_id}/ci-files",
            post(allow_ci_files),
        )
        .route(
            "/internal/workspaces/{workspace_id}/borrow",
            post(borrow_check),
        )
        .route("/v1/workspaces", post(workspaces).get(workspaces))
        .route("/v1/workspaces/early", post(workspaces).delete(workspaces))
        .route("/v1/workspaces/{workspace_id}/early-wake", post(early_wake))
        .route(
            "/v1/workspaces/{workspace_id}",
            get(workspace).delete(workspace),
        )
        .route("/v1/workspaces/{workspace_id}/start", post(workspace))
        .route("/v1/workspaces/{workspace_id}/terminal", get(terminal))
        .route(
            "/v1/workspaces/{workspace_id}/terminal-ticket",
            post(terminal_ticket),
        )
        .route("/v1/workspaces/{workspace_id}/signins", get(signins))
        .route(
            "/v1/workspaces/{workspace_id}/credentials",
            get(credentials),
        )
        .route(
            "/v1/workspaces/{workspace_id}/credentials/{binding_id}",
            get(credentials).put(credentials).delete(credentials),
        )
        // The CI-file switch per repository (M1A-017e), forwarded by the hub as `/v1/github/*`.
        .route("/v1/github/repo-settings", get(repo_settings))
        .route(
            "/v1/github/repo-settings/{owner}/{name}",
            put(repo_settings),
        )
}

/// `GET /v1/github/repo-settings` and `PUT .../{owner}/{name}` (`github::ci_files`).
#[worker::send]
async fn repo_settings(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let segments: Vec<String> = req
        .uri()
        .path()
        .trim_matches('/')
        .split('/')
        .map(str::to_owned)
        .collect();
    let result = async {
        let (headers, body) = if method == axum::http::Method::PUT {
            read_body(req).await?
        } else {
            (req.headers().clone(), Value::Null)
        };
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        match (method.as_str(), segments.as_slice()) {
            ("GET", [_, _, _]) => crate::github::ci_files::list(&db, &caller)
                .await
                .map(|v| (200, v)),
            ("PUT", [_, _, _, owner, name]) => {
                let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
                let keys = keys(&env).await;
                let client = crate::github::accounts_routes::client(&env);
                let access = crate::github::accounts::Linked {
                    db: &db,
                    keys: keys.as_ref(),
                    client: client.as_ref(),
                    http: &crate::github::accounts_routes::FetchAccounts,
                };
                crate::github::ci_files::put(
                    &db,
                    &access,
                    &caller,
                    owner,
                    name,
                    &body,
                    now,
                    &request_id_of(&headers),
                )
                .await
                .map(|v| (200, v))
            }
            _ => Err(ApiError::not_found("no such route")),
        }
    }
    .await;
    respond_with(result)
}

/// The master keys, for the org credentials bound to a workspace. A key that does not parse
/// counts as none here: only a start that needs it fails (`503`), not every start.
async fn keys(env: &AppState) -> Option<crate::secrets::envelope::Keyring> {
    crate::secrets::routes::keyring(env).await.ok().flatten()
}

/// The GitHub App as this Worker has it (M6-001b): configured, or why not.
fn github(env: &AppState) -> Box<dyn crate::github::app::AppTokens> {
    crate::github::app_worker::from_env(env)
}

/// `POST /internal/workspaces/{id}/credentials/push` (M1A-017f): the outbound handler's ask, before
/// a push, for a token that may change CI files (`credentials::push_token`). Body: the refresh
/// grant and `repo`.
#[worker::send]
async fn push_credentials(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (_, body) = read_body(req).await?;
        let repo = body
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let grant: crate::github::app::RefreshGrant = serde_json::from_value(body)
            .map_err(|_| ApiError::invalid_request("body must be a refresh grant and a repo"))?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let github = github(&env);
        crate::credentials::push_token(
            &db,
            Some(github.as_ref()),
            &workspace_id,
            &grant,
            &repo,
            worker::Date::now().as_millis(),
        )
        .await
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `POST /v1/workspaces/{id}/ci-files` `{repo}` (M1A-017f): the owner's yes to one CI change
/// (`github::ci_files::allow`).
#[worker::send]
async fn allow_ci_files(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (headers, body) = read_body(req).await?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        crate::github::ci_files::allow(
            &db,
            &caller,
            &workspace_id,
            &body,
            now,
            &request_id_of(&headers),
        )
        .await
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `POST /internal/workspaces/{id}/credentials/refresh` (M6-001b): the outbound handler's ask for
/// fresh GitHub App tokens (`credentials::refresh`).
#[worker::send]
async fn refresh_credentials(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (_, body) = read_body(req).await?;
        let grant: crate::github::app::RefreshGrant = serde_json::from_value(body)
            .map_err(|_| ApiError::invalid_request("body must be a refresh grant"))?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let github = github(&env);
        let keys = keys(&env).await;
        let client = crate::github::accounts_routes::client(&env);
        let access = crate::github::accounts::Linked {
            db: &db,
            keys: keys.as_ref(),
            client: client.as_ref(),
            http: &crate::github::accounts_routes::FetchAccounts,
        };
        crate::credentials::refresh(
            &db,
            Some(github.as_ref()),
            Some(&access),
            &workspace_id,
            &grant,
            worker::Date::now().as_millis(),
        )
        .await
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `POST /internal/workspaces/{source}/borrow` `{org_id, copy, wake}` (M4-009b): a source's
/// Workspace DO asks, at every refresh a copy hands it, whether the copy may still borrow its
/// ChatGPT session (`workspaces::login::borrow_check`), and with `wake` to be woken if asleep
/// (as for a queued message, `credential::wake_for_message`). Ids in, `{ok}` or a refusal out.
#[worker::send]
async fn borrow_check(
    State(env): State<AppState>,
    Path(source): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (headers, body) = read_body(req).await?;
        let field = |name: &str| {
            body.get(name)
                .and_then(Value::as_str)
                .filter(|id| protocol::turn_event::is_valid_id(id))
                .map(str::to_owned)
                .ok_or_else(|| ApiError::invalid_request(format!("{name} is missing")))
        };
        let (org_id, copy) = (field("org_id")?, field("copy")?);
        let database = database(&env)?;
        let db = D1::new(&database);
        crate::workspaces::login::borrow_check(&db, &org_id, &source, &copy).await?;
        if body.get("wake").and_then(Value::as_bool) == Some(true) {
            let object = crate::workspace_do::credential::workspace_object(&org_id, &source);
            let machine_id = crate::workspace_do::credential::sandbox_machine_id(&org_id, &source);
            let keys = keys(&env).await;
            // Re-checks the owner's GitHub push access to each repo (follow the repos' own rules).
            let client = crate::github::accounts_routes::client(&env);
            let access = crate::github::accounts::Linked {
                db: &db,
                keys: keys.as_ref(),
                client: client.as_ref(),
                http: &crate::github::accounts_routes::FetchAccounts,
            };
            let github = github(&env);
            crate::workspace_do::credential::wake_for_message(
                &db,
                &DoControl { env: &env },
                &crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object),
                &org_id,
                &source,
                &machine_id,
                crate::credentials::Sources {
                    keys: keys.as_ref(),
                    github: Some(github.as_ref()),
                    access: Some(&access),
                },
                worker::Date::now().as_millis(),
                &request_id_of(&headers),
            )
            .await?;
        }
        Ok(serde_json::json!({ "ok": true }))
    }
    .await;
    respond(result, StatusCode::OK)
}

/// The credential binding routes (M4-004), one handler for all four.
#[worker::send]
async fn credentials(State(env): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let segments: Vec<String> = req
        .uri()
        .path()
        .trim_matches('/')
        .split('/')
        .map(str::to_owned)
        .collect();
    let result = async {
        let (workspace_id, binding_id) = match segments.as_slice() {
            [_, _, workspace, _] => (workspace.clone(), None),
            [_, _, workspace, _, binding] => (workspace.clone(), Some(binding.clone())),
            _ => return Err(ApiError::not_found("no such route")),
        };
        let (headers, body) = if method == axum::http::Method::PUT {
            read_body(req).await?
        } else {
            (req.headers().clone(), Value::Null)
        };
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        let request_id = request_id_of(&headers);
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        match (method.as_str(), binding_id.as_deref()) {
            ("GET", None) => crate::credentials::list(&db, &caller, &workspace_id)
                .await
                .map(|v| (200, v)),
            ("GET", Some(binding)) => crate::credentials::get(&db, &caller, &workspace_id, binding)
                .await
                .map(|v| (200, v)),
            ("PUT", Some(binding)) => {
                // M4-009d: no Claude API key beside a saved Claude plan sign-in.
                if crate::workspaces::claude_key::names_key_host(&body) {
                    let object = crate::workspace_do::credential::workspace_object(
                        &caller.org_id,
                        &workspace_id,
                    );
                    crate::workspaces::claude_key::require_no_plan_sign_in(
                        &caller,
                        &crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object),
                    )
                    .await?;
                }
                crate::credentials::put(
                    &db,
                    &caller,
                    &workspace_id,
                    binding,
                    &body,
                    now,
                    &request_id,
                )
                .await
            }
            ("DELETE", Some(binding)) => {
                crate::credentials::delete(&db, &caller, &workspace_id, binding, &request_id)
                    .await
                    .map(|v| (200, v))
            }
            _ => Err(ApiError::new(
                405,
                "method_not_allowed",
                "method not allowed",
            )),
        }
    }
    .await;
    respond_with(result)
}

/// The account limits for admission, from this Worker's vars (`workspaces::admission`).
pub(crate) fn limits(env: &AppState) -> crate::workspaces::Limits {
    let var = |name: &str| env.var(name).ok().map(|v| v.to_string());
    crate::workspaces::Limits::from_vars(
        var("ACCOUNT_VCPU_LIMIT").as_deref(),
        var("ACCOUNT_MEMORY_MIB_LIMIT").as_deref(),
    )
}

/// What the workspace that `body` copies its sign-ins from holds: a copy of the caller's Claude login
/// (M4-008c) and a loan of their ChatGPT session (M4-009b). Theirs to copy, and there for the task's
/// agent (the source's Workspace DO says yes or no for each, nothing more). `None`: it copies none.
async fn logins_for(
    db: &D1<'_>,
    env: &AppState,
    caller: &crate::auth::Principal,
    body: &Value,
) -> Result<Option<crate::workspace_do::LoginKinds>, ApiError> {
    let Some(source) = crate::workspaces::login::parse(body.get("login_from"))? else {
        return Ok(None);
    };
    // M4-009d: refused with a Claude API key before the source is asked anything.
    crate::workspaces::claude_key::plan_or_key(
        true,
        None,
        crate::workspaces::claude_key::body_binds_key(body),
    )?;
    crate::workspaces::login::owned_source(db, caller, &source).await?;
    let source = crate::workspace_do::credential::workspace_object(&caller.org_id, &source);
    let agent = body.get("task").filter(|t| !t.is_null()).map(|task| {
        task.get("agent")
            .and_then(Value::as_str)
            .unwrap_or(crate::workspaces::launch::DEFAULT_AGENT)
    });
    crate::workspaces::login::require_logins(
        &crate::workspace_do::binding::WorkspaceDoBinding::new(env, &source),
        agent,
    )
    .await
    .map(Some)
}

/// How often a create looks again at an early workspace that is still starting.
const EARLY_LOOK_MS: u64 = 300;
/// An early start whose container is not there after so long was cut off (its page was closed in the
/// middle of it): the create doesn't wait for it.
const EARLY_CUT_MS: i64 = 30_000;

/// The early workspace (M7-020, `workspaces::early`) that the create `checked` can have: its id and
/// the create's answer. Waits for one that is still starting, which is never longer than starting
/// another would take. `None`: there is none, or it came to nothing.
async fn taken_early(
    db: &D1<'_>,
    env: &AppState,
    caller: &crate::auth::Principal,
    checked: &crate::workspaces::create::Checked,
    request_id: &str,
) -> Result<Option<(String, crate::workspaces::Created)>, ApiError> {
    use crate::workspace_do::WorkspaceControl;
    use crate::workspaces::early::{self, State};
    let now = || i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let Some(id) = early::fitting(db, caller, checked, now()).await? else {
        return Ok(None);
    };
    let object = crate::workspace_do::credential::workspace_object(&caller.org_id, &id);
    let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(env, &object);
    loop {
        match early::ready(db, &caller.org_id, &id, now()).await? {
            State::Ready => break,
            State::Gone => return Ok(None),
            State::Starting(ms)
                if ms > EARLY_CUT_MS && !workspace.there().await.unwrap_or(false) =>
            {
                return Ok(None);
            }
            State::Starting(_) => {
                worker::Delay::from(std::time::Duration::from_millis(EARLY_LOOK_MS)).await;
            }
        }
    }
    let taken = early::take(db, &workspace, caller, checked, &id, now(), request_id).await?;
    Ok(taken.map(|created| (id, created)))
}

/// `POST` and `GET /v1/workspaces`, and `POST` and `DELETE /v1/workspaces/early` (M7-020): one
/// handler, so the Worker carries the create's checks once.
#[worker::send]
async fn workspaces(State(env): State<AppState>, req: Request) -> Response {
    let create = req.method() == axum::http::Method::POST;
    let drop_early = req.method() == axum::http::Method::DELETE;
    let early = req.uri().path().ends_with("/early");
    let result = async {
        let (headers, body) = if create {
            read_body(req).await?
        } else {
            (req.headers().clone(), Value::Null)
        };
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        if drop_early {
            let had = crate::workspaces::early::let_go(&db, &caller).await?;
            sweep_early(&env).await;
            return Ok((200, serde_json::json!({ "let_go": had })));
        }
        if !create {
            return crate::workspaces::list(&db, &caller)
                .await
                .map(|v| (200, v));
        }
        let body = if early {
            crate::workspaces::early::body(&body)
        } else {
            body
        };
        let logins = logins_for(&db, &env, &caller, &body).await?;
        // APP-001: the brief of an idea that its task builds.
        let build = crate::ideas::builds::named(body.get("build"))?;
        if let Some((idea, number)) = &build {
            crate::ideas::builds::waiting(&db, &caller, idea, *number).await?;
        }
        let workspace_id = crate::auth::token::new_id("ws")?;
        let object =
            crate::workspace_do::credential::workspace_object(&caller.org_id, &workspace_id);
        let request_id = request_id_of(&headers);
        let keys = keys(&env).await;
        let github = github(&env);
        // M6-001c: GitHub App access only to repos the creator's own GitHub accounts can push to.
        let client = crate::github::accounts_routes::client(&env);
        let access = crate::github::accounts::Linked {
            db: &db,
            keys: keys.as_ref(),
            client: client.as_ref(),
            http: &crate::github::accounts_routes::FetchAccounts,
        };
        let sources = crate::credentials::Sources {
            keys: keys.as_ref(),
            github: Some(github.as_ref()),
            access: Some(&access),
        };
        let now_ms = worker::Date::now().as_millis();
        let checked =
            crate::workspaces::create::check(&db, &caller, &body, sources, now_ms, logins).await?;
        if !early {
            if let Some((id, created)) =
                taken_early(&db, &env, &caller, &checked, &request_id).await?
            {
                let created = launch_started(&db, &env, &caller, &id, created, &headers).await;
                return Ok((created.status(), created.to_json()));
            }
            // The words went to another workspace than the one that waited for them.
            crate::workspaces::early::let_go(&db, &caller).await?;
        }
        let machines = DoControl { env: &env };
        let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object);
        let now_ms = worker::Date::now().as_millis();
        if early {
            use crate::workspaces::early::Began;
            let began = crate::workspaces::early::begin(
                &db,
                &machines,
                &workspace,
                &caller,
                checked,
                limits(&env),
                sources,
                &workspace_id,
                now_ms,
                &request_id,
            )
            .await?;
            // One that gave way to this stops now: a container that runs counts.
            sweep_early(&env).await;
            let state = match began {
                Began::Started => "started",
                Began::Kept(id) => {
                    // Typed for longer than a workspace sits idle: it stays up meanwhile.
                    let object =
                        crate::workspace_do::credential::workspace_object(&caller.org_id, &id);
                    let kept = crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object);
                    let _ = kept.post_raw("touch", "{}").await;
                    "kept"
                }
                Began::Not => "not",
            };
            return Ok((200, serde_json::json!({ "early": state })));
        }
        let created = crate::workspaces::create::create_checked(
            &db,
            &machines,
            &workspace,
            &caller,
            &checked,
            limits(&env),
            sources,
            &workspace_id,
            now_ms,
            &request_id,
            None,
        )
        .await?;
        if let Some((idea, number)) = &build {
            let repos = body.get("repos").and_then(Value::as_array);
            let repos: Vec<&str> = repos
                .into_iter()
                .flatten()
                .filter_map(|repo| repo["repo"].as_str())
                .collect();
            let at = (idea.as_str(), *number);
            // The workspace is there: its task starts whatever becomes of this.
            if let Err(error) =
                crate::ideas::builds::started(&db, &caller, at, &workspace_id, &repos).await
            {
                worker::console_error!("a brief did not learn its task: {}", error.message);
            }
        }
        let created = launch_started(&db, &env, &caller, &workspace_id, created, &headers).await;
        Ok((created.status(), created.to_json()))
    }
    .await;
    respond_with(result)
}

/// Archives the workspaces started ahead of a task that never came (M7-020), as a delete does
/// (`workspaces::early`): every minute, and when one gives way.
pub async fn sweep_early(env: &worker::Env) {
    let Ok(database) = env.d1("DB") else {
        worker::console_log!("early starts: no D1 binding DB");
        return;
    };
    let db = D1::new(&database);
    let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let left = match crate::workspaces::early::left(&db, now).await {
        Ok(left) => left,
        Err(error) => {
            worker::console_log!("early starts: {}", error.message);
            return;
        }
    };
    for one in left {
        let object = crate::workspace_do::credential::workspace_object(&one.org_id, &one.id);
        let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(env, &object);
        // One that fails is there for the next minute.
        if let Err(error) =
            crate::workspaces::early::archive(&db, &DoControl { env }, &workspace, &one).await
        {
            worker::console_log!("early start {} was not archived: {}", one.id, error.message);
        }
    }
}

/// `POST /v1/workspaces/{id}/early-wake` (M7-020): the workspace's owner types a message for it, so
/// its Machine DO wakes it now, as it would for the message (the same gate: one wake a sleep), or
/// keeps it up. Answers at once.
#[worker::send]
async fn early_wake(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        let machine = crate::workspaces::early::may_wake(&db, &caller, &workspace_id).await?;
        let asked = machine.is_some();
        if let Some(machine_id) = machine {
            crate::machines::internal::call(
                &env,
                crate::machines::internal::MACHINE_BINDING,
                &machine_id,
                worker::Method::Post,
                &format!("/internal/machines/{machine_id}/wake"),
                None,
            )
            .await
            .map_err(|error| ApiError::internal(format!("waking early: {error}")))?;
        }
        Ok(serde_json::json!({ "asked": asked }))
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `GET`/`DELETE /v1/workspaces/{id}` and `POST /v1/workspaces/{id}/start`.
#[worker::send]
async fn workspace(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let method = req.method().clone();
    let start = req.uri().path().ends_with("/start");
    let headers = req.headers().clone();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        let machines = DoControl { env: &env };
        let object =
            crate::workspace_do::credential::workspace_object(&caller.org_id, &workspace_id);
        let open = &crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object);
        let request_id = request_id_of(&headers);
        if start {
            let keys = keys(&env).await;
            // Re-checks the owner's GitHub push access to each repo (follow the repos' own rules).
            let client = crate::github::accounts_routes::client(&env);
            let access = crate::github::accounts::Linked {
                db: &db,
                keys: keys.as_ref(),
                client: client.as_ref(),
                http: &crate::github::accounts_routes::FetchAccounts,
            };
            let github = github(&env);
            let created = crate::workspaces::start(
                &db,
                &machines,
                open,
                &caller,
                &workspace_id,
                limits(&env),
                crate::credentials::Sources {
                    keys: keys.as_ref(),
                    github: Some(github.as_ref()),
                    access: Some(&access),
                },
                worker::Date::now().as_millis(),
                &request_id,
            )
            .await?;
            let created =
                launch_started(&db, &env, &caller, &workspace_id, created, &headers).await;
            return Ok((created.status(), created.to_json()));
        }
        if method == axum::http::Method::DELETE {
            return crate::workspaces::stop(
                &db,
                &machines,
                open,
                &caller,
                &workspace_id,
                true,
                &request_id,
            )
            .await
            .map(|v| (200, v));
        }
        crate::workspaces::get(&db, &caller, &workspace_id)
            .await
            .map(|v| (200, v))
    }
    .await;
    respond_with(result)
}

/// The task a started workspace was launched with (M4-007b): its thread on the hub's Thread DOs
/// (`THREAD`, by `script_name`), as the A2A routes make theirs.
async fn launch_started(
    db: &D1<'_>,
    env: &AppState,
    caller: &crate::auth::Principal,
    workspace_id: &str,
    created: crate::workspaces::Created,
    headers: &HeaderMap,
) -> crate::workspaces::Created {
    let threads = crate::a2a::routes::ThreadDo(env);
    let now_ms = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
    let dev = dev_fixtures_enabled(header(headers, DEV_FIXTURES_HEADER).as_deref());
    let on = crate::context::on(env, dev);
    crate::workspaces::launch::launch_started(
        db,
        &threads,
        caller,
        workspace_id,
        created,
        &request_id_of(headers),
        on.then_some(now_ms),
    )
    .await
}

/// `POST /v1/workspaces/{id}/terminal-ticket` (M4-008b): a one-use ticket, for a browser, which
/// cannot set `Authorization` on the terminal's WebSocket. The workspace's owner only.
#[worker::send]
async fn terminal_ticket(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        crate::workspaces::terminal::authorize(&db, &caller, &workspace_id).await?;
        let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
        let scope = crate::auth::ticket::terminal_scope(&workspace_id);
        crate::auth::ticket::mint(&db, &caller, &scope, now)
            .await
            .map(|v| (201, v))
    }
    .await;
    respond_with(result)
}

/// `GET /v1/workspaces/{id}/signins` (M7-012c): which sign-ins the workspace holds, for its owner
/// (`workspaces::login::signins`).
#[worker::send]
async fn signins(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = caller(&db, &headers).await?;
        let object =
            crate::workspace_do::credential::workspace_object(&caller.org_id, &workspace_id);
        crate::workspaces::login::signins(
            &db,
            &caller,
            &workspace_id,
            &crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object),
        )
        .await
    }
    .await;
    respond(result, StatusCode::OK)
}

/// `GET /v1/workspaces/{id}/terminal` (M4-008b, `workspaces::terminal`): checks the caller is the
/// workspace's owner, records the program in the audit log, then hands a fresh upgrade (the
/// program and size, nothing else of the request) to the Workspace DO and the client's socket to
/// it. The bytes never pass through code here.
#[worker::send]
async fn terminal(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let query = req.uri().query().map(str::to_owned);
    let result: Result<Response, ApiError> = async {
        if !header(&headers, "upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")) {
            return Err(ApiError::new(
                426,
                "upgrade_required",
                "expected Upgrade: websocket",
            ));
        }
        let wanted = crate::workspaces::terminal::parse(query.as_deref())?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = match crate::auth::ticket::ticket_in_query(query.as_deref()) {
            Some(ticket) => {
                let dev = dev_fixtures_enabled(header(&headers, DEV_FIXTURES_HEADER).as_deref());
                let now = i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX);
                crate::auth::ticket::consume_terminal(&db, dev, ticket, &workspace_id, now).await?
            }
            None => caller(&db, &headers).await?,
        };
        crate::workspaces::terminal::authorize(&db, &caller, &workspace_id).await?;
        // M4-009d: no Claude plan sign-in in a workspace with a Claude API key.
        crate::workspaces::claude_key::check_terminal(
            &db,
            &caller.org_id,
            &workspace_id,
            &wanted.program,
        )
        .await?;
        // A new sign-in: one started early holds a copy of the old one.
        if crate::workspaces::early::new_sign_in(&wanted.program) {
            crate::workspaces::early::let_go(&db, &caller).await?;
        }
        crate::workspaces::terminal::record(
            &db,
            &caller,
            &workspace_id,
            &wanted,
            &request_id_of(&headers),
        )
        .await?;
        let object =
            crate::workspace_do::credential::workspace_object(&caller.org_id, &workspace_id);
        open_terminal(&env, &object, &wanted.path).await
    }
    .await;
    result.unwrap_or_else(|error| crate::auth::routes::error_response(&error))
}

/// A fresh upgrade request to the Workspace DO's `/terminal`, and its `101` with the socket.
async fn open_terminal(env: &AppState, object: &str, path: &str) -> Result<Response, ApiError> {
    let internal = |error: worker::Error| ApiError::internal(error.to_string());
    let upgrade = worker::Headers::new();
    upgrade.set("Upgrade", "websocket").map_err(internal)?;
    let mut init = worker::RequestInit::new();
    init.with_method(worker::Method::Get).with_headers(upgrade);
    let url = format!("https://workspace.internal{path}");
    let request = worker::Request::new_with_init(&url, &init).map_err(internal)?;
    let namespace = env
        .durable_object(crate::workspace_do::binding::WORKSPACE_BINDING)
        .map_err(internal)?;
    let stub = namespace
        .id_from_name(object)
        .and_then(|id| id.get_stub())
        .map_err(internal)?;
    let response = stub.fetch_with_request(request).await.map_err(internal)?;
    Ok(response.into())
}

async fn caller(db: &D1<'_>, headers: &HeaderMap) -> Result<crate::auth::Principal, ApiError> {
    let dev = dev_fixtures_enabled(header(headers, DEV_FIXTURES_HEADER).as_deref());
    authenticate(db, header(headers, AUTHORIZATION.as_str()).as_deref(), dev).await
}

fn respond_with(result: Result<(u16, Value), ApiError>) -> Response {
    match result {
        Ok((status, body)) => respond(
            Ok(body),
            StatusCode::from_u16(status).unwrap_or(StatusCode::OK),
        ),
        Err(error) => respond(Err(error), StatusCode::OK),
    }
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// `POST /internal/workspaces/{id}/wake` (M1A-010b): the Machine DO of a sandbox machine whose
/// runner is away had a command pushed to it. Wakes the workspace if it sleeps
/// (`credential::wake_for_message`); answers `{woke, wake?|reason?}`.
#[worker::send]
async fn wake_for_message(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let (headers, body) = read_body(req).await?;
        let field = |name: &str| {
            body.get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| ApiError::invalid_request(format!("{name} is missing")))
        };
        let (org_id, machine_id) = (field("org_id")?, field("machine_id")?);
        let database = database(&env)?;
        let db = D1::new(&database);
        let object = crate::workspace_do::credential::workspace_object(&org_id, &workspace_id);
        let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(&env, &object);
        let keys = keys(&env).await;
        // Re-checks the owner's GitHub push access to each repo (follow the repos' own rules).
        let client = crate::github::accounts_routes::client(&env);
        let access = crate::github::accounts::Linked {
            db: &db,
            keys: keys.as_ref(),
            client: client.as_ref(),
            http: &crate::github::accounts_routes::FetchAccounts,
        };
        let github = github(&env);
        let trigger = match body.get("trigger").and_then(Value::as_str) {
            Some(crate::workspace_do::keepalive::TYPING) => crate::workspace_do::keepalive::TYPING,
            _ => crate::workspace_do::keepalive::MESSAGE,
        };
        crate::workspace_do::credential::wake_for(
            trigger,
            &db,
            &DoControl { env: &env },
            &workspace,
            &org_id,
            &workspace_id,
            &machine_id,
            crate::credentials::Sources {
                keys: keys.as_ref(),
                github: Some(github.as_ref()),
                access: Some(&access),
            },
            worker::Date::now().as_millis(),
            &request_id_of(&headers),
        )
        .await
        .map(|woken| woken.to_json())
    }
    .await;
    respond(result, StatusCode::OK)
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
    let github = github(env);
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
            // Dec 30: the sign-in the workspace was given, as its start copies it.
            let (login_from, borrow_chatgpt) =
                crate::workspace_do::credential::start_login(&db, &caller, workspace_id).await?;
            let keys = keys(env).await;
            let options = crate::workspace_do::credential::RunnerOptions {
                image,
                instance,
                sleep_after_ms,
                egress: None,
                keys: keys.as_ref(),
                github: Some(github.as_ref()),
                login_from,
                borrow_chatgpt,
                copy_setup: false,
                fork_from: None,
            };
            crate::workspace_do::credential::start_runner_with(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                options,
                now_ms,
                &request_id,
            )
            .await
            .map(|started| started.to_json())
        }
        RunnerAction::Wake => {
            let keys = keys(env).await;
            // Re-checks the owner's GitHub push access to each repo (follow the repos' own rules).
            let client = crate::github::accounts_routes::client(env);
            let access = crate::github::accounts::Linked {
                db: &db,
                keys: keys.as_ref(),
                client: client.as_ref(),
                http: &crate::github::accounts_routes::FetchAccounts,
            };
            crate::workspace_do::credential::wake_runner_with(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                crate::credentials::Sources {
                    keys: keys.as_ref(),
                    github: Some(github.as_ref()),
                    access: Some(&access),
                },
                now_ms,
                &request_id,
            )
            .await
            .map(|woken| woken.to_json())
        }
        RunnerAction::Stop => {
            let stopped = crate::workspace_do::credential::stop_runner(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                &request_id,
            )
            .await?;
            // A cloud workspace stopped here no longer counts against admission (M4-002).
            crate::workspaces::create::mark_stopped(&db, &caller.org_id, workspace_id).await?;
            Ok(stopped)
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
