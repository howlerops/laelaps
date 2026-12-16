//! The `agent` step (M5C-003): who gets the task, the prompt rendered from the run's inputs
//! and earlier outputs, the output checked against its JSON Schema with one correction, and
//! the child task linked to the run's `Subagent*` turn events.

use flow::Flow;
use flow::engine::{Effects, Engine, MemoryFlowStore, RunStatus, StartStep, StepOutcome};
use flow::schema::{AgentRef, OutputSpec};
use flow::steps::agent::{self, Candidate, ChildTask, Reply, SchemaSource, Selection, Selector};
use protocol::mapping::flow_turn::{FlowState, FlowTurnMapper};
use protocol::turn_event::{Actor, ActorKind, format_timestamp};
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

fn candidate(id: &str, labels: &[&str], skills: &[&str], available: bool) -> Candidate {
    Candidate {
        id: id.into(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        skills: skills.iter().map(|s| s.to_string()).collect(),
        harnesses: vec!["omp".into()],
        available,
    }
}

fn fleet() -> Vec<Candidate> {
    vec![
        candidate("agt_writer_b", &["writer"], &["docs"], true),
        candidate("agt_writer_a", &["writer"], &["docs"], false),
        candidate("agt_reviewer", &["reviewer"], &["rust", "review"], true),
        Candidate {
            harnesses: vec!["claude".into()],
            ..candidate("agt_claude", &["writer"], &[], true)
        },
    ]
}

/// Plans a release: an action that produces text, then an agent step that reads it and the
/// inputs, with an inline output schema, then a step guarded on the agent's output.
const PLAN: &str = r#"
flow: plan
inputs:
  repo: { type: string }
  goal: { type: string }
steps:
  - id: brief
    action: { name: notify, with: { text: 'ship {{inputs.goal}}' } }
  - id: plan
    agent: { select: 'label:writer', model_hint: sonnet, harness: omp }
    prompt: 'Plan {{inputs.goal}} in {{inputs.repo}}. Brief: {{steps.brief.output.text}}'
    output:
      schema: '{"type":"object","required":["steps","risk"],"additionalProperties":false,"properties":{"steps":{"type":"array","items":{"type":"string"},"minItems":1},"risk":{"enum":["low","high"]}}}'
  - id: review
    when: 'steps.plan.output.risk == "high"'
    agent: 'skill:review'
    prompt: 'Review: {{steps.plan.output.steps}}'
"#;

fn started<'a>(effects: &'a Effects, id: &str) -> &'a StartStep {
    effects
        .start
        .iter()
        .find(|s| s.step_ref.step_id == id)
        .unwrap_or_else(|| panic!("{id} was not started"))
}

fn inline_schema(step: &flow::Step) -> Map<String, Value> {
    match agent::schema_source(step.output.as_ref().unwrap()).unwrap() {
        SchemaSource::Inline(schema) => schema,
        other => panic!("not inline: {other:?}"),
    }
}

/// Starts PLAN and finishes `brief`, so `plan` is the started agent step.
fn to_plan(e: &mut Engine<MemoryFlowStore>) -> StartStep {
    let effects = e
        .start(
            "run_1",
            flow(PLAN),
            &obj(json!({"repo": "sm", "goal": "v2"})),
            T0,
        )
        .unwrap();
    let brief = started(&effects, "brief");
    // The Flow DO runs a built-in action itself.
    let outcome = flow::steps::action::run(
        brief.step.action.as_ref().unwrap(),
        brief.with.as_ref().unwrap(),
    )
    .unwrap();
    let next = e.complete(&brief.step_ref, outcome, T0 + 1_000).unwrap();
    started(&next, "plan").clone()
}

#[test]
fn the_selector_names_an_agent_by_id_label_or_skill() {
    let read = |text: &str| agent::selection(&AgentRef::Select(text.into()));
    assert_eq!(
        read("id:agt_1").unwrap().selector,
        Selector::Id("agt_1".into())
    );
    assert_eq!(
        read("agt_1").unwrap().selector,
        Selector::Id("agt_1".into())
    );
    assert_eq!(
        read("label:writer").unwrap().selector,
        Selector::Label("writer".into())
    );
    assert_eq!(
        read("skill:rust").unwrap().selector,
        Selector::Skill("rust".into())
    );
    assert!(
        read("team:writers")
            .unwrap_err()
            .contains("does not pick an agent")
    );
    assert!(read("label:").unwrap_err().contains("names no agent"));
    let full = agent::selection(&AgentRef::Full {
        select: "label:writer".into(),
        model_hint: Some("sonnet".into()),
        harness: Some("omp".into()),
    })
    .unwrap();
    assert_eq!(
        full,
        Selection {
            selector: Selector::Label("writer".into()),
            model_hint: Some("sonnet".into()),
            harness: Some("omp".into()),
        }
    );
}

#[test]
fn pick_takes_an_available_match_with_the_harness_lowest_id_first() {
    let fleet = fleet();
    let sel = |text: &str| agent::selection(&AgentRef::Select(text.into())).unwrap();
    // agt_writer_a matches first by id but is offline; agt_claude runs another harness, which
    // only matters when the step asks for one.
    assert_eq!(
        agent::pick(&sel("label:writer"), &fleet).unwrap().id,
        "agt_claude"
    );
    let omp = Selection {
        harness: Some("omp".into()),
        ..sel("label:writer")
    };
    assert_eq!(agent::pick(&omp, &fleet).unwrap().id, "agt_writer_b");
    assert_eq!(
        agent::pick(&sel("skill:rust"), &fleet).unwrap().id,
        "agt_reviewer"
    );
    assert_eq!(
        agent::pick(&sel("id:agt_reviewer"), &fleet).unwrap().id,
        "agt_reviewer"
    );

    let none = agent::pick(&sel("label:poet"), &fleet).unwrap_err();
    assert!(!none.retryable);
    assert!(none.message.contains("no agent with the label `poet`"));
    let goose = Selection {
        harness: Some("goose".into()),
        ..sel("label:writer")
    };
    let wrong = agent::pick(&goose, &fleet).unwrap_err();
    assert!(!wrong.retryable);
    assert!(wrong.message.contains("harness `goose`"));
    // Every match offline: the step may try again later.
    let busy = agent::pick(&sel("id:agt_writer_a"), &fleet).unwrap_err();
    assert!(busy.retryable);
    assert!(busy.message.contains("busy or offline"));
}

#[test]
fn the_prompt_is_rendered_from_inputs_and_earlier_outputs() {
    let mut e = Engine::new(MemoryFlowStore::default());
    let start = to_plan(&mut e);
    assert_eq!(start.kind, "agent");
    assert_eq!(
        start.prompt.as_deref(),
        Some("Plan v2 in sm. Brief: ship v2")
    );
    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    let fleet = fleet();
    let chosen = agent::pick(&selection, &fleet).unwrap();
    let schema = inline_schema(&start.step);
    let task = agent::task(&start, &selection, chosen, Some(&schema)).unwrap();
    assert_eq!(task.agent_id, "agt_writer_b");
    assert_eq!(task.model_hint.as_deref(), Some("sonnet"));
    assert_eq!(task.harness.as_deref(), Some("omp"));
    // The task's first message is the prompt, then the schema to answer with.
    assert!(task.prompt.starts_with("Plan v2 in sm. Brief: ship v2\n\n"));
    assert!(task.prompt.contains("JSON Schema"));
    assert!(task.prompt.contains("\"risk\""));
    // The link back to the run, under the attempt's idempotency key.
    assert_eq!(task.link.run_id, "run_1");
    assert_eq!(task.link.step_id, "plan");
    assert_eq!(task.link.attempt, 1);
    assert_eq!(task.link.idempotency_key, "run_1:plan:0:1");
    assert_eq!(task.link.subagent_run_id, "sub_run_1:plan:0:1");
}

#[test]
fn a_reply_that_misses_the_schema_is_sent_back_once_with_the_error() {
    let mut e = Engine::new(MemoryFlowStore::default());
    let start = to_plan(&mut e);
    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    let fleet = fleet();
    let schema = inline_schema(&start.step);
    let task = agent::task(&start, &selection, &fleet[0], Some(&schema)).unwrap();

    // First reply: risk is not one of the allowed words, and a field is extra.
    let first = r#"Here is the plan: {"steps": ["tag", "release"], "risk": "medium", "eta": 3}"#;
    let Reply::Correct { message } = agent::reply(&task, first, 0) else {
        panic!("expected a correction");
    };
    assert!(
        message.contains("/risk: must be one of \"low\", \"high\""),
        "{message}"
    );
    assert!(message.contains("`eta`, which is not allowed"), "{message}");

    // The corrected reply, in a fenced block.
    let second = "Fixed:\n```json\n{\"steps\": [\"tag\", \"release\"], \"risk\": \"high\"}\n```";
    let Reply::Done(outcome) = agent::reply(&task, second, 1) else {
        panic!("expected the step to finish");
    };
    let child = ChildTask {
        agent_id: "agt_writer_b".into(),
        thread_id: "thr_child".into(),
        task_id: "tsk_child".into(),
    };
    let outcome = agent::with_child(outcome, &child);
    let next = e.complete(&start.step_ref, outcome, T0 + 5_000).unwrap();

    // The output is what later steps read: `review` runs because risk is high.
    let review = started(&next, "review");
    assert_eq!(
        review.prompt.as_deref(),
        Some(r#"Review: ["tag","release"]"#)
    );
    let row = &e.store().steps[&("plan".to_owned(), 0)];
    let out = row.output.clone().unwrap();
    assert_eq!(
        out["output"],
        json!({"steps": ["tag", "release"], "risk": "high"})
    );
    assert_eq!(out["task"]["task_id"], "tsk_child");
    assert_eq!(out["subagent_run_id"], "sub_run_1:plan:0:1");
}

#[test]
fn a_second_miss_fails_the_attempt_and_retries_take_a_fresh_task() {
    let yaml = r#"
flow: pick
steps:
  - id: choose
    agent: 'label:writer'
    retries: 1
    prompt: 'Pick a color'
    output: { schema: '{"type":"object","required":["color"]}' }
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e.start("run_2", flow(yaml), &Map::new(), T0).unwrap();
    let start = started(&effects, "choose").clone();
    let schema = inline_schema(&start.step);
    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    let fleet = fleet();
    let task = agent::task(&start, &selection, &fleet[0], Some(&schema)).unwrap();

    assert!(matches!(
        agent::reply(&task, "blue", 0),
        Reply::Correct { .. }
    ));
    let Reply::Done(failed) = agent::reply(&task, "still blue", 1) else {
        panic!("a second miss ends the attempt");
    };
    let StepOutcome::Failed(failure) = &failed else {
        panic!("expected a failure");
    };
    assert!(failure.retryable);
    assert!(failure.message.contains("after 1 correction"));
    assert!(failure.message.contains("the reply holds no JSON"));

    // `retries: 1` gives a second attempt: a new task under a new key.
    e.complete(&start.step_ref, failed, T0 + 1_000).unwrap();
    let again = e.alarm(T0 + 60_000).unwrap();
    let retry = started(&again, "choose");
    assert_eq!(retry.step_ref.attempt, 2);
    let task2 = agent::task(retry, &selection, &fleet[0], Some(&schema)).unwrap();
    assert_eq!(task2.link.subagent_run_id, "sub_run_2:choose:0:2");
    let Reply::Done(ok) = agent::reply(&task2, r#"{"color": "teal"}"#, 0) else {
        panic!("a good first reply finishes");
    };
    let done = e.complete(&retry.step_ref, ok, T0 + 61_000).unwrap();
    assert_eq!(done.status, RunStatus::Succeeded);
}

#[test]
fn a_step_without_a_schema_keeps_the_reply_text() {
    let yaml = r#"
flow: say
steps:
  - id: say
    agent: 'agt_writer_b'
    prompt: 'Say hi'
"#;
    let mut e = Engine::new(MemoryFlowStore::default());
    let effects = e.start("run_3", flow(yaml), &Map::new(), T0).unwrap();
    let start = started(&effects, "say");
    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    let fleet = fleet();
    let chosen = agent::pick(&selection, &fleet).unwrap();
    let task = agent::task(start, &selection, chosen, None).unwrap();
    assert_eq!(task.prompt, "Say hi");
    let Reply::Done(StepOutcome::Succeeded(fields)) = agent::reply(&task, "hi there", 0) else {
        panic!("text is always an answer");
    };
    assert_eq!(fields["output"], "hi there");
}

#[test]
fn a_named_schema_is_left_to_the_host_and_an_unchecked_keyword_is_refused() {
    let named = OutputSpec {
        schema: "schemas/plan.json".into(),
    };
    assert_eq!(
        agent::schema_source(&named).unwrap(),
        SchemaSource::Named("schemas/plan.json")
    );
    let broken = OutputSpec {
        schema: "{not json".into(),
    };
    assert!(
        agent::schema_source(&broken)
            .unwrap_err()
            .contains("not JSON")
    );
    let pattern =
        obj(json!({"type": "object", "properties": {"id": {"type": "string", "pattern": "^a"}}}));
    let refused = agent::check_schema(&pattern).unwrap_err();
    assert!(
        refused.contains("`pattern` at `properties/id`"),
        "{refused}"
    );
    assert!(agent::check_schema(&obj(json!({"$ref": "#/defs/x"}))).is_err());
    assert!(agent::check_schema(&obj(json!({"type": "thing"}))).is_err());
    assert!(
        agent::check_schema(&obj(
            json!({"title": "ok", "format": "email", "type": "string"})
        ))
        .is_ok()
    );
}

/// The cases the validator is checked on, each against the `jsonschema` crate as the
/// reference: (schema, value).
fn cases() -> Vec<(Value, Value)> {
    let plan = json!({
        "type": "object",
        "required": ["steps", "risk"],
        "additionalProperties": false,
        "properties": {
            "steps": {"type": "array", "items": {"type": "string", "minLength": 2}, "minItems": 1, "uniqueItems": true},
            "risk": {"enum": ["low", "high"]},
            "score": {"type": "number", "minimum": 0, "exclusiveMaximum": 10, "multipleOf": 0.5}
        }
    });
    let mut out = Vec::new();
    for value in [
        json!({"steps": ["tag"], "risk": "low"}),
        json!({"steps": [], "risk": "low"}),
        json!({"steps": ["tag", "tag"], "risk": "low"}),
        json!({"steps": ["t"], "risk": "low"}),
        json!({"steps": ["tag"], "risk": "mid"}),
        json!({"steps": ["tag"]}),
        json!({"steps": ["tag"], "risk": "low", "extra": 1}),
        json!({"steps": ["tag"], "risk": "low", "score": 9.5}),
        json!({"steps": ["tag"], "risk": "low", "score": 10}),
        json!({"steps": ["tag"], "risk": "low", "score": 2.25}),
        json!({"steps": ["tag"], "risk": "low", "score": -1}),
        json!("not an object"),
        json!(null),
    ] {
        out.push((plan.clone(), value));
    }
    let integer = json!({"type": ["integer", "null"], "maximum": 5});
    for value in [
        json!(3),
        json!(3.0),
        json!(3.5),
        json!(null),
        json!(6),
        json!("3"),
    ] {
        out.push((integer.clone(), value));
    }
    let combos = json!({
        "oneOf": [{"type": "string"}, {"type": "number", "minimum": 0}],
        "not": {"const": "no"}
    });
    for value in [json!("yes"), json!("no"), json!(1), json!(-1), json!(true)] {
        out.push((combos.clone(), value));
    }
    let any = json!({"anyOf": [{"required": ["a"]}, {"required": ["b"]}], "allOf": [{"type": "object"}, {"maxProperties": 2}], "additionalProperties": {"type": "integer"}});
    for value in [
        json!({"a": 1}),
        json!({"b": 2, "c": 3}),
        json!({"c": 1}),
        json!({"a": "x"}),
        json!({"a": 1, "b": 2, "c": 3}),
    ] {
        out.push((any.clone(), value));
    }
    let consts = json!({"const": {"n": 1}, "minProperties": 1});
    for value in [json!({"n": 1.0}), json!({"n": 2}), json!({})] {
        out.push((consts.clone(), value));
    }
    out
}

#[test]
fn the_validator_agrees_with_the_reference_implementation() {
    for (schema, value) in cases() {
        let map = obj(schema.clone());
        agent::check_schema(&map).unwrap_or_else(|e| panic!("{schema}: {e}"));
        let ours = agent::validate(&map, &value);
        let reference = jsonschema::draft202012::is_valid(&schema, &value);
        assert_eq!(
            ours.is_empty(),
            reference,
            "schema {schema}\nvalue {value}\nours {ours:?}"
        );
    }
}

#[test]
fn a_reply_is_read_from_plain_json_a_fenced_block_or_braces() {
    assert_eq!(agent::extract(r#"{"a":1}"#).unwrap(), json!({"a": 1}));
    assert_eq!(agent::extract("[1, 2]").unwrap(), json!([1, 2]));
    assert_eq!(
        agent::extract("one\n```json\n{\"a\":1}\n```\nthen\n```\n{\"a\":2}\n```").unwrap(),
        json!({"a": 2})
    );
    assert_eq!(
        agent::extract("Sure! {\"a\": {\"b\": 1}} done").unwrap(),
        json!({"a": {"b": 1}})
    );
    assert!(
        agent::extract("```json\n{oops}\n```")
            .unwrap_err()
            .contains("not JSON")
    );
    assert!(agent::extract("no json here").is_err());
}

#[test]
fn the_child_task_surfaces_as_subagent_events_of_the_run() {
    let mut e = Engine::new(MemoryFlowStore::default());
    let start = to_plan(&mut e);
    let state = |e: &Engine<MemoryFlowStore>| -> FlowState {
        serde_json::from_value(e.state().unwrap()).unwrap()
    };
    let ts = |ms: u64| format_timestamp(ms);
    let mut mapper = FlowTurnMapper::new("run_1", "tsk_run_1");
    let author = Actor {
        kind: ActorKind::User,
        id: "jacob".into(),
        name: None,
        device_id: None,
    };
    let mut events: Vec<Value> = Vec::new();
    let mut take = |envelopes: Vec<protocol::turn_event::Envelope>| {
        for env in envelopes {
            events.push(serde_json::to_value(&env.event).unwrap());
        }
    };
    take(mapper.start(&state(&e), author, &ts(T0 + 1_000)));

    let selection = agent::selection(start.step.agent.as_ref().unwrap()).unwrap();
    let fleet = fleet();
    let schema = inline_schema(&start.step);
    let task = agent::task(&start, &selection, &fleet[0], Some(&schema)).unwrap();
    // The child's own events nest under the attempt.
    take(mapper.child_event(
        &task.link.step_id,
        task.link.iteration,
        "thr_child",
        obj(json!({"type": "TextMessageContent", "delta": "planning"})),
        &ts(T0 + 2_000),
    ));
    let Reply::Done(outcome) = agent::reply(&task, r#"{"steps":["tag"],"risk":"low"}"#, 0) else {
        panic!("a good reply finishes");
    };
    let child = ChildTask {
        agent_id: task.agent_id.clone(),
        thread_id: "thr_child".into(),
        task_id: "tsk_child".into(),
    };
    e.complete(
        &start.step_ref,
        agent::with_child(outcome, &child),
        T0 + 3_000,
    )
    .unwrap();
    take(mapper.observe(&state(&e), &ts(T0 + 3_000)));

    let of = |kind: &str| -> Vec<&Value> { events.iter().filter(|e| e["type"] == kind).collect() };
    let started = of("SubagentStarted");
    assert_eq!(started.len(), 1, "{events:#?}");
    assert_eq!(started[0]["subagent_run_id"], task.link.subagent_run_id);
    assert_eq!(started[0]["name"], "plan");
    let raw = of("Raw");
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0]["child_thread_id"], "thr_child");
    let finished = of("SubagentFinished");
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0]["subagent_run_id"], task.link.subagent_run_id);
    assert_eq!(finished[0]["result"]["output"]["risk"], "low");
    assert_eq!(finished[0]["result"]["task"]["thread_id"], "thr_child");
    // `review` is skipped (risk is low), so the run ends.
    assert_eq!(e.state().unwrap()["status"], "succeeded");
}
