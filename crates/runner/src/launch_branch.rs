//! The work branch of a workspace that was started ahead of its task (M7-020). The hub starts one
//! while the person still types, so its clones wait on a branch of no meaning. When the task is sent
//! the hub leaves the task's work branch in [`FILE`] (`hub::workspaces::early::BRANCH_SCRIPT`), then
//! queues the task. The runner looks for it at the first task that comes, and moves the clones
//! (`sidecar::repo::settle`) before the agent starts.
//!
//! The file goes away once the clones were moved: a restart in the middle does it again, and one
//! after it never touches a clone an agent has worked in.

use std::path::{Path, PathBuf};

use sidecar::repo::Readiness;

/// In the runner's state folder (`SM_STATE_DIR`, `/home/runner/.sm`).
pub const FILE: &str = "launch-branch";
/// The feature of the runner's hello that says it looks there.
pub const FEATURE: &str = "launch_branch";

/// Moves the clones under `root` to the branch the hub left, if it left one. `None`: it left none.
pub fn settle(state_dir: &Path, root: &Path, run_as: Option<String>) -> Option<Readiness> {
    let file: PathBuf = state_dir.join(FILE);
    let branch = std::fs::read_to_string(&file).ok()?;
    let gone = move || {
        if let Err(error) = std::fs::remove_file(&file) {
            tracing::warn!(%error, "could not remove the launch branch's file");
        }
    };
    Some(sidecar::repo::settle_from_env(
        root.to_owned(),
        state_dir.join("repos"),
        run_as,
        branch.trim().to_owned(),
        gone,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_hubs_file_is_used_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(settle(dir.path(), dir.path(), None).is_none(), "no file");
        std::fs::write(dir.path().join(FILE), "sm/fix-login").unwrap();
        let mut moved = settle(dir.path(), dir.path(), None).expect("a file");
        moved.wait().await;
        assert!(!dir.path().join(FILE).exists());
        assert!(settle(dir.path(), dir.path(), None).is_none());
    }
}
