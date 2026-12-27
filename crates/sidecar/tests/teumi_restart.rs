//! A real Teumi (0.1.20+) on its `mock` provider, as a cloud workspace's task runs it, across a
//! sleep: the bridge and Teumi stop, a new bridge and a new Teumi start on the same state and the
//! same home (the sleep backup keeps both), and the next message on the thread must start and
//! finish a run, after the bridge reattaches Teumi's session (Dec 27 live run: a second message
//! after a wake never ran).
//!
//! Needs `TEUMI_BIN`, as `teumi_scripted.rs` does; passes with a note when it is missing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use protocol::tunnel::{Actor, ActorKind, Command, ContentPart};
use protocol::turn_event::{Event, RunOutcome};
use serde_json::json;
use sidecar::bridge::{
    Bridge, CommandFeed, Config, MemoryCommands, MemorySink, SequentialGenerator, SinkItem,
};
use sidecar::store::{ManualClock, Store};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(60);
const T0: u64 = 1_700_000_000_000;

fn teumi_bin() -> Option<PathBuf> {
    std::env::var_os("TEUMI_BIN")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

fn user() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_1".into(),
        name: None,
        device_id: Some("dev_1".into()),
    }
}

struct Running {
    feed: CommandFeed,
    events: mpsc::UnboundedReceiver<SinkItem>,
    child: tokio::process::Child,
    bridge: tokio::task::JoinHandle<()>,
}

/// Teumi and a bridge over it, on `state` and `home`, in `repo`.
fn start(bin: &Path, repo: &Path, state: &Path, home: &Path, script: &Path) -> Running {
    let mut child = tokio::process::Command::new(bin)
        .args(["acp", "--provider", "mock"])
        .current_dir(repo)
        .env("HOME", home)
        .env("TEUMI_MOCK_SCRIPT", script)
        .env_remove("TEUMI_DEFAULT_PROVIDER")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn teumi acp");
    let reader = child.stdout.take().unwrap();
    let writer = child.stdin.take().unwrap();
    let store =
        Arc::new(Store::open_with_clock(state, Arc::new(ManualClock::new(T0))).expect("store"));
    let mut config = Config::new("mch_1", "agt_teumi", repo);
    config.auto_approve = true;
    let (sink, events) = MemorySink::new();
    let (commands, feed) = MemoryCommands::new();
    let bridge = Bridge::connect(
        config,
        reader,
        writer,
        store,
        Arc::new(SequentialGenerator::new()),
        sink,
        commands,
    );
    let bridge = tokio::spawn(async move {
        let _ = bridge.run().await;
    });
    Running {
        feed,
        events,
        child,
        bridge,
    }
}

impl Running {
    fn prompt(&self, task: &str, text: &str) {
        self.feed.send(Command::Prompt {
            thread_id: "th_1".into(),
            task_id: task.into(),
            message_id: format!("msg_{task}"),
            parts: vec![ContentPart::Text { text: text.into() }],
            author: user(),
            fleet_token: None,
        });
    }

    /// The run of `task` started and ended well; panics with what came otherwise.
    async fn ran(&mut self, task: &str) {
        let mut started = false;
        let mut got = Vec::new();
        loop {
            match timeout(STEP, self.events.recv()).await {
                Ok(Some(SinkItem::Events(envelopes))) => {
                    for envelope in envelopes {
                        let mine = envelope.task_id.as_deref() == Some(task);
                        got.push(envelope.event.clone());
                        match &envelope.event {
                            Event::RunStarted(_) if mine => started = true,
                            Event::RunFinished(f) if mine => {
                                assert!(started, "{task} finished without starting: {got:#?}");
                                assert!(
                                    matches!(f.outcome, RunOutcome::Success { .. }),
                                    "{task} ended well: {got:#?}"
                                );
                                return;
                            }
                            Event::RunError(_) if mine => panic!("{task} failed: {got:#?}"),
                            _ => {}
                        }
                    }
                }
                Ok(Some(SinkItem::Failure(failure))) => panic!("command failed: {failure:?}"),
                Ok(None) => panic!("the bridge stopped; got {got:#?}"),
                Err(_) => panic!("{task} timed out (started: {started}); got {got:#?}"),
            }
        }
    }

    /// Stops the bridge and Teumi, as the container's stop does.
    async fn stop(mut self) {
        self.bridge.abort();
        let _ = self.bridge.await;
        let _ = self.child.kill().await;
        drop(self.feed);
    }
}

#[tokio::test]
async fn a_message_after_a_restart_runs_on_teumis_reattached_session() {
    let Some(bin) = teumi_bin() else {
        eprintln!("teumi not found (set TEUMI_BIN): skipping");
        return;
    };
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    let repo = repo_dir.path().canonicalize().unwrap();
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    // Each Teumi process plays its own script from the start: one run each.
    let script = home.path().join("first.json");
    let again = home.path().join("again.json");
    let runs = |prompt: &str, text: &str| json!({ "runs": [{ "prompt": prompt, "turns": [{ "text": text }] }] });
    std::fs::write(
        &script,
        serde_json::to_vec(&runs("run the demo", "Demo ran.")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        &again,
        serde_json::to_vec(&runs("run the demo again", "Demo ran again.")).unwrap(),
    )
    .unwrap();

    let mut first = start(&bin, &repo, state.path(), home.path(), &script);
    first.prompt("tk_1", "run the demo");
    first.ran("tk_1").await;
    first.stop().await;

    // The wake: the same state and home, a new Teumi and a new bridge.
    let mut woken = start(&bin, &repo, state.path(), home.path(), &again);
    woken.prompt("tk_2", "run the demo again");
    woken.ran("tk_2").await;
    woken.stop().await;
}

/// Copies `from` into `to` with modes and times kept, as the sleep backup and its restore do.
fn copy_tree(from: &Path, to: &Path) {
    let ok = std::process::Command::new("cp")
        .arg("-a")
        .arg(from)
        .arg(to)
        .status()
        .expect("cp")
        .success();
    assert!(ok, "copy {}", from.display());
}

/// As a real sleep does it: Teumi's home and the bridge's state are copied while Teumi still
/// runs (its session open, any lock files it holds included), Teumi is killed, and the wake
/// starts on the copy. The next message must start soon, not after a minute (Dec 27 live run:
/// the woken workspace slept again 66 s after the wake with the message never started).
#[tokio::test]
async fn a_message_after_a_wake_on_files_copied_while_teumi_ran_starts_at_once() {
    let Some(bin) = teumi_bin() else {
        eprintln!("teumi not found (set TEUMI_BIN): skipping");
        return;
    };
    let root = TempDir::new().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (home, state, repo) = (root.join("home"), root.join("state"), root.join("repo"));
    for dir in [&home, &state, &repo] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    let scripts = root.join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let (script, again) = (scripts.join("first.json"), scripts.join("again.json"));
    let runs = |prompt: &str, text: &str| json!({ "runs": [{ "prompt": prompt, "turns": [{ "text": text }] }] });
    std::fs::write(
        &script,
        serde_json::to_vec(&runs("run the demo", "Demo ran.")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        &again,
        serde_json::to_vec(&runs("run the demo again", "Demo ran again.")).unwrap(),
    )
    .unwrap();

    let mut first = start(&bin, &repo, &state, &home, &script);
    first.prompt("tk_1", "run the demo");
    first.ran("tk_1").await;
    // The backup, while Teumi is still up.
    let copy = root.join("backup");
    std::fs::create_dir_all(&copy).unwrap();
    for dir in [&home, &state, &repo] {
        copy_tree(dir, &copy);
    }
    let listing = std::process::Command::new("find")
        .arg(copy.join("home"))
        .args(["-name", "*lock*"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    eprintln!("lock files in the backup: {listing:?}");
    first.stop().await;
    // The wake: a new container, the backup restored in place.
    for dir in [&home, &state, &repo] {
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::rename(copy.join(dir.file_name().unwrap()), dir).unwrap();
    }

    let began = std::time::Instant::now();
    let mut woken = start(&bin, &repo, &state, &home, &again);
    woken.prompt("tk_2", "run the demo again");
    woken.ran("tk_2").await;
    let took = began.elapsed();
    eprintln!("the woken message took {took:?}");
    assert!(
        took < Duration::from_secs(20),
        "the woken message took {took:?}: something waits after a wake"
    );
    woken.stop().await;
}
