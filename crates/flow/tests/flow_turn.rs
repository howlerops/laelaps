//! A flow run as TurnEvents (M5C-010), driven by the real engine.
//!
//! Each test runs a flow through [`Engine`], records the run's `state()` after every call,
//! and writes the recording as `crates/protocol/tests/golden/flow_turn/<case>/input.json`,
//! the input of `cargo test -p protocol --test golden_flow_turn`. Without `UPDATE_GOLDEN=1`
//! the recording must match the file, so the protocol golden always reflects the engine.
//!
//! The test also runs the recording through [`FlowTurnMapper`] and checks the result against
//! turn-event.md §5 (`validate_complete`), so an engine change that breaks the projection
//! fails here as well as in the golden.

use std::fs;
use std::path::PathBuf;

use flow::Flow;
use flow::engine::{Effects, Engine, MemoryFlowStore, StepFailure, StepOutcome, StepRef};
use flow::steps::human;
use protocol::mapping::acp_turn::validate_complete;
use protocol::mapping::flow_turn::{FlowState, FlowTurnMapper};
use protocol::turn_event::{
    Actor, ActorKind, Envelope, ResolvedOutcome, ThreadSeq, format_timestamp,
};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn ok(fields: Value) -> StepOutcome {
    StepOutcome::Succeeded(obj(fields))
}

fn exit(code: i64) -> StepOutcome {
    ok(json!({"exit_code": code, "stdout": "", "stderr": ""}))
}

fn at(effects: &Effects, id: &str, iteration: u32) -> StepRef {
    effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == id && s.step_ref.iteration == iteration)
        .unwrap_or_else(|| panic!("{id}#{iteration} was not started"))
        .step_ref
        .clone()
}

/// An engine run and the recording of its states.
struct Recorder {
    engine: Engine<MemoryFlowStore>,
    steps: Vec<Value>,
    now: u64,
}

impl Recorder {
    fn start(run: &str, yaml: &str, inputs: Value) -> (Self, Effects) {
        let mut engine = Engine::new(MemoryFlowStore::default());
        let effects = engine.start(run, flow(yaml), &obj(inputs), T0).unwrap();
        let mut recorder = Self {
            engine,
            steps: Vec::new(),
            now: T0,
        };
        let state = recorder.state();
        recorder.steps.push(json!({
            "op": "start",
            "ts": format_timestamp(T0),
            "author": {"kind": "user", "id": "jacob"},
            "state": state,
        }));
        (recorder, effects)
    }

    fn state(&self) -> Value {
        self.engine.state().unwrap()
    }

    fn observe(&mut self) {
        let state = self.state();
        self.steps.push(json!({
            "op": "observe",
            "ts": format_timestamp(self.now),
            "state": state,
        }));
    }

    fn tick(&mut self, ms: u64) -> u64 {
        self.now += ms;
        self.now
    }

    fn complete(&mut self, step: &StepRef, outcome: StepOutcome) -> Effects {
        let now = self.tick(1_000);
        let effects = self.engine.complete(step, outcome, now).unwrap();
        self.observe();
        effects
    }

    fn alarm(&mut self, at: u64) -> Effects {
        self.now = at;
        let effects = self.engine.alarm(at).unwrap();
        self.observe();
        effects
    }

    fn cancel(&mut self) -> Effects {
        let now = self.tick(1_000);
        let effects = self.engine.cancel(now).unwrap();
        self.observe();
        effects
    }

    /// An event of the agent task behind `step`, from its own thread.
    fn child(&mut self, step: &StepRef, child_thread: &str, delta: &str) {
        let now = self.tick(100);
        self.steps.push(json!({
            "op": "child_event",
            "ts": format_timestamp(now),
            "step_id": step.step_id,
            "iteration": step.iteration,
            "child_thread_id": child_thread,
            "event": {
                "v": 1,
                "seq": 3,
                "thread_id": child_thread,
                "task_id": "tk_child",
                "run_id": "run_1",
                "ts": format_timestamp(now),
                "event": {"type": "TextMessageContent", "message_id": "msg_1", "delta": delta},
            },
        }));
    }

    /// Writes or checks `input.json`, then maps it and checks §5.
    fn finish(self, case: &str) {
        let input = json!({
            "thread_id": "fr_review",
            "task_id": "tk_flow",
            "steps": self.steps,
        });
        let dir = golden_dir().join(case);
        let path = dir.join("input.json");
        let mut text = serde_json::to_string_pretty(&input).unwrap();
        text.push('\n');
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            fs::create_dir_all(&dir).unwrap();
            fs::write(&path, &text).unwrap();
        } else {
            let on_disk = fs::read_to_string(&path).unwrap_or_else(|e| {
                panic!("read {}: {e} (UPDATE_GOLDEN=1 writes it)", path.display())
            });
            assert_eq!(
                on_disk,
                text,
                "{case}: the engine's states differ from {} (UPDATE_GOLDEN=1 rewrites it)",
                path.display()
            );
        }
        let log = map(&input);
        if let Err(error) = validate_complete(&log) {
            panic!("{case}: violates turn-event.md §5: {error}");
        }
    }
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../protocol/tests/golden/flow_turn")
}

/// The same projection `golden_flow_turn` runs.
fn map(input: &Value) -> Vec<Envelope> {
    let mut mapper = FlowTurnMapper::new(
        input["thread_id"].as_str().unwrap(),
        input["task_id"].as_str().unwrap(),
    );
    let mut seq = ThreadSeq::new();
    let mut out = Vec::new();
    for step in input["steps"].as_array().unwrap() {
        let ts = step["ts"].as_str().unwrap();
        let produced = match step["op"].as_str().unwrap() {
            "start" => {
                let state: FlowState = serde_json::from_value(step["state"].clone()).unwrap();
                let author: Actor = serde_json::from_value(step["author"].clone()).unwrap();
                mapper.start(&state, author, ts)
            }
            "observe" => {
                let state: FlowState = serde_json::from_value(step["state"].clone()).unwrap();
                mapper.observe(&state, ts)
            }
            "child_event" => mapper.child_event(
                step["step_id"].as_str().unwrap(),
                step["iteration"].as_u64().unwrap() as u32,
                step["child_thread_id"].as_str().unwrap(),
                obj(step["event"].clone()),
                ts,
            ),
            other => panic!("unknown op {other}"),
        };
        out.extend(produced.into_iter().map(|e| seq.stamp(e).unwrap()));
    }
    out
}

fn answer(effects: &Effects, option: &str) -> StepOutcome {
    let gate = &effects.start[0].step;
    human::answer(
        gate,
        &ResolvedOutcome::Selected {
            option_id: option.into(),
        },
        "jacob",
    )
}

const REVIEW: &str = r#"
flow: review
inputs:
  repo: { type: string }
budget: { max_agent_tasks: 6, wall_clock: 2h }
steps:
  - id: both
    parallel:
      join: all
      branches:
        - id: docs
          steps:
            - id: write_docs
              agent: 'label:writer'
              prompt: 'Write the docs for {{inputs.repo}}'
        - id: code
          steps:
            - id: build
              run: cargo build
  - id: again
    loop: { until: 'steps.check.exit_code == 0', max_iterations: 3 }
    steps:
      - id: fix
        agent: 'label:worker'
        prompt: 'Fix, try {{iteration}}'
      - id: check
        run: cargo test
  - id: ship
    human: { prompt: 'Ship {{inputs.repo}}?', timeout: 1h, on_timeout: reject }
"#;

#[test]
fn parallel_loop_and_gate() {
    let (mut r, effects) = Recorder::start("fr_review", REVIEW, json!({"repo": "sm"}));
    let docs = at(&effects, "write_docs", 0);
    let build = at(&effects, "build", 0);
    r.complete(&build, exit(0));
    let effects = r.complete(&docs, ok(json!({"output": "docs written"})));

    // Two loop iterations: the first check fails.
    let fix = at(&effects, "fix", 1);
    r.child(&fix, "th_fix_1", "Looking at the failing test");
    let effects = r.complete(&fix, ok(json!({"output": "first fix"})));
    let effects = r.complete(&at(&effects, "check", 1), exit(1));
    let fix = at(&effects, "fix", 2);
    r.child(&fix, "th_fix_2", "Trying again");
    let effects = r.complete(&fix, ok(json!({"output": "second fix"})));
    let effects = r.complete(&at(&effects, "check", 2), exit(0));

    // The gate pauses the run until Jacob approves.
    let gate = at(&effects, "ship", 0);
    let outcome = answer(&effects, "approve");
    r.complete(&gate, outcome);
    assert_eq!(r.state()["status"], "succeeded");
    r.finish("parallel_loop_gate");
}

const TIMEOUT: &str = r#"
flow: review
steps:
  - id: ship
    human: { prompt: 'Ship it?', timeout: 2s, on_timeout: reject }
  - id: tell
    action: { name: notify, with: { text: 'approved: {{steps.ship.approved}}' } }
"#;

#[test]
fn gate_timed_out() {
    let (mut r, effects) = Recorder::start("fr_review", TIMEOUT, json!({}));
    let deadline = effects.alarm_at.expect("the gate's deadline");
    let effects = r.alarm(deadline);
    let tell = at(&effects, "tell", 0);
    r.complete(&tell, ok(json!({"output": {"text": "approved: false"}})));
    assert_eq!(r.state()["status"], "succeeded");
    r.finish("gate_timeout");
}

#[test]
fn cancelled_while_waiting_for_the_gate() {
    let (mut r, _) = Recorder::start("fr_review", TIMEOUT, json!({}));
    r.cancel();
    assert_eq!(r.state()["status"], "cancelled");
    r.finish("cancelled_at_gate");
}

const FLAKY: &str = r#"
flow: review
steps:
  - id: fix
    agent: 'label:worker'
    prompt: 'Fix it'
    retries: 1
"#;

#[test]
fn an_agent_retried_then_failed() {
    let (mut r, effects) = Recorder::start("fr_review", FLAKY, json!({}));
    let first = at(&effects, "fix", 0);
    let effects = r.complete(
        &first,
        StepOutcome::Failed(StepFailure::new("the model timed out", true)),
    );
    let retry_at = effects.alarm_at.expect("retry alarm");
    let effects = r.alarm(retry_at);
    let second = at(&effects, "fix", 0);
    r.complete(
        &second,
        StepOutcome::Failed(StepFailure::new("the tests still fail", false)),
    );
    assert_eq!(r.state()["status"], "failed");
    r.finish("agent_retry_failed");
}

#[test]
fn the_flow_actor_is_the_system() {
    let actor = protocol::mapping::flow_turn::flow_actor();
    assert_eq!(actor.kind, ActorKind::System);
    assert_eq!(actor.id, "flow");
}
