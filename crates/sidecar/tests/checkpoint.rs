//! M1A-012: the sandbox runner's per-turn checkpoint (`sidecar::checkpoint::Settler`), against
//! real temporary git repositories and a fake hub. A settling run (finished, or waiting on an
//! interrupt) gets a shadow commit of each work tree, a backup asked of the hub with the label
//! `task:<id> turn:<n>`, and a `Checkpoint` event with the backup handle and the shadow ref,
//! inside the run; a failed backup is reported and the turn still settles; local mode does
//! nothing.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use protocol::mapping::acp_turn::SequenceValidator;
use protocol::turn_event::{CheckpointKind, Custom, Envelope, Event};
use serde_json::{Value, json};
use sidecar::checkpoint::shadow;
use sidecar::checkpoint::{
    BackupAsk, BackupClient, BackupDone, Settler, settles, with_checkpoints,
};
use sidecar::host::{BoxFuture, HostKind};
use tempfile::TempDir;

/// What the fake hub does with an ask.
#[derive(Clone, Copy)]
enum Hub {
    Answers,
    Refuses,
    Hangs,
}

/// A fake hub: records each ask and answers `cp_<n>` / `bak-<n>`, refuses, or never answers.
struct FakeHub {
    mode: Hub,
    asks: Mutex<Vec<BackupAsk>>,
}

impl FakeHub {
    fn new(mode: Hub) -> Arc<Self> {
        Arc::new(Self {
            mode,
            asks: Mutex::new(Vec::new()),
        })
    }

    fn asks(&self) -> Vec<BackupAsk> {
        self.asks.lock().unwrap().clone()
    }
}

impl BackupClient for FakeHub {
    fn backup<'a>(&'a self, ask: &'a BackupAsk) -> BoxFuture<'a, Result<BackupDone, String>> {
        let n = {
            let mut asks = self.asks.lock().unwrap();
            asks.push(ask.clone());
            asks.len()
        };
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                Hub::Answers => Ok(BackupDone {
                    checkpoint_id: format!("cp_{n}"),
                    backup_handle: format!("bak-{n}"),
                }),
                Hub::Refuses => {
                    Err("the hub refused the backup (HTTP 409): workspace is stopped".to_owned())
                }
                Hub::Hangs => std::future::pending().await,
            }
        })
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf-8")
        .trim()
        .to_owned()
}

/// A workspace as M4-003 makes it: one clone per repo under the root, and a plain directory.
fn workspace() -> TempDir {
    let root = TempDir::new().expect("tempdir");
    for name in ["api", "web"] {
        let dir = root.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.name", "Test"]);
        git(&dir, &["config", "user.email", "test@example.com"]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
    }
    fs::create_dir_all(root.path().join("notes")).unwrap();
    fs::write(root.path().join("notes/todo.md"), "x\n").unwrap();
    root
}

fn envelope(value: Value) -> Envelope {
    serde_json::from_value(value).expect("an envelope")
}

fn user_message(task: &str) -> Envelope {
    envelope(json!({
        "v": 1, "seq": 0, "thread_id": "th_1", "task_id": task, "run_id": null,
        "ts": "2026-12-20T10:00:00.000Z",
        "event": {"type": "UserMessage", "message_id": format!("m_{task}"),
                  "parts": [{"type": "text", "text": "go"}],
                  "author": {"kind": "user", "id": "u_1"}}
    }))
}

fn run_started(task: &str, run: &str) -> Envelope {
    envelope(json!({
        "v": 1, "seq": 0, "thread_id": "th_1", "task_id": task, "run_id": run,
        "ts": "2026-12-20T10:00:01.000Z",
        "event": {"type": "RunStarted", "reason": "prompt"}
    }))
}

fn finished(task: &str, run: &str, outcome: Value) -> Envelope {
    envelope(json!({
        "v": 1, "seq": 0, "thread_id": "th_1", "task_id": task, "run_id": run,
        "ts": "2026-12-20T10:00:02.000Z",
        "event": {"type": "RunFinished", "outcome": outcome}
    }))
}

fn success(task: &str, run: &str) -> Envelope {
    finished(task, run, json!({"type": "success"}))
}

fn settler(root: &Path, hub: &Arc<FakeHub>) -> Settler {
    Settler::new(root.to_path_buf(), None, hub.clone())
}

fn checkpoint_of(envelope: &Envelope) -> &protocol::turn_event::Checkpoint {
    match &envelope.event {
        Event::Checkpoint(checkpoint) => checkpoint,
        other => panic!("not a Checkpoint: {other:?}"),
    }
}

#[tokio::test]
async fn a_settled_run_is_shadow_committed_backed_up_and_checkpointed_inside_the_run() {
    let root = workspace();
    let hub = FakeHub::new(Hub::Answers);
    let settler = settler(root.path(), &hub);
    fs::write(root.path().join("api/a.txt"), "two\n").unwrap();

    let batch = vec![run_started("tk_1", "run_1"), success("tk_1", "run_1")];
    let out = with_checkpoints(&settler, batch).await;

    // The backup was asked with the turn's label and the shadow commits of both repos.
    let asks = hub.asks();
    assert_eq!(asks.len(), 1);
    let ask = &asks[0];
    assert_eq!(ask.thread_id, "th_1");
    assert_eq!(ask.task_id, "tk_1");
    assert_eq!(ask.turn, 1);
    assert_eq!(ask.label, "task:tk_1 turn:1");
    assert_eq!(ask.git_ref.as_deref(), Some("refs/sm/checkpoints/th_1/1"));
    assert_eq!(
        ask.commits.keys().map(String::as_str).collect::<Vec<_>>(),
        ["api", "web"],
        "each work tree, not the plain directory"
    );
    for (dir, commit) in &ask.commits {
        let repo = root.path().join(dir);
        assert_eq!(
            &git(&repo, &["rev-parse", "refs/sm/checkpoints/th_1/1"]),
            commit
        );
        let message = git(&repo, &["log", "-1", "--format=%s", commit]);
        assert_eq!(message, "sm checkpoint 1: task:tk_1 turn:1");
    }
    // The user's branches and index are untouched by the shadow commit.
    assert_eq!(
        git(&root.path().join("api"), &["status", "--porcelain"]),
        "M a.txt"
    );

    // The Checkpoint goes up inside the run, just before its RunFinished.
    assert_eq!(out.len(), 3);
    assert!(matches!(out[0].event, Event::RunStarted(_)));
    assert!(settles(&out[2]));
    let checkpoint = checkpoint_of(&out[1]);
    assert_eq!(out[1].task_id.as_deref(), Some("tk_1"));
    assert_eq!(out[1].run_id.as_deref(), Some("run_1"));
    assert_eq!(checkpoint.checkpoint_id, "cp_1");
    assert_eq!(checkpoint.kind, CheckpointKind::Backup);
    assert_eq!(checkpoint.backup_handle.as_deref(), Some("bak-1"));
    assert_eq!(
        checkpoint.git_ref.as_deref(),
        Some("refs/sm/checkpoints/th_1/1")
    );
    assert_eq!(checkpoint.label.as_deref(), Some("task:tk_1 turn:1"));
    assert_eq!(
        checkpoint.files_changed,
        Some(2),
        "a.txt in each repo, first checkpoint"
    );

    // The log a client sees is valid: the run-scoped Checkpoint is inside an open run.
    let mut log = vec![user_message("tk_1")];
    log.extend(out);
    let mut validator = SequenceValidator::new();
    for envelope in &log {
        validator.push(envelope).expect("a valid sequence");
    }
    validator.finish().expect("the task ended");
}

#[tokio::test]
async fn a_task_waiting_on_an_interrupt_has_settled_and_each_settle_is_a_turn() {
    let root = workspace();
    let hub = FakeHub::new(Hub::Answers);
    let settler = settler(root.path(), &hub);

    let paused = finished(
        "tk_1",
        "run_1",
        json!({"type": "interrupt", "interrupt_ids": ["int_1"]}),
    );
    let out = with_checkpoints(&settler, vec![paused]).await;
    assert_eq!(out.len(), 2, "the interrupt wait settles the run");
    assert_eq!(
        checkpoint_of(&out[0]).label.as_deref(),
        Some("task:tk_1 turn:1")
    );

    fs::write(root.path().join("web/b.txt"), "new\n").unwrap();
    let out = with_checkpoints(&settler, vec![success("tk_1", "run_2")]).await;
    let checkpoint = checkpoint_of(&out[0]);
    assert_eq!(out[0].run_id.as_deref(), Some("run_2"));
    assert_eq!(checkpoint.label.as_deref(), Some("task:tk_1 turn:2"));
    assert_eq!(
        checkpoint.git_ref.as_deref(),
        Some("refs/sm/checkpoints/th_1/2")
    );
    assert_eq!(checkpoint.files_changed, Some(1), "only web/b.txt changed");
    assert_eq!(hub.asks()[1].label, "task:tk_1 turn:2");

    // A new task counts from 1 again; the thread's shadow refs go on.
    let out = with_checkpoints(&settler, vec![success("tk_2", "run_3")]).await;
    let checkpoint = checkpoint_of(&out[0]);
    assert_eq!(checkpoint.label.as_deref(), Some("task:tk_2 turn:1"));
    assert_eq!(
        checkpoint.git_ref.as_deref(),
        Some("refs/sm/checkpoints/th_1/3")
    );
}

#[tokio::test]
async fn a_failed_backup_is_reported_and_the_turn_still_settles() {
    let root = workspace();
    let hub = FakeHub::new(Hub::Refuses);
    let settler = settler(root.path(), &hub);

    let out = with_checkpoints(&settler, vec![success("tk_1", "run_1")]).await;
    assert_eq!(out.len(), 3);
    // The shadow commit stands on its own.
    let checkpoint = checkpoint_of(&out[0]);
    assert_eq!(checkpoint.kind, CheckpointKind::ShadowGit);
    assert_eq!(checkpoint.backup_handle, None);
    assert_eq!(
        checkpoint.git_ref.as_deref(),
        Some("refs/sm/checkpoints/th_1/1")
    );
    assert!(protocol::turn_event::is_valid_id(&checkpoint.checkpoint_id));
    // The failure is reported, thread-scoped, with the hub's reason.
    let Event::Custom(custom) = &out[1].event else {
        panic!("expected the failure report, got {:?}", out[1].event);
    };
    assert_eq!(custom.name, Custom::CHECKPOINT_FAILED);
    assert_eq!(out[1].task_id, None);
    assert_eq!(out[1].run_id, None);
    assert_eq!(custom.value["task_id"], "tk_1");
    assert_eq!(custom.value["turn"], 1);
    let message = custom.value["message"].as_str().unwrap();
    assert!(message.contains("workspace is stopped"), "{message}");
    // The run's own end is unchanged and last.
    assert_eq!(out[2], success("tk_1", "run_1"));

    let mut validator = SequenceValidator::new();
    let mut log = vec![user_message("tk_1"), run_started("tk_1", "run_1")];
    log.extend(out);
    for envelope in &log {
        validator.push(envelope).expect("a valid sequence");
    }
}

#[tokio::test]
async fn a_hub_that_does_not_answer_is_a_failed_backup_not_a_stuck_turn() {
    let root = TempDir::new().unwrap();
    let hub = FakeHub::new(Hub::Hangs);
    let settler = settler(root.path(), &hub).with_timeout(Duration::from_millis(50));

    let out = with_checkpoints(&settler, vec![success("tk_1", "run_1")]).await;
    // No work tree: no shadow commit and no Checkpoint, only the report and the end.
    assert_eq!(out.len(), 2);
    let Event::Custom(custom) = &out[0].event else {
        panic!("expected the failure report");
    };
    assert!(
        custom.value["message"]
            .as_str()
            .unwrap()
            .contains("did not answer")
    );
    assert!(settles(&out[1]));
}

#[tokio::test]
async fn a_workspace_without_git_is_still_backed_up() {
    let root = TempDir::new().unwrap();
    fs::write(root.path().join("notes.md"), "x\n").unwrap();
    let hub = FakeHub::new(Hub::Answers);
    let out = with_checkpoints(&settler(root.path(), &hub), vec![success("tk_1", "run_1")]).await;
    let checkpoint = checkpoint_of(&out[0]);
    assert_eq!(checkpoint.kind, CheckpointKind::Backup);
    assert_eq!(checkpoint.git_ref, None);
    assert_eq!(checkpoint.files_changed, None);
    assert!(hub.asks()[0].commits.is_empty());
}

#[tokio::test]
async fn runs_that_did_not_settle_and_other_events_get_nothing() {
    let root = workspace();
    let hub = FakeHub::new(Hub::Answers);
    let settler = settler(root.path(), &hub);
    let errored = envelope(json!({
        "v": 1, "seq": 0, "thread_id": "th_1", "task_id": "tk_1", "run_id": "run_1",
        "ts": "2026-12-20T10:00:02.000Z",
        "event": {"type": "RunError", "reason": "cancelled", "message": "stopped"}
    }));
    let batch = vec![run_started("tk_1", "run_1"), errored];
    let out = with_checkpoints(&settler, batch.clone()).await;
    assert_eq!(out, batch);
    assert!(hub.asks().is_empty());
    assert!(
        shadow::list(&root.path().join("api"), "th_1")
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn the_local_host_takes_no_backups() {
    let root = workspace();
    let hub = FakeHub::new(Hub::Answers);
    let local = Settler::for_host(
        HostKind::Local,
        root.path().to_path_buf(),
        None,
        hub.clone(),
    );
    assert!(local.is_none(), "local mode installs no settler");
    let sandbox = Settler::for_host(
        HostKind::Sandbox,
        root.path().to_path_buf(),
        None,
        hub.clone(),
    );
    assert!(sandbox.is_some());
}

#[tokio::test]
async fn turn_counts_survive_a_runner_restart() {
    let root = workspace();
    let state = TempDir::new().unwrap();
    let turns = state.path().join("checkpoint-turns.json");
    let hub = FakeHub::new(Hub::Answers);

    let first = Settler::new(root.path().to_path_buf(), Some(turns.clone()), hub.clone());
    with_checkpoints(
        &first,
        vec![finished(
            "tk_1",
            "run_1",
            json!({"type": "interrupt", "interrupt_ids": ["int_1"]}),
        )],
    )
    .await;
    drop(first);
    // A wake starts a new runner process; the task's next settle is its turn 2.
    let second = Settler::new(root.path().to_path_buf(), Some(turns), hub.clone());
    let out = with_checkpoints(&second, vec![success("tk_1", "run_2")]).await;
    assert_eq!(
        checkpoint_of(&out[0]).label.as_deref(),
        Some("task:tk_1 turn:2")
    );
}
