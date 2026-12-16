//! Golden tests for `protocol::mapping::flow_turn` (M5C-010): flow run states in → TurnEvent
//! JSON out.
//!
//! Each case is a directory `tests/golden/flow_turn/<case>/` with
//! - `input.json`: `{thread_id, task_id, steps: [...]}`, the calls the Flow DO makes on the
//!   mapper: `start` (`state`, `author`), `observe` (`state`) and `child_event` (`step_id`,
//!   `iteration`, `child_thread_id`, `event`), each with `ts`. The states are the flow
//!   engine's own `Engine::state()`, recorded by `cargo test -p flow --test flow_turn`
//!   (`UPDATE_GOLDEN=1` there rewrites the inputs);
//! - `expected.json`: the envelopes the mapper returns, stamped `seq` 1..N by [`ThreadSeq`].
//!
//! `UPDATE_GOLDEN=1 cargo test -p protocol --test golden_flow_turn` rewrites every
//! `expected.json`; review the diff before committing. Every case must also validate against
//! the JSON schemas in `schemas/turn-event`, pass `validate_complete` (turn-event.md §5) and
//! round-trip through the serde types.

use std::fs;
use std::path::{Path, PathBuf};

use jsonschema::{Retrieve, Uri};
use protocol::mapping::acp_turn::validate_complete;
use protocol::mapping::flow_turn::{FlowState, FlowTurnMapper};
use protocol::turn_event::{
    Actor, Envelope, Event, MAX_ENVELOPE_BYTES, ResolvedOutcome, ThreadSeq,
};
use serde_json::{Map, Value};

const SCHEMA_BASE: &str = "https://sprite-machine.dev/schemas/turn-event/v1/";

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/flow_turn")
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn state(step: &Value) -> FlowState {
    serde_json::from_value(step["state"].clone()).expect("a flow state")
}

fn execute(input: &Value) -> Vec<Envelope> {
    let mut mapper = FlowTurnMapper::new(
        input["thread_id"].as_str().expect("thread_id"),
        input["task_id"].as_str().expect("task_id"),
    );
    let mut seq = ThreadSeq::new();
    let mut log = Vec::new();
    for step in input["steps"].as_array().expect("steps") {
        let ts = step["ts"].as_str().expect("ts");
        let produced = match step["op"].as_str().expect("op") {
            "start" => {
                let author: Actor = serde_json::from_value(step["author"].clone()).expect("author");
                mapper.start(&state(step), author, ts)
            }
            "observe" => mapper.observe(&state(step), ts),
            "child_event" => {
                let event: Map<String, Value> =
                    serde_json::from_value(step["event"].clone()).expect("event");
                mapper.child_event(
                    step["step_id"].as_str().expect("step_id"),
                    step["iteration"].as_u64().expect("iteration") as u32,
                    step["child_thread_id"].as_str().expect("child_thread_id"),
                    event,
                    ts,
                )
            }
            other => panic!("unknown step op {other}"),
        };
        log.extend(
            produced
                .into_iter()
                .map(|envelope| seq.stamp(envelope).expect("producer envelopes have seq 0")),
        );
    }
    log
}

// ---- schema -------------------------------------------------------------------------------

/// Resolves `SCHEMA_BASE/<path>` to the file under `schemas/turn-event`.
struct SchemaFiles {
    dir: PathBuf,
}

impl Retrieve for SchemaFiles {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let relative = uri
            .as_str()
            .strip_prefix(SCHEMA_BASE)
            .ok_or_else(|| format!("unexpected schema reference {uri}"))?;
        let text = fs::read_to_string(self.dir.join(relative))?;
        Ok(serde_json::from_str(&text)?)
    }
}

fn envelope_validator() -> jsonschema::Validator {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/turn-event");
    let root = read_json(&dir.join("envelope.schema.json"));
    jsonschema::options()
        .with_retriever(SchemaFiles { dir })
        .build(&root)
        .expect("envelope schema compiles")
}

fn assert_schema_valid(validator: &jsonschema::Validator, what: &str, envelope: &Value) {
    let errors: Vec<String> = validator
        .iter_errors(envelope)
        .map(|error| error.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{what}: {envelope}\nviolates the envelope schema: {errors:?}"
    );
}

// ---- the golden check ---------------------------------------------------------------------

fn assert_well_formed(what: &str, log: &[Envelope]) -> Vec<Value> {
    let validator = envelope_validator();
    let wire: Vec<Value> = log
        .iter()
        .map(|envelope| serde_json::to_value(envelope).expect("serializes"))
        .collect();
    for (envelope, value) in log.iter().zip(&wire) {
        assert_schema_valid(&validator, what, value);
        let back: Envelope = serde_json::from_value(value.clone()).expect("round trips");
        assert_eq!(&back, envelope, "{what}: serde round trip");
        let size = serde_json::to_vec(value).expect("bytes").len();
        assert!(
            size <= MAX_ENVELOPE_BYTES,
            "{what}: envelope of {size} bytes exceeds the 256 KiB limit"
        );
        assert_eq!(
            envelope.thread_id, "fr_review",
            "{what}: thread_id is the flow run id"
        );
    }
    if let Err(error) = validate_complete(log) {
        panic!("{what}: violates turn-event.md §5: {error}");
    }
    wire
}

fn run_golden(case: &str) -> Vec<Envelope> {
    let dir = golden_dir().join(case);
    let input = read_json(&dir.join("input.json"));
    let log = execute(&input);
    let wire = assert_well_formed(case, &log);
    let actual = Value::Array(wire);
    let expected_path = dir.join("expected.json");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let mut text = serde_json::to_string_pretty(&actual).expect("pretty");
        text.push('\n');
        fs::write(&expected_path, text).expect("write expected.json");
        return log;
    }
    let expected = read_json(&expected_path);
    assert_eq!(
        actual,
        expected,
        "{case}: output differs from expected.json (UPDATE_GOLDEN=1 rewrites it)\nactual:\n{}",
        serde_json::to_string_pretty(&actual).expect("pretty")
    );
    log
}

fn types(log: &[Envelope]) -> Vec<&'static str> {
    log.iter().map(|e| e.event.type_name()).collect()
}

fn count(log: &[Envelope], name: &str) -> usize {
    types(log).iter().filter(|t| **t == name).count()
}

#[test]
fn parallel_loop_gate() {
    let log = run_golden("parallel_loop_gate");
    // Every step opens and closes; each agent attempt is a subagent.
    assert_eq!(count(&log, "StepStarted"), count(&log, "StepFinished"));
    assert_eq!(
        count(&log, "SubagentStarted"),
        3,
        "write_docs and two fixes"
    );
    assert_eq!(count(&log, "SubagentFinished"), 3);
    // The agent tasks' own events are nested as Raw{child}.
    assert_eq!(count(&log, "Raw"), 2);
    // Loop iterations carry their number.
    let fix_iterations: Vec<Option<u64>> = log
        .iter()
        .filter_map(|e| match &e.event {
            Event::StepStarted(s) if s.step_name == "fix" => Some(s.iteration),
            _ => None,
        })
        .collect();
    assert_eq!(fix_iterations, [Some(1), Some(2)]);
    // One snapshot, then deltas.
    assert_eq!(count(&log, "StateSnapshot"), 1);
    assert!(count(&log, "StateDelta") > 0);
    // The gate: interrupt, pause, answer, resume, end.
    let tail: Vec<&str> = types(&log).into_iter().rev().take(7).collect();
    assert_eq!(
        tail.into_iter().rev().collect::<Vec<_>>(),
        [
            "Interrupt",
            "RunFinished",
            "InterruptResolved",
            "RunStarted",
            "StepFinished",
            "StateDelta",
            "RunFinished"
        ]
    );
    let resolved = log.iter().find_map(|e| match &e.event {
        Event::InterruptResolved(r) => Some(r),
        _ => None,
    });
    assert_eq!(
        resolved.map(|r| (&r.outcome, r.resolved_by.id.as_str())),
        Some((
            &ResolvedOutcome::Selected {
                option_id: "approve".into()
            },
            "jacob"
        ))
    );
}

#[test]
fn gate_timeout() {
    let log = run_golden("gate_timeout");
    let resolved = log.iter().find_map(|e| match &e.event {
        Event::InterruptResolved(r) => Some(r),
        _ => None,
    });
    assert_eq!(
        resolved.map(|r| (&r.outcome, r.resolved_by.id.as_str())),
        Some((&ResolvedOutcome::Expired, "flow"))
    );
}

#[test]
fn cancelled_at_gate() {
    let log = run_golden("cancelled_at_gate");
    assert_eq!(types(&log).last(), Some(&"RunError"));
    assert!(log.iter().any(|e| matches!(
        &e.event,
        Event::InterruptResolved(r) if r.outcome == ResolvedOutcome::Cancelled
    )));
}

#[test]
fn agent_retry_failed() {
    let log = run_golden("agent_retry_failed");
    // Two attempts, two subagents, both ending in errors; the step itself opens once.
    assert_eq!(count(&log, "SubagentStarted"), 2);
    assert_eq!(count(&log, "SubagentError"), 2);
    assert_eq!(count(&log, "StepStarted"), 1);
    assert_eq!(types(&log).last(), Some(&"RunError"));
}

#[test]
fn an_agent_attempt_names_its_child_task() {
    // M5C-003b: the Flow DO shows a running agent row's child task; SubagentStarted carries it.
    let mut input = read_json(&golden_dir().join("agent_retry_failed/input.json"));
    for step in input["steps"].as_array_mut().expect("steps") {
        let Some(rows) = step["state"]["steps"].as_array_mut() else {
            continue;
        };
        for row in rows {
            let attempt = row["attempt"].as_u64().unwrap_or(1);
            row["child"] = serde_json::json!({
                "agent_id": "agt_review",
                "thread_id": format!("th_child{attempt}"),
                "task_id": format!("tk_child{attempt}"),
            });
        }
    }
    let log = execute(&input);
    let started: Vec<_> = log
        .iter()
        .filter_map(|e| match &e.event {
            Event::SubagentStarted(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 2);
    for (i, s) in started.iter().enumerate() {
        let n = i + 1;
        assert_eq!(s.agent_id.as_deref(), Some("agt_review"));
        assert_eq!(
            s.child_thread_id.as_deref(),
            Some(format!("th_child{n}").as_str())
        );
        assert_eq!(
            s.child_task_id.as_deref(),
            Some(format!("tk_child{n}").as_str())
        );
    }
}

#[test]
fn every_golden_directory_has_a_test() {
    let mut on_disk: Vec<String> = fs::read_dir(golden_dir())
        .expect("golden dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    on_disk.sort();
    assert_eq!(
        on_disk,
        [
            "agent_retry_failed",
            "cancelled_at_gate",
            "gate_timeout",
            "parallel_loop_gate"
        ]
    );
}
