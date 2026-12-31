//! The `laelaps-desk` Worker (APP-003): what happens to an app after a cloud task built it. Today that
//! is keeping a copy of it for people to open before anything goes live (`hub::apps`).
//!
//! It is a Worker of its own for two reasons. The hub's and the A2A Worker's bundles are near their
//! budget. And whatever will need a strong key to do for an app is done here and nowhere else: agents
//! and people ask the desk, and no key leaves it. For room, it also has the UI profile (`hub::uiprofile`).
//!
//! It has no public URL. The hub hands it the routes of people and the calls of agents
//! (`hub::a2a::forward`, `hub::fleet`), and the app Worker (crates/app-worker) asks it who may open what.

#[cfg(target_arch = "wasm32")]
mod entry {
    use axum::{body::Body, response::Response};
    use tower_service::Service;
    use worker::{Context, Env, HttpRequest, event};

    #[event(fetch)]
    pub async fn main(req: HttpRequest, env: Env, _ctx: Context) -> worker::Result<Response<Body>> {
        Ok(hub::worker::desk_router(env).call(req).await?)
    }
}
