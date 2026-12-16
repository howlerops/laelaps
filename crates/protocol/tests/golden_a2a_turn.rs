//! Golden tests for `protocol::mapping::a2a_turn` (M2-005): an outside agent's A2A stream in →
//! TurnEvents out.
//!
//! Each case is a directory `tests/golden/a2a_turn/<case>/` with
//! - `input.json`: `{task_id, items: [StreamResponse...]}`, what the agent streamed, repeats and
//!   resubscribes included;
//! - `expected.json`: every TurnEvent the mapper answers (`key`, `run_id`, `event`), and the
//!   final `ended`, `paused` and `remote_task_id`.
//!
//! `UPDATE_GOLDEN=1 cargo test -p protocol --test golden_a2a_turn` rewrites every
//! `expected.json`; review the diff before committing. The cases are agents that know nothing
//! of our extension ("BYO"). Our own streams are checked in code: every `turn_a2a` case is
//! mapped out and back in, and replayed with drops, resubscribes and repeats.
//!
//! Every output, after the hub's `UserMessage`, must pass `validate_sequence` (and
//! `validate_complete` once the task ended), and every envelope the TurnEvent schemas.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use jsonschema::{Retrieve, Uri};
use protocol::a2a::{StreamResponse, Task, TaskState, TaskStatus};
use protocol::mapping::a2a_turn::{A2aTurn, Ingested};
use protocol::mapping::acp_turn::{validate_complete, validate_sequence};
use protocol::mapping::turn_a2a::TurnA2a;
use protocol::tunnel::{Actor, ActorKind, ContentPart};
use protocol::turn_event::{Envelope, Event, UserMessage};
use serde_json::{Value, json};

const SCHEMA_BASE: &str = "https://sprite-machine.dev/schemas/turn-event/v1/";
const TS: &str = "2026-12-16T11:00:00.000Z";
const EXPIRES: &str = "2026-12-16T12:00:00.000Z";
const TASK: &str = "tk_9";

fn golden_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

struct LocalSchemas;

impl Retrieve for LocalSchemas {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let name = uri
            .as_str()
            .strip_prefix(SCHEMA_BASE)
            .ok_or_else(|| format!("unexpected schema uri {uri}"))?;
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("schemas/turn-event")
            .join(name);
        Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
    }
}

fn envelope_validator() -> jsonschema::Validator {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/turn-event/envelope.schema.json");
    jsonschema::options()
        .with_retriever(LocalSchemas)
        .build(&read_json(&root))
        .expect("the envelope schema compiles")
}

fn cases(name: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(golden_dir(name))
        .expect("golden dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no golden cases in {name}");
    dirs
}

fn agent() -> Actor {
    Actor {
        kind: ActorKind::Agent,
        id: "agt_byo".into(),
        name: Some("Outside agent".into()),
        device_id: None,
    }
}

fn mapper() -> A2aTurn {
    A2aTurn::new(TASK, agent(), EXPIRES)
}

fn ingest(mapper: &mut A2aTurn, items: &[StreamResponse]) -> Vec<Ingested> {
    items.iter().flat_map(|item| mapper.push(item)).collect()
}

/// The hub's `UserMessage` that opens the task, then the ingested events, as envelopes.
fn envelopes(events: &[Ingested]) -> Vec<Envelope> {
    let user = Envelope::new(
        "th_9",
        Some(TASK.to_owned()),
        None,
        TS,
        UserMessage {
            message_id: "msg_tk_9".into(),
            parts: vec![ContentPart::Text { text: "go".into() }],
            author: Actor {
                kind: ActorKind::User,
                id: "usr_1".into(),
                name: None,
                device_id: None,
            },
        },
    );
    let mut out = vec![user];
    for (index, ingested) in events.iter().enumerate() {
        let mut envelope = Envelope::new(
            "th_9",
            Some(TASK.to_owned()),
            ingested.run_id.clone(),
            TS,
            ingested.event.clone(),
        );
        envelope.seq = index as u64 + 2;
        out.push(envelope);
    }
    out[0].seq = 1;
    out
}

/// The events are a valid task log, complete once the task ended, with unique keys.
fn check(name: &str, events: &[Ingested], ended: bool, validator: &jsonschema::Validator) {
    let log = envelopes(events);
    validate_sequence(&log).unwrap_or_else(|e| panic!("{name}: invalid sequence: {e:?}"));
    if ended {
        validate_complete(&log).unwrap_or_else(|e| panic!("{name}: incomplete: {e:?}"));
    }
    for envelope in &log {
        let value = serde_json::to_value(envelope).expect("serialize");
        let errors: Vec<String> = validator
            .iter_errors(&value)
            .map(|e| e.to_string())
            .collect();
        assert!(
            errors.is_empty(),
            "{name}: envelope invalid: {errors:?}\n{value}"
        );
    }
    let mut keys = HashSet::new();
    for ingested in events {
        assert!(
            keys.insert(ingested.key.clone()),
            "{name}: key twice: {}",
            ingested.key
        );
        assert!(
            ingested.key.len() <= 128,
            "{name}: long key {}",
            ingested.key
        );
        assert!(
            protocol::turn_event::is_valid_id(&ingested.key),
            "{name}: bad key {}",
            ingested.key
        );
    }
}

fn as_json(events: &[Ingested]) -> Value {
    Value::Array(
        events
            .iter()
            .map(|ingested| {
                json!({"key": ingested.key, "run_id": ingested.run_id, "event": ingested.event})
            })
            .collect(),
    )
}

#[test]
fn golden_cases_match() {
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let validator = envelope_validator();
    for dir in cases("a2a_turn") {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let input = read_json(&dir.join("input.json"));
        let items: Vec<StreamResponse> =
            serde_json::from_value(input["items"].clone()).expect("A2A items");
        let mut mapper = mapper();
        let events = ingest(&mut mapper, &items);
        check(&name, &events, mapper.ended(), &validator);
        let actual = json!({
            "events": as_json(&events),
            "ended": mapper.ended(),
            "paused": mapper.paused(),
            "remote_task_id": mapper.remote_task_id(),
        });
        let expected_path = dir.join("expected.json");
        if update {
            let text = serde_json::to_string_pretty(&actual).expect("json") + "\n";
            fs::write(&expected_path, text).expect("write expected");
            continue;
        }
        assert_eq!(
            actual,
            read_json(&expected_path),
            "{name}: mapper output differs (UPDATE_GOLDEN=1 rewrites it)\n{}",
            serde_json::to_string_pretty(&actual).unwrap()
        );
    }
}

/// What one of our own tasks streams (the `turn_a2a` golden inputs, mapped out).
fn our_streams() -> Vec<(String, Vec<Envelope>, Vec<StreamResponse>)> {
    cases("turn_a2a")
        .into_iter()
        .map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let input = read_json(&dir.join("input.json"));
            let mut out = TurnA2a::new(
                input["task_id"].as_str().unwrap(),
                input["context_id"].as_str().unwrap(),
            );
            let envelopes: Vec<Envelope> =
                serde_json::from_value(input["events"].clone()).expect("envelopes");
            let items = envelopes.iter().flat_map(|e| out.push(e)).collect();
            (name, envelopes, items)
        })
        .collect()
}

fn ids(events: impl Iterator<Item = Value>, key: &str) -> BTreeSet<String> {
    events
        .filter_map(|event| event.get(key).and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn end_of(events: impl Iterator<Item = Value>) -> Option<String> {
    events
        .filter_map(|event| match event["type"].as_str()? {
            "RunFinished" => Some(event["outcome"]["type"].as_str()?.to_owned()),
            "RunError" => Some(event["reason"].as_str()?.to_owned()),
            _ => None,
        })
        .last()
}

/// Our own stream, out and back in, keeps its tool calls, interrupts and how it ended.
#[test]
fn our_streams_come_back_as_they_went() {
    let validator = envelope_validator();
    for (name, sent, items) in our_streams() {
        let mut mapper = mapper();
        let events = ingest(&mut mapper, &items);
        check(&name, &events, mapper.ended(), &validator);
        // What went out: the log up to its end (the mapper out ignores anything after).
        let end = sent
            .iter()
            .position(|e| {
                let event = serde_json::to_value(&e.event).unwrap();
                event["type"] == "RunError"
                    || (event["type"] == "RunFinished" && event["outcome"]["type"] != "interrupt")
            })
            .map_or(sent.len(), |at| at + 1);
        let went = || {
            sent[..end]
                .iter()
                .map(|e| serde_json::to_value(&e.event).unwrap())
        };
        let came = || {
            events
                .iter()
                .map(|e| serde_json::to_value(&e.event).unwrap())
        };
        for key in [
            "tool_call_id",
            "interrupt_id",
            "checkpoint_id",
            "subagent_run_id",
        ] {
            assert_eq!(ids(came(), key), ids(went(), key), "{name}: {key}s");
        }
        assert_eq!(end_of(came()), end_of(went()), "{name}: how it ended");
    }
}

/// A stream dropped anywhere and resubscribed (a leading `Task`, then items again from an
/// earlier point) gives exactly the events of the stream read once.
#[test]
fn a_dropped_stream_resubscribed_adds_no_duplicates() {
    for (name, _, items) in our_streams() {
        let mut once = mapper();
        let whole = ingest(&mut once, &items);
        let task_id = match &items[0] {
            StreamResponse::StatusUpdate(update) => update.task_id.clone(),
            StreamResponse::ArtifactUpdate(update) => update.task_id.clone(),
            other => panic!("{name}: first item {other:?}"),
        };
        for drop_at in 1..items.len() {
            for back in [0, drop_at / 2, drop_at.saturating_sub(1)] {
                let mut mapper = mapper();
                let mut events = ingest(&mut mapper, &items[..drop_at]);
                // The leading task of the new stream: where the task stands, nothing more.
                let state = last_state(&items[..drop_at]);
                let leading = StreamResponse::Task(Task {
                    id: task_id.clone(),
                    context_id: None,
                    status: TaskStatus {
                        state,
                        message: None,
                        timestamp: None,
                    },
                    artifacts: Vec::new(),
                    history: Vec::new(),
                    metadata: None,
                });
                events.extend(mapper.push(&leading));
                events.extend(ingest(&mut mapper, &items[back..]));
                // The same events; keys may differ where the leading task brought them.
                assert_eq!(
                    without_keys(&events),
                    without_keys(&whole),
                    "{name}: dropped at {drop_at}, replayed from {back}"
                );
            }
        }
    }
}

fn without_keys(events: &[Ingested]) -> Vec<(Option<String>, Value)> {
    events
        .iter()
        .map(|e| (e.run_id.clone(), serde_json::to_value(&e.event).unwrap()))
        .collect()
}

fn last_state(items: &[StreamResponse]) -> TaskState {
    items
        .iter()
        .rev()
        .find_map(|item| match item {
            StreamResponse::StatusUpdate(update) => Some(update.status.state),
            _ => None,
        })
        .unwrap_or(TaskState::Working)
}

/// Items of another task, and anything after the end, add nothing.
#[test]
fn foreign_items_and_items_after_the_end_add_nothing() {
    for (name, _, items) in our_streams() {
        let mut mapper = mapper();
        let whole = ingest(&mut mapper, &items);
        if mapper.ended() {
            assert!(
                ingest(&mut mapper, &items).is_empty(),
                "{name}: after the end"
            );
        }
        let mut other = A2aTurn::new(TASK, agent(), EXPIRES);
        let mut first: Vec<StreamResponse> = vec![items[0].clone()];
        let mut foreign = items.clone();
        for item in &mut foreign {
            if let StreamResponse::StatusUpdate(update) = item {
                update.task_id = "someone_else".into();
            }
            if let StreamResponse::ArtifactUpdate(update) = item {
                update.task_id = "someone_else".into();
            }
        }
        first.append(&mut foreign);
        let events = ingest(&mut other, &first);
        assert!(events.len() < whole.len() || whole.len() <= 1, "{name}");
    }
}

/// An unknown `Event` kind of ours inside an ext part is left out, not appended.
#[test]
fn an_ext_part_that_is_not_an_event_is_left_out() {
    let item: StreamResponse = serde_json::from_value(json!({"statusUpdate": {
        "taskId": "rt_1", "contextId": "c", "status": {"state": "TASK_STATE_WORKING", "message": {
            "messageId": "m", "role": "ROLE_AGENT", "parts": [
                {"data": {"type": "NotAnEvent"}, "metadata": {"ext/kind": "tool"}},
                {"data": {"type": "ToolCallEnd", "tool_call_id": "never_started", "status": "completed"},
                 "metadata": {"ext/kind": "tool"}}
            ]}}, "metadata": {"ext/seq": 1}}}))
    .unwrap();
    let mut mapper = mapper();
    let events = mapper.push(&item);
    let types: Vec<&str> = events.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(types, ["RunStarted"]);
    let _ = Event::TYPE_NAMES;
}

/// Push webhooks (M2-006) take one item per request, with the mapper saved in between: a mapper
/// stored and read back after every item answers exactly what one mapper does.
#[test]
fn a_mapper_saved_between_items_answers_the_same() {
    for dir in cases("a2a_turn") {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let input = read_json(&dir.join("input.json"));
        let items: Vec<StreamResponse> =
            serde_json::from_value(input["items"].clone()).expect("A2A items");
        let mut whole = mapper();
        let expected = ingest(&mut whole, &items);
        let mut saved = serde_json::to_string(&mapper()).expect("save");
        let mut events = Vec::new();
        for item in &items {
            let mut one: A2aTurn = serde_json::from_str(&saved).expect("load");
            events.extend(one.push(item));
            saved = serde_json::to_string(&one).expect("save");
        }
        let last: A2aTurn = serde_json::from_str(&saved).expect("load");
        assert_eq!(as_json(&events), as_json(&expected), "{name}");
        assert_eq!(last.ended(), whole.ended(), "{name}");
        assert_eq!(last.remote_task_id(), whole.remote_task_id(), "{name}");
    }
}
