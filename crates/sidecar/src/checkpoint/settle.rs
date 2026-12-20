//! Per-turn checkpoints of a sandbox workspace (M1A-012, PLAN-v2 §4.3 "Checkpoints").
//!
//! When a run settles (`RunFinished` with outcome `success`, or `interrupt`: the task waits on an
//! answer), the sandbox runner checkpoints `/workspace` before the `RunFinished` goes up:
//!
//! 1. a shadow-git commit ([`super::shadow`], M2B-011) in each git work tree of the workspace
//!    (the workspace itself when it is one, else each directory directly under it, as the clones
//!    of M4-003 are), all under the same ref `refs/sm/checkpoints/<thread>/<n>`;
//! 2. a backup of `/workspace` asked of the hub ([`BackupClient`]), which calls the Workspace
//!    DO's `backup` and records the checkpoint (`POST /v1/workspaces/{id}/checkpoints`,
//!    client-api.md), labelled `task:<task_id> turn:<n>`, `n` counting the task's settles;
//! 3. a `Checkpoint` TurnEvent (turn-event.md §4.8, kind `backup`) with the hub's checkpoint id,
//!    the backup handle, the shadow ref and the files changed. It is run-scoped, so it goes up
//!    just before the `RunFinished` that closes the run ([`with_checkpoints`]).
//!
//! A failed backup never fails the turn: the `Checkpoint` still goes up with the shadow commit
//! alone (kind `shadow_git`) when there is one, and a thread-scoped `Custom{name:
//! "checkpoint_failed"}` says what failed. The `local` host takes no such checkpoint
//! ([`Settler::for_host`]).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::turn_event::{
    Checkpoint, CheckpointKind, Custom, Envelope, Event, RunOutcome, is_valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use super::shadow;
use crate::host::{BoxFuture, HostKind};

/// The directory the hub backs up.
pub const WORKSPACE_DIR: &str = "/workspace";

/// How long a settle waits for the hub's backup before it reports it as failed.
pub const BACKUP_TIMEOUT: Duration = Duration::from_secs(120);

/// How many tasks' settle counts the turn file keeps (oldest dropped first).
const KEPT_TASKS: usize = 256;

/// What the runner asks the hub to back up and record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAsk {
    pub thread_id: String,
    pub task_id: String,
    /// The task's settle count, from 1.
    pub turn: u64,
    /// `task:<task_id> turn:<turn>`.
    pub label: String,
    /// The shadow ref every repo got, if the workspace has a git work tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The shadow commit of each work tree, by its directory under the workspace (`.` for the
    /// workspace itself).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commits: BTreeMap<String, String>,
}

/// The hub's answer: the checkpoint it recorded and the backup's handle id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupDone {
    pub checkpoint_id: String,
    pub backup_handle: String,
}

/// Asks the hub to back up `/workspace` (in the runner: `POST /v1/workspaces/{id}/checkpoints`
/// with the machine credential). An `Err` is a message for the user, without secrets.
pub trait BackupClient: Send + Sync {
    fn backup<'a>(&'a self, ask: &'a BackupAsk) -> BoxFuture<'a, Result<BackupDone, String>>;
}

/// The shadow commits of one settle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowCommits {
    pub git_ref: Option<String>,
    pub commits: BTreeMap<String, String>,
    pub files_changed: u64,
}

/// Takes a shadow commit of every git work tree of `root` for `thread`, all with the same
/// number (one higher than any that exists in any of them), so one ref names the turn.
/// No work tree: no commit and no ref.
pub fn shadow_commit_all(root: &Path, thread: &str, label: &str) -> anyhow::Result<ShadowCommits> {
    let trees = work_trees(root);
    if trees.is_empty() {
        return Ok(ShadowCommits::default());
    }
    let mut n = 1;
    for (_, dir) in &trees {
        if let Some(last) = shadow::list(dir, thread)?.into_iter().max() {
            n = n.max(last + 1);
        }
    }
    let mut out = ShadowCommits {
        git_ref: Some(shadow::checkpoint_ref(thread, n)),
        ..ShadowCommits::default()
    };
    for (name, dir) in &trees {
        let snapshot = shadow::take_numbered(dir, thread, n, Some(label))
            .map_err(|e| e.context(format!("shadow commit of {name}")))?;
        out.files_changed += snapshot.files_changed;
        out.commits.insert(name.clone(), snapshot.commit);
    }
    Ok(out)
}

/// The git work trees of a workspace: the workspace itself when it has a `.git`, else each
/// directory directly under it that has one, by name.
pub fn work_trees(root: &Path) -> Vec<(String, PathBuf)> {
    if root.join(".git").exists() {
        return vec![(".".to_owned(), root.to_path_buf())];
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut trees: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| entry.path().join(".git").exists())
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    trees.sort();
    trees
}

/// The settle count of each task, kept in a small JSON file so a runner that restarts (a wake)
/// goes on counting. Without a file it counts in memory.
struct Turns {
    file: Option<PathBuf>,
    counts: Mutex<Option<VecDeque<(String, u64)>>>,
}

impl Turns {
    fn next(&self, task_id: &str) -> u64 {
        let mut guard = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let counts = guard.get_or_insert_with(|| {
            self.file
                .as_deref()
                .and_then(|file| std::fs::read(file).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        let turn = match counts.iter_mut().find(|(task, _)| task == task_id) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                if counts.len() >= KEPT_TASKS {
                    counts.pop_front();
                }
                counts.push_back((task_id.to_owned(), 1));
                1
            }
        };
        if let Some(file) = &self.file
            && let Ok(bytes) = serde_json::to_vec(&*counts)
            && let Err(error) = std::fs::write(file, bytes)
        {
            tracing::warn!(%error, "could not save the checkpoint turn counts");
        }
        turn
    }
}

/// Takes the checkpoint of each settling run.
pub struct Settler {
    root: PathBuf,
    turns: Turns,
    client: Arc<dyn BackupClient>,
    timeout: Duration,
}

impl Settler {
    /// A settler for the workspace at `root`. `turns_file` keeps the tasks' settle counts.
    pub fn new(root: PathBuf, turns_file: Option<PathBuf>, client: Arc<dyn BackupClient>) -> Self {
        Self {
            root,
            turns: Turns {
                file: turns_file,
                counts: Mutex::new(None),
            },
            client,
            timeout: BACKUP_TIMEOUT,
        }
    }

    /// [`Settler::new`] in sandbox mode; `None` in local mode, which takes no backups.
    pub fn for_host(
        kind: HostKind,
        root: PathBuf,
        turns_file: Option<PathBuf>,
        client: Arc<dyn BackupClient>,
    ) -> Option<Self> {
        (kind == HostKind::Sandbox).then(|| Self::new(root, turns_file, client))
    }

    /// How long to wait for the hub's backup (default [`BACKUP_TIMEOUT`]).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The events that go up just before `finished` (a settling `RunFinished`, see
    /// [`settles`]): the `Checkpoint`, and a `Custom{checkpoint_failed}` when something failed.
    /// Anything else gets nothing.
    pub async fn settle(&self, finished: &Envelope) -> Vec<Envelope> {
        if !settles(finished) {
            return Vec::new();
        }
        let (Some(task_id), Some(run_id)) = (&finished.task_id, &finished.run_id) else {
            return Vec::new();
        };
        let thread_id = finished.thread_id.clone();
        let turn = self.turns.next(task_id);
        let label = format!("task:{task_id} turn:{turn}");

        let shadow = {
            let (root, thread, label) = (self.root.clone(), thread_id.clone(), label.clone());
            tokio::task::spawn_blocking(move || shadow_commit_all(&root, &thread, &label))
                .await
                .map_err(|e| format!("the shadow commit did not run: {e}"))
                .and_then(|taken| taken.map_err(|e| format!("{e:#}")))
        };
        let mut failures = Vec::new();
        let commits = match shadow {
            Ok(commits) => commits,
            Err(error) => {
                tracing::warn!(%error, %thread_id, %task_id, "no shadow commit for this turn");
                failures.push(format!("shadow commit: {error}"));
                ShadowCommits::default()
            }
        };

        let ask = BackupAsk {
            thread_id: thread_id.clone(),
            task_id: task_id.clone(),
            turn,
            label: label.clone(),
            git_ref: commits.git_ref.clone(),
            commits: commits.commits.clone(),
        };
        let backup = match tokio::time::timeout(self.timeout, self.client.backup(&ask)).await {
            Ok(Ok(done)) if is_valid_id(&done.checkpoint_id) && !done.backup_handle.is_empty() => {
                Ok(done)
            }
            Ok(Ok(_)) => Err("the hub answered without a checkpoint id or handle".to_owned()),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(format!(
                "the hub did not answer within {} s",
                self.timeout.as_secs()
            )),
        };

        let mut out = Vec::new();
        let at = |event: Event, run: bool| {
            Envelope::new(
                thread_id.clone(),
                run.then(|| task_id.clone()),
                run.then(|| run_id.clone()),
                finished.ts.clone(),
                event,
            )
        };
        let files_changed = commits.git_ref.is_some().then_some(commits.files_changed);
        match backup {
            Ok(done) => out.push(at(
                Event::Checkpoint(Checkpoint {
                    checkpoint_id: done.checkpoint_id,
                    kind: CheckpointKind::Backup,
                    git_ref: commits.git_ref.clone(),
                    backup_handle: Some(done.backup_handle),
                    label: Some(label.clone()),
                    files_changed,
                }),
                true,
            )),
            Err(error) => {
                tracing::warn!(%error, %thread_id, %task_id, "no backup for this turn");
                failures.push(format!("backup: {error}"));
                if let Some(git_ref) = &commits.git_ref {
                    out.push(at(
                        Event::Checkpoint(Checkpoint {
                            checkpoint_id: local_id(task_id, turn),
                            kind: CheckpointKind::ShadowGit,
                            git_ref: Some(git_ref.clone()),
                            backup_handle: None,
                            label: Some(label.clone()),
                            files_changed,
                        }),
                        true,
                    ));
                }
            }
        }
        if !failures.is_empty() {
            let value = json!({
                "task_id": task_id,
                "turn": turn,
                "label": label,
                "message": failures.join("; "),
            });
            out.push(at(
                Event::Custom(Custom {
                    name: Custom::CHECKPOINT_FAILED.to_owned(),
                    value: value.as_object().cloned().unwrap_or_else(Map::new),
                }),
                false,
            ));
        }
        out
    }
}

/// The id of a checkpoint the hub did not record (shadow commit only): `cpl_` and the task's
/// turn, cut to a valid id.
fn local_id(task_id: &str, turn: u64) -> String {
    let mut id = format!("cpl_{turn}_{task_id}");
    id.truncate(128);
    id
}

/// Whether `envelope` settles its task's run: `RunFinished` with outcome `success` (the task is
/// done) or `interrupt` (it waits on an answer).
pub fn settles(envelope: &Envelope) -> bool {
    matches!(
        &envelope.event,
        Event::RunFinished(finished)
            if matches!(finished.outcome, RunOutcome::Success { .. } | RunOutcome::Interrupt { .. })
    )
}

/// `envelopes` with each settling `RunFinished` preceded by its checkpoint events.
pub async fn with_checkpoints(settler: &Settler, envelopes: Vec<Envelope>) -> Vec<Envelope> {
    if !envelopes.iter().any(settles) {
        return envelopes;
    }
    let mut out = Vec::with_capacity(envelopes.len() + 2);
    for envelope in envelopes {
        if settles(&envelope) {
            out.extend(settler.settle(&envelope).await);
        }
        out.push(envelope);
    }
    out
}

/// The note a harness gets with the first prompt of each thread after a restore (see
/// [`Resync`]).
pub fn restore_note(checkpoint_id: &str, label: Option<&str>) -> String {
    let what = match label {
        Some(label) => format!("checkpoint {checkpoint_id} ({label})"),
        None => format!("checkpoint {checkpoint_id}"),
    };
    format!(
        "Note: the workspace was restored to {what} since your last turn. Files may differ from \
         what you remember; read them again before you rely on them."
    )
}

/// The runner's side of a restore (M1A-012). The hub restores `/workspace` into the running
/// sandbox, then writes the restored checkpoint (`<checkpoint_id> <label>`) to a marker file
/// outside it (`/home/runner/.sm-restored`, through the Workspace DO's `exec`). The runner reads
/// the marker before it hands a prompt to a harness: the first prompt of each thread after a
/// new restore carries [`restore_note`], so the agent re-reads the files it changed.
pub struct Resync {
    marker: PathBuf,
    told: Mutex<(String, Vec<String>)>,
}

impl Resync {
    pub fn new(marker: PathBuf) -> Self {
        Self {
            marker,
            told: Mutex::new((String::new(), Vec::new())),
        }
    }

    /// The note for `thread_id`'s next prompt, if the workspace was restored since that thread
    /// was last told.
    pub fn note_for(&self, thread_id: &str) -> Option<String> {
        let text = std::fs::read_to_string(&self.marker).ok()?;
        let text = text.trim();
        let (checkpoint_id, label) = match text.split_once(' ') {
            Some((id, label)) => (id, Some(label.trim()).filter(|l| !l.is_empty())),
            None => (text, None),
        };
        if !is_valid_id(checkpoint_id) {
            return None;
        }
        let mut told = self
            .told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if told.0 != text {
            *told = (text.to_owned(), Vec::new());
        }
        if told.1.iter().any(|t| t == thread_id) {
            return None;
        }
        told.1.push(thread_id.to_owned());
        Some(restore_note(checkpoint_id, label))
    }
}
