//! The leaf steps this Worker runs itself, and the bodies of the Flow DO's routes.
//!
//! The steps this Worker runs itself are the built-in actions below; every other leaf
//! (agent, run, judge, human, ...) stays running until its result is posted to the DO's
//! `steps/{id}/complete` route, which M5C-003 and later items call when the work ends.

use flow::engine::drive::Started;
use flow::engine::{StartStep, StepFailure, StepOutcome};
use serde::Deserialize;
use serde_json::{Map, Value};

/// What starting a leaf step does in this Worker today.
///
/// - `action: flow.noop`: succeeds at once with no fields.
/// - `action: flow.fail`: fails at once, retryable (a test aid for retries).
/// - anything else: runs elsewhere; its result comes back through `complete`.
pub fn start_builtin(step: &StartStep) -> Started {
    let action = step.step.action.as_ref().map(|a| a.name());
    match action {
        Some("flow.noop") => Started::Finished(StepOutcome::Succeeded(Map::new())),
        Some("flow.fail") => Started::Finished(StepOutcome::Failed(StepFailure::new(
            "flow.fail always fails",
            true,
        ))),
        _ => Started::Pending,
    }
}

/// `POST .../start`: the flow file (YAML) and its inputs.
#[derive(Debug, Deserialize)]
pub struct StartBody {
    pub flow: String,
    #[serde(default)]
    pub inputs: Map<String, Value>,
}

/// `POST .../steps/{step}/complete`: one attempt's result, `output` fields or an `error`.
#[derive(Debug, Deserialize)]
pub struct CompleteBody {
    pub attempt: u32,
    #[serde(default)]
    pub iteration: u32,
    #[serde(default)]
    pub output: Option<Map<String, Value>>,
    #[serde(default)]
    pub error: Option<String>,
    /// Whether a failed attempt may be tried again (default true).
    #[serde(default = "yes")]
    pub retryable: bool,
}

fn yes() -> bool {
    true
}

impl CompleteBody {
    pub fn outcome(&self) -> StepOutcome {
        match &self.error {
            Some(error) => StepOutcome::Failed(StepFailure::new(error.clone(), self.retryable)),
            None => StepOutcome::Succeeded(self.output.clone().unwrap_or_default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use flow::Flow;
    use flow::engine::{Engine, MemoryFlowStore};
    use serde_json::json;

    use super::*;

    #[test]
    fn built_in_actions_finish_at_once_and_the_rest_wait() {
        let flow = Flow::from_yaml(
            "flow: t\nsteps:\n  - id: a\n    action: flow.noop\n  - id: b\n    action: flow.fail\n  - id: c\n    run: make\n",
        )
        .unwrap();
        let mut engine = Engine::new(MemoryFlowStore::default());
        let effects = engine.start("r", flow, &Map::new(), 0).unwrap();
        assert!(matches!(
            start_builtin(&effects.start[0]),
            Started::Finished(StepOutcome::Succeeded(_))
        ));
        let mut b = effects.start[0].clone();
        b.step.action = Some(serde_json::from_value(json!("flow.fail")).unwrap());
        assert!(matches!(
            start_builtin(&b),
            Started::Finished(StepOutcome::Failed(f)) if f.retryable
        ));
        b.step.action = None;
        assert_eq!(start_builtin(&b), Started::Pending);
    }

    #[test]
    fn a_complete_body_is_an_outcome() {
        let ok: CompleteBody =
            serde_json::from_value(json!({"attempt": 1, "output": {"exit_code": 0}})).unwrap();
        assert!(matches!(ok.outcome(), StepOutcome::Succeeded(f) if f["exit_code"] == 0));
        let bad: CompleteBody =
            serde_json::from_value(json!({"attempt": 2, "error": "boom", "retryable": false}))
                .unwrap();
        assert!(matches!(bad.outcome(), StepOutcome::Failed(f) if !f.retryable));
    }
}
