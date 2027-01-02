//! No recorder on this system.
use super::Look;
use std::path::PathBuf;

pub(super) fn available() -> bool {
    false
}
pub(super) async fn start(_id: String, _path: PathBuf) -> Result<(), String> {
    Err("none".to_owned())
}
pub(super) async fn look(_id: String) -> Option<Look> {
    None
}
pub(super) async fn stop(_id: String) {}
pub(super) async fn forget(_id: String) {}
