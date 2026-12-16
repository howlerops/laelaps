//! A `judge` step (M5C-006): an agent step whose answer is a verdict. It runs as an agent step
//! ([`super::agent`]) with one difference in its schema and one in its result:
//!
//! - the schema is the step's `judge.schema` (inline JSON, or a name the host resolves, as for
//!   `output.schema`) joined with the verdict shape ([`verdict_schema`]): an object with a
//!   string `verdict` (one of `judge.verdicts` when listed) and string `notes`;
//! - the step's fields are `verdict` and `notes` read from the answer, beside `output` (the
//!   whole answer) and the child task ([`lift`]), so `steps.<id>.verdict` drives a `loop`'s
//!   `until` or a `branch`.

use serde_json::{Map, Value, json};

use super::agent::{SchemaSource, schema_source_text};
use crate::engine::StepOutcome;
use crate::schema::JudgeSpec;

/// Where the step's own schema comes from.
pub fn source(spec: &JudgeSpec) -> Result<SchemaSource<'_>, String> {
    schema_source_text(&spec.schema).map_err(|error| error.replace("output.schema", "judge.schema"))
}

/// The verdict shape every judge's answer has.
pub fn verdict_schema(spec: &JudgeSpec) -> Map<String, Value> {
    let mut verdict = json!({ "type": "string", "minLength": 1 });
    if !spec.verdicts.is_empty() {
        verdict["enum"] = json!(spec.verdicts);
    }
    match json!({
        "type": "object",
        "required": ["verdict", "notes"],
        "properties": { "verdict": verdict, "notes": { "type": "string" } },
    }) {
        Value::Object(schema) => schema,
        _ => unreachable!("json! of an object"),
    }
}

/// The schema the answer is checked against: the verdict shape and the step's own, both.
pub fn schema(spec: &JudgeSpec, own: Map<String, Value>) -> Map<String, Value> {
    let base = verdict_schema(spec);
    if own.is_empty() {
        return base;
    }
    match json!({ "allOf": [Value::Object(base), Value::Object(own)] }) {
        Value::Object(schema) => schema,
        _ => unreachable!("json! of an object"),
    }
}

/// A judge's fields: `verdict` and `notes` lifted out of the checked answer.
pub fn lift(outcome: StepOutcome) -> StepOutcome {
    match outcome {
        StepOutcome::Succeeded(mut fields) => {
            let answer = fields.get("output").cloned().unwrap_or(Value::Null);
            for key in ["verdict", "notes"] {
                fields.insert(key.into(), answer.get(key).cloned().unwrap_or(Value::Null));
            }
            StepOutcome::Succeeded(fields)
        }
        failed => failed,
    }
}
