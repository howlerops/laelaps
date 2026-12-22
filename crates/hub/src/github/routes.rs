//! `GET /v1/threads/{thread_id}/links` (M6-001, wasm32 only), served by the A2A Worker like the
//! workspace routes: the hub forwards the one path (`a2a::forward`), for its bundle size.

use axum::{
    Router,
    extract::{Path, Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    response::Response,
    routing::get,
};

use crate::a2a::forward::DEV_FIXTURES_HEADER;
use crate::auth::{authenticate, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::machines::routes::{database, respond};
use crate::worker::AppState;

/// The links route, merged into the A2A Worker's router.
pub fn link_routes() -> Router<AppState> {
    Router::new().route("/v1/threads/{thread_id}/links", get(links))
}

#[worker::send]
async fn links(
    State(env): State<AppState>,
    Path(thread_id): Path<String>,
    req: Request,
) -> Response {
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let result = async {
        let database = database(&env)?;
        let db = D1::new(&database);
        let dev = dev_fixtures_enabled(header(DEV_FIXTURES_HEADER).as_deref());
        let caller = authenticate(&db, header(AUTHORIZATION.as_str()).as_deref(), dev).await?;
        super::list(&db, &caller, &thread_id).await
    }
    .await;
    respond(result, StatusCode::OK)
}
