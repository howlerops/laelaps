//! Workspace checkpoints (M1A-012, PLAN-v2 §4.3 "Checkpoints").
//!
//! Each time a run settles, the sandbox runner takes a shadow-git commit and asks the hub to back
//! up `/workspace` (`sidecar::checkpoint::settle`). The hub calls the Workspace DO's `backup`,
//! records the checkpoint in D1 (`checkpoints`, migration 0042), and keeps the last
//! [`backup::KEEP`] = 20 unnamed ones per workspace: older ones have their backup deleted from
//! R2 (`deleteBackup`) and their row removed. Named checkpoints (made by an admin) are kept.
//!
//! A restore puts a checkpoint's backup back into the running sandbox (`restoreBackup`), then
//! re-syncs the runner: it writes the checkpoint to a marker file in the sandbox through the
//! Workspace DO's `exec` ([`backup::RESTORED_MARKER`]), and the runner adds a note to each
//! thread's next prompt so the harness reads its files again.
//!
//! Routes (served by the A2A Worker, [`routes`]; the hub forwards them):
//!
//! | Route | Auth |
//! | --- | --- |
//! | `POST /v1/workspaces/{id}/checkpoints` `{thread_id, task_id, turn, label, git_ref?, commits?}` | the workspace's sandbox machine credential: a turn checkpoint, `201 {checkpoint_id, backup_handle, checkpoint}` |
//! | `POST /v1/workspaces/{id}/checkpoints` `{name}` | session token, admin; audited: a named checkpoint |
//! | `GET /v1/workspaces/{id}/checkpoints` | session token, viewer: newest first |
//! | `POST /v1/workspaces/{id}/checkpoints/{checkpoint_id}/restore` | session token, admin; audited |

pub mod backup;

#[cfg(target_arch = "wasm32")]
pub mod routes;

pub use self::backup::{
    KEEP, MachineCaller, RESTORED_MARKER, WORKSPACE_DIR, create_named, list, machine_caller, prune,
    record_turn, restore,
};
