//! A real Teumi playing a script (its `mock` provider, docs/MOCK_SCRIPT.md there) against the
//! runner's bridge: what a person changes while it works (pieces 32 and 34). A task that began
//! with no questions asks again from the moment the mode is changed, also in the middle of a run;
//! the effort changes; and a message sent while it works reaches it at its next step, once.
//!
//! It looks for the `teumi` binary in `TEUMI_BIN` and passes with a note when it is missing, or when
//! it is a release from before it took these (0.1.20 and older). No model is asked, and `HOME` is an
//! empty temp dir, so no real sign-in or setting of the machine is read.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use protocol::tunnel::{Actor, ActorKind, Command, ContentPart, Outcome};
use protocol::turn_event::{
    ActivityType, Envelope, Event, Interrupt, InterruptResolved, PermissionOptionKind,
    ResolvedOutcome, RunOutcome, StopReason, UserMessage,
};
use serde_json::{Value, json};
use sidecar::bridge::{
    Bridge, CommandFeed, Config, MemoryCommands, MemorySink, SequentialGenerator, SinkItem,
};
use sidecar::store::{ManualClock, Store};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(20);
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

/// More files than Teumi tells with their text (20): from 0.1.22 it names them all at the step's end.
const MANY: &str = "for n in $(seq 1 30); do echo x > made_$n.txt; done; echo made";

/// The script: one run per prompt. Each `sleep` is the time in which the person changes something.
fn script() -> Value {
    let wait = |run: &str| {
        let command = format!("touch {run}.started; sleep 3; echo waited");
        json!({ "calls": [{ "tool": "bash", "args": { "command": command }, "expect": ["waited"] }] })
    };
    let write = |path: &str| json!({ "calls": [{ "tool": "write", "args": { "path": path, "content": "x\n" }, "expect": ["wrote"] }] });
    // The same failing test for ever: Teumi (from 0.1.21) stops it and asks for the person's word.
    let test = json!({ "tool": "bash", "args": { "command": "echo '1 failed'; exit 1" } });
    let mut circles = vec![json!({ "calls": [test] }); 6];
    circles.push(json!({ "text": "Which database should the test use?" }));
    let plan = |one: &str, two: &str| {
        let item = |text: &str, status: &str| json!({ "text": text, "done_criteria": "it is there", "status": status });
        json!({ "calls": [{ "tool": "plan", "args": { "op": "set", "items": [item("Read it", one), item("Fix it", two)] } }] })
    };
    json!({ "runs": [
        { "prompt": "First", "turns": [write("first.txt"), { "text": "Wrote it." }] },
        { "prompt": "Second", "turns": [wait("second"), write("second.txt"), { "text": "Wrote it too." }] },
        { "prompt": "Third", "turns": [wait("third"), write("third.txt"), { "text": "And the third." }] },
        { "prompt": "Fourth", "turns": circles },
        { "prompt": "Fifth", "turns": [plan("active", "pending"), plan("done", "active"),
            plan("done", "done"), { "text": "It passes now." }] },
        { "prompt": "Sixth", "turns": [{ "calls": [{ "tool": "bash", "args": { "command": MANY } }] },
            { "text": "Made them." }] }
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

    /// The envelopes up to and with the first that `ends`.
    async fn until(&mut self, what: &str, ends: impl Fn(&Event) -> bool) -> Vec<Envelope> {
        let mut got = Vec::new();
        loop {
            match timeout(STEP, self.events.recv()).await {
                Ok(Some(SinkItem::Events(envelopes))) => {
                    let mut ended = false;
                    for envelope in envelopes {
                        ended |= ends(&envelope.event);
                        self.log.push(envelope.clone());
                        got.push(envelope);
                    }
                    if ended {
                        return got;
                    }
                }
                Ok(Some(SinkItem::Failure(failure))) => panic!("command failed: {failure:?}"),
                Ok(None) => panic!("the bridge stopped before {what}; got {got:#?}"),
                Err(_) => panic!("timed out before {what}; got {got:#?}"),
            }
        }
    }

    async fn run_end(&mut self) -> Vec<Envelope> {
        self.until("the run's end", |e| {
            matches!(e, Event::RunFinished(_) | Event::RunError(_))
        })
        .await
    }

    /// The run's end, which has to be a good one and without a question.
    async fn success(&mut self) -> Vec<Envelope> {
        let events = self.run_end().await;
        assert!(
            matches!(&events.last().expect("an end").event, Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Success { .. })),
            "the run ended well: {events:#?}"
        );
        events
    }

    /// The question the run stops on.
    async fn question(&mut self) -> Interrupt {
        let events = self.run_end().await;
        events
            .iter()
            .find_map(|e| match &e.event {
                Event::Interrupt(interrupt) => Some((**interrupt).clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("a question; got {events:#?}"))
    }

    fn allow(&mut self, interrupt: &Interrupt) {
        let options = interrupt.options.as_ref().expect("options");
        let option = options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            .expect("a yes for this once")
            .option_id
            .clone();
        self.hub_event(InterruptResolved {
            interrupt_id: interrupt.interrupt_id.clone(),
            outcome: ResolvedOutcome::Selected {
                option_id: option.clone(),
            },
            resolved_by: user(),
        });
        self.feed.send(Command::Approval {
            thread_id: "th_1".into(),
            task_id: format!("tk_{}", self.task),
            interrupt_id: interrupt.interrupt_id.clone(),
            outcome: Outcome::Selected { option_id: option },
            resolved_by: user(),
        });
    }

    fn pick(&mut self, mode: Option<&str>, option: Option<(&str, &str)>) {
        self.feed.send(Command::SessionConfig {
            thread_id: "th_1".into(),
            mode_id: mode.map(str::to_owned),
            config: option.map(|(id, value)| protocol::tunnel::SessionConfigChange {
                id: id.into(),
                value: json!(value),
            }),
        });
    }

    /// Everything the thread's `session` state said so far, newest last.
    fn session_says(&self) -> String {
        let states: Vec<Value> = self
            .log
            .iter()
            .filter(|e| matches!(e.event, Event::StateDelta(_) | Event::StateSnapshot(_)))
            .map(|e| serde_json::to_value(&e.event).expect("json"))
            .collect();
        Value::from(states).to_string()
    }
}

#[tokio::test]
async fn what_a_person_changes_while_teumi_works_counts_at_once() {
    let Some(bin) = teumi_bin() else {
        eprintln!("teumi not found (set TEUMI_BIN): skipping");
        return;
    };
    let home = TempDir::new().unwrap();
    let state = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let work = work.path().canonicalize().unwrap();
    // Teumi names the files a command changed in a git repository.
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&work)
        .status()
        .is_ok_and(|status| status.success());
    let script_path = state.path().join("script.json");
    std::fs::write(&script_path, serde_json::to_vec(&script()).unwrap()).unwrap();
    let mut child = tokio::process::Command::new(&bin)
        .args(["acp", "--provider", "mock"])
        .current_dir(&work)
        .env("HOME", home.path())
        .env("TEUMI_MOCK_SCRIPT", &script_path)
        .env_remove("TEUMI_DEFAULT_PROVIDER")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn teumi acp");
    let (reader, writer) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
    let store = Arc::new(
        Store::open_with_clock(state.path(), Arc::new(ManualClock::new(T0))).expect("store"),
    );
    // As a cloud workspace starts it: no questions, and the person may change that.
    let mut config = Config::new("mch_1", "agt_teumi", &work);
    config.auto_approve = true;
    config.picks_file = Some(state.path().join("picks.json"));
    let (sink, events) = MemorySink::new();
    let (commands, feed) = MemoryCommands::new();
    let ids = Arc::new(SequentialGenerator::new());
    let bridge = Bridge::connect(config, reader, writer, store, ids, sink, commands);
    tokio::spawn(bridge.run());
    let mut h = Harness {
        feed,
        events,
        log: Vec::new(),
        task: 0,
        _child: child,
    };
    let wrote = |name: &str| work.join(name).exists();
    // The command the script sleeps in has begun: what follows comes in the middle of the run.
    let working = async |run: &str| {
        let started = work.join(format!("{run}.started"));
        timeout(STEP, async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the command began");
    };

    // 1. No questions.
    h.prompt("First");
    h.success().await;
    assert!(wrote("first.txt"));
    if !h.session_says().contains("\"effort\"") {
        eprintln!("this teumi is from before it took changes in the middle of a task: skipping");
        return;
    }

    // 2. While it works, the person wants to be asked, and less thinking: its very next write asks.
    h.prompt("Second");
    working("second").await;
    h.pick(Some("default"), None);
    h.pick(None, Some(("effort", "low")));
    let asked = h.question().await;
    assert!(!wrote("second.txt"), "nothing is written before the yes");
    h.allow(&asked);
    h.success().await;
    assert!(wrote("second.txt"));
    let kept =
        std::fs::read_to_string(state.path().join("picks.json")).expect("kept for a restart");
    assert!(kept.contains("default") && kept.contains("low"), "{kept}");

    // 3. The next message is still asked about, until the person says otherwise while that
    // question waits; then a message it gets at its next step, with no question again.
    h.prompt("Third");
    let asked = h.question().await;
    assert!(!work.join("third.started").exists());
    h.pick(Some("bypassPermissions"), None);
    h.allow(&asked);
    working("third").await;
    h.feed.send(Command::Steer {
        thread_id: "th_1".into(),
        task_id: "tk_3".into(),
        message_id: "msg_note".into(),
        parts: vec![ContentPart::Text {
            text: "Use tabs".into(),
        }],
        author: user(),
    });
    let rest = h.success().await;
    // Once, and before the step it took next.
    let place = |found: &dyn Fn(&Event) -> bool| -> Vec<usize> {
        let at = rest.iter().enumerate().filter(|(_, e)| found(&e.event));
        at.map(|(place, _)| place).collect()
    };
    let delivered = place(&|e| matches!(e, Event::Custom(c) if c.name == "steer_delivered"));
    let next = place(&|e| matches!(e, Event::ToolCallStart(_)));
    assert_eq!(delivered.len(), 1, "{rest:#?}");
    assert!(delivered[0] < next[0], "{rest:#?}");
    assert!(wrote("third.txt"), "its own work goes on");

    // 4. It goes round in circles, so it stops itself: the task waits for the person, and is not
    // done. This is what the words in `TEUMI_PAUSED` (protocol, acp_turn.rs) are held to: when it
    // fails with a newer Teumi, that Teumi says it in another way.
    let stop = |events: &[Envelope]| {
        events.iter().find_map(|e| match &e.event {
            Event::RunFinished(run) => match run.outcome {
                RunOutcome::Success { stop_reason } => stop_reason,
                RunOutcome::Interrupt { .. } => None,
            },
            _ => None,
        })
    };
    h.prompt("Fourth");
    let end = h.success().await;
    assert_eq!(stop(&end), Some(StopReason::NeedsPerson), "{end:#?}");
    h.prompt("Fifth");
    let end = h.success().await;
    assert_eq!(stop(&end), Some(StopReason::EndTurn), "{end:#?}");
    // Its plan, as the page's checklist reads it: each change says the whole plan.
    let plans: Vec<Vec<String>> = end
        .iter()
        .filter_map(|e| match &e.event {
            Event::Activity(a) if a.activity_type == ActivityType::Plan => a.content.as_ref(),
            _ => None,
        })
        .map(|content| {
            let entries = content["entries"].as_array().into_iter().flatten();
            entries
                .map(|e| format!("{}: {}", e["content"], e["status"]).replace('"', ""))
                .collect()
        })
        .collect();
    let plan = |one: &str, two: &str| vec![format!("Read it: {one}"), format!("Fix it: {two}")];
    let told = [
        plan("in_progress", "pending"),
        plan("completed", "in_progress"),
        plan("completed", "completed"),
    ];
    assert_eq!(plans, told, "{end:#?}");

    // 6. A command changes 30 files: the step's end names every one, with none counted as more.
    // Teumi tells changes in a git repository only.
    h.prompt("Sixth");
    let end = h.success().await;
    let named = end.iter().find_map(|e| match &e.event {
        Event::ToolCallEnd(tool) => tool.files.clone(),
        _ => None,
    });
    if !git {
        eprintln!("git missing: the step's names are not checked");
        return;
    }
    let Some(named) = named else {
        let version = std::process::Command::new(&bin).arg("--version").output();
        let version = version.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let version = version.unwrap_or_default();
        assert!(
            ["0.1.20", "0.1.21"].iter().any(|v| version.contains(v)),
            "a Teumi from 0.1.22 names the files a step changed: {version} {end:#?}"
        );
        eprintln!("teumi {version} names no changed files: skipping the rest");
        return;
    };
    assert_eq!((named.files.len(), named.more), (30, 0), "{named:?}");
    assert!(
        named.files.iter().any(|f| f.path == "made_30.txt" && f.new),
        "{named:?}"
    );
}
