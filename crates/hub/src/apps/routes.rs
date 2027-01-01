//! The routes of apps (wasm32 only), all served by the desk Worker (crates/desk-worker): `/v1/…` for
//! people, forwarded by the hub, and `/internal/apps/…`, which the hub does not forward, for the hub's
//! own fleet server and for the app Worker (crates/app-worker).

use axum::{
    Router,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use worker::Env;

use super::cloudflare::Account;
use super::cloudflare_net::{Net, account};
use super::folder::{Shell, as_the_agent};
use super::live::{self, Yes};
use super::{ADDRESS_VAR, people, tools, views};
use crate::a2a::forward::{DESK_BINDING, DEV_FIXTURES_HEADER, FLEET_HEADER};
use crate::attachments::routes::bucket;
use crate::auth::{Principal, authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::ideas::agent_routes::tools_of;
use crate::machines::routes::{database, respond};
use crate::threads::ApiError;
use crate::worker::AppState;
use crate::workspace_do::WorkspaceControl;
use crate::workspace_do::binding::WorkspaceDoBinding;
use crate::workspace_do::credential::workspace_object;

const TOOLS_PATH: &str = "/internal/apps/tools";

/// Where the hub asks for it. Its own forwarding takes `/v1/` alone, so nobody else gets here.
const PEOPLE_PATH: &str = "/internal/apps/people";

pub fn app_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/threads/{thread_id}/apps", get(list))
        .route("/v1/apps/{view_id}/open", post(open))
        .route("/v1/apps/{view_id}/live", post(ship).delete(decline))
        .route("/v1/live", get(all_live))
        .route("/v1/live/{app_id}/undo", post(undo))
        .route("/v1/live/{app_id}/off", post(off))
        .route("/v1/live/{app_id}/door", post(door))
        .route("/v1/live/{app_id}/wipe", post(wipe))
        .route("/v1/live/people", get(look_people).post(ask_people))
        .route(PEOPLE_PATH, post(sync_people))
        .route(TOOLS_PATH, post(tool))
        .route("/internal/apps/enter/{ticket}", post(enter))
        .route("/internal/apps/visit/{view_id}/{visit}", post(visit))
        .route("/internal/apps/file/{frame}", get(file))
        .route("/internal/apps/file/{frame}/{*path}", get(file))
        .route("/internal/apps/server/{frame}", get(server))
        .route("/internal/apps/server/{frame}/{name}", get(code))
}

fn now_ms() -> i64 {
    i64::try_from(worker::Date::now().as_millis()).unwrap_or(i64::MAX)
}

fn address(env: &Env) -> Option<String> {
    let address = env.var(ADDRESS_VAR).ok()?.to_string();
    Some(address.trim().to_owned()).filter(|address| !address.is_empty())
}

async fn person(db: &D1<'_>, headers: &HeaderMap) -> Result<Principal, ApiError> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let dev = dev_fixtures_enabled(header(DEV_FIXTURES_HEADER));
    authenticate(db, header(header::AUTHORIZATION.as_str()), dev).await
}

#[worker::send]
async fn list(
    State(env): State<AppState>,
    Path(thread_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let mut answer = views::list(&db, &caller, &thread_id).await?;
        let account = account(&env);
        // How each app among them stands on the internet, whichever task put it there.
        let mut live = serde_json::Map::new();
        if let Some(account) = &account {
            for view in answer["apps"].as_array().into_iter().flatten() {
                let place = view["app"].as_str().unwrap_or_default();
                if !live.contains_key(place) {
                    let how = live::at_place(&db, account, &caller.org_id, place, now_ms()).await?;
                    live.insert(place.to_owned(), how);
                }
            }
        }
        answer["live"] = live.into();
        answer["can_go_live"] = account.is_some().into();
        // Whether an app is for everybody or for the people here is a choice, where Laelaps may make it so.
        answer["can_choose"] = (account.is_some() && people::is_managed(&db).await?).into();
        Ok(answer)
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn open(
    State(env): State<AppState>,
    Path(view_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let address = address(&env).ok_or_else(|| {
            ApiError::new(409, "no_app_address", "this hub has no address for apps")
        })?;
        views::open(&db, &caller, &view_id, &address, now_ms()).await
    }
    .await;
    respond(result, StatusCode::CREATED)
}

fn set_up(env: &Env) -> Result<Account<Net>, ApiError> {
    account(env).ok_or_else(|| {
        let words = "this Laelaps has no Cloudflare account for apps yet";
        ApiError::new(409, "no_apps_account", words)
    })
}

/// The body of a press, a few words of JSON.
async fn body(req: Request) -> Result<Value, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), 4096)
        .await
        .map_err(|_| ApiError::invalid_request("the body is too large"))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| ApiError::invalid_request(format!("not JSON: {error}")))
}

#[worker::send]
async fn ship(
    State(env): State<AppState>,
    Path(view_id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let body = body(req).await?;
        let yes = Yes {
            public: body["public"] == true,
            signed_in: body["signed_in"] == true,
            instead_of: body["instead_of"].as_i64(),
            was_closed: body["was_closed"] == true,
        };
        let account = set_up(&env)?;
        let what = (view_id.as_str(), yes);
        live::ship(&db, &bucket(&env)?, &account, &caller, what, now_ms()).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn decline(
    State(env): State<AppState>,
    Path(view_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        live::decline(&db, &caller, &view_id).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn all_live(State(env): State<AppState>, headers: HeaderMap) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        match account(&env) {
            Some(account) => live::list(&db, &account, &caller, now_ms()).await,
            None => Ok(json!({ "apps": [] })),
        }
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn undo(
    State(env): State<AppState>,
    Path(app_id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let to = body(req).await?["to"].as_i64();
        let to = to.ok_or_else(|| ApiError::invalid_request("to is the version to go back to"))?;
        live::undo(&db, &set_up(&env)?, &caller, (&app_id, to), now_ms()).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn off(
    State(env): State<AppState>,
    Path(app_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        live::off(&db, &set_up(&env)?, &caller, &app_id, now_ms()).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn door(
    State(env): State<AppState>,
    Path(app_id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let body = body(req).await?;
        let everyone = body["everyone"]
            .as_bool()
            .ok_or_else(|| ApiError::invalid_request("everyone is true or false"))?;
        let what = (app_id.as_str(), everyone, body["instead_of"].as_i64());
        live::door(&db, &set_up(&env)?, &caller, what, now_ms()).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn wipe(
    State(env): State<AppState>,
    Path(app_id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller = person(&db, &headers).await?;
        let yes = body(req).await?["yes"]
            .as_bool()
            .ok_or_else(|| ApiError::invalid_request("yes is true or false"))?;
        live::wipe(&db, &set_up(&env)?, &caller, (&app_id, yes), now_ms()).await
    }
    .await;
    respond(result, StatusCode::OK)
}

async fn people_now(env: &Env, headers: &HeaderMap, anew: bool) -> Response {
    let result = async {
        let database = database(env)?;
        let db = D1::new(&database);
        let caller = person(&db, headers).await?;
        people::state(&db, account(env).as_ref(), &caller, (anew, now_ms())).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn look_people(State(env): State<AppState>, headers: HeaderMap) -> Response {
    people_now(&env, &headers, false).await
}

#[worker::send]
async fn ask_people(State(env): State<AppState>, headers: HeaderMap) -> Response {
    people_now(&env, &headers, true).await
}

/// The hub's alone: nobody else can call the desk.
#[worker::send]
async fn sync_people(State(env): State<AppState>, _req: Request) -> Response {
    let result = async {
        let database = database(&env)?;
        if let Some(account) = account(&env) {
            people::sync(&D1::new(&database), &account, now_ms()).await?;
        }
        Ok(Value::Null)
    }
    .await;
    respond(result, StatusCode::OK)
}

/// Has the desk bring Cloudflare's list in step with the members, from the hub: after each change of them, and
/// every few minutes. What goes wrong is kept there and tried again, so the change itself stands.
pub async fn people_changed(env: &Env) {
    let asked = async {
        let mut init = worker::RequestInit::new();
        init.with_method(worker::Method::Post);
        let url = format!("https://desk{PEOPLE_PATH}");
        env.service(crate::a2a::forward::DESK_BINDING)?
            .fetch(url, Some(init))
            .await
    };
    match asked.await {
        Ok(answer) if answer.status().is_success() => {}
        Ok(answer) => worker::console_log!("apps' people: the desk said {}", answer.status()),
        Err(error) => worker::console_log!("apps' people: {error}"),
    }
}

fn closed() -> ApiError {
    ApiError::not_found("this opens nothing")
}

#[worker::send]
async fn enter(State(env): State<AppState>, Path(ticket): Path<String>) -> Response {
    let result = async {
        let database = database(&env)?;
        views::enter(&D1::new(&database), &ticket, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn visit(
    State(env): State<AppState>,
    Path((view_id, visit)): Path<(String, String)>,
) -> Response {
    let result = async {
        let database = database(&env)?;
        views::visit(&D1::new(&database), &view_id, &visit, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn file(State(env): State<AppState>, Path(at): Path<Vec<String>>, _req: Request) -> Response {
    let result = async {
        let database = database(&env)?;
        let (frame, path) = (
            at.first().map(String::as_str).unwrap_or_default(),
            at.get(1).map(String::as_str).unwrap_or_default(),
        );
        views::file(&D1::new(&database), &bucket(&env)?, frame, path, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    match result {
        Ok((bytes, kind)) => ([(header::CONTENT_TYPE, kind)], Body::from(bytes)).into_response(),
        Err(error) => crate::auth::routes::error_response(&error),
    }
}

#[worker::send]
async fn server(State(env): State<AppState>, Path(frame): Path<String>) -> Response {
    let result = async {
        let database = database(&env)?;
        views::server(&D1::new(&database), &frame, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn code(
    State(env): State<AppState>,
    Path((frame, name)): Path<(String, String)>,
) -> Response {
    let result = async {
        let database = database(&env)?;
        let which = (frame.as_str(), name.as_str());
        views::code(&D1::new(&database), &bucket(&env)?, which, now_ms())
            .await?
            .ok_or_else(closed)
    }
    .await;
    match result {
        Ok(bytes) => Body::from(bytes).into_response(),
        Err(error) => crate::auth::routes::error_response(&error),
    }
}

/// The agent's shell in its workspace. A call wakes nothing: the agent that asks is running there.
struct Workspace<'a>(WorkspaceDoBinding<'a>);

impl Shell for Workspace<'_> {
    async fn run(&self, script: &str, args: &[&str]) -> Result<(i32, String), ApiError> {
        let answer = self
            .0
            .exec(as_the_agent(script, args))
            .await
            .map_err(|error| ApiError::internal(format!("apps: the workspace: {error}")))?;
        Ok((answer.exit_code, answer.stdout))
    }
}

/// The hub's end of the agent's tool, like `ideas::agent_routes::ask`: `None` when the task runs in no
/// cloud workspace, or this hub has no address for apps.
pub async fn ask(env: &Env, ask: &Value) -> worker::Result<Option<Value>> {
    let database = env.d1("DB")?;
    let thread_id = ask["thread_id"].as_str().unwrap_or_default();
    let cloud = tools::in_cloud(&D1::new(&database), thread_id).await;
    if !cloud.map_err(|error| worker::Error::RustError(format!("apps: {error}")))? {
        return Ok(None);
    }
    tools_of(env, DESK_BINDING, TOOLS_PATH, ask).await
}

/// The desk Worker's end: `{tools}`, or the result of a call.
#[worker::send]
async fn tool(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let none = || ApiError::not_found("no such route");
        let fleet = req
            .headers()
            .get(FLEET_HEADER)
            .and_then(|v| v.to_str().ok());
        if !dev_fixtures_enabled(fleet) || address(&env).is_none() {
            return Err(none());
        }
        let bytes = axum::body::to_bytes(req.into_body(), fleet_mcp::server::MAX_BODY_BYTES)
            .await
            .map_err(|_| ApiError::invalid_request("the call is too large"))?;
        let ask: Value = serde_json::from_slice(&bytes)
            .map_err(|error| ApiError::invalid_request(format!("not JSON: {error}")))?;
        let field = |name: &str| ask[name].as_str().unwrap_or_default();
        let database = database(&env)?;
        let db = D1::new(&database);
        let grant = tools::grant(&db, field("org_id"), field("thread_id")).await;
        let Some(name) = ask["name"].as_str() else {
            return grant.map(|_| json!({ "tools": tools::definitions() }));
        };
        let answer = match &grant {
            Ok(grant) => {
                let object = workspace_object(&grant.person.org_id, &grant.workspace_id);
                let shell = Workspace(WorkspaceDoBinding::new(&env, &object));
                let agent = Some(field("agent")).filter(|agent| !agent.is_empty());
                let call = (name, &ask["arguments"], agent);
                tools::call(&db, &bucket(&env)?, &shell, grant, call, now_ms()).await
            }
            Err(error) => Err(error.clone()),
        };
        // What went wrong is for the agent to read, like a tool's answer.
        let (words, is_error) = match answer {
            Ok(Some(words)) => (words, false),
            Ok(None) => return Err(ApiError::not_found(format!("no tool named {name}"))),
            Err(error) => (format!("{}: {}", error.code, error.message), true),
        };
        Ok(json!({ "content": [{ "type": "text", "text": words }], "isError": is_error }))
    }
    .await;
    respond(result, StatusCode::OK)
}
