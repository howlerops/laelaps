//! The `human` step: an approval or form gate (PLAN §4.9).
//!
//! When the step starts, the engine renders `human.prompt` and hands the runner an
//! [`Interrupt`] (turn-event §4.5) with the step's deadline as `expires_at`; the host shows it
//! and sends the push. The answer comes back through `complete` as the step's output
//! ([`answer`]): `approved`, `response` (a form's data) and `by`. Past the deadline the engine
//! applies `on_timeout` itself ([`timeout_outcome`]) and cancels the attempt, so the host
//! withdraws the interrupt:
//!
//! | `on_timeout` | the step |
//! | --- | --- |
//! | `stop` (default) | fails, so the flow stops |
//! | `approve` | succeeds with `approved: true, by: "timeout"` |
//! | `reject` | succeeds with `approved: false, by: "timeout"`, so the flow carries on |

use protocol::turn_event::{
    Interrupt, InterruptKind, InterruptOption, PermissionOptionKind, ResolvedOutcome,
    format_timestamp,
};
use serde_json::{Map, Value, json};

use crate::engine::{StepFailure, StepOutcome};
use crate::schema::{HumanSpec, OnTimeout, Step};

/// How long a gate waits when neither `human.timeout` nor the step's `timeout` is set: a
/// day, so a forgotten gate ends instead of holding the run open for good.
pub const DEFAULT_TIMEOUT_SECS: u64 = 24 * 60 * 60;

/// The approval option ids of a yes/no gate.
pub const APPROVE: &str = "approve";
pub const REJECT: &str = "reject";

/// Who answers a gate that timed out, in its output's `by`.
pub const BY_TIMEOUT: &str = "timeout";

fn spec(step: &Step) -> Option<&HumanSpec> {
    step.human.as_ref()
}

/// The gate's wait in seconds: `human.timeout`, else the step's `timeout`, else
/// [`DEFAULT_TIMEOUT_SECS`].
pub fn timeout_secs(step: &Step) -> u64 {
    spec(step)
        .and_then(|h| h.timeout.as_ref())
        .or(step.timeout.as_ref())
        .map_or(DEFAULT_TIMEOUT_SECS, |t| t.as_secs())
}

/// What a gate does when nobody answers in time (`stop` when unset).
pub fn on_timeout(step: &Step) -> OnTimeout {
    spec(step)
        .and_then(|h| h.on_timeout)
        .unwrap_or(OnTimeout::Stop)
}

fn output(approved: bool, response: Value, by: &str) -> StepOutcome {
    let mut fields = Map::new();
    fields.insert("approved".into(), approved.into());
    fields.insert("response".into(), response);
    fields.insert("by".into(), by.into());
    StepOutcome::Succeeded(fields)
}

/// The step's result when its deadline passes with no answer. Never retried.
pub fn timeout_outcome(step: &Step) -> StepOutcome {
    match on_timeout(step) {
        OnTimeout::Stop => StepOutcome::Failed(StepFailure::new(
            format!(
                "nobody answered within {}s, and on_timeout is stop",
                timeout_secs(step)
            ),
            false,
        )),
        OnTimeout::Approve => output(true, Value::Null, BY_TIMEOUT),
        OnTimeout::Reject => output(false, Value::Null, BY_TIMEOUT),
    }
}

/// The step's result for an answer: an option picked on a yes/no gate, a form's data, a
/// decline, or the interrupt ending some other way. `by` names who answered.
pub fn answer(step: &Step, outcome: &ResolvedOutcome, by: &str) -> StepOutcome {
    match outcome {
        ResolvedOutcome::Selected { option_id } if option_id == APPROVE => {
            output(true, Value::Null, by)
        }
        ResolvedOutcome::Selected { option_id } if option_id == REJECT => {
            output(false, Value::Null, by)
        }
        ResolvedOutcome::Selected { option_id } => StepOutcome::Failed(StepFailure::new(
            format!("`{option_id}` is not an answer to this gate: pick {APPROVE} or {REJECT}"),
            false,
        )),
        ResolvedOutcome::Submitted { data } => output(true, data.clone(), by),
        ResolvedOutcome::Declined => output(false, Value::Null, by),
        ResolvedOutcome::Expired => timeout_outcome(step),
        ResolvedOutcome::Cancelled => StepOutcome::Failed(StepFailure::new(
            "the question was withdrawn before anyone answered",
            false,
        )),
    }
}

/// The form's JSON Schema, when `human.form` holds one (JSON text).
pub fn form_schema(spec: &HumanSpec) -> Option<Result<Map<String, Value>, String>> {
    let text = spec.form.as_deref()?;
    Some(match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(schema)) => Ok(schema),
        Ok(_) => Err("is not a JSON Schema object".to_owned()),
        Err(error) => Err(format!("is not JSON: {error}")),
    })
}

/// The `Interrupt` a started gate raises: `title` is the rendered prompt, `interrupt_id` the
/// attempt's idempotency key (so a re-issued start raises the same one), `expires_at` the
/// step's deadline.
pub fn interrupt(step: &Step, prompt: &str, interrupt_id: &str, expires_ms: u64) -> Interrupt {
    let schema = spec(step).and_then(form_schema).and_then(Result::ok);
    let options = schema.is_none().then(|| {
        vec![
            InterruptOption {
                option_id: APPROVE.into(),
                name: "Approve".into(),
                kind: PermissionOptionKind::AllowOnce,
            },
            InterruptOption {
                option_id: REJECT.into(),
                name: "Reject".into(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ]
    });
    Interrupt {
        interrupt_id: interrupt_id.to_owned(),
        kind: if schema.is_some() {
            InterruptKind::Form
        } else {
            InterruptKind::Approval
        },
        title: prompt.to_owned(),
        message: None,
        expires_at: format_timestamp(expires_ms),
        tool_call_id: None,
        options,
        response_schema: schema,
        url: None,
    }
}

/// The interrupt as a turn event's payload, `type` included.
pub fn interrupt_event(interrupt: &Interrupt) -> Value {
    let mut value = json!(interrupt);
    if let Value::Object(map) = &mut value {
        map.insert("type".into(), "Interrupt".into());
    }
    value
}
