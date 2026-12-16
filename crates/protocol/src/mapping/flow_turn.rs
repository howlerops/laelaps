//! `flow_turn`: a flow run as TurnEvents (turn-event.md §4.6, §4.7; PLAN §4.9 "Client view").
//!
//! A flow run is one thread (`thread_id` = the flow run id) with one task. [`FlowTurnMapper`]
//! is pure, IO-free and clock-free, like [`AcpTurnMapper`](super::acp_turn::AcpTurnMapper):
//! the Flow DO feeds it the run's state after every event (the JSON of the flow engine's
//! `Engine::state()`, read as [`FlowState`]) and the events a flow agent task's own thread
//! produces, and it returns envelopes with `seq: 0`.
//!
//! What it emits:
//!
//! - `UserMessage` ("Run flow <name>", with the inputs) and `RunStarted{prompt}` when the run
//!   starts.
//! - `StepStarted` / `StepFinished` for every step row, named by its dotted path, with the
//!   row's iteration (a map item's or a loop iteration's body runs at iteration `i + 1`) when
//!   it is not 0. A step is open from its first attempt to its final status; retries stay
//!   inside it.
//! - `SubagentStarted` / `SubagentFinished` / `SubagentError` for every attempt of an agent
//!   step (`subagent_run_id` = `sub_` + the attempt's idempotency key), and the agent task's
//!   own events nested as `Raw{source: child}` ([`FlowTurnMapper::child_event`]).
//! - `StateSnapshot{flow}` once, then `StateDelta{flow}`: `{graph, iterations, budget}` (the
//!   shape §4.6 leaves to this item, below).
//! - `Interrupt` for a human gate, then `RunFinished{interrupt}`; when the gate is answered or
//!   times out, `InterruptResolved` and `RunStarted{resume}`. Step events that happen while
//!   the run is paused wait for the resume run (§5 rule 6).
//! - `RunFinished{success}`, or `RunError` (`error` for a failed run, `cancelled`), after
//!   closing any step, subagent and interrupt still open.
//!
//! **The flow state** (`StateSnapshot{scope: flow}`):
//!
//! ```text
//! { graph: [{id, path, kind, status}],      // every step, parents first; status of its latest
//!                                           // row ("pending" before it has one)
//!   iterations: {<loop or map id>: n},      // iterations or items started so far
//!   budget: {limits: <the flow's budget or null>, agent_tasks: n} }  // agent attempts started
//! ```

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::turn_event::{
    Actor, ActorKind, ContentPart, Envelope, Event, Interrupt, InterruptResolved, PatchOp,
    PatchOpKind, Raw, RawEventSource, ResolvedOutcome, RunError, RunErrorReason, RunFinished,
    RunOutcome, RunReason, RunStarted, StateDelta, StateScope, StateSnapshot, StepFinished,
    StepOutcome, StepStarted, SubagentError, SubagentFinished, SubagentStarted, UserMessage,
};

// ---- inputs -------------------------------------------------------------------------------

/// A flow run's state, as the flow engine's `Engine::state()` writes it (fields this mapper
/// does not read are ignored).
#[derive(Debug, Clone, Deserialize)]
pub struct FlowState {
    pub run_id: String,
    pub flow: String,
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub inputs: Map<String, Value>,
    #[serde(default)]
    pub steps: Vec<FlowStepRow>,
    /// Open gates, each an `Interrupt` turn event (with `type`).
    #[serde(default)]
    pub interrupts: Vec<Value>,
    #[serde(default)]
    pub graph: Vec<FlowNode>,
    #[serde(default)]
    pub budget: Option<Value>,
}

/// One step row.
#[derive(Debug, Clone, Deserialize)]
pub struct FlowStepRow {
    pub step_id: String,
    #[serde(default)]
    pub iteration: u32,
    #[serde(default = "one")]
    pub attempt: u32,
    pub status: String,
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
    pub idempotency_key: String,
    /// An agent step's child task (M5C-003b): the Flow DO shows it while the attempt runs, and
    /// a finished attempt's output carries it as `task`.
    #[serde(default)]
    pub child: Option<FlowChild>,
}

/// The task an agent step's attempt runs as, in its own thread.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FlowChild {
    pub agent_id: String,
    pub thread_id: String,
    pub task_id: String,
}

impl FlowStepRow {
    fn child(&self) -> Option<FlowChild> {
        self.child.clone().or_else(|| {
            self.output
                .as_ref()
                .and_then(|output| output.get("task"))
                .and_then(|task| serde_json::from_value(task.clone()).ok())
        })
    }
}

fn one() -> u32 {
    1
}

/// One step of the flow file.
#[derive(Debug, Clone, Deserialize)]
pub struct FlowNode {
    pub id: String,
    pub path: String,
    pub kind: String,
}

impl FlowStepRow {
    fn is_final(&self) -> bool {
        !matches!(self.status.as_str(), "running" | "retrying")
    }
}

// ---- the mapper ---------------------------------------------------------------------------

/// What the mapper last saw of a row.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    attempt: u32,
    status: String,
}

/// One flow run's projection state (see the module docs).
#[derive(Debug)]
pub struct FlowTurnMapper {
    thread_id: String,
    task_id: String,
    runs: u32,
    run_id: Option<String>,
    paused: bool,
    done: bool,
    /// Run-scoped events waiting for the resume run.
    held: Vec<Event>,
    rows: BTreeMap<(String, u32), Seen>,
    open_steps: BTreeSet<(String, u32)>,
    /// Open subagents by `(step id, iteration)`: their `subagent_run_id`.
    open_subagents: BTreeMap<(String, u32), String>,
    /// Interrupts raised (and not yet resolved), with the step they belong to.
    open_interrupts: BTreeMap<String, (String, u32)>,
    /// Interrupts raised while the run was paused: announced by the resume run.
    deferred: BTreeMap<String, (String, u32)>,
    raised: BTreeSet<String>,
    agent_tasks: u64,
    flow_state: Option<Value>,
}

impl FlowTurnMapper {
    /// A mapper for one flow run's thread. `task_id` is the task the run is (`tk_…`).
    pub fn new(thread_id: impl Into<String>, task_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            task_id: task_id.into(),
            runs: 0,
            run_id: None,
            paused: false,
            done: false,
            held: Vec::new(),
            rows: BTreeMap::new(),
            open_steps: BTreeSet::new(),
            open_subagents: BTreeMap::new(),
            open_interrupts: BTreeMap::new(),
            deferred: BTreeMap::new(),
            raised: BTreeSet::new(),
            agent_tasks: 0,
            flow_state: None,
        }
    }

    fn envelope(&self, ts: &str, event: Event) -> Envelope {
        let (task, run) = match &event {
            Event::StateSnapshot(_) | Event::StateDelta(_) => (None, None),
            Event::UserMessage(_) | Event::InterruptResolved(_) => {
                (Some(self.task_id.clone()), None)
            }
            _ => (Some(self.task_id.clone()), self.run_id.clone()),
        };
        Envelope::new(self.thread_id.clone(), task, run, ts, event)
    }

    fn open_run(&mut self, out: &mut Vec<Envelope>, ts: &str, reason: RunReason) {
        let parent = self.run_id.clone();
        self.runs += 1;
        self.run_id = Some(format!("run_{}", self.runs));
        self.paused = false;
        let started = RunStarted {
            reason,
            parent_run_id: if reason == RunReason::Resume {
                parent
            } else {
                None
            },
            agent_id: None,
            machine_id: None,
        };
        out.push(self.envelope(ts, Event::RunStarted(started)));
    }

    /// A run-scoped event: now, or after the resume when the run is paused.
    fn run_event(&mut self, out: &mut Vec<Envelope>, ts: &str, event: Event) {
        if self.paused {
            self.held.push(event);
        } else {
            out.push(self.envelope(ts, event));
        }
    }

    /// The run started: `UserMessage` from `author`, `RunStarted{prompt}`, and the state.
    pub fn start(&mut self, state: &FlowState, author: Actor, ts: &str) -> Vec<Envelope> {
        let mut text = format!("Run flow {}", state.flow);
        if !state.inputs.is_empty() {
            text.push_str(&format!(" with {}", Value::Object(state.inputs.clone())));
        }
        let mut out = vec![self.envelope(
            ts,
            Event::UserMessage(UserMessage {
                message_id: "msg_1".to_owned(),
                parts: vec![ContentPart::Text { text }],
                author,
            }),
        )];
        self.open_run(&mut out, ts, RunReason::Prompt);
        out.extend(self.observe(state, ts));
        out
    }

    /// An event of a flow agent task's own thread, nested in the flow's as `Raw{child}`.
    /// Ignored when `step_id` has no open subagent at `iteration`.
    pub fn child_event(
        &mut self,
        step_id: &str,
        iteration: u32,
        child_thread_id: &str,
        event: Map<String, Value>,
        ts: &str,
    ) -> Vec<Envelope> {
        let mut out = Vec::new();
        if self.done
            || !self
                .open_subagents
                .contains_key(&(step_id.to_owned(), iteration))
        {
            return out;
        }
        let raw = Raw {
            source: RawEventSource::Child,
            child_thread_id: Some(child_thread_id.to_owned()),
            event,
        };
        self.run_event(&mut out, ts, Event::Raw(raw));
        out
    }

    /// The run's state after an event: the envelopes for what changed since the last call.
    pub fn observe(&mut self, state: &FlowState, ts: &str) -> Vec<Envelope> {
        let mut out = Vec::new();
        if self.done || self.run_id.is_none() {
            return out;
        }
        let nodes: BTreeMap<&str, (usize, &FlowNode)> = state
            .graph
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id.as_str(), (i, node)))
            .collect();
        let path_of = |id: &str| nodes.get(id).map_or(id.to_owned(), |(_, n)| n.path.clone());
        let kind_of = |id: &str| nodes.get(id).map(|(_, n)| n.kind.as_str());
        let order = |id: &str| nodes.get(id).map_or(usize::MAX, |(i, _)| *i);

        self.settle(state, ts, &mut out);

        // 2. Steps that ended (children first), then steps that started (parents first), then
        // the new ones that have already ended. Retries stay inside their step.
        let mut rows: Vec<&FlowStepRow> = state.steps.iter().collect();
        rows.sort_by_key(|r| (order(&r.step_id), r.iteration));
        let paths: BTreeMap<String, String> = state
            .graph
            .iter()
            .map(|n| (n.id.clone(), n.path.clone()))
            .collect();
        let was_open: BTreeSet<(String, u32)> = self
            .open_steps
            .iter()
            .chain(self.open_subagents.keys())
            .cloned()
            .collect();
        self.close_rows(&rows, &was_open, &paths, ts, &mut out);
        let mut started_now = BTreeSet::new();
        for row in &rows {
            let key = (row.step_id.clone(), row.iteration);
            let seen = self.rows.get(&key).cloned();
            let new_attempt = seen.as_ref().is_none_or(|s| {
                s.attempt != row.attempt || (s.status == "retrying" && row.status == "running")
            });
            if !self.open_steps.contains(&key)
                && (seen.is_none() || seen.as_ref().is_some_and(|s| s.attempt != row.attempt))
            {
                self.open_steps.insert(key.clone());
                started_now.insert(key.clone());
                let started = StepStarted {
                    step_id: path_of(&row.step_id),
                    step_name: row.step_id.clone(),
                    iteration: iteration(row.iteration),
                };
                self.run_event(&mut out, ts, Event::StepStarted(started));
            }
            if matches!(kind_of(&row.step_id), Some("agent" | "judge"))
                && row.status != "skipped"
                && new_attempt
            {
                if let Some(old) = self.open_subagents.remove(&key) {
                    let event = SubagentError {
                        subagent_run_id: old,
                        message: "the attempt was retried".to_owned(),
                        code: Some("retrying".to_owned()),
                    };
                    self.run_event(&mut out, ts, Event::SubagentError(event));
                }
                let id = format!("sub_{}", row.idempotency_key);
                self.open_subagents.insert(key.clone(), id.clone());
                started_now.insert(key.clone());
                self.agent_tasks += 1;
                let child = row.child();
                let started = SubagentStarted {
                    subagent_run_id: id,
                    name: row.step_id.clone(),
                    description: None,
                    child_thread_id: child.as_ref().map(|c| c.thread_id.clone()),
                    child_task_id: child.as_ref().map(|c| c.task_id.clone()),
                    agent_id: child.map(|c| c.agent_id),
                    parent_tool_call_id: None,
                    parent_subagent_run_id: None,
                };
                self.run_event(&mut out, ts, Event::SubagentStarted(Box::new(started)));
            }
        }
        self.close_rows(&rows, &started_now, &paths, ts, &mut out);
        for row in &rows {
            self.rows.insert(
                (row.step_id.clone(), row.iteration),
                Seen {
                    attempt: row.attempt,
                    status: row.status.clone(),
                },
            );
        }

        // 3. The flow state, a thread-scoped snapshot and then deltas.
        let flow_state = self.flow_state_of(state);
        match &self.flow_state {
            None => out.push(self.envelope(
                ts,
                Event::StateSnapshot(StateSnapshot {
                    scope: StateScope::Flow,
                    snapshot: match &flow_state {
                        Value::Object(map) => map.clone(),
                        _ => Map::new(),
                    },
                }),
            )),
            Some(before) => {
                let mut patch = Vec::new();
                diff("", before, &flow_state, &mut patch);
                if !patch.is_empty() {
                    out.push(self.envelope(
                        ts,
                        Event::StateDelta(StateDelta {
                            scope: StateScope::Flow,
                            patch,
                        }),
                    ));
                }
            }
        }
        self.flow_state = Some(flow_state);

        // 4. New gates.
        for raw in &state.interrupts {
            let Some(id) = raw["interrupt_id"].as_str() else {
                continue;
            };
            if self.raised.contains(id) {
                continue;
            }
            let mut body = raw.clone();
            if let Value::Object(map) = &mut body {
                map.remove("type");
            }
            let Ok(interrupt) = serde_json::from_value::<Interrupt>(body) else {
                continue;
            };
            let at = state
                .steps
                .iter()
                .find(|r| r.idempotency_key == id)
                .map(|r| (r.step_id.clone(), r.iteration))
                .unwrap_or_default();
            self.raised.insert(id.to_owned());
            if self.paused {
                self.deferred.insert(id.to_owned(), at);
            } else {
                self.open_interrupts.insert(id.to_owned(), at);
            }
            self.run_event(&mut out, ts, Event::Interrupt(Box::new(interrupt)));
        }

        // 5. The run's end, or a pause on the open gates.
        match state.status.as_str() {
            "succeeded" | "failed" | "cancelled" => self.finish(state, ts, &mut out),
            _ if !self.paused && !self.open_interrupts.is_empty() => {
                let ids = self.open_interrupts.keys().cloned().collect();
                let finished = RunFinished {
                    outcome: RunOutcome::Interrupt { interrupt_ids: ids },
                };
                out.push(self.envelope(ts, Event::RunFinished(finished)));
                self.paused = true;
                // A gate the resume run announced may already be answered.
                self.settle(state, ts, &mut out);
            }
            _ => {}
        }
        out
    }

    /// Closes the subagents and steps of `keys` whose rows have ended, children first.
    fn close_rows(
        &mut self,
        rows: &[&FlowStepRow],
        keys: &BTreeSet<(String, u32)>,
        paths: &BTreeMap<String, String>,
        ts: &str,
        out: &mut Vec<Envelope>,
    ) {
        for row in rows.iter().rev() {
            let key = (row.step_id.clone(), row.iteration);
            if !keys.contains(&key) {
                continue;
            }
            let seen = self.rows.get(&key);
            let changed = seen.is_none_or(|s| s.status != row.status || s.attempt != row.attempt);
            if changed
                && row.status != "running"
                && let Some(id) = self.open_subagents.remove(&key)
            {
                let event = if row.status == "succeeded" {
                    Event::SubagentFinished(SubagentFinished {
                        subagent_run_id: id,
                        result: row.output.clone(),
                    })
                } else {
                    Event::SubagentError(SubagentError {
                        subagent_run_id: id,
                        message: row
                            .error
                            .clone()
                            .unwrap_or_else(|| format!("the step was {}", row.status)),
                        code: Some(row.status.clone()),
                    })
                };
                self.run_event(out, ts, event);
            }
            if row.is_final() && self.open_steps.remove(&key) {
                let finished = StepFinished {
                    step_id: paths
                        .get(&row.step_id)
                        .cloned()
                        .unwrap_or_else(|| row.step_id.clone()),
                    step_name: row.step_id.clone(),
                    iteration: iteration(row.iteration),
                    outcome: step_outcome(&row.status),
                };
                self.run_event(out, ts, Event::StepFinished(finished));
            }
        }
    }

    /// Gates that are no longer open (answered or timed out) get `InterruptResolved`; once
    /// none is left the run resumes, and what waited for it follows.
    fn settle(&mut self, state: &FlowState, ts: &str, out: &mut Vec<Envelope>) {
        // 1. Gates that are no longer open: answered or timed out.
        let open_now: BTreeSet<String> = state
            .interrupts
            .iter()
            .filter_map(|i| i["interrupt_id"].as_str().map(str::to_owned))
            .collect();
        let resolved: Vec<(String, (String, u32))> = self
            .open_interrupts
            .iter()
            .filter(|(id, _)| !open_now.contains(*id))
            .map(|(id, at)| (id.clone(), at.clone()))
            .collect();
        for (id, (step, iteration)) in resolved {
            self.open_interrupts.remove(&id);
            let row = state
                .steps
                .iter()
                .find(|r| r.step_id == step && r.iteration == iteration);
            let (outcome, by) = resolution(row, state.status.as_str());
            let event = InterruptResolved {
                interrupt_id: id,
                outcome,
                resolved_by: by,
            };
            out.push(self.envelope(ts, Event::InterruptResolved(event)));
        }
        if self.paused && self.open_interrupts.is_empty() && !state_is_cancelled(state) {
            self.open_run(out, ts, RunReason::Resume);
            for event in std::mem::take(&mut self.held) {
                out.push(self.envelope(ts, event));
            }
            let deferred = std::mem::take(&mut self.deferred);
            self.open_interrupts.extend(deferred);
        }
    }

    /// Ends the task: open gates resolved as cancelled, open subagents and steps closed, then
    /// the terminal event.
    fn finish(&mut self, state: &FlowState, ts: &str, out: &mut Vec<Envelope>) {
        let system = flow_actor();
        if !self.paused && !self.open_interrupts.is_empty() {
            let ids = self.open_interrupts.keys().cloned().collect();
            let finished = RunFinished {
                outcome: RunOutcome::Interrupt { interrupt_ids: ids },
            };
            out.push(self.envelope(ts, Event::RunFinished(finished)));
            self.paused = true;
        }
        self.deferred.clear();
        for id in std::mem::take(&mut self.open_interrupts).into_keys() {
            let event = InterruptResolved {
                interrupt_id: id,
                outcome: ResolvedOutcome::Cancelled,
                resolved_by: system.clone(),
            };
            out.push(self.envelope(ts, Event::InterruptResolved(event)));
        }
        if self.paused {
            // A short resume run to close what is still open (turn-event §4.9).
            self.open_run(out, ts, RunReason::Resume);
            for event in std::mem::take(&mut self.held) {
                if !matches!(event, Event::Interrupt(_)) {
                    out.push(self.envelope(ts, event));
                }
            }
        }
        let cancelled = state.status == "cancelled";
        for id in std::mem::take(&mut self.open_subagents).into_values() {
            let event = SubagentError {
                subagent_run_id: id,
                message: "the flow run ended first".to_owned(),
                code: Some(if cancelled { "cancelled" } else { "failed" }.to_owned()),
            };
            out.push(self.envelope(ts, Event::SubagentError(event)));
        }
        let names: BTreeMap<String, String> = state
            .graph
            .iter()
            .map(|n| (n.id.clone(), n.path.clone()))
            .collect();
        for (step, at) in std::mem::take(&mut self.open_steps).into_iter().rev() {
            let finished = StepFinished {
                step_id: names.get(&step).cloned().unwrap_or_else(|| step.clone()),
                step_name: step,
                iteration: iteration(at),
                outcome: StepOutcome::Cancelled,
            };
            out.push(self.envelope(ts, Event::StepFinished(finished)));
        }
        let terminal = match state.status.as_str() {
            "succeeded" => Event::RunFinished(RunFinished {
                outcome: RunOutcome::Success { stop_reason: None },
            }),
            "cancelled" => Event::RunError(RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: "the flow run was cancelled".to_owned(),
            }),
            _ => Event::RunError(RunError {
                reason: RunErrorReason::Error,
                code: Some("flow_failed".to_owned()),
                message: state
                    .error
                    .clone()
                    .unwrap_or_else(|| "the flow run failed".to_owned()),
            }),
        };
        out.push(self.envelope(ts, terminal));
        self.done = true;
    }

    fn flow_state_of(&self, state: &FlowState) -> Value {
        let mut latest: BTreeMap<&str, (u32, &str)> = BTreeMap::new();
        for row in &state.steps {
            let entry = latest
                .entry(row.step_id.as_str())
                .or_insert((row.iteration, row.status.as_str()));
            if row.iteration >= entry.0 {
                *entry = (row.iteration, row.status.as_str());
            }
        }
        let graph: Vec<Value> = state
            .graph
            .iter()
            .map(|node| {
                let status = latest.get(node.id.as_str()).map_or("pending", |(_, s)| *s);
                json!({"id": node.id, "path": node.path, "kind": node.kind, "status": status})
            })
            .collect();
        let mut iterations = Map::new();
        for node in state
            .graph
            .iter()
            .filter(|n| n.kind == "loop" || n.kind == "map")
        {
            let prefix = format!("{}.", node.path);
            let inside: BTreeSet<&str> = state
                .graph
                .iter()
                .filter(|n| n.path.starts_with(&prefix))
                .map(|n| n.id.as_str())
                .collect();
            let n = state
                .steps
                .iter()
                .filter(|r| inside.contains(r.step_id.as_str()))
                .map(|r| r.iteration)
                .max()
                .unwrap_or(0);
            iterations.insert(node.id.clone(), n.into());
        }
        json!({
            "graph": graph,
            "iterations": iterations,
            "budget": {
                "limits": state.budget.clone().unwrap_or(Value::Null),
                "agent_tasks": self.agent_tasks,
            },
        })
    }
}

/// Who resolves a gate the flow itself closes (a timeout, a cancelled run).
pub fn flow_actor() -> Actor {
    Actor {
        kind: ActorKind::System,
        id: "flow".to_owned(),
        name: None,
        device_id: None,
    }
}

fn state_is_cancelled(state: &FlowState) -> bool {
    matches!(state.status.as_str(), "cancelled" | "failed")
}

fn iteration(n: u32) -> Option<u64> {
    (n > 0).then_some(u64::from(n))
}

fn step_outcome(status: &str) -> StepOutcome {
    match status {
        "succeeded" => StepOutcome::Success,
        "skipped" => StepOutcome::Skipped,
        "cancelled" => StepOutcome::Cancelled,
        _ => StepOutcome::Failed,
    }
}

/// How a gate's row says it ended: its output's `approved`, `response` and `by`.
fn resolution(row: Option<&FlowStepRow>, run_status: &str) -> (ResolvedOutcome, Actor) {
    let output = row.and_then(|r| r.output.as_ref());
    let by = output.and_then(|o| o["by"].as_str()).unwrap_or("flow");
    let actor = if by == "timeout" || by == "flow" {
        flow_actor()
    } else {
        Actor {
            kind: ActorKind::User,
            id: by.to_owned(),
            name: None,
            device_id: None,
        }
    };
    let outcome = match (row.map(|r| r.status.as_str()), output) {
        (Some("succeeded"), Some(_)) if by == "timeout" => ResolvedOutcome::Expired,
        (Some("succeeded"), Some(o)) if !o["response"].is_null() => ResolvedOutcome::Submitted {
            data: o["response"].clone(),
        },
        (Some("succeeded"), Some(o)) => ResolvedOutcome::Selected {
            option_id: if o["approved"] == true {
                "approve"
            } else {
                "reject"
            }
            .to_owned(),
        },
        (Some("failed"), _) if run_status != "cancelled" => ResolvedOutcome::Expired,
        _ => ResolvedOutcome::Cancelled,
    };
    (outcome, actor)
}

fn pointer(path: &str, key: &str) -> String {
    format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

/// An RFC 6902 patch from `before` to `after`: `replace` for changed values, `add` and
/// `remove` for object keys, a whole `replace` for arrays that changed length.
fn diff(path: &str, before: &Value, after: &Value, out: &mut Vec<PatchOp>) {
    let op = |kind, path: String, value: Option<Value>| PatchOp {
        op: kind,
        path,
        from: None,
        value,
    };
    match (before, after) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, old) in a {
                match b.get(key) {
                    Some(new) => diff(&pointer(path, key), old, new, out),
                    None => out.push(op(PatchOpKind::Remove, pointer(path, key), None)),
                }
            }
            for (key, new) in b {
                if !a.contains_key(key) {
                    out.push(op(PatchOpKind::Add, pointer(path, key), Some(new.clone())));
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (old, new)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}/{i}"), old, new, out);
            }
        }
        _ if before != after => out.push(op(
            PatchOpKind::Replace,
            path.to_owned(),
            Some(after.clone()),
        )),
        _ => {}
    }
}
