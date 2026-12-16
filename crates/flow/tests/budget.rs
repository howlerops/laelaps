//! Budgets across a flow run (M5C-009): dollars from a usage source, wall clock, agent
//! tasks and loop iterations are checked before each step; past a limit the run stops with
//! the reason; a subflow gets what is left.

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use flow::budget::{self, UsageSource};
use flow::engine::{
    Effects, Engine, MemoryFlowStore, RunStatus, StepFailure, StepOutcome, StepRef, StepStatus,
};
use flow::{Flow, FlowError};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;
const MIN: u64 = 60_000;

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

fn engine() -> Engine<MemoryFlowStore> {
    Engine::new(MemoryFlowStore::default())
}

fn ok(fields: Value) -> StepOutcome {
    match fields {
        Value::Object(map) => StepOutcome::Succeeded(map),
        other => panic!("not an object: {other}"),
    }
}

fn exit(code: i64) -> StepOutcome {
    ok(json!({"exit_code": code, "stdout": "", "stderr": ""}))
}

fn only(effects: &Effects, id: &str) -> StepRef {
    let ids: Vec<_> = effects.start.iter().map(|s| &s.step_ref.step_id).collect();
    assert_eq!(ids, [id], "started");
    effects.start[0].step_ref.clone()
}

fn error(e: &Engine<MemoryFlowStore>) -> String {
    e.store()
        .run
        .as_ref()
        .unwrap()
        .error
        .clone()
        .unwrap_or_default()
}

/// Runs a future that never waits (the fakes answer at once).
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("the fake usage source never waits"),
    }
}

/// A usage source for tests: the dollars it is set to, or an error.
struct FakeUsage {
    usd: Cell<f64>,
    down: Cell<bool>,
}

impl FakeUsage {
    fn new(usd: f64) -> Self {
        Self {
            usd: Cell::new(usd),
            down: Cell::new(false),
        }
    }
}

impl UsageSource for FakeUsage {
    async fn usd_spent(&self, run_id: &str) -> Result<f64, String> {
        assert_eq!(run_id, "r");
        if self.down.get() {
            Err("the usage store did not answer".into())
        } else {
            Ok(self.usd.get())
        }
    }
}

const TWO_AGENTS: &str = r#"
flow: t
budget: { usd: 1 }
steps:
  - id: a
    agent: 'label:worker'
    prompt: one
  - id: b
    agent: 'label:worker'
    prompt: two
"#;

#[test]
fn dollars_from_the_usage_source_are_checked_before_the_next_step() {
    let mut e = engine();
    let usage = FakeUsage::new(0.0);
    let a = only(
        &e.start("r", flow(TWO_AGENTS), &Map::new(), T0).unwrap(),
        "a",
    );

    // Under the limit: the next step starts.
    usage.usd.set(0.4);
    let enforced = block_on(budget::enforce(&mut e, &usage, T0 + 1_000)).unwrap();
    assert!(enforced.effects.start.is_empty() && enforced.usage_error.is_none());
    assert_eq!(enforced.effects.status, RunStatus::Running);
    let b = only(
        &e.complete(&a, ok(json!({"output": "x"})), T0 + 2_000)
            .unwrap(),
        "b",
    );
    assert_eq!(e.spent(T0 + 2_000).unwrap().usd, 0.4);

    // Past it while b runs: the run stops at once and b is cancelled.
    usage.usd.set(1.25);
    let enforced = block_on(budget::enforce(&mut e, &usage, T0 + 3_000)).unwrap();
    assert_eq!(enforced.effects.status, RunStatus::Failed);
    assert_eq!(enforced.effects.cancel, std::slice::from_ref(&b));
    assert_eq!(error(&e), "budget: spent $1.25 of the $1.00 limit");
    assert_eq!(
        e.store().steps[&("b".into(), 0)].status,
        StepStatus::Cancelled
    );
    // b's late result changes nothing.
    let late = e
        .complete(&b, ok(json!({"output": "y"})), T0 + 4_000)
        .unwrap();
    assert_eq!(late.status, RunStatus::Failed);
}

#[test]
fn spending_past_the_limit_stops_the_run_before_its_next_step() {
    let mut e = engine();
    let a = only(
        &e.start("r", flow(TWO_AGENTS), &Map::new(), T0).unwrap(),
        "a",
    );
    // The host hands the engine the figure before the event.
    e.set_usd_spent(1.0);
    let effects = e
        .complete(&a, ok(json!({"output": "x"})), T0 + 1_000)
        .unwrap();
    assert!(effects.start.is_empty(), "b must not start");
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(error(&e), "budget: spent $1.00 of the $1.00 limit");
    assert!(!e.store().steps.contains_key(&("b".into(), 0)));
    // a finished before the limit was seen; its result stays.
    assert_eq!(
        e.store().steps[&("a".into(), 0)].status,
        StepStatus::Succeeded
    );
}

#[test]
fn a_usage_source_that_fails_keeps_the_last_figure() {
    let mut e = engine();
    let usage = FakeUsage::new(0.5);
    let a = only(
        &e.start("r", flow(TWO_AGENTS), &Map::new(), T0).unwrap(),
        "a",
    );
    block_on(budget::enforce(&mut e, &usage, T0 + 1_000)).unwrap();
    usage.down.set(true);
    let enforced = block_on(budget::enforce(&mut e, &usage, T0 + 2_000)).unwrap();
    assert_eq!(
        enforced.usage_error.as_deref(),
        Some("the usage store did not answer")
    );
    assert_eq!(enforced.effects.status, RunStatus::Running);
    assert_eq!(e.spent(T0 + 2_000).unwrap().usd, 0.5);
    only(
        &e.complete(&a, ok(json!({"output": "x"})), T0 + 3_000)
            .unwrap(),
        "b",
    );
}

const SLOW: &str = r#"
flow: t
budget: { wall_clock: 10m }
steps:
  - id: build
    run: cargo build
  - id: test
    run: cargo test
"#;

#[test]
fn the_wall_clock_stops_a_run_that_is_only_waiting() {
    let mut e = engine();
    let effects = e.start("r", flow(SLOW), &Map::new(), T0).unwrap();
    let build = only(&effects, "build");
    // The host wakes the run at the deadline even though no step has one.
    assert_eq!(effects.alarm_at, Some(T0 + 10 * MIN));
    let effects = e.alarm(T0 + 10 * MIN).unwrap();
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(effects.cancel, [build]);
    assert_eq!(error(&e), "budget: the run has used its 10m of wall clock");
    assert_eq!(effects.alarm_at, None);
}

#[test]
fn the_wall_clock_is_checked_before_each_step() {
    let mut e = engine();
    let build = only(&e.start("r", flow(SLOW), &Map::new(), T0).unwrap(), "build");
    // Done in time: the next step starts.
    let test = only(&e.complete(&build, exit(0), T0 + 4 * MIN).unwrap(), "test");
    assert_eq!(e.spent(T0 + 4 * MIN).unwrap().elapsed_ms, 4 * MIN);
    // The last step finishing late still counts: nothing more had to start.
    let effects = e.complete(&test, exit(0), T0 + 11 * MIN).unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);

    // A step that would start past the deadline does not.
    let mut e = engine();
    let build = only(&e.start("r", flow(SLOW), &Map::new(), T0).unwrap(), "build");
    let effects = e.complete(&build, exit(0), T0 + 10 * MIN + 1).unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(effects.status, RunStatus::Failed);
    assert!(error(&e).contains("10m of wall clock"), "{}", error(&e));
}

#[test]
fn agent_tasks_count_every_attempt_and_retries_stop_at_the_limit() {
    let yaml = r#"
flow: t
budget: { max_agent_tasks: 3 }
steps:
  - id: setup
    run: make setup
  - id: fix
    agent: 'label:worker'
    prompt: fix it
    retries: 5
"#;
    let mut e = engine();
    let setup = only(&e.start("r", flow(yaml), &Map::new(), T0).unwrap(), "setup");
    let mut attempt = only(&e.complete(&setup, exit(0), T0).unwrap(), "fix");
    let mut now = T0;
    // Attempts 1, 2 and 3 run (a run step is not an agent task).
    for n in 1..=3 {
        assert_eq!(attempt.attempt, n);
        assert_eq!(e.spent(now).unwrap().agent_tasks, n);
        now += 1_000;
        let failed = StepOutcome::Failed(StepFailure::new("tests fail", true));
        let effects = e.complete(&attempt, failed, now).unwrap();
        assert!(effects.start.is_empty());
        now = effects.alarm_at.expect("a retry is due");
        let effects = e.alarm(now).unwrap();
        if n < 3 {
            attempt = only(&effects, "fix");
        } else {
            // The fourth would pass the limit: the run stops instead.
            assert!(effects.start.is_empty());
            assert_eq!(effects.status, RunStatus::Failed);
        }
    }
    assert_eq!(error(&e), "budget: all 3 agent tasks are used (3 started)");
    assert_eq!(
        e.store().steps[&("fix".into(), 0)].status,
        StepStatus::Cancelled
    );
}

#[test]
fn loop_iterations_count_across_loops() {
    let yaml = r#"
flow: t
budget: { max_iterations: 3 }
steps:
  - id: first
    loop: { until: 'steps.a.exit_code == 0', max_iterations: 5 }
    steps:
      - id: a
        run: try a
  - id: second
    loop: { until: 'steps.b.exit_code == 0', max_iterations: 5 }
    steps:
      - id: b
        run: try b
"#;
    let mut e = engine();
    let mut a = only(&e.start("r", flow(yaml), &Map::new(), T0).unwrap(), "a");
    // The first loop takes two iterations.
    a = only(&e.complete(&a, exit(1), T0 + 1).unwrap(), "a");
    let mut b = only(&e.complete(&a, exit(0), T0 + 2).unwrap(), "b");
    assert_eq!(e.spent(T0 + 2).unwrap().iterations, 3);
    // The second loop's first iteration was the third; its second would be the fourth.
    let effects = e.complete(&b, exit(1), T0 + 3).unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(
        error(&e),
        "budget: all 3 loop iterations are used (3 started)"
    );
    b.iteration += 1;
    assert!(!e.store().steps.contains_key(&("b".into(), b.iteration)));
}

#[test]
fn a_subflow_gets_what_is_left_and_its_usage_counts_for_the_parent() {
    let yaml = r#"
flow: t
budget: { usd: 5, wall_clock: 1h, max_agent_tasks: 4, max_iterations: 10 }
steps:
  - id: plan
    agent: 'label:leader'
    prompt: plan
  - id: child
    subflow: review
  - id: wrap
    agent: 'label:leader'
    prompt: wrap up
"#;
    let mut e = engine();
    let plan = only(&e.start("r", flow(yaml), &Map::new(), T0).unwrap(), "plan");
    e.set_usd_spent(2.0);
    let effects = e
        .complete(&plan, ok(json!({"output": "done"})), T0 + 10 * MIN)
        .unwrap();
    let child = only(&effects, "child");
    let slice = effects.start[0].budget.clone().expect("a slice");
    assert_eq!(slice.usd, Some(3.0));
    assert_eq!(slice.wall_clock.as_ref().unwrap().to_string(), "50m");
    assert_eq!(slice.max_agent_tasks, Some(3));
    assert_eq!(slice.max_iterations, Some(10));
    // The host also caps the slice by the child flow's own budget.
    let own: flow::schema::Budget = serde_yaml_ng::from_str("{ usd: 1 }").unwrap();
    let capped = flow::steps::subflow::budget_slice(Some(&slice), Some(&own)).unwrap();
    assert_eq!(capped.usd, Some(1.0));
    assert_eq!(capped.max_agent_tasks, Some(3));

    // The child used the three tasks it was given: the parent has none left for `wrap`.
    let done = ok(json!({"output": {}, "usage": {"agent_tasks": 3, "iterations": 2}}));
    let effects = e.complete(&child, done, T0 + 20 * MIN).unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(error(&e), "budget: all 4 agent tasks are used (4 started)");
    let spent = e.spent(T0 + 20 * MIN).unwrap();
    assert_eq!((spent.agent_tasks, spent.iterations), (4, 2));
}

#[test]
fn a_finished_subflows_dollars_count_for_the_parent() {
    // M5C-009b: the host reads the parent's own child threads; a subflow reports its run's
    // dollars in `usage.usd`, which the engine adds.
    let yaml = r#"
flow: t
budget: { usd: 5 }
steps:
  - id: child
    subflow: review
  - id: wrap
    agent: 'label:leader'
    prompt: wrap up
"#;
    let mut e = engine();
    let child = only(&e.start("r", flow(yaml), &Map::new(), T0).unwrap(), "child");
    e.set_usd_spent(1.5);
    let done = ok(json!({"output": {}, "usage": {"agent_tasks": 1, "usd": 4.0}}));
    let effects = e.complete(&child, done, T0 + MIN).unwrap();
    assert!(effects.start.is_empty());
    assert_eq!(effects.status, RunStatus::Failed);
    assert_eq!(error(&e), "budget: spent $5.50 of the $5.00 limit");
    assert_eq!(e.spent(T0 + MIN).unwrap().usd, 5.5);
}

#[test]
fn a_used_up_limit_leaves_the_smallest_slice() {
    let parent: flow::schema::Budget =
        serde_yaml_ng::from_str("{ usd: 2, wall_clock: 1m, max_agent_tasks: 2 }").unwrap();
    let spent = budget::Spent {
        usd: 3.0,
        elapsed_ms: 2 * MIN,
        agent_tasks: 5,
        iterations: 0,
    };
    let left = budget::remaining(Some(&parent), &spent).unwrap();
    assert_eq!(left.usd, Some(0.01));
    assert_eq!(left.wall_clock.unwrap().as_secs(), 1);
    assert_eq!(left.max_agent_tasks, Some(1));
    assert_eq!(left.max_iterations, None);
    assert!(budget::remaining(None, &spent).is_none());
}

#[test]
fn a_run_without_a_budget_has_no_limits() {
    let yaml = "flow: t\nsteps:\n  - { id: a, run: x }\n  - { id: b, run: y }\n";
    let mut e = engine();
    let effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    assert_eq!(effects.alarm_at, None);
    let a = only(&effects, "a");
    e.set_usd_spent(1_000.0);
    let b = only(&e.complete(&a, exit(0), T0 + 100 * MIN).unwrap(), "b");
    assert_eq!(
        e.check_budget(T0 + 200 * MIN).unwrap().status,
        RunStatus::Running
    );
    let effects = e.complete(&b, exit(0), T0 + 300 * MIN).unwrap();
    assert_eq!(effects.status, RunStatus::Succeeded);
}

#[test]
fn a_zero_iteration_budget_is_refused() {
    let yaml = "flow: t\nbudget: { max_iterations: 0 }\nsteps:\n  - { id: a, run: x }\n";
    match Flow::from_yaml(yaml) {
        Err(FlowError::Invalid(problems)) => {
            assert!(
                problems
                    .iter()
                    .any(|p| p.to_string().contains("budget.max_iterations")),
                "{problems:?}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}
