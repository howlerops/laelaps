//! `human`, `action` and `subflow` steps (M5C-007): a gate raises an `Interrupt` with its
//! deadline and applies `on_timeout`; the built-in action registry; a subflow's rendered
//! inputs and its budget slice.

use flow::Flow;
use flow::engine::{Effects, Engine, MemoryFlowStore, RunStatus, StepOutcome, StepStatus};
use flow::schema::Budget;
use flow::steps::{action, human, subflow};
use protocol::turn_event::{Interrupt, ResolvedOutcome, parse_timestamp};
use serde_json::{Map, Value, json};

const T0: u64 = 1_800_000_000_000;

fn flow(yaml: &str) -> Flow {
    Flow::from_yaml(yaml).unwrap_or_else(|e| panic!("flow: {:?}", e.problems()))
}

fn problems(yaml: &str) -> String {
    match Flow::from_yaml(yaml) {
        Ok(_) => panic!("expected a refusal:\n{yaml}"),
        Err(e) => e
            .problems()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

fn engine() -> Engine<MemoryFlowStore> {
    Engine::new(MemoryFlowStore::default())
}

fn inputs(value: Value) -> Map<String, Value> {
    obj(value)
}

fn row(e: &Engine<MemoryFlowStore>, id: &str) -> (StepStatus, Value) {
    let row = &e.store().steps[&(id.to_owned(), 0)];
    (row.status, row.output.clone().unwrap_or(Value::Null))
}

fn the_interrupt(effects: &Effects) -> Interrupt {
    let raw = effects.start[0].interrupt.clone().expect("an interrupt");
    assert_eq!(raw["type"], "Interrupt");
    serde_json::from_value(raw).expect("an Interrupt turn event")
}

const GATE: &str = r#"
flow: ship
inputs:
  repo: { type: string }
steps:
  - id: ship
    human: { prompt: 'Open a PR on {{inputs.repo}}?', timeout: 1h, on_timeout: reject }
  - id: after
    agent: 'label:writer'
    prompt: '{{steps.ship.approved}} by {{steps.ship.by}}'
"#;

#[test]
fn a_gate_raises_an_approval_interrupt_with_its_deadline() {
    let mut e = engine();
    let effects = e
        .start("r", flow(GATE), &inputs(json!({"repo": "sm"})), T0)
        .unwrap();
    let start = &effects.start[0];
    assert_eq!(start.kind, "human");
    assert_eq!(start.prompt.as_deref(), Some("Open a PR on sm?"));
    let raised = the_interrupt(&effects);
    assert_eq!(raised.interrupt_id, "r:ship:0:1");
    assert_eq!(raised.title, "Open a PR on sm?");
    assert_eq!(parse_timestamp(&raised.expires_at), Some(T0 + 3_600_000));
    let options: Vec<_> = raised
        .options
        .unwrap()
        .into_iter()
        .map(|o| o.option_id)
        .collect();
    assert_eq!(options, ["approve", "reject"]);
    // The deadline is the alarm, and the open interrupt is in the run's state.
    assert_eq!(effects.alarm_at, Some(T0 + 3_600_000));
    let state = e.state().unwrap();
    assert_eq!(state["interrupts"][0]["interrupt_id"], "r:ship:0:1");
    assert_eq!(state["interrupts"][0]["title"], "Open a PR on sm?");
}

#[test]
fn an_answer_finishes_the_gate_and_closes_its_interrupt() {
    let mut e = engine();
    let effects = e
        .start("r", flow(GATE), &inputs(json!({"repo": "sm"})), T0)
        .unwrap();
    let gate = effects.start[0].step.clone();
    let answer = human::answer(
        &gate,
        &ResolvedOutcome::Selected {
            option_id: "approve".into(),
        },
        "jacob",
    );
    let next = e
        .complete(&effects.start[0].step_ref, answer, T0 + 5_000)
        .unwrap();
    assert_eq!(next.start[0].prompt.as_deref(), Some("true by jacob"));
    assert_eq!(e.state().unwrap()["interrupts"], json!([]));
}

#[test]
fn answers_map_to_the_gate_output() {
    let gate = flow(GATE).steps[0].clone();
    let fields = |outcome: StepOutcome| match outcome {
        StepOutcome::Succeeded(f) => Value::Object(f),
        StepOutcome::Failed(f) => json!({"failed": f.message, "retryable": f.retryable}),
    };
    let ask = |o: ResolvedOutcome| fields(human::answer(&gate, &o, "pat"));
    assert_eq!(
        ask(ResolvedOutcome::Selected {
            option_id: "reject".into()
        }),
        json!({"approved": false, "response": null, "by": "pat"})
    );
    assert_eq!(
        ask(ResolvedOutcome::Submitted {
            data: json!({"reason": "ok"})
        }),
        json!({"approved": true, "response": {"reason": "ok"}, "by": "pat"})
    );
    assert_eq!(
        ask(ResolvedOutcome::Declined),
        json!({"approved": false, "response": null, "by": "pat"})
    );
    // Expired is on_timeout (reject here); a withdrawn question and a stray option fail.
    assert_eq!(
        ask(ResolvedOutcome::Expired),
        json!({"approved": false, "response": null, "by": "timeout"})
    );
    assert_eq!(ask(ResolvedOutcome::Cancelled)["retryable"], false);
    let stray = ask(ResolvedOutcome::Selected {
        option_id: "maybe".into(),
    });
    assert!(
        stray["failed"].as_str().unwrap().contains("`maybe`"),
        "{stray}"
    );
}

fn timed_out(on_timeout: &str) -> (Engine<MemoryFlowStore>, Effects) {
    let yaml = format!(
        "flow: t\nsteps:\n  - id: ship\n    human: {{ prompt: 'Go?', timeout: 10m{on_timeout} }}\n    retries: 3\n  - id: after\n    run: make\n"
    );
    let mut e = engine();
    let effects = e.start("r", flow(&yaml), &Map::new(), T0).unwrap();
    assert_eq!(effects.alarm_at, Some(T0 + 600_000));
    let later = e.alarm(T0 + 600_000).unwrap();
    (e, later)
}

#[test]
fn on_timeout_stop_fails_the_run_without_a_retry() {
    for on in ["", ", on_timeout: stop"] {
        let (e, later) = timed_out(on);
        assert_eq!(later.status, RunStatus::Failed, "on_timeout `{on}`");
        // The host withdraws the interrupt.
        assert_eq!(later.cancel[0].step_id, "ship");
        let stored = &e.store().steps[&("ship".to_owned(), 0)];
        assert_eq!(stored.attempt, 1, "a gate is never retried");
        assert!(
            stored
                .error
                .as_deref()
                .unwrap()
                .contains("nobody answered within 600s"),
            "{:?}",
            stored.error
        );
    }
}

#[test]
fn on_timeout_approve_and_reject_carry_on() {
    for (on, approved) in [("approve", true), ("reject", false)] {
        let (e, later) = timed_out(&format!(", on_timeout: {on}"));
        assert_eq!(later.status, RunStatus::Running);
        assert_eq!(later.cancel[0].step_id, "ship");
        assert_eq!(later.start[0].step_ref.step_id, "after");
        let (status, output) = row(&e, "ship");
        assert_eq!(status, StepStatus::Succeeded);
        assert_eq!(output["approved"], approved);
        assert_eq!(output["by"], "timeout");
    }
}

#[test]
fn a_gate_without_a_timeout_waits_a_day_and_the_step_timeout_counts() {
    let mut e = engine();
    let effects = e
        .start(
            "r",
            flow("flow: t\nsteps:\n  - id: ship\n    human: { prompt: 'Go?' }\n"),
            &Map::new(),
            T0,
        )
        .unwrap();
    assert_eq!(
        effects.alarm_at,
        Some(T0 + human::DEFAULT_TIMEOUT_SECS * 1_000)
    );
    let mut e = engine();
    let effects = e
        .start(
            "r",
            flow("flow: t\nsteps:\n  - id: ship\n    human: { prompt: 'Go?' }\n    timeout: 30s\n"),
            &Map::new(),
            T0,
        )
        .unwrap();
    assert_eq!(effects.alarm_at, Some(T0 + 30_000));
}

#[test]
fn a_form_gate_carries_its_schema_and_a_bad_one_is_refused() {
    let yaml = r#"
flow: t
steps:
  - id: ask
    human:
      prompt: 'Why?'
      form: '{"type": "object", "properties": {"reason": {"type": "string"}}}'
  - id: after
    agent: 'label:writer'
    prompt: '{{steps.ask.response}}'
"#;
    let mut e = engine();
    let effects = e.start("r", flow(yaml), &Map::new(), T0).unwrap();
    let raised = the_interrupt(&effects);
    assert_eq!(serde_json::to_value(raised.kind).unwrap(), "form");
    assert!(raised.options.is_none());
    assert_eq!(raised.response_schema.unwrap()["type"], "object");
    let text = problems(
        "flow: t\nsteps:\n  - id: ask\n    human: { prompt: 'Why?', form: 'reason: string' }\n",
    );
    assert!(
        text.contains("human.form") && text.contains("not JSON"),
        "{text}"
    );
}

#[test]
fn a_restart_raises_the_same_interrupt_again() {
    let mut e = engine();
    e.start("r", flow(GATE), &inputs(json!({"repo": "sm"})), T0)
        .unwrap();
    let mut again = Engine::new(e.into_store());
    let effects = again.recover(T0 + 1_000).unwrap();
    let raised = the_interrupt(&effects);
    assert_eq!(raised.interrupt_id, "r:ship:0:1");
    assert_eq!(parse_timestamp(&raised.expires_at), Some(T0 + 3_600_000));
}

#[test]
fn built_in_actions_run_on_their_rendered_with() {
    let yaml = r#"
flow: t
inputs:
  repo: { type: string }
steps:
  - id: tell
    action: { name: notify, with: { title: Build, text: 'Green on {{inputs.repo}}' } }
  - id: pr
    action: { name: github.open_pr, with: { title: 'Fix {{inputs.repo}}', base: main } }
  - id: plug
    action: { name: 'plugin:slack.post', with: { channel: '#{{inputs.repo}}' } }
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &inputs(json!({"repo": "sm"})), T0)
        .unwrap();
    let start = &effects.start[0];
    let with = start.with.clone().unwrap();
    assert_eq!(with["text"], "Green on sm");
    let told = action::run(start.step.action.as_ref().unwrap(), &with).unwrap();
    assert_eq!(
        told,
        StepOutcome::Succeeded(obj(
            json!({"output": {"title": "Build", "text": "Green on sm"}})
        ))
    );
    let next = e.complete(&start.step_ref, told, T0).unwrap();
    let pr = &next.start[0];
    let opened = action::run(pr.step.action.as_ref().unwrap(), pr.with.as_ref().unwrap()).unwrap();
    let StepOutcome::Succeeded(fields) = &opened else {
        panic!("{opened:?}")
    };
    assert_eq!(fields["output"]["opened"], false);
    assert_eq!(fields["output"]["title"], "Fix sm");
    assert_eq!(fields["output"]["base"], "main");
    let next = e.complete(&pr.step_ref, opened, T0).unwrap();
    // A plugin's action is not built in: it runs elsewhere, on its rendered `with`.
    let plug = &next.start[0];
    assert!(action::run(plug.step.action.as_ref().unwrap(), &Map::new()).is_none());
    assert_eq!(plug.with.as_ref().unwrap()["channel"], "#sm");
    let names: Vec<_> = action::BUILTINS.iter().map(|a| a.name).collect();
    assert_eq!(
        names,
        ["flow.noop", "flow.fail", "notify", "github.open_pr"]
    );
}

#[test]
fn the_checker_knows_each_built_in_actions_fields() {
    let text = problems("flow: t\nsteps:\n  - id: tell\n    action: notify\n");
    assert!(text.contains("notify needs `with.text`"), "{text}");
    let text = problems(
        "flow: t\nsteps:\n  - id: tell\n    action: { name: notify, with: { text: hi, colour: red } }\n",
    );
    assert!(
        text.contains("notify has no field `colour`; it takes text, title"),
        "{text}"
    );
    // A missing field at run time fails the step, not retryable.
    let outcome = action::lookup("notify").unwrap().run(&Map::new());
    assert!(matches!(outcome, StepOutcome::Failed(f) if !f.retryable));
}

#[test]
fn a_subflow_gets_its_rendered_inputs_and_the_parents_budget() {
    let yaml = r#"
flow: t
inputs:
  repo: { type: string }
budget: { usd: 5, wall_clock: 2h }
steps:
  - id: child
    subflow: { flow: review, inputs: { repo: '{{inputs.repo}}', note: 'from {{inputs.repo}}' } }
"#;
    let mut e = engine();
    let effects = e
        .start("r", flow(yaml), &inputs(json!({"repo": "sm"})), T0)
        .unwrap();
    let start = &effects.start[0];
    assert_eq!(start.kind, "subflow");
    assert_eq!(
        Value::Object(start.with.clone().unwrap()),
        json!({"repo": "sm", "note": "from sm"})
    );
    let budget = start.budget.clone().unwrap();
    assert_eq!(budget.usd, Some(5.0));
    assert_eq!(budget.wall_clock.unwrap().as_secs(), 7_200);
    // A flow without a budget hands none on.
    let mut e = engine();
    let effects = e
        .start(
            "r",
            flow("flow: t\nsteps:\n  - id: child\n    subflow: review\n"),
            &Map::new(),
            T0,
        )
        .unwrap();
    assert!(effects.start[0].budget.is_none());
    assert_eq!(effects.start[0].with, Some(Map::new()));
}

fn budget(yaml: &str) -> Budget {
    serde_yaml_ng::from_str(yaml).unwrap()
}

#[test]
fn a_budget_slice_is_the_smaller_of_each_limit() {
    let parent = budget("{ usd: 5, wall_clock: 2h, max_agent_tasks: 10 }");
    let child = budget("{ usd: 8, wall_clock: 30m }");
    let slice = subflow::budget_slice(Some(&parent), Some(&child)).unwrap();
    assert_eq!(slice.usd, Some(5.0));
    assert_eq!(slice.wall_clock.unwrap().as_secs(), 1_800);
    assert_eq!(slice.max_agent_tasks, Some(10));
    let only_child = subflow::budget_slice(None, Some(&child)).unwrap();
    assert_eq!(only_child.usd, Some(8.0));
    assert!(subflow::budget_slice(None, None).is_none());
}
