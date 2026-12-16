//! M5C-001: flow files parse, validate, and match the exported JSON Schema.

use flow::schema::{Join, Strategy};
use flow::{Flow, FlowError, StepKind, json_schema};
use serde_json::Value;

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The messages of a flow that must fail, joined so tests can look for words.
fn problems(yaml: &str) -> String {
    match Flow::from_yaml(yaml) {
        Ok(_) => panic!("expected this flow to be rejected:\n{yaml}"),
        Err(e) => e
            .problems()
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn assert_rejects(yaml: &str, needles: &[&str]) {
    let text = problems(yaml);
    for n in needles {
        assert!(text.contains(n), "expected `{n}` in:\n{text}");
    }
}

/// A one-step flow around a step body, for short negative tests.
fn with_steps(steps: &str) -> String {
    format!("flow: t\ninputs: {{ repo: string, n: integer }}\nsteps:\n{steps}")
}

#[test]
fn the_plan_example_validates() {
    let flow = Flow::from_yaml(&fixture("test-fix-review.yaml")).expect("§4.9 example loads");
    assert_eq!(flow.flow, "test-fix-review");
    assert_eq!(flow.workspace.as_ref().unwrap().strategy, Strategy::Shared);
    let budget = flow.budget.as_ref().unwrap();
    assert_eq!(budget.wall_clock.as_ref().unwrap().as_secs(), 7_200);
    assert_eq!(budget.max_agent_tasks, Some(40));

    let kinds: Vec<(&str, StepKind)> = flow
        .steps
        .iter()
        .map(|s| (s.id.as_str(), s.kind().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("plan", StepKind::Agent),
            ("implement", StepKind::Loop),
            ("gate", StepKind::Human),
            ("ship", StepKind::Action),
        ]
    );
    let implement = &flow.steps[1];
    assert_eq!(implement.r#loop.as_ref().unwrap().max_iterations, 5);
    let body: Vec<(&str, StepKind)> = implement
        .steps
        .as_ref()
        .unwrap()
        .iter()
        .map(|s| (s.id.as_str(), s.kind().unwrap()))
        .collect();
    assert_eq!(
        body,
        [
            ("code", StepKind::Agent),
            ("verify", StepKind::Run),
            ("review", StepKind::Judge),
        ]
    );
    assert_eq!(flow.all_steps().len(), 7);
    assert_eq!(
        flow.steps[2]
            .human
            .as_ref()
            .unwrap()
            .timeout
            .as_ref()
            .unwrap()
            .as_secs(),
        86_400
    );
}

#[test]
fn every_step_type_parses() {
    let flow = Flow::from_yaml(&fixture("every-step.yaml"))
        .unwrap_or_else(|e| panic!("every-step.yaml should load:\n{e}"));
    let mut kinds: Vec<StepKind> = flow.all_steps().iter().filter_map(|s| s.kind()).collect();
    kinds.sort_by_key(|k| k.key());
    kinds.dedup();
    let mut want = vec![
        StepKind::Agent,
        StepKind::Parallel,
        StepKind::Map,
        StepKind::Loop,
        StepKind::Branch,
        StepKind::Run,
        StepKind::Judge,
        StepKind::Human,
        StepKind::Merge,
        StepKind::Action,
        StepKind::Ledger,
        StepKind::Subflow,
    ];
    want.sort_by_key(|k| k.key());
    assert_eq!(kinds, want);
    let fanout = flow.steps.iter().find(|s| s.id == "fanout").unwrap();
    assert_eq!(
        fanout.parallel.as_ref().unwrap().join,
        Some(Join::Quorum(1))
    );
}

#[test]
fn a_flow_survives_a_round_trip() {
    for name in ["test-fix-review.yaml", "every-step.yaml"] {
        let flow = Flow::from_yaml(&fixture(name)).unwrap();
        let yaml = serde_yaml_ng_text(&flow);
        assert_eq!(Flow::from_yaml(&yaml).unwrap(), flow, "{name} round trip");
    }
}

fn serde_yaml_ng_text(flow: &Flow) -> String {
    // Through JSON, which is valid YAML, so the test needs no YAML writer.
    serde_json::to_string_pretty(flow).unwrap()
}

#[test]
fn a_loop_without_max_iterations_is_rejected() {
    let text = problems(&with_steps(
        "  - id: l\n    loop: { until: 'steps.t.exit_code == 0' }\n    steps:\n      - { id: t, run: cargo test }\n",
    ));
    assert!(text.contains("max_iterations"), "{text}");

    assert_rejects(
        &with_steps(
            "  - id: l\n    loop: { until: 'true', max_iterations: 0 }\n    steps:\n      - { id: t, run: x }\n",
        ),
        &["l.loop.max_iterations", "between 1 and 1000"],
    );
    assert_rejects(
        &with_steps(
            "  - id: l\n    loop: { max_iterations: 3 }\n    steps:\n      - { id: t, run: x }\n",
        ),
        &["needs a `while` or `until`"],
    );
    assert_rejects(
        &with_steps("  - id: l\n    loop: { until: 'true', max_iterations: 3 }\n"),
        &["needs `steps` to repeat"],
    );
}

#[test]
fn step_ids_are_unique_across_the_whole_flow() {
    assert_rejects(
        &with_steps(
            "  - { id: a, run: x }\n  - id: l\n    loop: { until: 'true', max_iterations: 2 }\n    steps:\n      - { id: a, run: y }\n",
        ),
        &["l.a", "`a` is already used at a"],
    );
    assert_rejects(
        &with_steps(
            "  - id: p\n    parallel:\n      branches:\n        - { id: p, steps: [{ id: x, run: a }] }\n",
        ),
        &["`p` is already used"],
    );
    assert_rejects(
        &with_steps("  - { id: my-step, run: x }\n"),
        &["is not a step id"],
    );
}

#[test]
fn a_step_has_exactly_one_kind() {
    assert_rejects(&with_steps("  - { id: a }\n"), &["a step needs a kind"]);
    assert_rejects(
        &with_steps("  - { id: a, run: x, action: notify }\n"),
        &["sets run and action"],
    );
    assert_rejects(
        &with_steps("  - { id: a, judge: { schema: v.json } }\n"),
        &["a judge step needs an `agent`"],
    );
    assert_rejects(
        &with_steps("  - { id: a, run: x, prompt: hi }\n"),
        &["a run step takes no prompt"],
    );
    assert_rejects(
        &with_steps("  - { id: a, agent: 'team:x' }\n"),
        &["does not pick an agent"],
    );
    assert_rejects(
        &with_steps("  - { id: a, action: OpenPR }\n"),
        &["is not an action name"],
    );
    assert!(matches!(
        Flow::from_yaml(&with_steps("  - { id: a, run: x, bogus: 1 }\n")),
        Err(FlowError::Parse(_))
    ));
}

#[test]
fn cel_references_are_checked_against_step_outputs() {
    // A step that does not exist.
    assert_rejects(
        &with_steps("  - { id: a, run: x, when: 'steps.nope.exit_code == 0' }\n"),
        &["a.when", "there is no step `nope`"],
    );
    // A field the step kind does not produce.
    assert_rejects(
        &with_steps(
            "  - { id: a, run: x }\n  - { id: b, run: y, when: \"steps.a.verdict == 'ok'\" }\n",
        ),
        &["a run step has no `verdict`", "exit_code"],
    );
    // A type mismatch.
    assert_rejects(
        &with_steps(
            "  - { id: a, run: x }\n  - { id: b, run: y, when: \"steps.a.exit_code == 'zero'\" }\n",
        ),
        &["compares a int with a string"],
    );
    // A condition that is not a bool.
    assert_rejects(
        &with_steps("  - { id: a, run: x }\n  - { id: b, run: y, when: 'steps.a.exit_code' }\n"),
        &["must be true or false, but it is a int"],
    );
    // A step that runs later.
    assert_rejects(
        &with_steps(
            "  - { id: a, run: x, when: 'steps.b.exit_code == 0' }\n  - { id: b, run: y }\n",
        ),
        &["step `b` has not run yet here"],
    );
    // Undeclared inputs and bare names.
    assert_rejects(
        &with_steps("  - { id: a, agent: 'label:w', prompt: '{{inputs.goal}}' }\n"),
        &["a.prompt", "there is no input `goal`"],
    );
    assert_rejects(
        &with_steps("  - { id: a, run: x, when: 'ready' }\n"),
        &["unknown name `ready`"],
    );
    // Bad syntax, and an unclosed template.
    assert_rejects(
        &with_steps("  - { id: a, run: x, when: 'steps.a ==' }\n"),
        &["is not valid CEL"],
    );
    assert_rejects(
        &with_steps("  - { id: a, agent: 'label:w', prompt: 'Fix {{steps.a.output' }\n"),
        &["has no closing `}}`"],
    );
    // A judge's listed verdicts.
    assert_rejects(
        &with_steps(
            "  - { id: r, agent: 'label:r', judge: { schema: v.json, verdicts: [approve, changes] } }\n  - { id: s, run: x, when: \"steps.r.verdict == 'aprove'\" }\n",
        ),
        &["judge `r` never returns `aprove`"],
    );
    // Parallel branches cannot read each other.
    assert_rejects(
        &with_steps(
            "  - id: p\n    parallel:\n      branches:\n        - { id: one, steps: [{ id: x, run: a }] }\n        - { id: two, steps: [{ id: y, run: b, when: 'steps.x.exit_code == 0' }] }\n",
        ),
        &["p.two.y.when", "step `x` has not run yet here"],
    );
    // Inputs keep their declared types.
    assert_rejects(
        &with_steps("  - { id: a, run: x, when: \"inputs.n == 'three'\" }\n"),
        &["compares a int with a string"],
    );
}

#[test]
fn loops_read_their_own_steps_and_the_iteration() {
    let ok = with_steps(
        "  - id: l\n    loop: { until: 'steps.t.exit_code == 0 || iteration >= 2', max_iterations: 3 }\n    steps:\n      - { id: fix, agent: 'label:w', prompt: '{{steps.t.stderr}} try {{iteration}}' }\n      - { id: t, run: cargo test }\n  - { id: after, run: x, when: 'steps.t.exit_code == 0 && steps.l.iterations < 3' }\n",
    );
    Flow::from_yaml(&ok).unwrap_or_else(|e| panic!("{e}"));
    // `iteration` exists only inside the loop.
    assert_rejects(
        &with_steps("  - { id: a, run: x, when: 'iteration > 1' }\n"),
        &["unknown name `iteration`"],
    );
}

#[test]
fn merges_take_parallel_or_map_steps() {
    assert_rejects(
        &with_steps("  - { id: a, run: x }\n  - { id: m, merge: { from: [a] } }\n"),
        &["`a` is a run step"],
    );
    assert_rejects(
        &with_steps("  - { id: m, merge: { from: [] } }\n"),
        &["names no parallel or map step"],
    );
}

#[test]
fn inputs_and_budget_are_checked() {
    assert_rejects(
        "flow: t\ninputs: { n: { type: integer, default: three } }\nsteps:\n  - { id: a, run: x }\n",
        &["inputs.n", "is not a integer"],
    );
    assert_rejects(
        "flow: t\nbudget: { usd: 0 }\nsteps:\n  - { id: a, run: x }\n",
        &["budget.usd"],
    );
    assert_rejects(
        "flow: Bad Name\nsteps:\n  - { id: a, run: x }\n",
        &["is not a flow name"],
    );
    assert_rejects("flow: t\nsteps: []\n", &["at least one step"]);
    assert!(matches!(
        Flow::from_yaml("flow: t\nbudget: { wall_clock: soon }\nsteps:\n  - { id: a, run: x }\n"),
        Err(FlowError::Parse(m)) if m.contains("not a duration")
    ));
}

#[test]
fn the_json_schema_is_exported_and_current() {
    let schema = json_schema();
    let path = format!("{}/schema/flow.schema.json", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("FLOW_UPDATE_SCHEMA").is_some() {
        std::fs::write(&path, serde_json::to_string_pretty(&schema).unwrap() + "\n").unwrap();
    }
    // Compared as values: key order depends on serde_json's preserve_order feature,
    // which another crate in a workspace build may turn on.
    let checked_in: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_default())
            .unwrap_or_default();
    assert!(
        checked_in == schema,
        "{path} is stale: run FLOW_UPDATE_SCHEMA=1 cargo test -p flow --test schema"
    );

    let validator = jsonschema::validator_for(&schema).expect("the flow schema compiles");
    for name in ["test-fix-review.yaml", "every-step.yaml"] {
        let doc: Value = serde_yaml_ng::from_str(&fixture(name)).unwrap();
        let errors: Vec<String> = validator.iter_errors(&doc).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{name} violates the schema: {errors:?}");
    }
    // The schema catches the shape problems it can express.
    for bad in [
        "flow: t\nsteps: [{ id: a }]\n",
        "flow: t\nsteps: [{ id: a, run: x, bogus: 1 }]\n",
        "flow: t\nsteps: [{ id: l, loop: { until: 'true' }, steps: [{ id: b, run: x }] }]\n",
    ] {
        let doc: Value = serde_yaml_ng::from_str(bad).unwrap();
        assert!(!validator.is_valid(&doc), "schema should reject:\n{bad}");
    }
}
