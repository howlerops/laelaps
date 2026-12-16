//! Agent steps (M5C-003b): what the Flow DO does with an agent step's attempt, apart from the
//! calls. The DO (`durable.rs`, wasm32) reaches the hub's A2A Worker through its service binding
//! `A2A` (`POST /internal/flow-agents/{action}`, crates/hub/src/a2a/flow_steps.rs) to list the
//! run's org's agents, load a named output schema, start the child task and read where it
//! stands; this module decides what each answer means and is tested natively.
//!
//! 1. **Start.** The step's `agent` picks one of the org's agents with
//!    [`flow::steps::agent::pick`]; the task is the rendered prompt and, with an `output`
//!    schema (inline, or the org's saved schema of that name), the schema to answer in. The
//!    hub makes the child task in its own thread, its ids derived from the attempt's
//!    idempotency key, so a start sent again after a restart makes nothing new. The DO keeps
//!    one `agent_tasks` row per open attempt and the step stays running.
//! 2. **Poll.** While rows are open the DO's alarm comes every [`POLL_MS`] and reads each
//!    task's state ([`next`]). An outside agent is asked once first (`run`).
//! 3. **Finish.** The agent's last message goes through [`flow::steps::agent::reply`]: a reply
//!    that misses the schema is sent back once ([`Next::Correct`]: a new task in the same
//!    thread); otherwise the attempt completes with the child's ids
//!    ([`flow::steps::agent::with_child`]). A failed or cancelled task fails the attempt in a
//!    way `retries` may try again.
//!
//! A `judge` step (M5C-006) runs the same way: its schema is `judge.schema` joined with the
//! verdict shape ([`flow::steps::judge::schema`]), and its `verdict` and `notes` are lifted out of
//! the answer ([`flow::steps::judge::lift`]).

use flow::engine::{StepFailure, StepOutcome};
use flow::steps::agent::{AgentTask, ChildTask, Reply, reply, with_child};
use flow::steps::judge;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How often the alarm reads the open tasks.
pub const POLL_MS: u64 = 2_000;

/// One open attempt of an agent step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    /// The attempt's idempotency key.
    pub key: String,
    pub step_id: String,
    pub iteration: u32,
    pub attempt: u32,
    /// The hub's child task (`{agent_id, kind, thread_id, task_id, message_id, prompt?}`).
    pub child: Value,
    /// How many times the reply was sent back.
    pub corrections: u32,
    /// Whether an outside agent still has to be asked (`run`).
    pub ask: bool,
    /// A judge step (M5C-006): its `verdict` and `notes` are lifted out of the answer.
    #[serde(default)]
    pub judge: bool,
    pub task: AgentTask,
}

impl TaskRow {
    pub fn new(task: AgentTask, child: Value) -> Self {
        let ask = child["kind"] == "outside";
        Self {
            key: task.link.idempotency_key.clone(),
            step_id: task.link.step_id.clone(),
            iteration: task.link.iteration,
            attempt: task.link.attempt,
            child,
            corrections: 0,
            ask,
            judge: false,
            task,
        }
    }

    /// The child's ids, as the step's output and the run's events carry them.
    pub fn child_task(&self) -> ChildTask {
        let text = |key: &str| self.child[key].as_str().unwrap_or_default().to_owned();
        ChildTask {
            agent_id: text("agent_id"),
            thread_id: text("thread_id"),
            task_id: text("task_id"),
        }
    }

    /// The `child` a step row shows while the attempt runs.
    pub fn child_view(&self) -> Value {
        serde_json::to_value(self.child_task()).unwrap_or(Value::Null)
    }

    /// `start`'s body for the first task (`correction` 0) or its correction.
    pub fn start_body(org_id: &str, task: &AgentTask, prompt: &str, correction: u32) -> Value {
        json!({
            "org_id": org_id,
            "agent_id": task.agent_id,
            "prompt": prompt,
            "link": task.link,
            "correction": correction,
        })
    }
}

/// What to do after reading a task's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    /// It is still working.
    Wait,
    /// The attempt ends with this.
    Complete(StepOutcome),
    /// Send `prompt` as the attempt's correction task.
    Correct { prompt: String },
}

/// What a task's state (`{state, text?, error?}`) means for its attempt.
pub fn next(row: &TaskRow, status: &Value) -> Next {
    let failed = |message: String, retryable: bool| {
        Next::Complete(StepOutcome::Failed(StepFailure::new(message, retryable)))
    };
    match status["state"].as_str().unwrap_or("running") {
        "succeeded" => {
            let text = status["text"].as_str().unwrap_or_default();
            match reply(&row.task, text, row.corrections) {
                Reply::Done(outcome) => {
                    let outcome = if row.judge {
                        judge::lift(outcome)
                    } else {
                        outcome
                    };
                    Next::Complete(with_child(outcome, &row.child_task()))
                }
                Reply::Correct { message } => Next::Correct {
                    // An outside agent's correction is a new ask: it gets the whole story.
                    prompt: if row.child["kind"] == "outside" {
                        format!(
                            "{}\n\nYour previous answer was:\n{text}\n\n{message}",
                            row.task.prompt
                        )
                    } else {
                        message
                    },
                },
            }
        }
        "failed" => failed(
            format!(
                "the agent's task failed: {}",
                status["error"].as_str().unwrap_or("no reason given")
            ),
            true,
        ),
        "cancelled" => failed("the agent's task was cancelled".to_owned(), true),
        "input_required" => failed(
            "the agent asked for input, which a flow step cannot give".to_owned(),
            false,
        ),
        _ => Next::Wait,
    }
}

/// The failure for a call to the hub that did not work: another attempt may.
pub fn hub_failure(what: &str, error: &str) -> StepOutcome {
    StepOutcome::Failed(StepFailure::new(format!("could not {what}: {error}"), true))
}

#[cfg(test)]
mod tests {
    use flow::steps::agent::FlowLink;
    use serde_json::Map;

    use super::*;

    fn row(kind: &str, schema: bool) -> TaskRow {
        let mut schema_map = Map::new();
        schema_map.insert("type".into(), json!("object"));
        schema_map.insert("required".into(), json!(["ok"]));
        let task = AgentTask {
            agent_id: "agt_1".into(),
            prompt: "Review it.".into(),
            model_hint: None,
            harness: None,
            schema: schema.then_some(schema_map),
            link: FlowLink {
                run_id: "fr_1".into(),
                step_id: "review".into(),
                iteration: 0,
                attempt: 1,
                subagent_run_id: "sub_k".into(),
                idempotency_key: "k".into(),
            },
        };
        TaskRow::new(
            task,
            json!({"agent_id": "agt_1", "kind": kind, "thread_id": "th_1", "task_id": "tk_1"}),
        )
    }

    #[test]
    fn a_judge_row_lifts_its_verdict() {
        let mut judge_row = row("local", true);
        judge_row.judge = true;
        let next = next(
            &judge_row,
            &json!({"state": "succeeded",
                    "text": "{\"ok\": true, \"verdict\": \"approve\", \"notes\": \"fine\"}"}),
        );
        let Next::Complete(StepOutcome::Succeeded(fields)) = next else {
            panic!("{next:?}")
        };
        assert_eq!(fields["verdict"], "approve");
        assert_eq!(fields["notes"], "fine");
        assert_eq!(fields["task"]["task_id"], "tk_1");
        // A row saved before judges existed reads as an agent step.
        let old: TaskRow = serde_json::from_value({
            let mut v = serde_json::to_value(row("local", false)).unwrap();
            v.as_object_mut().unwrap().remove("judge");
            v
        })
        .unwrap();
        assert!(!old.judge);
    }

    #[test]
    fn an_outside_agent_is_asked_first() {
        assert!(row("outside", false).ask);
        assert!(!row("local", false).ask);
    }

    #[test]
    fn a_good_reply_completes_with_the_child() {
        let next = next(
            &row("local", true),
            &json!({"state": "succeeded", "text": "{\"ok\": true}"}),
        );
        let Next::Complete(StepOutcome::Succeeded(fields)) = next else {
            panic!("{next:?}")
        };
        assert_eq!(fields["output"], json!({"ok": true}));
        assert_eq!(
            fields["task"],
            json!({"agent_id": "agt_1", "thread_id": "th_1", "task_id": "tk_1"})
        );
    }

    #[test]
    fn a_bad_reply_is_sent_back_once() {
        let bad = json!({"state": "succeeded", "text": "no json here"});
        let mut local = row("local", true);
        let Next::Correct { prompt } = next(&local, &bad) else {
            panic!()
        };
        assert!(prompt.starts_with("Your answer does not match"));
        let Next::Correct { prompt } = next(&row("outside", true), &bad) else {
            panic!()
        };
        assert!(prompt.starts_with("Review it."));
        assert!(prompt.contains("no json here"));
        local.corrections = 1;
        assert!(matches!(
            next(&local, &bad),
            Next::Complete(StepOutcome::Failed(f)) if f.retryable
        ));
    }

    #[test]
    fn other_states() {
        let r = row("local", false);
        assert_eq!(next(&r, &json!({"state": "running"})), Next::Wait);
        assert!(matches!(
            next(&r, &json!({"state": "failed", "error": "boom"})),
            Next::Complete(StepOutcome::Failed(f)) if f.retryable && f.message.contains("boom")
        ));
        assert!(matches!(
            next(&r, &json!({"state": "input_required"})),
            Next::Complete(StepOutcome::Failed(f)) if !f.retryable
        ));
        assert!(matches!(
            next(&r, &json!({"state": "succeeded", "text": "plain"})),
            Next::Complete(StepOutcome::Succeeded(_))
        ));
    }
}
