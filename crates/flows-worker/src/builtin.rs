//! The leaf steps this Worker runs itself, and the bodies of the Flow DO's routes.
//!
//! The steps this Worker runs itself are the built-in actions of the flow crate's registry
//! ([`flow::steps::action`]); every other leaf (agent, run, judge, human, subflow, a plugin's
//! action) stays running until its result is posted to the DO's `steps/{id}/complete` route,
//! which M5C-003 and later items call when the work ends. A human gate's `Interrupt` is in
//! the run's state (`GET`, `interrupts`) until it is answered or times out.

use flow::engine::drive::Started;
use flow::engine::{StartStep, StepFailure, StepOutcome};
use serde::Deserialize;
use serde_json::{Map, Value};

/// What starting a leaf step does in this Worker today: a built-in action (`flow.noop`,
/// `flow.fail`, `notify`, `github.open_pr`) finishes at once on its rendered `with`; anything
/// else runs elsewhere, and its result comes back through `complete`.
pub fn start_builtin(step: &StartStep) -> Started {
    let Some(action) = &step.step.action else {
        return Started::Pending;
    };
    let with = step.with.clone().unwrap_or_default();
    match flow::steps::action::run(action, &with) {
        Some(outcome) => Started::Finished(outcome),
        None => Started::Pending,
    }
}

/// `POST .../start`: the flow file (YAML) and its inputs.
#[derive(Debug, Deserialize)]
pub struct StartBody {
    pub flow: String,
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// The org the run belongs to: its agent steps ask that org's agents (M5C-003b).
    #[serde(default)]
    pub org_id: Option<String>,
    /// Started by the hub's dev route: the A2A Worker may reach loopback agents for it.
    #[serde(default)]
    pub dev: bool,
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

/// `POST .../check`: a flow file to check without starting it (M5C-012).
#[derive(Debug, Deserialize)]
pub struct CheckBody {
    pub flow: String,
}

/// What `check` answers for a flow file the engine takes: its name, description and inputs
/// (`{name: {type, required, default?, description?}}`), for a flow published as an A2A agent.
/// A flow it refuses is its problems, one line each.
pub fn check(yaml: &str) -> Result<Value, Vec<String>> {
    let flow = flow::Flow::from_yaml(yaml).map_err(|error| {
        error
            .problems()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    })?;
    let mut inputs = Map::new();
    for (name, input) in &flow.inputs {
        let (default, description) = match input {
            flow::schema::Input::Type(_) => (None, None),
            flow::schema::Input::Full {
                default,
                description,
                ..
            } => (default.clone(), description.clone()),
        };
        let mut entry = Map::new();
        entry.insert(
            "type".to_owned(),
            serde_json::to_value(input.ty()).unwrap_or(Value::Null),
        );
        entry.insert("required".to_owned(), Value::Bool(default.is_none()));
        if let Some(default) = default {
            entry.insert("default".to_owned(), default);
        }
        if let Some(description) = description {
            entry.insert("description".to_owned(), Value::String(description));
        }
        inputs.insert(name.clone(), Value::Object(entry));
    }
    let mut out = Map::new();
    out.insert("flow".to_owned(), Value::String(flow.flow.clone()));
    out.insert(
        "description".to_owned(),
        flow.description.clone().map_or(Value::Null, Value::String),
    );
    out.insert("inputs".to_owned(), Value::Object(inputs));
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use flow::Flow;
    use flow::engine::{Engine, MemoryFlowStore};
    use serde_json::json;

    use super::*;

    #[test]
    fn check_names_the_flow_and_its_inputs_or_its_problems() {
        let checked = check(
            "flow: plan\ndescription: Plans a change\ninputs:\n  task: string\n  depth:\n    type: integer\n    default: 2\n    description: how deep\nsteps:\n  - id: a\n    action: { name: notify, with: { text: '{{inputs.task}}' } }\n",
        )
        .unwrap();
        assert_eq!(
            checked,
            serde_json::json!({
                "flow": "plan",
                "description": "Plans a change",
                "inputs": {
                    "task": {"type": "string", "required": true},
                    "depth": {"type": "integer", "required": false, "default": 2, "description": "how deep"},
                },
            })
        );
        let problems = check("flow: bad\nsteps: []\nnope: 1\n").unwrap_err();
        assert!(!problems.is_empty());
    }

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
