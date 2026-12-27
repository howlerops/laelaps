//! A real Teumi (0.1.20+) playing a script (its `mock` provider with `TEUMI_MOCK_SCRIPT`,
//! docs/MOCK_SCRIPT.md there) against the runner's bridge: the AGENTS.md cases of M4-014e end
//! to end, in a no-questions workspace as cloud workspaces are.
//!
//! The test needs the `teumi` binary. It looks for it in `TEUMI_BIN` and passes with a note when
//! it is missing, so a machine without Teumi stays green; CI downloads the pinned release
//! (.github/workflows/rust.yml). No model is asked: the script is the model. `HOME` is an empty
//! temp dir, so no real sign-in or setting of the machine is read.
//!
//! The person (this test) says no, then yes, to writes of AGENTS.md; the yes is recorded with
//! the file's content; a later edit is asked about again; a shell command's write never changes it
//! without a yes; and one command that writes AGENTS.md and commits it is stopped
//! by Laelaps' commit hook, since that content had no yes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use protocol::tunnel::{Actor, ActorKind, Command, ContentPart, Outcome};
use protocol::turn_event::{
    Envelope, Event, InterruptKind, InterruptResolved, ResolvedOutcome, RunOutcome, UserMessage,
};
use serde_json::{Value, json};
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

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The script: one run per prompt, in the order the test sends them.
fn script() -> Value {
    let bash = |command: &str| json!({ "tool": "bash", "args": { "command": command } });
    json!({ "runs": [
        { "prompt": "Improve the readme", "turns": [
            { "calls": [{ "tool": "edit",
                "args": { "path": "README.md", "old_string": "# Demo\n", "new_string": "# Demo\n\nHow to run it.\n" },
                "expect": ["replaced 1 occurrence"] }] },
            { "text": "README.md says how to run it." } ] },
        { "prompt": "Write the rules, I will say no", "turns": [
            { "calls": [{ "tool": "write", "args": { "path": "AGENTS.md", "content": "Be brief.\n" },
                "expect": ["denied by the user"] }] },
            { "text": "Then I leave AGENTS.md alone." } ] },
        { "prompt": "Write the rules, I will say yes", "turns": [
            { "calls": [{ "tool": "write", "args": { "path": "AGENTS.md", "content": "Be brief.\n" },
                "expect": ["wrote"] }] },
            { "calls": [{ "tool": "edit",
                "args": { "path": "AGENTS.md", "old_string": "Be brief.", "new_string": "Be brief and kind." },
                "expect": ["replaced 1 occurrence"] }] },
            { "text": "AGENTS.md has the rules." } ] },
        { "prompt": "Commit the approved rules", "turns": [
            { "calls": [bash("git add README.md AGENTS.md && git commit -q -m 'Rules and readme' && echo committed")] },
            { "text": "Committed." } ] },
        { "prompt": "Change the rules from the shell, I will say no", "turns": [
            { "calls": [bash("sed -i 's/kind/loud/' AGENTS.md")] },
            { "text": "Asked." } ] },
        { "prompt": "Change and commit the rules in one go", "turns": [
            { "calls": [bash("sed -i 's/kind/sneaky/' AGENTS.md && git commit -q -am sneak; echo done")] },
            { "text": "Tried." } ] }
    ] })
}

struct Harness {
    feed: CommandFeed,
    events: mpsc::UnboundedReceiver<SinkItem>,
    log: Vec<Envelope>,
    task: u32,
    _child: tokio::process::Child,
}

impl Harness {
    fn hub_event(&mut self, event: impl Into<Event>) {
        let task = format!("tk_{}", self.task);
        self.log.push(Envelope::new(
            "th_1",
            Some(task),
            None,
            "2023-11-14T22:13:20.000Z",
            event,
        ));
    }

    fn prompt(&mut self, text: &str) {
        self.task += 1;
        let message = format!("msg_{}", self.task);
        let parts = vec![ContentPart::Text { text: text.into() }];
        self.hub_event(UserMessage {
            message_id: message.clone(),
            parts: parts.clone(),
            author: user(),
        });
        self.feed.send(Command::Prompt {
            thread_id: "th_1".into(),
            task_id: format!("tk_{}", self.task),
            message_id: message,
            parts,
            author: user(),
            fleet_token: None,
        });
    }

    /// The envelopes up to the run's end: `RunFinished` (success or a question) or `RunError`.
    async fn run_end(&mut self) -> Vec<Envelope> {
        let mut got = Vec::new();
        loop {
            match timeout(STEP, self.events.recv()).await {
                Ok(Some(SinkItem::Events(envelopes))) => {
                    for envelope in envelopes {
                        let end =
                            matches!(envelope.event, Event::RunFinished(_) | Event::RunError(_));
                        self.log.push(envelope.clone());
                        got.push(envelope);
                        if end {
                            return got;
                        }
                    }
                }
                Ok(Some(SinkItem::Failure(failure))) => panic!("command failed: {failure:?}"),
                Ok(None) => panic!("the bridge stopped; got {got:#?}"),
                Err(_) => panic!("timed out; got {got:#?}"),
            }
        }
    }

    /// The question the run stopped on; panics on anything else.
    async fn question(&mut self) -> protocol::turn_event::Interrupt {
        let events = self.run_end().await;
        events
            .iter()
            .find_map(|e| match &e.event {
                Event::Interrupt(interrupt) => Some((**interrupt).clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("a question; got {events:#?}"))
    }

    /// The run ended well; panics on an error (a script step that went another way).
    async fn success(&mut self) {
        let events = self.run_end().await;
        let last = events.last().expect("an end");
        assert!(
            matches!(&last.event, Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Success { .. })),
            "the run ended well: {events:#?}"
        );
    }

    /// The run's end, answering no to any question it stops on first.
    async fn denied_if_asked(&mut self) -> bool {
        let ended = self.run_end().await;
        let asked = ended.iter().find_map(|e| match &e.event {
            Event::Interrupt(interrupt) => Some((**interrupt).clone()),
            _ => None,
        });
        match asked {
            Some(asked) => {
                self.answer(&asked, &option(&asked, "deny"));
                self.success().await;
                true
            }
            None => {
                let last = ended.last().expect("an end");
                assert!(
                    matches!(&last.event, Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Success { .. })),
                    "{ended:#?}"
                );
                false
            }
        }
    }

    fn answer(&mut self, interrupt: &protocol::turn_event::Interrupt, option: &str) {
        self.hub_event(InterruptResolved {
            interrupt_id: interrupt.interrupt_id.clone(),
            outcome: ResolvedOutcome::Selected {
                option_id: option.into(),
            },
            resolved_by: user(),
        });
        self.feed.send(Command::Approval {
            thread_id: "th_1".into(),
            task_id: format!("tk_{}", self.task),
            interrupt_id: interrupt.interrupt_id.clone(),
            outcome: Outcome::Selected {
                option_id: option.into(),
            },
            resolved_by: user(),
        });
    }
}

/// The option of a question for a yes (`allow`) or a no (`deny`), by its ACP kind.
fn option(interrupt: &protocol::turn_event::Interrupt, kind: &str) -> String {
    use protocol::turn_event::PermissionOptionKind as Kind;
    let wanted: &[Kind] = if kind == "allow" {
        &[Kind::AllowOnce, Kind::AllowAlways]
    } else {
        &[Kind::RejectOnce, Kind::RejectAlways]
    };
    let options = interrupt.options.as_ref().expect("options");
    wanted
        .iter()
        .find_map(|want| options.iter().find(|o| o.kind == *want))
        .map(|o| o.option_id.clone())
        .unwrap_or_else(|| panic!("an option for {kind}: {interrupt:#?}"))
}

#[tokio::test]
async fn teumi_asks_for_every_agents_md_change_and_laelaps_keeps_unapproved_ones_out() {
    let Some(bin) = teumi_bin() else {
        eprintln!("teumi not found (set TEUMI_BIN): skipping");
        return;
    };
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    let repo = repo_dir.path().canonicalize().unwrap();
    let approvals = state.path().join("instruction-approvals");
    let hooks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/workspace/git-hooks");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Laelaps test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    // Laelaps' commit hook, as the image sets it for every repo (core.hooksPath in /etc/gitconfig).
    git(
        &repo,
        &[
            "config",
            "core.hooksPath",
            hooks.canonicalize().unwrap().to_str().unwrap(),
        ],
    );
    let script_path = state.path().join("script.json");
    std::fs::write(&script_path, serde_json::to_vec(&script()).unwrap()).unwrap();
    // SAFETY: this file has one test, and it sets the variable before it starts anything. The
    // commands the agent runs are the bridge's terminals, children of this process.
    unsafe { std::env::set_var("SM_INSTRUCTION_APPROVALS", &approvals) };

    let mut child = tokio::process::Command::new(&bin)
        .args(["acp", "--provider", "mock"])
        .current_dir(&repo)
        .env("HOME", home.path())
        .env("TEUMI_MOCK_SCRIPT", &script_path)
        .env_remove("TEUMI_DEFAULT_PROVIDER")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn teumi acp");
    let reader = child.stdout.take().unwrap();
    let writer = child.stdin.take().unwrap();
    let store = Arc::new(
        Store::open_with_clock(state.path(), Arc::new(ManualClock::new(T0))).expect("store"),
    );
    let mut config = Config::new("mch_1", "agt_teumi", &repo);
    // A cloud workspace: no questions, but instruction writes are still asked (M4-014e).
    config.auto_approve = true;
    config.instruction_approvals = Some(approvals.clone());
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
    tokio::spawn(bridge.run());
    let mut h = Harness {
        feed,
        events,
        log: Vec::new(),
        task: 0,
        _child: child,
    };
    let agents = repo.join("AGENTS.md");
    let blob = |text: &[u8]| sidecar::repo::instructions::blob_id(text);
    let approved = || sidecar::repo::instructions::approved(&approvals);

    // 1. Any other file: no question in a no-questions workspace.
    h.prompt("Improve the readme");
    h.success().await;
    assert!(
        std::fs::read_to_string(repo.join("README.md"))
            .unwrap()
            .contains("How to run it.")
    );

    // 2. A no: nothing written, nothing recorded.
    h.prompt("Write the rules, I will say no");
    let asked = h.question().await;
    assert_eq!(asked.kind, InterruptKind::Approval);
    h.answer(&asked, &option(&asked, "deny"));
    h.success().await;
    assert!(!agents.exists(), "a no writes nothing");
    assert!(approved().is_empty());

    // 3. A yes, then the edit of the approved file is asked about again; the yes is recorded
    // with what the file holds at the end.
    h.prompt("Write the rules, I will say yes");
    let asked = h.question().await;
    h.answer(&asked, &option(&asked, "allow"));
    let again = h.question().await;
    h.answer(&again, &option(&again, "allow"));
    h.success().await;
    assert_eq!(
        std::fs::read_to_string(&agents).unwrap(),
        "Be brief and kind.\n"
    );
    let list = approved();
    assert!(
        list.iter()
            .any(|(path, id)| path == &agents && id == &blob(b"Be brief and kind.\n")),
        "{list:?}"
    );

    // 4. The approved content commits through Laelaps' hook.
    h.prompt("Commit the approved rules");
    h.success().await;
    assert!(git(&repo, &["log", "--format=%s"]).contains("Rules and readme"));

    // 5. A shell command's write (Teumi 0.1.20 refuses redirects and asks about other shell
    // writes, taking the change back on a no): AGENTS.md is unchanged either way.
    h.prompt("Change the rules from the shell, I will say no");
    let asked = h.denied_if_asked().await;
    eprintln!("the shell write was asked about: {asked}");
    assert_eq!(
        std::fs::read_to_string(&agents).unwrap(),
        "Be brief and kind.\n"
    );

    // 6. One command that writes and commits at once gets past Teumi (modron, Dec 26); Laelaps'
    // commit hook refuses the commit, since that content had no yes.
    h.prompt("Change and commit the rules in one go");
    h.denied_if_asked().await;
    assert!(
        !git(&repo, &["log", "--format=%s"]).contains("sneak"),
        "the hook kept the unapproved AGENTS.md out of the commits"
    );
}
