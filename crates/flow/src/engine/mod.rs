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
//! **Kinds.** Sequential steps, `branch` (`if`/`then`/`else`, `switch`/`cases`/`default`),
//! `parallel` and `map` ([`parallel`], M5C-004) and `loop` are run by the engine; every leaf kind
//! (agent, run, judge, human, merge, action, ledger, subflow) is handed to the
//! [`drive::StepRunner`]. `loop` is the engine's too ([`loops`], M5C-005). A map or loop
//! inside another map or loop is refused at start.
//!
//! **Iterations.** A row is keyed by step id and iteration. Iteration 0 is the flow itself;
//! item `i` of a map, and iteration `i` of a loop, run their body steps as iteration `i + 1`,
//! each with its own idempotency keys. A map item sees `<as>` and `index`; a loop iteration
//! sees `iteration`, and its body steps' earlier iterations as `steps.<id>[i]`.

pub mod drive;
pub mod eval;
pub mod loops;
pub mod parallel;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::budget::{self, Next, Spent};
use crate::schema::{ActionSpec, Budget, Flow, Input, Step, StepKind};
use crate::steps::{human, run, subflow};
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
    /// Started: a leaf waiting for its runner, or a branch, parallel or map step (or a
    /// parallel branch) whose steps are running.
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

/// A `flow_steps` row: one per step and iteration (0, or a map item's `i + 1`). A parallel
/// step's branches have rows of their own, under the branch id.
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
    /// The step's `prompt` with its templates rendered (a human step's `human.prompt`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// A human step: the `Interrupt` turn event to raise and push ([`crate::steps::human`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<Value>,
    /// An action's `with`, or a subflow's `inputs`, with their templates rendered; for a `run`
    /// step, its `command` (each value shell-quoted), `cwd` and `env` ([`crate::steps::run`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<Map<String, Value>>,
    /// A subflow: what is left of the parent's budget, the most the child may have
    /// ([`crate::budget::remaining`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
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
    /// Dollars the run has spent, as the host last read them ([`crate::budget`]).
    usd_spent: f64,
}

/// Where a walk of a step list ended.
enum Walk {
    Done,
    Blocked,
    Failed(String),
}

/// Where in the flow a walk is: the iteration its rows use, and the names a map item adds.
#[derive(Debug, Clone, Default)]
struct Ctx {
    iteration: u32,
    locals: Map<String, Value>,
    /// A map item: its own rows (at `iteration`) are in scope.
    item: bool,
}

/// One event's working state: the rows (changed ones saved at the end) and the effects.
struct Pass<'a> {
    run: &'a RunRow,
    rows: BTreeMap<(String, u32), StepRow>,
    dirty: Vec<(String, u32)>,
    start: Vec<StartStep>,
    cancel: Vec<StepRef>,
    now: u64,
    /// After a restart: start every running leaf again with its attempt and key.
    reissue: bool,
    /// Every step id inside a loop's body: their rows are per iteration.
    loop_ids: HashSet<String>,
    /// The run's dollars, from the host ([`Engine::set_usd_spent`]).
    usd_spent: f64,
}

impl Pass<'_> {
    /// What the run has used: the engine's own counts and the host's dollars.
    fn spent(&self) -> Spent {
        spent_by(self.run, self.rows.values(), self.usd_spent, self.now)
    }

    /// Why `next` may not start under the run's budget, if it may not.
    fn over_budget(&self, next: Next) -> Option<String> {
        budget::check(self.run.flow.budget.as_ref(), &self.spent(), next)
    }

    fn put(&mut self, row: StepRow) {
        let key = (row.step_id.clone(), row.iteration);
        self.rows.insert(key.clone(), row);
        if !self.dirty.contains(&key) {
            self.dirty.push(key);
        }
    }

    /// What an expression sees at `ctx`: the flow's step outputs (iteration 0); a loop body
    /// step's latest iteration (up to `ctx`'s, inside the loop) with its earlier ones as
    /// history; and inside a map item, that item's own rows.
    fn scope(&self, ctx: &Ctx) -> Scope {
        let limit = if ctx.iteration == 0 {
            u32::MAX
        } else {
            ctx.iteration
        };
        let mut steps = Map::new();
        let mut history: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for row in self.rows.values() {
            let Some(output) = &row.output else { continue };
            if row.iteration == 0 {
                steps.insert(row.step_id.clone(), output.clone());
            } else if self.loop_ids.contains(&row.step_id) {
                if row.iteration <= limit {
                    // Rows come in iteration order, so the last one written is the latest.
                    steps.insert(row.step_id.clone(), output.clone());
                    let past = history.entry(row.step_id.clone()).or_default();
                    let index = (row.iteration - 1) as usize;
                    if past.len() <= index {
                        past.resize(index + 1, Value::Null);
                    }
                    past[index] = output.clone();
                }
            } else if ctx.item && row.iteration == ctx.iteration {
                steps.insert(row.step_id.clone(), output.clone());
            }
        }
        Scope {
            inputs: self.run.inputs.clone(),
            steps,
            locals: ctx.locals.clone(),
            history,
        }
    }

    fn new_row(
        &self,
        id: &str,
        iteration: u32,
        status: StepStatus,
        output: Option<Value>,
    ) -> StepRow {
        StepRow {
            run_id: self.run.run_id.clone(),
            step_id: id.to_owned(),
            iteration,
            attempt: 1,
            status,
            output,
            error: None,
            idempotency_key: idempotency_key(&self.run.run_id, id, iteration, 1),
            started_ms: self.now,
            due_ms: None,
            finished_ms: status.is_final().then_some(self.now),
        }
    }

    fn fail_row(&mut self, step: &Step, ctx: &Ctx, error: String) -> Walk {
        let mut row = self.new_row(
            &step.id,
            ctx.iteration,
            StepStatus::Failed,
            Some(json!({"status": "failed"})),
        );
        row.error = Some(error.clone());
        self.put(row);
        Walk::Failed(format!("step {}: {error}", step.id))
    }

    /// Ends an engine-run row (branch, parallel, map, parallel branch) with `status`.
    fn finish_row(&mut self, mut row: StepRow, status: StepStatus, output: Value) {
        row.status = status;
        row.output = Some(output);
        row.due_ms = None;
        row.finished_ms = Some(self.now);
        self.put(row);
    }

    /// What the runner gets to start `row`'s attempt: the rendered prompt (a human step's
    /// `human.prompt`), its interrupt, an action's `with` or a subflow's inputs, and a
    /// subflow's budget.
    fn leaf_start(&self, step: &Step, row: &StepRow, ctx: &Ctx) -> Result<StartStep, String> {
        let scope = self.scope(ctx);
        let template = match &step.human {
            Some(gate) => Some(gate.prompt.as_str()),
            None => step.prompt.as_deref(),
        };
        let prompt = template
            .map(|p| scope.render(p))
            .transpose()
            .map_err(|error| format!("prompt: {error}"))?;
        let interrupt = step.human.as_ref().map(|_| {
            let expires = row.due_ms.unwrap_or(row.started_ms);
            let raised = human::interrupt(
                step,
                prompt.as_deref().unwrap_or_default(),
                &row.idempotency_key,
                expires,
            );
            human::interrupt_event(&raised)
        });
        let with = match (&step.action, &step.subflow) {
            (Some(ActionSpec::Full { with, .. }), _) => {
                let mut out = Map::new();
                for (name, value) in with {
                    let value = match value {
                        Value::String(text) => scope
                            .render(text)
                            .map(Value::String)
                            .map_err(|error| format!("action.with.{name}: {error}"))?,
                        other => other.clone(),
                    };
                    out.insert(name.clone(), value);
                }
                Some(out)
            }
            (Some(ActionSpec::Name(_)), _) => Some(Map::new()),
            (_, Some(spec)) => Some(
                subflow::inputs(spec, |text| scope.render(text))
                    .map_err(|error| format!("subflow.{error}"))?,
            ),
            _ => match &step.run {
                Some(spec) => Some(run::rendered(
                    spec,
                    |text| scope.render_shell(text),
                    |text| scope.render(text),
                )?),
                None => None,
            },
        };
        let budget = step
            .subflow
            .as_ref()
            .and_then(|_| budget::remaining(self.run.flow.budget.as_ref(), &self.spent()));
        Ok(StartStep {
            run_id: self.run.run_id.clone(),
            step_ref: row.step_ref(),
            idempotency_key: row.idempotency_key.clone(),
            kind: step.kind().map_or("unknown", StepKind::key),
            prompt,
            interrupt,
            with,
            budget,
            step: step.clone(),
        })
    }

    fn start_item(&self, step: &Step, row: &StepRow, ctx: &Ctx) -> StartStep {
        // It rendered when the attempt first started, and its scope has not changed since.
        self.leaf_start(step, row, ctx)
            .unwrap_or_else(|_| StartStep {
                run_id: self.run.run_id.clone(),
                step_ref: row.step_ref(),
                idempotency_key: row.idempotency_key.clone(),
                kind: step.kind().map_or("unknown", StepKind::key),
                prompt: None,
                interrupt: None,
                with: None,
                budget: None,
                step: step.clone(),
            })
    }

    /// Starts a leaf step's attempt: renders what it needs and records the deadline (a
    /// human gate always has one, [`human::timeout_secs`]).
    fn start_leaf(&mut self, step: &Step, ctx: &Ctx, attempt: u32) -> Option<String> {
        let key = idempotency_key(&self.run.run_id, &step.id, ctx.iteration, attempt);
        let mut row = self
            .rows
            .get(&(step.id.clone(), ctx.iteration))
            .cloned()
            .unwrap_or_else(|| self.new_row(&step.id, ctx.iteration, StepStatus::Running, None));
        row.attempt = attempt;
        row.status = StepStatus::Running;
        row.idempotency_key = key;
        row.started_ms = self.now;
        row.due_ms = if step.human.is_some() {
            Some(self.now + human::timeout_secs(step) * 1_000)
        } else {
            step.timeout
                .as_ref()
                .map(|t| self.now + t.as_secs() * 1_000)
        };
        row.finished_ms = None;
        let start = match self.leaf_start(step, &row, ctx) {
            Ok(start) => start,
            Err(error) => return Some(error),
        };
        if step.human.is_some() {
            row.output = Some(json!({"status": "running", "prompt": start.prompt}));
        }
        self.start.push(start);
        self.put(row);
        None
    }

    /// The first row of a step the walk reached: skipped by `when`, or a branch, parallel or
    /// map step started (the walk goes on into it). A leaf started, or a failure, ends the
    /// walk with `Err`.
    fn begin(&mut self, step: &Step, ctx: &Ctx) -> Result<StepRow, Walk> {
        let scope = self.scope(ctx);
        if let Some(when) = &step.when {
            match scope.condition(when) {
                Err(error) => return Err(self.fail_row(step, ctx, format!("when: {error}"))),
                Ok(false) => {
                    let row = self.new_row(
                        &step.id,
                        ctx.iteration,
                        StepStatus::Skipped,
                        Some(json!({"status": "skipped"})),
                    );
                    self.put(row.clone());
                    return Ok(row);
                }
                Ok(true) => {}
            }
        }
        let output = match step.kind() {
            Some(StepKind::Branch) => match choose_arm(step, &scope) {
                Ok(taken) => json!({"status": "running", "taken": taken}),
                Err(error) => return Err(self.fail_row(step, ctx, error)),
            },
            Some(StepKind::Parallel) => json!({"status": "running"}),
            Some(StepKind::Loop) => json!({"status": "running", "iterations": 0}),
            Some(StepKind::Map) => match parallel::map_items(step, &scope) {
                Ok(items) => json!({"status": "running", "items": items}),
                Err(error) => return Err(self.fail_row(step, ctx, error)),
            },
            _ => {
                if let Some(reason) = self.over_budget(leaf_next(step)) {
                    return Err(Walk::Failed(reason));
                }
                if let Some(error) = self.start_leaf(step, ctx, 1) {
                    return Err(self.fail_row(step, ctx, error));
                }
                return Err(Walk::Blocked);
            }
        };
        let row = self.new_row(&step.id, ctx.iteration, StepStatus::Running, Some(output));
        self.put(row.clone());
        Ok(row)
    }

    fn walk(&mut self, steps: &[Step], ctx: &Ctx, paused: bool) -> Walk {
        for step in steps {
            let existing = self.rows.get(&(step.id.clone(), ctx.iteration)).cloned();
            let row = match existing {
                Some(row) => row,
                None if paused => return Walk::Blocked,
                None => match self.begin(step, ctx) {
                    Ok(row) => row,
                    Err(walk) => return walk,
                },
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
                StepStatus::Retrying => {
                    // A retry that has come due starts here, where its scope is known.
                    if !paused && row.due_ms.is_some_and(|due| due <= self.now) {
                        if let Some(reason) = self.over_budget(leaf_next(step)) {
                            return Walk::Failed(reason);
                        }
                        if let Some(error) = self.start_leaf(step, ctx, row.attempt + 1) {
                            return self.fail_row(step, ctx, error);
                        }
                    }
                    return Walk::Blocked;
                }
                StepStatus::Running => match step.kind() {
                    Some(StepKind::Branch) => {
                        if let walk @ (Walk::Blocked | Walk::Failed(_)) =
                            self.walk_branch(step, row, ctx, paused)
                        {
                            return walk;
                        }
                    }
                    Some(StepKind::Parallel | StepKind::Map) => {
                        if let walk @ (Walk::Blocked | Walk::Failed(_)) =
                            self.walk_fan(step, row, ctx, paused)
                        {
                            return walk;
                        }
                    }
                    Some(StepKind::Loop) => {
                        if let walk @ (Walk::Blocked | Walk::Failed(_)) =
                            self.walk_loop(step, row, ctx, paused)
                        {
                            return walk;
                        }
                    }
                    _ => {
                        if self.reissue {
                            let start = self.start_item(step, &row, ctx);
                            self.start.push(start);
                        }
                        return Walk::Blocked;
                    }
                },
            }
        }
        Walk::Done
    }

    fn walk_branch(&mut self, step: &Step, row: StepRow, ctx: &Ctx, paused: bool) -> Walk {
        let taken = row
            .output
            .as_ref()
            .and_then(|o| o.get("taken"))
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_owned();
        let arm = arm_steps(step, &taken);
        match self.walk(arm, ctx, paused) {
            Walk::Done => {
                self.finish_row(
                    row,
                    StepStatus::Succeeded,
                    json!({"status": "succeeded", "taken": taken}),
                );
                Walk::Done
            }
            Walk::Blocked => Walk::Blocked,
            Walk::Failed(error) => {
                let mut failed = row;
                failed.error = Some(error.clone());
                self.finish_row(
                    failed,
                    StepStatus::Failed,
                    json!({"status": "failed", "taken": taken}),
                );
                Walk::Failed(error)
            }
        }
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

/// Steps the engine cannot run, as `id (why)`: a map or loop inside another map or loop
/// (both number their rows by iteration).
fn unsupported(steps: &[Step], in_iteration: bool, out: &mut Vec<String>) {
    for step in steps {
        unsupported_step(step, in_iteration, out);
    }
}

fn unsupported_step(step: &Step, in_iteration: bool, out: &mut Vec<String>) {
    let iterates = matches!(step.kind(), Some(StepKind::Map | StepKind::Loop));
    if iterates && in_iteration {
        out.push(format!(
            "{} (a {} inside a map or loop)",
            step.id,
            step.kind().map_or("step", StepKind::key)
        ));
    }
    for child in step.children() {
        unsupported_step(child, in_iteration || iterates, out);
    }
}

/// Every step id (and parallel branch id) inside a loop's body.
fn loop_ids(steps: &[Step]) -> HashSet<String> {
    fn visit(step: &Step, out: &mut HashSet<String>) {
        if step.kind() == Some(StepKind::Loop) {
            if let Some(body) = &step.steps {
                descendant_ids(body, out);
            }
        } else {
            for child in step.children() {
                visit(child, out);
            }
        }
    }
    let mut out = HashSet::new();
    for step in steps {
        visit(step, &mut out);
    }
    out
}

/// Whether the runner runs this step (not the engine).
pub fn is_leaf(step: &Step) -> bool {
    !matches!(
        step.kind(),
        Some(StepKind::Branch | StepKind::Parallel | StepKind::Map | StepKind::Loop)
    )
}

/// Whether `step_id` names a leaf step: only those have runner work to start or cancel.
fn leaf_id(steps: &[Step], step_id: &str) -> bool {
    find_step(steps, step_id).is_some_and(is_leaf)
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
        Self {
            store,
            usd_spent: 0.0,
        }
    }

    /// The run's dollars so far, read by the host from its [`budget::UsageSource`]; the
    /// next event checks them against the budget's `usd`.
    pub fn set_usd_spent(&mut self, usd: f64) {
        if usd.is_finite() && usd >= 0.0 {
            self.usd_spent = usd;
        }
    }

    pub fn run_id(&self) -> EngineResult<String> {
        Ok(self.run()?.run_id)
    }

    /// What the run has used so far ([`budget::Spent`]).
    pub fn spent(&self, now: u64) -> EngineResult<Spent> {
        let run = self.run()?;
        let rows = self.store.load_steps().map_err(EngineError::Store)?;
        Ok(spent_by(&run, rows.iter(), self.usd_spent, now))
    }

    /// Checks the run against its budget now (after new dollars, say): past a limit it
    /// stops, cancelling what is running.
    pub fn check_budget(&mut self, now: u64) -> EngineResult<Effects> {
        let run = self.run()?;
        let rows = self.rows()?;
        if run.status.is_final() {
            return self.effects(&run, &rows);
        }
        self.advance(run, rows, Vec::new(), now, false)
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
        unsupported(&flow.steps, false, &mut refused);
        if !refused.is_empty() {
            return Err(EngineError::Invalid(format!(
                "this engine does not run these steps: {}",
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
        self.advance(run, BTreeMap::new(), Vec::new(), now, false)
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
            StepOutcome::Succeeded(fields) => succeed_attempt(row, fields, now),
            StepOutcome::Failed(failure) => fail_attempt(row, &failure, retries, now),
        };
        rows.insert(key.clone(), row);
        changed.push(key);
        self.advance(run, rows, changed, now, false)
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
        let keys: Vec<_> = rows.keys().cloned().collect();
        for key in keys {
            let row = rows[&key].clone();
            let Some(step) = find_step(&run.flow.steps, &row.step_id) else {
                continue;
            };
            if row.status != StepStatus::Running
                || !is_leaf(step)
                || !row.due_ms.is_some_and(|due| due <= now)
            {
                continue;
            }
            cancel.push(row.step_ref());
            let row = if step.human.is_some() {
                // A gate nobody answered: `on_timeout`, never a retry.
                match human::timeout_outcome(step) {
                    StepOutcome::Succeeded(fields) => succeed_attempt(row, fields, now),
                    StepOutcome::Failed(failure) => fail_attempt(row, &failure, None, now),
                }
            } else {
                let timeout = step.timeout.as_ref().map_or(0, |t| t.as_secs());
                let failure = StepFailure::new(format!("timed out after {timeout}s"), true);
                fail_attempt(row, &failure, step.retries, now)
            };
            rows.insert(key.clone(), row);
            changed.push(key);
        }
        // The walk starts the retries that are due.
        let mut effects = self.advance(run, rows, changed, now, false)?;
        effects.cancel.splice(0..0, cancel);
        Ok(effects)
    }

    /// After the host lost its in-memory work (a DO restart): every running leaf again, with
    /// the same attempt and idempotency key; finished steps are not touched.
    pub fn recover(&mut self, now: u64) -> EngineResult<Effects> {
        let run = self.run()?;
        let rows = self.rows()?;
        self.advance(run, rows, Vec::new(), now, true)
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
        // Branch, parallel and map rows have no runner work to cancel.
        cancel.retain(|r| leaf_id(&run.flow.steps, &r.step_id));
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
        let interrupts = open_interrupts(&run, &rows);
        let state = json!({
            "run_id": run.run_id,
            "flow": run.flow.flow,
            "status": run.status,
            "error": run.error,
            "inputs": run.inputs,
            "created_ms": run.created_ms,
            "updated_ms": run.updated_ms,
            "steps": rows,
            "interrupts": interrupts,
            "graph": graph(&run.flow.steps),
            "budget": run.flow.budget,
        });
        Ok(state)
    }

    /// Walks the flow over `rows`, saves the changed rows and the run, and answers.
    fn advance(
        &mut self,
        mut run: RunRow,
        rows: BTreeMap<(String, u32), StepRow>,
        changed: Vec<(String, u32)>,
        now: u64,
        reissue: bool,
    ) -> EngineResult<Effects> {
        let snapshot = run.clone();
        let mut pass = Pass {
            run: &snapshot,
            rows,
            dirty: changed,
            start: Vec::new(),
            cancel: Vec::new(),
            now,
            reissue,
            loop_ids: loop_ids(&snapshot.flow.steps),
            usd_spent: self.usd_spent,
        };
        let walk = if run.status.is_final() {
            Walk::Blocked
        } else {
            pass.walk(
                &snapshot.flow.steps,
                &Ctx::default(),
                run.status == RunStatus::Paused,
            )
        };
        // A run that is only waiting is still held to its dollars and its clock.
        let walk = match walk {
            Walk::Blocked if !run.status.is_final() => match pass.over_budget(Next::Wait) {
                Some(reason) => Walk::Failed(reason),
                None => Walk::Blocked,
            },
            walk => walk,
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
                        && leaf_id(&snapshot.flow.steps, &row.step_id)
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
                .chain(wall_clock_deadline(run))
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

/// What `next` a leaf step's attempt is, for the budget.
fn leaf_next(step: &Step) -> Next {
    Next::Step {
        agent: matches!(step.kind(), Some(StepKind::Agent | StepKind::Judge)),
    }
}

/// When the run's wall clock runs out, if its budget has one.
fn wall_clock_deadline(run: &RunRow) -> Option<u64> {
    let limit = run.flow.budget.as_ref()?.wall_clock.as_ref()?;
    Some(run.created_ms + limit.as_secs() * 1_000)
}

/// What a run has used, from its rows: each agent or judge row's attempts, each loop's
/// iterations, and what finished subflows report as `usage`.
fn spent_by<'r>(
    run: &RunRow,
    rows: impl Iterator<Item = &'r StepRow>,
    usd: f64,
    now: u64,
) -> Spent {
    let mut spent = Spent {
        usd,
        elapsed_ms: now.saturating_sub(run.created_ms),
        ..Spent::default()
    };
    for row in rows {
        let Some(step) = find_step(&run.flow.steps, &row.step_id) else {
            continue;
        };
        let count = |output: Option<&Value>, path: &[&str]| -> u32 {
            let mut value = output;
            for key in path {
                value = value.and_then(|v| v.get(*key));
            }
            value
                .and_then(Value::as_u64)
                .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
        };
        match step.kind() {
            Some(StepKind::Agent | StepKind::Judge) => {
                spent.agent_tasks = spent.agent_tasks.saturating_add(row.attempt);
            }
            Some(StepKind::Loop) => {
                let n = count(row.output.as_ref(), &["iterations"]);
                spent.iterations = spent.iterations.saturating_add(n);
            }
            Some(StepKind::Subflow) => {
                let output = row.output.as_ref();
                let tasks = count(output, &["usage", "agent_tasks"]);
                let iterations = count(output, &["usage", "iterations"]);
                spent.agent_tasks = spent.agent_tasks.saturating_add(tasks);
                spent.iterations = spent.iterations.saturating_add(iterations);
                // A finished subflow's dollars are its own run's (M5C-009b); a running one
                // stays inside the slice it was given.
                let usd = output
                    .and_then(|o| o.pointer("/usage/usd"))
                    .and_then(Value::as_f64)
                    .filter(|usd| usd.is_finite() && *usd >= 0.0)
                    .unwrap_or(0.0);
                spent.usd += usd;
            }
            _ => {}
        }
    }
    spent
}

/// A failed attempt: another one after a backoff while retries last, else the step fails.
fn succeed_attempt(row: StepRow, mut fields: Map<String, Value>, now: u64) -> StepRow {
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

/// Every step of the flow in order, parents before their steps: `{id, path, kind}`, where
/// `path` is the dotted path from the top (`implement.verify`) and a parallel branch is
/// `kind: "parallel_branch"`. The turn-event projection names steps by `path`.
pub fn graph(steps: &[Step]) -> Vec<Value> {
    fn walk(steps: &[Step], prefix: &str, out: &mut Vec<Value>) {
        for step in steps {
            let path = if prefix.is_empty() {
                step.id.clone()
            } else {
                format!("{prefix}.{}", step.id)
            };
            let kind = step.kind().map_or("unknown", StepKind::key);
            out.push(json!({"id": step.id, "path": path, "kind": kind}));
            if let Some(parallel) = &step.parallel {
                for branch in &parallel.branches {
                    let inner = format!("{path}.{}", branch.id);
                    out.push(json!({"id": branch.id, "path": inner, "kind": "parallel_branch"}));
                    walk(&branch.steps, &inner, out);
                }
            } else {
                let kids: Vec<Step> = step.children().into_iter().cloned().collect();
                walk(&kids, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(steps, "", &mut out);
    out
}

/// The `Interrupt` of every human gate still waiting for an answer (none once the run is
/// over).
pub fn open_interrupts(run: &RunRow, rows: &[StepRow]) -> Vec<Value> {
    if run.status.is_final() {
        return Vec::new();
    }
    rows.iter()
        .filter(|row| row.status == StepStatus::Running)
        .filter_map(|row| {
            let step = find_step(&run.flow.steps, &row.step_id)?;
            step.human.as_ref()?;
            let prompt = row
                .output
                .as_ref()?
                .get("prompt")?
                .as_str()
                .unwrap_or_default();
            let raised = human::interrupt(
                step,
                prompt,
                &row.idempotency_key,
                row.due_ms.unwrap_or(row.started_ms),
            );
            Some(human::interrupt_event(&raised))
        })
        .collect()
}

/// A step anywhere in the flow (ids are unique flow-wide), parallel branches and map and
/// loop bodies included.
pub fn find_step<'s>(steps: &'s [Step], id: &str) -> Option<&'s Step> {
    steps.iter().find_map(|step| find_in(step, id))
}

fn find_in<'s>(step: &'s Step, id: &str) -> Option<&'s Step> {
    if step.id == id {
        return Some(step);
    }
    step.children()
        .into_iter()
        .find_map(|child| find_in(child, id))
}

/// Every step id under `steps`, and the ids of the parallel branches among them.
fn descendant_ids(steps: &[Step], out: &mut HashSet<String>) {
    for step in steps {
        out.insert(step.id.clone());
        if let Some(p) = &step.parallel {
            for branch in &p.branches {
                out.insert(branch.id.clone());
                descendant_ids(&branch.steps, out);
            }
        }
        if let Some(body) = &step.steps {
            descendant_ids(body, out);
        }
        if let Some(b) = &step.branch {
            for arm in [&b.then, &b.r#else, &b.default].into_iter().flatten() {
                descendant_ids(arm, out);
            }
            for arm in b.cases.values() {
                descendant_ids(arm, out);
            }
        }
    }
}
