//! IDEA-044: an idea's page while people write on it together (client-api.md §5.21, "Writing at once").
//!
//! The page has a room (crates/page-worker), a Durable Object that puts what people type in one order.
//! What is typed there becomes a version of the idea when the writing pauses, when somebody is done, and
//! before an agent reads the page. The room saves like anybody ([`super::Writer::save_with`]); nothing
//! here writes for it.
//!
//! This is the A2A Worker's end: it has the room save before an agent looks ([`FLUSH`]), and tells it
//! that somebody saved past it ([`LOOK`]). Without the room's Worker both do nothing, and the page is
//! written the way it was before.

/// The service binding to the page Worker, on the hub and the A2A Worker.
pub const PAGE_BINDING: &str = "PAGE";
/// The room saves what isn't a version yet.
pub const FLUSH: &str = "flush";
/// The room takes in what was saved past it.
pub const LOOK: &str = "look";

/// The tools that read or write the page, before which the room saves.
pub fn needs_the_page(tool: &str) -> bool {
    matches!(
        tool,
        "idea_read" | "idea_save_page" | "idea_bring_back" | "idea_detour"
    )
}

/// Asks the room of `idea_id` to [`FLUSH`] or [`LOOK`]. A room that can't be reached is logged: the page
/// is then what was last saved, as it would be with nobody writing.
#[cfg(target_arch = "wasm32")]
pub async fn ask_room(env: &worker::Env, idea_id: &str, what: &str) {
    let Ok(service) = env.service(PAGE_BINDING) else {
        return;
    };
    let mut init = worker::RequestInit::new();
    init.with_method(worker::Method::Post);
    let url = format!("https://page.internal/internal/ideas/{idea_id}/{what}");
    match service.fetch(url, Some(init)).await {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => {
            worker::console_error!("the room of {idea_id}: {what}: {}", response.status())
        }
        Err(error) => worker::console_error!("the room of {idea_id}: {what}: {error}"),
    }
}
