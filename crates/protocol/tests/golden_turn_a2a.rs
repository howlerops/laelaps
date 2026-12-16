//! Golden tests for `protocol::mapping::turn_a2a` (M1A-005b): TurnEvent envelopes in → A2A
//! stream items out.
//!
//! Each case is a directory `tests/golden/turn_a2a/<case>/` with
//! - `input.json`: `{task_id, context_id, events: [envelope...]}`, one thread's log in order;
//! - `expected.json`: every `StreamResponse` the mapper answers, in order, plus the final
//!   `state` and `ended`.
//!
//! `UPDATE_GOLDEN=1 cargo test -p protocol --test golden_turn_a2a` rewrites every
//! `expected.json`; review the diff before committing. Every input envelope must validate
//! against the TurnEvent schemas, and every output must round-trip through the A2A types.
//! The cases together cover every plan §1.1 row (checked below), and the 5k-line diff case is
//! built in code (it would be a large file).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use jsonschema::{Retrieve, Uri};
use protocol::a2a::{PartContent, StreamResponse, TaskState};
use protocol::mapping::turn_a2a::{
    DIFF_CHUNK_LINES, DIFF_MEDIA_TYPE, EXT_TURN_EVENT, KIND_KEY, SEQ_KEY, TurnA2a, unified_diff,
};
use protocol::turn_event::{Activity, ActivityMode, ActivityType, Envelope, Event};
use serde_json::{Value, json};

const SCHEMA_BASE: &str = "https://sprite-machine.dev/schemas/turn-event/v1/";

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/turn_a2a")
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
    let schema = read_json(&root);
    jsonschema::options()
        .with_retriever(LocalSchemas)
        .build(&schema)
        .expect("the envelope schema compiles")
}

fn cases() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(golden_dir())
        .expect("golden dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty(), "no golden cases");
    dirs
}

fn run(input: &Value) -> (Vec<StreamResponse>, TurnA2a) {
    let mut mapper = TurnA2a::new(
        input["task_id"].as_str().expect("task_id"),
        input["context_id"].as_str().expect("context_id"),
    );
    let mut out = Vec::new();
    for event in input["events"].as_array().expect("events") {
        let envelope: Envelope = serde_json::from_value(event.clone()).expect("an envelope");
        out.extend(mapper.push(&envelope));
    }
    (out, mapper)
}

#[test]
fn golden_cases_match() {
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let validator = envelope_validator();
    for dir in cases() {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let input = read_json(&dir.join("input.json"));
        for event in input["events"].as_array().expect("events") {
            let errors: Vec<String> = validator
                .iter_errors(event)
                .map(|e| e.to_string())
                .collect();
            assert!(
                errors.is_empty(),
                "{name}: input envelope invalid: {errors:?}\n{event}"
            );
        }
        let (items, mapper) = run(&input);
        let actual = json!({
            "items": items,
            "state": mapper.state(),
            "ended": mapper.ended(),
        });
        // Every item round-trips through the A2A types.
        for item in &items {
            let value = serde_json::to_value(item).expect("serialize");
            let back: StreamResponse = serde_json::from_value(value).expect("an A2A item");
            assert_eq!(&back, item, "{name}: round trip");
        }
        let expected_path = dir.join("expected.json");
        if update {
            let text = serde_json::to_string_pretty(&actual).expect("json") + "\n";
            fs::write(&expected_path, text).expect("write expected");
            continue;
        }
        let expected = read_json(&expected_path);
        assert_eq!(
            actual,
            expected,
            "{name}: mapper output differs (UPDATE_GOLDEN=1 rewrites it)\n{}",
            serde_json::to_string_pretty(&actual).unwrap()
        );
    }
}

/// Every §1.1 row that maps to something is in some case, and every item has `ext/seq`.
#[test]
fn cases_cover_every_row() {
    let mut types = BTreeSet::new();
    let mut activities = BTreeSet::new();
    let mut interrupts = BTreeSet::new();
    let mut outcomes = BTreeSet::new();
    let mut states = BTreeSet::new();
    for dir in cases() {
        let input = read_json(&dir.join("input.json"));
        for event in input["events"].as_array().unwrap() {
            let event = &event["event"];
            types.insert(event["type"].as_str().unwrap().to_owned());
            match event["type"].as_str().unwrap() {
                "Activity" => {
                    activities.insert(event["activity_type"].as_str().unwrap().to_owned());
                }
                "Interrupt" => {
                    interrupts.insert(event["kind"].as_str().unwrap().to_owned());
                }
                "RunFinished" => {
                    outcomes.insert(event["outcome"]["type"].as_str().unwrap().to_owned());
                }
                "RunError" => {
                    outcomes.insert(event["reason"].as_str().unwrap().to_owned());
                }
                "StateDelta" | "StateSnapshot" => {
                    states.insert(event["scope"].as_str().unwrap().to_owned());
                }
                _ => {}
            }
        }
        let (items, _) = run(&input);
        for item in &items {
            let value = serde_json::to_value(item).unwrap();
            let inner = value.as_object().unwrap().values().next().unwrap();
            assert!(inner["metadata"][SEQ_KEY].is_u64(), "no ext/seq: {value}");
        }
    }
    for name in Event::TYPE_NAMES {
        // `StateSnapshot` maps like `StateDelta`; `Presence` and `Raw` map to nothing but are
        // in the cases to show that.
        if name != "StateSnapshot" {
            assert!(types.contains(name), "no golden case has {name}");
        }
    }
    for kind in ["diff", "plan", "terminal", "policy"] {
        assert!(activities.contains(kind), "no Activity{{{kind}}}");
    }
    for kind in ["approval", "form", "auth"] {
        assert!(interrupts.contains(kind), "no Interrupt{{{kind}}}");
    }
    for outcome in ["success", "interrupt", "cancelled", "error"] {
        assert!(outcomes.contains(outcome), "no run end {outcome}");
    }
    for scope in ["session", "usage"] {
        assert!(states.contains(scope), "no state {scope}");
    }
}

fn envelope(seq: u64, event: impl Into<Event>) -> Envelope {
    let mut envelope = Envelope::new(
        "th_1",
        Some("tk_1".to_owned()),
        Some("run_1".to_owned()),
        format!("2026-12-16T10:00:{:02}.000Z", seq % 60),
        event,
    );
    envelope.seq = seq;
    envelope
}

#[test]
fn a_5k_line_diff_is_three_chunks_that_reassemble() {
    let new_text: String = (0..5000).map(|n| format!("line {n}\n")).collect();
    let activity = Activity {
        activity_id: "tc_big:big.txt".to_owned(),
        activity_type: ActivityType::Diff,
        mode: ActivityMode::Snapshot,
        content: Some(
            json!({ "tool_call_id": "tc_big", "path": "big.txt", "old_text": null, "new_text": new_text })
                .as_object()
                .unwrap()
                .clone(),
        ),
        patch: None,
    };
    let mut mapper = TurnA2a::new("tk_1", "th_1");
    mapper.push(&envelope(
        1,
        protocol::turn_event::RunStarted {
            reason: protocol::turn_event::RunReason::Prompt,
            parent_run_id: None,
            agent_id: None,
            machine_id: None,
        },
    ));
    let items = mapper.push(&envelope(2, activity));
    assert_eq!(
        items.len(),
        3,
        "5003 diff lines in parts of {DIFF_CHUNK_LINES}"
    );
    let mut reassembled = String::new();
    for (index, item) in items.iter().enumerate() {
        let StreamResponse::ArtifactUpdate(update) = item else {
            panic!("an artifact update: {item:?}");
        };
        assert_eq!(update.artifact.artifact_id, "tc_big:big.txt");
        assert_eq!(update.append, Some(index > 0));
        assert_eq!(update.last_chunk, Some(index == 2));
        assert_eq!(update.artifact.extensions, vec![EXT_TURN_EVENT.to_owned()]);
        let [part] = update.artifact.parts.as_slice() else {
            panic!("one part");
        };
        assert_eq!(part.media_type.as_deref(), Some(DIFF_MEDIA_TYPE));
        let PartContent::Text(text) = &part.content else {
            panic!("a text part");
        };
        assert!(text.lines().count() <= DIFF_CHUNK_LINES);
        reassembled.push_str(text);
        if index == 0 {
            let metadata = update.artifact.metadata.as_ref().expect("metadata");
            assert_eq!(metadata[KIND_KEY], "tool.diff");
            assert_eq!(metadata["path"], "big.txt");
            assert_eq!(metadata["tool_call_id"], "tc_big");
        }
    }
    assert_eq!(reassembled, unified_diff("big.txt", None, &new_text));
    assert!(reassembled.starts_with("--- /dev/null\n+++ b/big.txt\n@@ -0,0 +1,5000 @@\n+line 0\n"));
    assert_eq!(reassembled.lines().count(), 5003);
}

#[test]
fn an_approval_is_input_required_with_ext_approval() {
    let input = read_json(&golden_dir().join("approval_then_resume/input.json"));
    let (items, mapper) = run(&input);
    let interrupt = items
        .iter()
        .find_map(|item| match item {
            StreamResponse::StatusUpdate(update)
                if update.status.state == TaskState::InputRequired =>
            {
                Some(update)
            }
            _ => None,
        })
        .expect("an INPUT_REQUIRED update");
    let message = interrupt.status.message.as_ref().expect("a message");
    let data = message
        .parts
        .iter()
        .find(|part| {
            part.metadata
                .as_ref()
                .is_some_and(|m| m[KIND_KEY] == "approval")
        })
        .expect("an ext approval part");
    let PartContent::Data(data) = &data.content else {
        panic!("a data part");
    };
    assert_eq!(data["interrupt_id"], "int_1");
    assert_eq!(
        message.parts[0].as_text(),
        Some("Allow edit to src/main.rs?: One file changes.")
    );
    assert_eq!(mapper.state(), TaskState::Completed);
}

/// Two mappers fed the same log answer the same items (each subscriber has its own).
#[test]
fn concurrent_subscribers_see_the_same_items() {
    for dir in cases() {
        let input = read_json(&dir.join("input.json"));
        assert_eq!(run(&input).0, run(&input).0);
    }
}
