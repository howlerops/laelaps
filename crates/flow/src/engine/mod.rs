//! The flow run state machine (M5C-002): pure and runtime-agnostic. It keeps one run's
//! rows in a [`FlowStore`] (the Flow Durable Object's SQLite in the hub, memory in tests)
//! and answers each event with [`Effects`]: steps to start, steps to cancel, and when to
//! wake it again (a DO alarm).
//!
//! **Walking, not a cursor.** Every event walks the flow from the top against the stored
//! step rows: a finished row is passed over, a running one blocks the walk, and the first
//! step without a row is decided then (its `when`, a branch's arm) and started. So a run
//! rebuilt from storage after a restart continues exactly where it stopped, completed
//! steps are never run again, and [`Engine::recover`] re-issues only the steps that were
//! running, with the same idempotency keys.
//!
//! **Timeouts and retries.** A started step with `timeout` gets a deadline; an alarm past
//! it fails the attempt. A failed attempt (a timeout or a retryable failure) is tried again
//! after a backoff while `retries` lasts; a new attempt has a new idempotency key.
//!
//! **Kinds.** Sequential steps and `branch` (`if`/`then`/`else`, `switch`/`cases`/`default`)
//! are run by the engine; every leaf kind (agent, run, judge, human, merge, action, ledger,
//! subflow) is handed to the [`drive::StepRunner`]. `loop`, `parallel` and `map` are refused
//! at start until M5C-004 and M5C-005.

pub mod drive;
pub mod eval;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::schema::{Flow, Input, Step, StepKind};
use eval::Scope;

/// The longest wait between two attempts of a step.
pub const MAX_BACKOFF_MS: u64 = 60_000;

/// The wait before attempt `next` (2, 3, ...): 1 s, 2 s, 4 s, ... up to [`MAX_BACKOFF_MS`].
pub fn backoff_ms(next: u32) -> u64 {
    let exponent = next.saturating_sub(2).min(16);
    (1_000u64 << exponent).min(MAX_BACKOFF_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// Started (a leaf waiting for its runner), or a branch whose arm is running.
    Running,
    /// The last attempt failed; the next starts at `due_ms`.
    Retrying,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl StepStatus {
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Running | Self::Retrying)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Retrying => "retrying",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "running" => Self::Running,
            "retrying" => Self::Retrying,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
}

/// The `flow_runs` row: one per store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRow {
    pub run_id: String,
    pub flow: Flow,
    pub inputs: Map<String, Value>,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// A `flow_steps` row: one per step and iteration (always 0 until loops, M5C-005).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRow {
    pub run_id: String,
    pub step_id: String,
    pub iteration: u32,
    pub attempt: u32,
    pub status: StepStatus,
    /// The step's fields as `steps.<id>` sees them, `status` included; a branch's `taken`
    /// is set when it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `{run}:{step}:{iteration}:{attempt}`: the runner's dedupe key for this attempt.
    pub idempotency_key: String,
    pub started_ms: u64,
    /// The attempt's deadline while running, the next attempt's start while retrying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
}

impl StepRow {
    pub fn step_ref(&self) -> StepRef {
        StepRef {
            step_id: self.step_id.clone(),
            iteration: self.iteration,
            attempt: self.attempt,
        }
    }
}

/// One run's storage.
pub trait FlowStore {
    fn load_run(&self) -> Result<Option<RunRow>, String>;
    fn save_run(&mut self, run: &RunRow) -> Result<(), String>;
    fn load_steps(&self) -> Result<Vec<StepRow>, String>;
    fn save_step(&mut self, step: &StepRow) -> Result<(), String>;
}

/// A [`FlowStore`] in memory (tests, and the shape of the SQLite one).
#[derive(Debug, Clone, Default)]
pub struct MemoryFlowStore {
    pub run: Option<RunRow>,
    pub steps: BTreeMap<(String, u32), StepRow>,
}

impl FlowStore for MemoryFlowStore {
    fn load_run(&self) -> Result<Option<RunRow>, String> {
        Ok(self.run.clone())
    }

    fn save_run(&mut self, run: &RunRow) -> Result<(), String> {
        self.run = Some(run.clone());
        Ok(())
    }

    fn load_steps(&self) -> Result<Vec<StepRow>, String> {
        let mut rows: Vec<StepRow> = self.steps.values().cloned().collect();
        rows.sort_by_key(|row| (row.started_ms, row.step_id.clone()));
        Ok(rows)
    }

    fn save_step(&mut self, step: &StepRow) -> Result<(), String> {
        self.steps
            .insert((step.step_id.clone(), step.iteration), step.clone());
        Ok(())
    }
}

/// One attempt of one step.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StepRef {
    pub step_id: String,
    pub iteration: u32,
    pub attempt: u32,
}

/// A leaf step for the runner to start.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StartStep {
    pub run_id: String,
    #[serde(flatten)]
    pub step_ref: StepRef,
    pub idempotency_key: String,
    pub kind: &'static str,
    /// The step's `prompt` with its templates rendered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The step as the flow file has it.
    pub step: Step,
}

/// What the host does after an event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Effects {
    pub start: Vec<StartStep>,
    pub cancel: Vec<StepRef>,
    /// When to call [`Engine::alarm`]; `None` clears the alarm.
    pub alarm_at: Option<u64>,
    pub status: RunStatus,
}

/// How a step attempt ended.
#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    /// The step's output fields (`status` is added).
    Succeeded(Map<String, Value>),
    Failed(StepFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepFailure {
    pub message: String,
    /// Whether another attempt could succeed (a timeout always is).
    pub retryable: bool,
}

impl StepFailure {
    pub fn new(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            retryable,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("no flow run here")]
    NoRun,
    #[error("the run has already started")]
    AlreadyStarted,
    #[error("{0}")]
    Invalid(String),
    #[error("the run is {0}")]
    Finished(&'static str),
    #[error("no step {0} in this run")]
    UnknownStep(String),
    #[error("storage: {0}")]
    Store(String),
}

impl EngineError {
    /// A stable code for an HTTP answer.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoRun | Self::UnknownStep(_) => "not_found",
            Self::AlreadyStarted | Self::Finished(_) => "conflict",
            Self::Invalid(_) => "invalid_request",
            Self::Store(_) => "internal",
        }
    }
}

type EngineResult<T> = std::result::Result<T, EngineError>;

/// The state machine over one run's store.
pub struct Engine<S: FlowStore> {
    store: S,
}

/// Where a walk of a step list ended.
enum Walk {
    Done,
    Blocked,
    Failed(String),
}

/// One event's working state: the rows (changed ones saved at the end) and the effects.
struct Pass<'a> {
    run: &'a RunRow,
    rows: BTreeMap<(String, u32), StepRow>,
    dirty: Vec<(String, u32)>,
    start: Vec<StartStep>,
    cancel: Vec<StepRef>,
    now: u64,
}

impl Pass<'_> {
    fn put(&mut self, row: StepRow) {
        let key = (row.step_id.clone(), row.iteration);
        self.rows.insert(key.clone(), row);
        if !self.dirty.contains(&key) {
            self.dirty.push(key);
        }
    }

    fn scope(&self) -> Scope {
        let mut steps = Map::new();
        for row in self.rows.values() {
            if let Some(output) = &row.output {
                steps.insert(row.step_id.clone(), output.clone());
            }
        }
        Scope {
            inputs: self.run.inputs.clone(),
            steps,
        }
    }

    fn new_row(&self, step: &Step, status: StepStatus, output: Option<Value>) -> StepRow {
        StepRow {
            run_id: self.run.run_id.clone(),
            step_id: step.id.clone(),
            iteration: 0,
            attempt: 1,
            status,
            output,
            error: None,
            idempotency_key: idempotency_key(&self.run.run_id, &step.id, 0, 1),
            started_ms: self.now,
            due_ms: None,
            finished_ms: status.is_final().then_some(self.now),
        }
    }

    fn fail_row(&mut self, step: &Step, error: String) -> Walk {
        let mut row = self.new_row(step, StepStatus::Failed, Some(json!({"status": "failed"})));
        row.error = Some(error.clone());
        self.put(row);
        Walk::Failed(format!("step {}: {error}", step.id))
    }

    /// Starts a leaf step's attempt: renders its prompt and records the deadline.
    fn start_leaf(&mut self, step: &Step, attempt: u32) -> Option<String> {
        let prompt = match step.prompt.as_deref().map(|p| self.scope().render(p)) {
            Some(Err(error)) => return Some(format!("prompt: {error}")),
            Some(Ok(prompt)) => Some(prompt),
            None => None,
        };
        let key = idempotency_key(&self.run.run_id, &step.id, 0, attempt);
        let mut row = self
            .rows
            .get(&(step.id.clone(), 0))
            .cloned()
            .unwrap_or_else(|| self.new_row(step, StepStatus::Running, None));
        row.attempt = attempt;
        row.status = StepStatus::Running;
        row.idempotency_key = key.clone();
        row.started_ms = self.now;
        row.due_ms = step
            .timeout
            .as_ref()
            .map(|t| self.now + t.as_secs() * 1_000);
        row.finished_ms = None;
        self.start.push(StartStep {
            run_id: self.run.run_id.clone(),
            step_ref: row.step_ref(),
            idempotency_key: key,
            kind: step.kind().map_or("unknown", StepKind::key),
            prompt,
            step: step.clone(),
        });
        self.put(row);
        None
    }

    fn walk(&mut self, steps: &[Step], paused: bool) -> Walk {
        for step in steps {
            let existing = self.rows.get(&(step.id.clone(), 0)).cloned();
            let row = match existing {
                Some(row) => row,
                None => {
                    if paused {
                        return Walk::Blocked;
                    }
                    let scope = self.scope();
                    if let Some(when) = &step.when {
                        match scope.condition(when) {
                            Err(error) => return self.fail_row(step, format!("when: {error}")),
                            Ok(false) => {
                                let row = self.new_row(
                                    step,
                                    StepStatus::Skipped,
                                    Some(json!({"status": "skipped"})),
                                );
                                self.put(row);
                                continue;
                            }
                            Ok(true) => {}
                        }
                    }
                    if step.kind() == Some(StepKind::Branch) {
                        let taken = match choose_arm(step, &scope) {
                            Ok(taken) => taken,
                            Err(error) => return self.fail_row(step, error),
                        };
                        let row = self.new_row(
                            step,
                            StepStatus::Running,
                            Some(json!({"status": "running", "taken": taken})),
                        );
                        self.put(row.clone());
                        row
                    } else {
                        if let Some(error) = self.start_leaf(step, 1) {
                            return self.fail_row(step, error);
                        }
                        return Walk::Blocked;
                    }
                }
            };
            match row.status {
                StepStatus::Succeeded | StepStatus::Skipped => {}
                StepStatus::Failed => {
                    return Walk::Failed(format!(
                        "step {}: {}",
                        step.id,
                        row.error.as_deref().unwrap_or("failed")
                    ));
                }
                StepStatus::Cancelled => {
                    return Walk::Failed(format!("step {} was cancelled", step.id));
                }
                StepStatus::Retrying => return Walk::Blocked,
                StepStatus::Running if step.kind() != Some(StepKind::Branch) => {
                    return Walk::Blocked;
                }
                StepStatus::Running => {
                    let taken = row
                        .output
                        .as_ref()
                        .and_then(|o| o.get("taken"))
                        .and_then(Value::as_str)
                        .unwrap_or("none")
                        .to_owned();
                    let arm = arm_steps(step, &taken);
                    match self.walk(arm, paused) {
                        Walk::Done => {
                            let mut done = row;
                            done.status = StepStatus::Succeeded;
                            done.output = Some(json!({"status": "succeeded", "taken": taken}));
                            done.finished_ms = Some(self.now);
                            self.put(done);
                        }
                        Walk::Blocked => return Walk::Blocked,
                        Walk::Failed(error) => {
                            let mut failed = row;
                            failed.status = StepStatus::Failed;
                            failed.output = Some(json!({"status": "failed", "taken": taken}));
                            failed.error = Some(error.clone());
                            failed.finished_ms = Some(self.now);
                            self.put(failed);
                            return Walk::Failed(error);
                        }
                    }
                }
            }
        }
        Walk::Done
    }
}

pub fn idempotency_key(run_id: &str, step_id: &str, iteration: u32, attempt: u32) -> String {
    format!("{run_id}:{step_id}:{iteration}:{attempt}")
}

/// A branch's arm: `then` / `else`, a case key, `default`, or `none`.
fn choose_arm(step: &Step, scope: &Scope) -> std::result::Result<String, String> {
    let Some(branch) = &step.branch else {
        return Ok("none".into());
    };
    if let Some(cond) = &branch.r#if {
        let yes = scope.condition(cond).map_err(|e| format!("if: {e}"))?;
        return Ok(if yes {
            "then"
        } else if branch.r#else.is_some() {
            "else"
        } else {
            "none"
        }
        .into());
    }
    if let Some(switch) = &branch.switch {
        let value = scope.eval(switch).map_err(|e| format!("switch: {e}"))?;
        let key = match value {
            Value::String(s) => s,
            other => other.to_string(),
        };
        if branch.cases.contains_key(&key) {
            return Ok(format!("case:{key}"));
        }
        return Ok(if branch.default.is_some() {
            "default"
        } else {
            "none"
        }
        .into());
    }
    Ok("none".into())
}

fn arm_steps<'s>(step: &'s Step, taken: &str) -> &'s [Step] {
    let Some(branch) = &step.branch else {
        return &[];
    };
    let arm = match taken {
        "then" => branch.then.as_ref(),
        "else" => branch.r#else.as_ref(),
        "default" => branch.default.as_ref(),
        other => other
            .strip_prefix("case:")
            .and_then(|key| branch.cases.get(key)),
    };
    arm.map_or(&[], Vec::as_slice)
}

/// Steps the engine cannot run yet, as `id (kind)`.
fn unsupported(steps: &[Step], out: &mut Vec<String>) {
    for step in steps {
        match step.kind() {
            Some(kind @ (StepKind::Loop | StepKind::Parallel | StepKind::Map)) => {
                out.push(format!("{} ({})", step.id, kind.key()));
            }
            Some(StepKind::Branch) => {
                if let Some(branch) = &step.branch {
                    for arm in [&branch.then, &branch.r#else, &branch.default]
                        .into_iter()
                        .flatten()
                    {
                        unsupported(arm, out);
                    }
                    for arm in branch.cases.values() {
                        unsupported(arm, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The run's inputs: each declared input from `given` or its default; unknown names refused.
fn resolve_inputs(flow: &Flow, given: &Map<String, Value>) -> EngineResult<Map<String, Value>> {
    let mut problems = Vec::new();
    for name in given.keys() {
        if !flow.inputs.contains_key(name) {
            problems.push(format!("unknown input {name}"));
        }
    }
    let mut inputs = Map::new();
    for (name, input) in &flow.inputs {
        match (given.get(name), input) {
            (Some(value), _) => {
                inputs.insert(name.clone(), value.clone());
            }
            (
                None,
                Input::Full {
                    default: Some(value),
                    ..
                },
            ) => {
                inputs.insert(name.clone(), value.clone());
            }
            (None, _) => problems.push(format!("input {name} is required")),
        }
    }
    if problems.is_empty() {
        Ok(inputs)
    } else {
        Err(EngineError::Invalid(problems.join("; ")))
    }
}

impl<S: FlowStore> Engine<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn into_store(self) -> S {
        self.store
    }

    fn run(&self) -> EngineResult<RunRow> {
        self.store
            .load_run()
            .map_err(EngineError::Store)?
            .ok_or(EngineError::NoRun)
    }

    fn rows(&self) -> EngineResult<BTreeMap<(String, u32), StepRow>> {
        Ok(self
            .store
            .load_steps()
            .map_err(EngineError::Store)?
            .into_iter()
            .map(|row| ((row.step_id.clone(), row.iteration), row))
            .collect())
    }

    /// Starts a run of `flow` with `inputs`.
    pub fn start(
        &mut self,
        run_id: &str,
        flow: Flow,
        inputs: &Map<String, Value>,
        now: u64,
    ) -> EngineResult<Effects> {
        if self.store.load_run().map_err(EngineError::Store)?.is_some() {
            return Err(EngineError::AlreadyStarted);
        }
        flow.validate().map_err(|error| {
            let problems: Vec<String> = error.problems().iter().map(ToString::to_string).collect();
            EngineError::Invalid(problems.join("; "))
        })?;
        let mut refused = Vec::new();
        unsupported(&flow.steps, &mut refused);
        if !refused.is_empty() {
            return Err(EngineError::Invalid(format!(
                "this engine does not run these steps yet: {}",
                refused.join(", ")
            )));
        }
        let inputs = resolve_inputs(&flow, inputs)?;
        let run = RunRow {
            run_id: run_id.to_owned(),
            flow,
            inputs,
            status: RunStatus::Running,
            error: None,
            created_ms: now,
            updated_ms: now,
        };
        self.store.save_run(&run).map_err(EngineError::Store)?;
        self.advance(run, BTreeMap::new(), Vec::new(), now)
    }

    /// An attempt finished. A result for an attempt that is no longer running (late, or
    /// already recorded) changes nothing.
    pub fn complete(
        &mut self,
        step: &StepRef,
        outcome: StepOutcome,
        now: u64,
    ) -> EngineResult<Effects> {
        let run = self.run()?;
        let mut rows = self.rows()?;
        let key = (step.step_id.clone(), step.iteration);
        let Some(row) = rows.get(&key).cloned() else {
            return Err(EngineError::UnknownStep(step.step_id.clone()));
        };
        if run.status.is_final() || row.status != StepStatus::Running || row.attempt != step.attempt
        {
            return self.effects(&run, &rows);
        }
        let mut changed = Vec::new();
        let retries = find_step(&run.flow.steps, &step.step_id).and_then(|s| s.retries);
        let row = match outcome {
            StepOutcome::Succeeded(mut fields) => {
                fields.insert("status".into(), "succeeded".into());
                StepRow {
                    status: StepStatus::Succeeded,
                    output: Some(Value::Object(fields)),
                    error: None,
                    due_ms: None,
                    finished_ms: Some(now),
                    ..row
                }
            }
            StepOutcome::Failed(failure) => fail_attempt(row, &failure, retries, now),
        };
        rows.insert(key.clone(), row);
        changed.push(key);
        self.advance(run, rows, changed, now)
    }

    /// The alarm: fails attempts past their deadline and starts the retries that are due.
    pub fn alarm(&mut self, now: u64) -> EngineResult<Effects> {
        let run = self.run()?;
        let mut rows = self.rows()?;
        if run.status.is_final() {
            return self.effects(&run, &rows);
        }
        let mut changed = Vec::new();
        let mut cancel = Vec::new();
        let mut restart = Vec::new();
        let keys: Vec<_> = rows.keys().cloned().collect();
        for key in keys {
            let row = rows[&key].clone();
            let Some(step) = find_step(&run.flow.steps, &row.step_id) else {
                continue;
            };
            if !row.due_ms.is_some_and(|due| due <= now) {
                continue;
            }
            match row.status {
                StepStatus::Running if step.kind() != Some(StepKind::Branch) => {
                    let timeout = step.timeout.as_ref().map_or(0, |t| t.as_secs());
                    cancel.push(row.step_ref());
                    let failure = StepFailure::new(format!("timed out after {timeout}s"), true);
                    rows.insert(key.clone(), fail_attempt(row, &failure, step.retries, now));
                    changed.push(key);
                }
                StepStatus::Retrying if run.status == RunStatus::Running => {
                    restart.push((step.clone(), row.attempt + 1));
                }
                _ => {}
            }
        }
        let mut effects = self.advance_with(run, rows, changed, restart, now)?;
        effects.cancel.splice(0..0, cancel);
        Ok(effects)
    }

    /// After the host lost its in-memory work (a DO restart): every running leaf again, with
    /// the same attempt and idempotency key; finished steps are not touched.
    pub fn recover(&mut self, now: u64) -> EngineResult<Effects> {
        let run = self.run()?;
        let rows = self.rows()?;
        let mut effects = self.advance(run.clone(), rows.clone(), Vec::new(), now)?;
        if run.status.is_final() {
            return Ok(effects);
        }
        let scope = Pass {
            run: &run,
            rows: rows.clone(),
            dirty: Vec::new(),
            start: Vec::new(),
            cancel: Vec::new(),
            now,
        }
        .scope();
        for row in rows.values() {
            let Some(step) = find_step(&run.flow.steps, &row.step_id) else {
                continue;
            };
            if row.status != StepStatus::Running || step.kind() == Some(StepKind::Branch) {
                continue;
            }
            if effects
                .start
                .iter()
                .any(|s| s.step_ref.step_id == row.step_id)
            {
                continue;
            }
            effects.start.push(StartStep {
                run_id: run.run_id.clone(),
                step_ref: row.step_ref(),
                idempotency_key: row.idempotency_key.clone(),
                kind: step.kind().map_or("unknown", StepKind::key),
                prompt: step.prompt.as_deref().and_then(|p| scope.render(p).ok()),
                step: step.clone(),
            });
        }
        Ok(effects)
    }

    /// Cancels the run and every step still running or waiting to retry.
    pub fn cancel(&mut self, now: u64) -> EngineResult<Effects> {
        let mut run = self.run()?;
        let mut rows = self.rows()?;
        if run.status.is_final() {
            return Err(EngineError::Finished(run.status.as_str()));
        }
        let mut cancel = Vec::new();
        for row in rows.values_mut() {
            if !row.status.is_final() {
                if row.status == StepStatus::Running {
                    cancel.push(row.step_ref());
                }
                row.status = StepStatus::Cancelled;
                row.due_ms = None;
                row.finished_ms = Some(now);
                if let Some(Value::Object(output)) = &mut row.output {
                    output.insert("status".into(), "cancelled".into());
                } else {
                    row.output = Some(json!({"status": "cancelled"}));
                }
                self.store.save_step(row).map_err(EngineError::Store)?;
            }
        }
        // Branch rows have no runner work to cancel.
        cancel.retain(|r| {
            find_step(&run.flow.steps, &r.step_id).and_then(Step::kind) != Some(StepKind::Branch)
        });
        run.status = RunStatus::Cancelled;
        run.updated_ms = now;
        self.store.save_run(&run).map_err(EngineError::Store)?;
        let mut effects = self.effects(&run, &rows)?;
        effects.cancel = cancel;
        Ok(effects)
    }

    /// Stops starting new steps; running ones go on and their results are kept.
    pub fn pause(&mut self, now: u64) -> EngineResult<Effects> {
        let mut run = self.run()?;
        if run.status.is_final() {
            return Err(EngineError::Finished(run.status.as_str()));
        }
        run.status = RunStatus::Paused;
        run.updated_ms = now;
        self.store.save_run(&run).map_err(EngineError::Store)?;
        let rows = self.rows()?;
        self.effects(&run, &rows)
    }

    pub fn resume(&mut self, now: u64) -> EngineResult<Effects> {
        let mut run = self.run()?;
        if run.status.is_final() {
            return Err(EngineError::Finished(run.status.as_str()));
        }
        run.status = RunStatus::Running;
        run.updated_ms = now;
        self.store.save_run(&run).map_err(EngineError::Store)?;
        // Retries that came due while paused start now.
        self.alarm(now)
    }

    /// The run and its steps, as JSON.
    pub fn state(&self) -> EngineResult<Value> {
        let run = self.run()?;
        let rows = self.store.load_steps().map_err(EngineError::Store)?;
        Ok(json!({
            "run_id": run.run_id,
            "flow": run.flow.flow,
            "status": run.status,
            "error": run.error,
            "inputs": run.inputs,
            "created_ms": run.created_ms,
            "updated_ms": run.updated_ms,
            "steps": rows,
        }))
    }

    /// Walks the flow over `rows`, saves the changed rows and the run, and answers.
    fn advance(
        &mut self,
        run: RunRow,
        rows: BTreeMap<(String, u32), StepRow>,
        changed: Vec<(String, u32)>,
        now: u64,
    ) -> EngineResult<Effects> {
        self.advance_with(run, rows, changed, Vec::new(), now)
    }

    /// [`Self::advance`] that first starts the given attempts (due retries).
    fn advance_with(
        &mut self,
        mut run: RunRow,
        rows: BTreeMap<(String, u32), StepRow>,
        changed: Vec<(String, u32)>,
        restart: Vec<(Step, u32)>,
        now: u64,
    ) -> EngineResult<Effects> {
        let snapshot = run.clone();
        let mut pass = Pass {
            run: &snapshot,
            rows,
            dirty: changed,
            start: Vec::new(),
            cancel: Vec::new(),
            now,
        };
        let mut failed = None;
        for (step, attempt) in &restart {
            if let Some(error) = pass.start_leaf(step, *attempt)
                && let Walk::Failed(error) = pass.fail_row(step, error)
            {
                failed = Some(error);
            }
        }
        let walk = if run.status.is_final() {
            Walk::Blocked
        } else if let Some(error) = failed {
            Walk::Failed(error)
        } else {
            pass.walk(&snapshot.flow.steps, run.status == RunStatus::Paused)
        };
        let before = run.status;
        match walk {
            Walk::Done => run.status = RunStatus::Succeeded,
            Walk::Failed(error) => {
                run.status = RunStatus::Failed;
                run.error = Some(error);
                // Anything still running is no longer wanted.
                let open: Vec<StepRow> = pass
                    .rows
                    .values()
                    .filter(|r| !r.status.is_final())
                    .cloned()
                    .collect();
                for mut row in open {
                    if row.status == StepStatus::Running
                        && find_step(&snapshot.flow.steps, &row.step_id).and_then(Step::kind)
                            != Some(StepKind::Branch)
                    {
                        pass.cancel.push(row.step_ref());
                    }
                    row.status = StepStatus::Cancelled;
                    row.due_ms = None;
                    row.finished_ms = Some(now);
                    pass.put(row);
                }
            }
            Walk::Blocked => {}
        }
        for key in &pass.dirty {
            if let Some(row) = pass.rows.get(key) {
                self.store.save_step(row).map_err(EngineError::Store)?;
            }
        }
        if run.status != before || !pass.dirty.is_empty() {
            run.updated_ms = now;
            self.store.save_run(&run).map_err(EngineError::Store)?;
        }
        let mut effects = self.effects(&run, &pass.rows)?;
        effects.start = pass.start;
        effects.cancel = pass.cancel;
        Ok(effects)
    }

    fn effects(
        &self,
        run: &RunRow,
        rows: &BTreeMap<(String, u32), StepRow>,
    ) -> EngineResult<Effects> {
        let alarm_at = if run.status.is_final() {
            None
        } else {
            rows.values()
                .filter(|row| match row.status {
                    StepStatus::Running => true,
                    StepStatus::Retrying => run.status == RunStatus::Running,
                    _ => false,
                })
                .filter_map(|row| row.due_ms)
                .min()
        };
        Ok(Effects {
            start: Vec::new(),
            cancel: Vec::new(),
            alarm_at,
            status: run.status,
        })
    }
}

/// A failed attempt: another one after a backoff while retries last, else the step fails.
fn fail_attempt(row: StepRow, failure: &StepFailure, retries: Option<u32>, now: u64) -> StepRow {
    let allowed = 1 + retries.unwrap_or(0);
    if failure.retryable && row.attempt < allowed {
        StepRow {
            status: StepStatus::Retrying,
            error: Some(failure.message.clone()),
            due_ms: Some(now + backoff_ms(row.attempt + 1)),
            ..row
        }
    } else {
        StepRow {
            status: StepStatus::Failed,
            output: Some(json!({"status": "failed"})),
            error: Some(failure.message.clone()),
            due_ms: None,
            finished_ms: Some(now),
            ..row
        }
    }
}

/// A step anywhere in the flow (ids are unique flow-wide).
pub fn find_step<'s>(steps: &'s [Step], id: &str) -> Option<&'s Step> {
    for step in steps {
        if step.id == id {
            return Some(step);
        }
        if let Some(branch) = &step.branch {
            let arms = [&branch.then, &branch.r#else, &branch.default]
                .into_iter()
                .flatten()
                .chain(branch.cases.values());
            for arm in arms {
                if let Some(found) = find_step(arm, id) {
                    return Some(found);
                }
            }
        }
        if let Some(children) = &step.steps
            && let Some(found) = find_step(children, id)
        {
            return Some(found);
        }
    }
    None
}
