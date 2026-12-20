//! M1A-012, the runner's side of sandbox checkpoints: the hub client that asks for each turn's
//! backup, the settle hook on the tunnel sink, and the restore note for the harness.
//!
//! - [`HubBackups`] posts each settle's [`BackupAsk`] to `POST /v1/workspaces/{id}/checkpoints`
//!   on the hub (`http://hub.internal` from the sandbox) with the machine credential; the hub
//!   backs up `/workspace` through the Workspace DO and records the checkpoint.
//! - [`install`] sets a [`Settler`] on the tunnel sink (sandbox mode with `SM_WORKSPACE_ID`
//!   only), so every settling `RunFinished` goes up after its `Checkpoint`.
//! - [`note_restore`] adds the restore note to the first prompt of each thread after the hub
//!   restored a checkpoint into the sandbox ([`RESTORED_MARKER`]).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use protocol::tunnel::{Command, ContentPart};
use serde_json::Value;
use sidecar::bridge::IncomingCommand;
use sidecar::checkpoint::{BackupAsk, BackupClient, BackupDone, Resync, Settler};
use sidecar::host::{BoxFuture, HostKind};

use crate::login::Login;
use crate::tunnel::TunnelSink;

/// The workspace id the hub gives a sandbox runner (`SM_WORKSPACE_ID`, no secret).
pub const WORKSPACE_ID_ENV: &str = "SM_WORKSPACE_ID";
/// Where the hub writes the checkpoint it restored (`<checkpoint_id> <label>`), outside
/// `/workspace` and the runner's state; kept in step with `hub::checkpoints::RESTORED_MARKER`.
pub const RESTORED_MARKER: &str = "/home/runner/.sm-restored";
/// The file under the state directory that keeps each task's settle count.
pub const TURNS_FILE: &str = "checkpoint-turns.json";
/// How long one backup request may take (the settler gives up a little later).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(110);
/// The most of an error body that goes into a message.
const MAX_ERROR_CHARS: usize = 200;

/// Asks the hub for each turn's backup over HTTP, with the machine credential.
pub struct HubBackups {
    url: String,
    credential: String,
    http: reqwest::Client,
}

impl HubBackups {
    /// The client for `workspace_id` on the hub at `hub` (an `http(s)://` base URL).
    pub fn new(hub: &str, workspace_id: &str, credential: &str) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            url: checkpoints_url(hub, workspace_id),
            credential: credential.to_owned(),
            http,
        })
    }

    async fn post(&self, ask: &BackupAsk) -> Result<BackupDone, String> {
        let response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.credential)
            .json(ask)
            .send()
            .await
            .map_err(|e| format!("the hub could not be reached: {}", e.without_url()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| format!("the hub's answer could not be read: {}", e.without_url()))?;
        parse_answer(status.as_u16(), &body)
    }
}

impl BackupClient for HubBackups {
    fn backup<'a>(&'a self, ask: &'a BackupAsk) -> BoxFuture<'a, Result<BackupDone, String>> {
        Box::pin(self.post(ask))
    }
}

/// `<hub>/v1/workspaces/<id>/checkpoints`.
pub fn checkpoints_url(hub: &str, workspace_id: &str) -> String {
    format!(
        "{}/v1/workspaces/{workspace_id}/checkpoints",
        hub.trim_end_matches('/')
    )
}

/// The hub's answer to a backup ask: `201 {checkpoint_id, backup_handle, ...}`, or an error
/// body whose `message` becomes the error.
pub fn parse_answer(status: u16, body: &str) -> Result<BackupDone, String> {
    if (200..300).contains(&status) {
        return serde_json::from_str(body)
            .map_err(|e| format!("the hub's answer is not a checkpoint: {e}"));
    }
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.chars().take(MAX_ERROR_CHARS).collect());
    Err(format!(
        "the hub refused the backup (HTTP {status}): {message}"
    ))
}

/// Sets the per-turn checkpoint on `sink` in sandbox mode when the hub gave the workspace id
/// (`SM_WORKSPACE_ID`). `root` is the workspace, `state_dir` the runner's state. Does nothing
/// otherwise.
pub fn install(
    sink: &TunnelSink,
    kind: HostKind,
    root: PathBuf,
    state_dir: PathBuf,
    login: &Login,
) {
    let Some(workspace_id) = std::env::var(WORKSPACE_ID_ENV)
        .ok()
        .filter(|id| hub::workspace_do::valid_workspace_id(id))
    else {
        tracing::info!("no per-turn checkpoints: SM_WORKSPACE_ID is not set");
        return;
    };
    let client = match HubBackups::new(&login.hub, &workspace_id, &login.credential) {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "no per-turn checkpoints: no HTTP client");
            return;
        }
    };
    if let Some(settler) = Settler::for_host(
        kind,
        root,
        Some(state_dir.join(TURNS_FILE)),
        Arc::new(client),
    ) {
        sink.set_settler(Arc::new(settler));
        let _ = RESYNC.set(Resync::new(PathBuf::from(RESTORED_MARKER)));
    }
}

static RESYNC: OnceLock<Resync> = OnceLock::new();

/// Adds the restore note to a `prompt` or `dispatch` when the hub restored a checkpoint since
/// its thread was last told (sandbox mode only; nothing otherwise).
pub fn note_restore(command: &mut IncomingCommand) {
    if let Some(resync) = RESYNC.get() {
        add_note(resync, command);
    }
}

/// [`note_restore`] with an explicit [`Resync`].
pub fn add_note(resync: &Resync, command: &mut IncomingCommand) {
    let (thread_id, parts) = match &mut command.command {
        Command::Prompt {
            thread_id, parts, ..
        }
        | Command::Dispatch {
            thread_id, parts, ..
        } => (thread_id.as_str(), parts),
        _ => return,
    };
    if let Some(note) = resync.note_for(thread_id) {
        parts.insert(0, ContentPart::Text { text: note });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::tunnel::{Actor, ActorKind};
    use sidecar::bridge::Origin;

    #[test]
    fn the_url_and_answers_are_read_as_the_hub_writes_them() {
        assert_eq!(
            checkpoints_url("http://hub.internal/", "ws_1"),
            "http://hub.internal/v1/workspaces/ws_1/checkpoints"
        );
        let done = parse_answer(
            201,
            r#"{"checkpoint_id":"cp_1","backup_handle":"bak-1","checkpoint":{}}"#,
        )
        .unwrap();
        assert_eq!(done.checkpoint_id, "cp_1");
        assert_eq!(done.backup_handle, "bak-1");
        let refused = parse_answer(
            409,
            r#"{"error":{"code":"invalid_state","message":"workspace is stopped"}}"#,
        )
        .unwrap_err();
        assert!(refused.contains("409") && refused.contains("workspace is stopped"));
    }

    #[test]
    fn the_first_prompt_of_each_thread_after_a_restore_carries_the_note() {
        let dir = tempfile::TempDir::new().unwrap();
        let marker = dir.path().join("restored");
        let resync = Resync::new(marker.clone());
        let prompt = |thread: &str| IncomingCommand {
            seq: 1,
            idempotency_key: "k".to_owned(),
            command: Command::Prompt {
                thread_id: thread.to_owned(),
                task_id: "tk_1".to_owned(),
                message_id: "m_1".to_owned(),
                parts: vec![ContentPart::Text {
                    text: "go on".to_owned(),
                }],
                author: Actor {
                    kind: ActorKind::User,
                    id: "u".to_owned(),
                    name: None,
                    device_id: None,
                },
                fleet_token: None,
            },
            origin: Origin::Hub,
        };
        let parts = |command: &IncomingCommand| match &command.command {
            Command::Prompt { parts, .. } => parts.len(),
            _ => 0,
        };

        let mut first = prompt("th_1");
        add_note(&resync, &mut first);
        assert_eq!(parts(&first), 1, "no restore yet: nothing added");

        std::fs::write(&marker, "cp_1 task:tk_1 turn:1\n").unwrap();
        let mut second = prompt("th_1");
        add_note(&resync, &mut second);
        assert_eq!(parts(&second), 2);
        let Command::Prompt { parts: p, .. } = &second.command else {
            unreachable!()
        };
        assert!(matches!(&p[0], ContentPart::Text { text } if text.contains("cp_1")));

        let mut third = prompt("th_1");
        add_note(&resync, &mut third);
        assert_eq!(parts(&third), 1, "told once per restore");
        let mut other = prompt("th_2");
        add_note(&resync, &mut other);
        assert_eq!(parts(&other), 2, "each thread is told");

        std::fs::write(&marker, "cp_2 task:tk_1 turn:2\n").unwrap();
        let mut after = prompt("th_1");
        add_note(&resync, &mut after);
        assert_eq!(parts(&after), 2, "a new restore tells the thread again");
    }
}
