//! The `laelaps-page` Worker (IDEA-044): an idea's page while people write on it together. One Durable
//! Object per idea, its room, has the text as everybody sees it, puts what they type in one order and
//! tells the others (`room`, `shared_text`). What the room makes of it is saved as a version of the
//! idea, the same way as ever, so every wording stays.
//!
//! It is a Worker of its own because the hub's and the A2A Worker's bundles are near their budget. It has
//! no public URL: the hub hands it the two routes of people (`hub::a2a::forward`), and the A2A Worker asks
//! it to save before an agent reads the page, and to look once it wrote on it (`hub::ideas::live`).

pub mod room;

#[cfg(target_arch = "wasm32")]
mod durable;
#[cfg(target_arch = "wasm32")]
pub use durable::PageRoom;

#[cfg(target_arch = "wasm32")]
mod entry {
    use worker::{Context, Env, Request, Response, Result, event};

    #[event(fetch)]
    pub async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
        super::durable::route(req, env).await
    }
}
