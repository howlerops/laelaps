//! The Flow Durable Object (M5C-002, wasm32 only): one per flow run, SQLite-backed. It drives
//! [`flow::engine::Engine`] over [`SqlFlowStore`] and keeps one DO alarm at the earliest step
//! deadline or retry the engine asks for.
//!
//! Internal routes (only reachable through a DO stub; the hub's dev routes in
//! `crates/hub/src/flows/routes.rs` forward to them):
//!
//! | Route | |
//! | --- | --- |
//! | `GET /internal/flows/{run}` | the run and its step rows |
//! | `POST /internal/flows/{run}/start` | `{flow: <yaml>, inputs, org_id?, dev?}` |
//! | `POST /internal/flows/{run}/steps/{step}/complete` | `{attempt, iteration?, output? \| error?, retryable?}` |
//! | `POST /internal/flows/{run}/cancel`, `pause`, `resume` | |
//! | `POST /internal/flows/{any}/check` | `{flow: <yaml>}`: its name, description and inputs, or `400` with its problems; starts nothing (M5C-012) |
//!
//! An agent step (M5C-003b, [`crate::agent`]) runs as a child task the hub makes through the
//! service binding `A2A`, for the run's `org_id`; while one is open the alarm reads it every
//! [`POLL_MS`]. `GET` shows a running agent row's `child` (`{agent_id, thread_id, task_id}`).
//!
//! **Budget** (M5C-009b). When the run's budget has `usd`, every event but a cancel or a
//! pause, and every alarm, first reads what the run has spent: the A2A Worker's `spend` sums
//! the child threads its agent steps made (`child_threads`), and the engine adds what its
//! finished subflows reported. [`flow::budget::enforce`] then stops the run past the limit,
//! with `budget: spent $X of the $Y limit`. The last figure read is kept (`flow_meta`
//! `usd_spent`) for when the hub does not answer.
//!
//! After an eviction or a restart the first request or alarm calls [`Engine::recover`], which
//! starts again only the steps that were running, with their idempotency keys.

use std::cell::Cell;

use flow::Flow as FlowFile;
use flow::engine::drive::{Started, StepRunner, drive};
use flow::engine::{Effects, Engine, EngineError, StartStep, StepFailure, StepOutcome, StepRef};
use flow::steps::agent::{self as agent_step, Candidate, SchemaSource};
use flow::steps::judge;
use serde_json::{Map, Value, json};
// `#[durable_object]` expands to wasm-bindgen code that expects `wasm_bindgen` in scope.
use worker::wasm_bindgen;
use worker::wasm_bindgen::JsValue;
use worker::{
    DurableObject, Env, Headers, Method, Request, RequestInit, Response, State, durable_object,
};

use crate::agent::{Next, POLL_MS, TaskRow, hub_failure, next};
use crate::builtin::{CheckBody, CompleteBody, StartBody, check, start_builtin};
use crate::store::{AgentStore, SqlFlowStore};

/// The shortest alarm delay; the engine's deadlines are whole seconds.
const MIN_ALARM_MS: u64 = 50;

/// The A2A Worker (crates/a2a-worker), whose `/internal/flow-agents/*` routes serve agent steps.
const A2A_BINDING: &str = "A2A";
/// The hub's dev fixtures flag, sent on for runs its dev route started.
const DEV_FIXTURES_HEADER: &str = "x-sm-dev-fixtures";
const ORG_KEY: &str = "org_id";
const DEV_KEY: &str = "dev";
/// The run's dollars as last read (M5C-009b).
const USD_KEY: &str = "usd_spent";

#[durable_object]
pub struct Flow {
    state: State,
    env: Env,
    recovered: Cell<bool>,
}

/// One call to the A2A Worker: its JSON answer, or the status and message of a refusal.
async fn hub(env: &Env, dev: bool, action: &str, body: &Value) -> Result<Value, (u16, String)> {
    let call = async {
        let fetcher = env.service(A2A_BINDING)?;
        let headers = Headers::new();
        headers.set("content-type", "application/json")?;
        if dev {
            headers.set(DEV_FIXTURES_HEADER, "1")?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(JsValue::from_str(&body.to_string())));
        let request = Request::new_with_init(
            &format!("https://a2a.internal/internal/flow-agents/{action}"),
            &init,
        )?;
        // Built alone, `worker` answers a `worker::Response`; built beside the hub, whose `http`
        // feature unifies in, it answers an `http::Response`. Converting covers both.
        #[allow(clippy::useless_conversion)]
        let mut response = worker::Response::try_from(fetcher.fetch_request(request).await?)
            .map_err(|error| worker::Error::RustError(format!("{error:?}")))?;
        let status = response.status_code();
        let text = response.text().await?;
        Ok::<_, worker::Error>((status, text))
    };
    let (status, text) = call.await.map_err(|error| (0, error.to_string()))?;
    let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        Ok(answer)
    } else {
        let message = answer["message"]
            .as_str()
            .map_or_else(|| format!("status {status}"), str::to_owned);
        Err((status, message))
    }
}

/// A refusal (`4xx`) will not change on another attempt; anything else may.
fn hub_outcome(what: &str, (status, message): (u16, String)) -> StepOutcome {
    if (400..500).contains(&status) {
        StepOutcome::Failed(StepFailure::new(
            format!("could not {what}: {message}"),
            false,
        ))
    } else {
        hub_failure(what, &message)
    }
}

fn refused(message: impl Into<String>) -> StepOutcome {
    StepOutcome::Failed(StepFailure::new(message, false))
}

/// The leaf runner: built-in actions finish at once; an agent step's attempt becomes a child
/// task on one of the run's org's agents (M5C-003b); the rest wait for `complete` (commands
/// come with M5C-006).
struct Runner<'a> {
    env: &'a Env,
    agents: AgentStore,
    org_id: Option<String>,
    dev: bool,
}

impl Runner<'_> {
    async fn start_agent(&mut self, step: &StartStep) -> Result<(), StepOutcome> {
        let org_id = self.org_id.clone().ok_or_else(|| {
            refused("this run was started without an org, so it has no agents to ask")
        })?;
        let agent = step
            .step
            .agent
            .as_ref()
            .ok_or_else(|| refused(format!("step {} names no agent", step.step_ref.step_id)))?;
        let selection = agent_step::selection(agent).map_err(refused)?;
        let judge_spec = step.step.judge.as_ref();
        let source = match (judge_spec, &step.step.output) {
            (Some(spec), _) => Some(judge::source(spec).map_err(refused)?),
            (None, Some(spec)) => Some(agent_step::schema_source(spec).map_err(refused)?),
            (None, None) => None,
        };
        let own: Option<Map<String, Value>> = match source {
            None => None,
            Some(SchemaSource::Inline(schema)) => Some(schema),
            Some(SchemaSource::Named(name)) => {
                let body = json!({ "org_id": org_id, "name": name });
                let answer = hub(self.env, self.dev, "schema", &body)
                    .await
                    .map_err(|error| hub_outcome(&format!("load the schema `{name}`"), error))?;
                Some(
                    answer["schema"]
                        .as_object()
                        .cloned()
                        .ok_or_else(|| refused(format!("the schema `{name}` is not an object")))?,
                )
            }
        };
        let schema = match judge_spec {
            Some(spec) => Some(judge::schema(spec, own.unwrap_or_default())),
            None => own,
        };
        let answer = hub(
            self.env,
            self.dev,
            "candidates",
            &json!({ "org_id": org_id }),
        )
        .await
        .map_err(|error| hub_outcome("list the org's agents", error))?;
        let candidates: Vec<Candidate> =
            serde_json::from_value(answer["candidates"].clone()).unwrap_or_default();
        let picked = agent_step::pick(&selection, &candidates).map_err(StepOutcome::Failed)?;
        let task = agent_step::task(step, &selection, picked, schema.as_ref()).map_err(refused)?;
        let body = TaskRow::start_body(&org_id, &task, &task.prompt, 0);
        let answer = hub(self.env, self.dev, "start", &body)
            .await
            .map_err(|error| hub_outcome("start the agent's task", error))?;
        let mut row = TaskRow::new(task, answer["child"].clone());
        row.judge = judge_spec.is_some();
        self.agents
            .save(&row)
            .map_err(|error| hub_failure("save the task", &error))
    }
}

impl StepRunner for Runner<'_> {
    async fn start(&mut self, step: &StartStep) -> Started {
        if step.kind != flow::StepKind::Agent.key() && step.kind != flow::StepKind::Judge.key() {
            return start_builtin(step);
        }
        // Started already (a recovery): the hub has its task, the alarm reads it.
        if self.agents.has(&step.idempotency_key) {
            return Started::Pending;
        }
        match self.start_agent(step).await {
            Ok(()) => Started::Pending,
            Err(outcome) => Started::Finished(outcome),
        }
    }

    async fn cancel(&mut self, run_id: &str, step: &StepRef) {
        for row in self.agents.rows() {
            if row.step_id != step.step_id
                || row.iteration != step.iteration
                || row.attempt != step.attempt
            {
                continue;
            }
            if let Some(org_id) = &self.org_id {
                let body = json!({ "org_id": org_id, "child": row.child });
                if let Err((_, error)) = hub(self.env, self.dev, "cancel", &body).await {
                    worker::console_log!("flow {run_id}: cancel {}: {error}", row.key);
                }
            }
            if let Err(error) = self.agents.remove(&row.key) {
                worker::console_log!("flow {run_id}: cancel {}: {error}", row.key);
            }
        }
    }
}

/// The run's dollars (M5C-009b): what its child threads spent, from the A2A Worker.
struct HubUsage<'a> {
    env: &'a Env,
    dev: bool,
    org_id: Option<String>,
    threads: Vec<String>,
    /// The figure this read got, kept for the next event.
    read: Cell<Option<f64>>,
}

impl flow::budget::UsageSource for HubUsage<'_> {
    async fn usd_spent(&self, _run_id: &str) -> Result<f64, String> {
        let usd = match &self.org_id {
            Some(org_id) if !self.threads.is_empty() => {
                let body = json!({ "org_id": org_id, "thread_ids": self.threads });
                let answer = hub(self.env, self.dev, "spend", &body)
                    .await
                    .map_err(|(status, message)| format!("spend: status {status}: {message}"))?;
                answer["usd"]
                    .as_f64()
                    .ok_or_else(|| "spend: no usd in the answer".to_owned())?
            }
            _ => 0.0,
        };
        self.read.set(Some(usd));
        Ok(usd)
    }
}

fn now_ms() -> u64 {
    worker::Date::now().as_millis()
}

fn json_reply(status: u16, body: &Value) -> worker::Result<Response> {
    Ok(Response::from_json(body)?.with_status(status))
}

fn error_reply(status: u16, code: &str, message: impl Into<String>) -> worker::Result<Response> {
    json_reply(status, &json!({"error": code, "message": message.into()}))
}

fn engine_error(error: &EngineError) -> worker::Result<Response> {
    let status = match error {
        EngineError::NoRun | EngineError::UnknownStep(_) => 404,
        EngineError::AlreadyStarted | EngineError::Finished(_) => 409,
        EngineError::Invalid(_) => 400,
        EngineError::Store(_) => 500,
    };
    error_reply(status, error.code(), error.to_string())
}

impl Flow {
    fn engine(&self) -> Result<Engine<SqlFlowStore>, String> {
        SqlFlowStore::open(self.state.storage().sql()).map(Engine::new)
    }

    fn agents(&self) -> AgentStore {
        AgentStore::new(self.state.storage().sql())
    }

    fn runner(&self) -> Runner<'_> {
        let agents = self.agents();
        Runner {
            env: &self.env,
            org_id: agents.meta(ORG_KEY),
            dev: agents.meta(DEV_KEY).as_deref() == Some("1"),
            agents,
        }
    }

    /// Reads each open agent task once and finishes the attempts whose task ended.
    async fn poll(&self, engine: &mut Engine<SqlFlowStore>, run_id: &str, now: u64) {
        let runner = self.runner();
        let Some(org_id) = runner.org_id.clone() else {
            return;
        };
        for mut row in runner.agents.rows() {
            let body = json!({ "org_id": org_id, "child": row.child });
            let action = if row.ask { "run" } else { "status" };
            let status = match hub(&self.env, runner.dev, action, &body).await {
                Ok(status) => status,
                Err(error) if row.ask => {
                    // The ask itself failed: so does the attempt.
                    let outcome = hub_outcome("ask the agent", error);
                    self.finish(engine, run_id, &runner.agents, &row, outcome, now)
                        .await;
                    continue;
                }
                Err((_, error)) => {
                    worker::console_log!("flow {run_id}: {} status: {error}", row.key);
                    continue;
                }
            };
            if row.ask {
                row.ask = false;
                if let Err(error) = runner.agents.save(&row) {
                    worker::console_log!("flow {run_id}: {}: {error}", row.key);
                }
            }
            match next(&row, &status) {
                Next::Wait => {}
                Next::Complete(outcome) => {
                    self.finish(engine, run_id, &runner.agents, &row, outcome, now)
                        .await;
                }
                Next::Correct { prompt } => {
                    let correction = row.corrections + 1;
                    let body = TaskRow::start_body(&org_id, &row.task, &prompt, correction);
                    match hub(&self.env, runner.dev, "start", &body).await {
                        Ok(answer) => {
                            row.child = answer["child"].clone();
                            row.corrections = correction;
                            row.ask = row.child["kind"] == "outside";
                            if let Err(error) = runner.agents.save(&row) {
                                worker::console_log!("flow {run_id}: {}: {error}", row.key);
                            }
                        }
                        Err(error) => {
                            let outcome = hub_outcome("send the correction", error);
                            self.finish(engine, run_id, &runner.agents, &row, outcome, now)
                                .await;
                        }
                    }
                }
            }
        }
    }

    /// Ends an agent step's attempt: its row goes, the engine moves on.
    async fn finish(
        &self,
        engine: &mut Engine<SqlFlowStore>,
        run_id: &str,
        agents: &AgentStore,
        row: &TaskRow,
        outcome: StepOutcome,
        now: u64,
    ) {
        if let Err(error) = agents.remove(&row.key) {
            worker::console_log!("flow {run_id}: {}: {error}", row.key);
        }
        let step = StepRef {
            step_id: row.step_id.clone(),
            iteration: row.iteration,
            attempt: row.attempt,
        };
        let applied = match engine.complete(&step, outcome, now) {
            Ok(effects) => self.apply(engine, run_id, effects, now).await,
            Err(error) => Err(error),
        };
        if let Err(error) = applied {
            worker::console_log!("flow {run_id}: {} complete: {error}", row.key);
        }
    }

    /// The run's state, with each running agent attempt's child task.
    fn state(&self, engine: &Engine<SqlFlowStore>) -> Result<Value, EngineError> {
        let mut state = engine.state()?;
        let open = self.agents().rows();
        if let Some(steps) = state["steps"].as_array_mut() {
            for step in steps {
                let child = open.iter().find(|row| {
                    step["step_id"] == row.step_id.as_str()
                        && step["iteration"] == row.iteration
                        && step["attempt"] == row.attempt
                });
                if let Some(row) = child {
                    step["child"] = row.child_view();
                } else if let Some(task) = step["output"].get("task").cloned() {
                    step["child"] = task;
                }
            }
        }
        Ok(state)
    }

    /// Runs the effects and sets (or clears) the alarm.
    async fn apply(
        &self,
        engine: &mut Engine<SqlFlowStore>,
        run_id: &str,
        effects: Effects,
        now: u64,
    ) -> Result<(), EngineError> {
        let mut runner = self.runner();
        let effects = drive(engine, &mut runner, run_id, effects, now).await?;
        // While an agent task is open, the alarm also comes to read it.
        let poll = (!runner.agents.rows().is_empty()).then_some(now + POLL_MS);
        let alarm_at = match (effects.alarm_at, poll) {
            (Some(at), Some(poll)) => Some(at.min(poll)),
            (at, poll) => at.or(poll),
        };
        let storage = self.state.storage();
        let result = match alarm_at {
            Some(at) => {
                let delay = at.saturating_sub(now).max(MIN_ALARM_MS);
                storage
                    .set_alarm(i64::try_from(delay).unwrap_or(i64::MAX))
                    .await
            }
            None => storage.delete_alarm().await,
        };
        if let Err(error) = result {
            worker::console_log!("flow {run_id}: alarm: {error}");
        }
        Ok(())
    }

    /// Reads the run's dollars and stops it past its budget (M5C-009b). Does nothing when
    /// the budget has no `usd` or the run has ended.
    async fn enforce(&self, engine: &mut Engine<SqlFlowStore>, now: u64) {
        let Ok(Some(run)) = flow::engine::FlowStore::load_run(engine.store()) else {
            return;
        };
        let limited = run.flow.budget.as_ref().is_some_and(|b| b.usd.is_some());
        if run.status.is_final() || !limited {
            return;
        }
        let agents = self.agents();
        if let Some(last) = agents.meta(USD_KEY).and_then(|v| v.parse::<f64>().ok()) {
            engine.set_usd_spent(last);
        }
        let usage = HubUsage {
            env: &self.env,
            dev: agents.meta(DEV_KEY).as_deref() == Some("1"),
            org_id: agents.meta(ORG_KEY),
            threads: agents.threads(),
            read: Cell::new(None),
        };
        let run_id = run.run_id;
        let enforced = match flow::budget::enforce(engine, &usage, now).await {
            Ok(enforced) => enforced,
            Err(error) => {
                worker::console_log!("flow {run_id}: budget: {error}");
                return;
            }
        };
        match enforced.usage_error {
            Some(error) => worker::console_log!("flow {run_id}: {error} (kept the last figure)"),
            None => {
                if let Some(usd) = usage.read.get()
                    && let Err(error) = agents.set_meta(USD_KEY, &usd.to_string())
                {
                    worker::console_log!("flow {run_id}: budget: {error}");
                }
            }
        }
        if let Err(error) = self.apply(engine, &run_id, enforced.effects, now).await {
            worker::console_log!("flow {run_id}: budget: {error}");
        }
    }

    /// Once per instance: the steps that were running when the last one went away.
    async fn recover(&self, engine: &mut Engine<SqlFlowStore>, now: u64) {
        if self.recovered.replace(true) {
            return;
        }
        let Ok(Some(run)) = flow::engine::FlowStore::load_run(engine.store()) else {
            return;
        };
        match engine.recover(now) {
            Ok(effects) => {
                if let Err(error) = self.apply(engine, &run.run_id, effects, now).await {
                    worker::console_log!("flow {}: recover: {error}", run.run_id);
                }
            }
            Err(error) => worker::console_log!("flow {}: recover: {error}", run.run_id),
        }
    }

    async fn handle(&self, mut req: Request) -> worker::Result<Response> {
        let url = req.url()?;
        let segments: Vec<String> = url
            .path()
            .trim_matches('/')
            .split('/')
            .map(str::to_owned)
            .collect();
        let parts: Vec<&str> = segments.iter().map(String::as_str).collect();
        let ["internal", "flows", run_id, rest @ ..] = parts.as_slice() else {
            return error_reply(404, "not_found", "no such route");
        };
        let run_id = (*run_id).to_owned();
        let method = req.method().to_string();
        if method == "POST" && rest == ["check"] {
            // Touches no storage: the DO stays empty.
            let body: CheckBody = match req.json().await {
                Ok(body) => body,
                Err(error) => return error_reply(400, "invalid_request", error.to_string()),
            };
            return match check(&body.flow) {
                Ok(checked) => json_reply(200, &checked),
                Err(problems) => error_reply(400, "invalid_request", problems.join("; ")),
            };
        }
        let now = now_ms();
        let mut engine = match self.engine() {
            Ok(engine) => engine,
            Err(error) => return error_reply(500, "internal", error),
        };
        if rest != ["start"] {
            self.recover(&mut engine, now).await;
        }
        // Dollars first, so the event is checked against what the run has spent.
        if method == "POST" && !matches!(rest, ["start"] | ["cancel"] | ["pause"]) {
            self.enforce(&mut engine, now).await;
        }
        let effects = match (method.as_str(), rest) {
            ("GET", []) => {
                return match self.state(&engine) {
                    Ok(state) => json_reply(200, &state),
                    Err(error) => engine_error(&error),
                };
            }
            ("POST", ["start"]) => {
                let body: StartBody = match req.json().await {
                    Ok(body) => body,
                    Err(error) => return error_reply(400, "invalid_request", error.to_string()),
                };
                let file = match FlowFile::from_yaml(&body.flow) {
                    Ok(file) => file,
                    Err(error) => {
                        let problems: Vec<String> =
                            error.problems().iter().map(ToString::to_string).collect();
                        return error_reply(400, "invalid_request", problems.join("; "));
                    }
                };
                self.recovered.set(true);
                let agents = self.agents();
                let meta = [
                    (ORG_KEY, body.org_id.as_deref()),
                    (DEV_KEY, body.dev.then_some("1")),
                ];
                for (key, value) in meta {
                    if let Some(value) = value
                        && agents.meta(key).is_none()
                        && let Err(error) = agents.set_meta(key, value)
                    {
                        return error_reply(500, "internal", error);
                    }
                }
                engine.start(&run_id, file, &body.inputs, now)
            }
            ("POST", ["steps", step_id, "complete"]) => {
                let body: CompleteBody = match req.json().await {
                    Ok(body) => body,
                    Err(error) => return error_reply(400, "invalid_request", error.to_string()),
                };
                let step = StepRef {
                    step_id: (*step_id).to_owned(),
                    iteration: body.iteration,
                    attempt: body.attempt,
                };
                engine.complete(&step, body.outcome(), now)
            }
            ("POST", ["cancel"]) => engine.cancel(now),
            ("POST", ["pause"]) => engine.pause(now),
            ("POST", ["resume"]) => engine.resume(now),
            _ => return error_reply(404, "not_found", "no such route"),
        };
        let started = rest == ["start"];
        match effects {
            Ok(effects) => {
                if let Err(error) = self.apply(&mut engine, &run_id, effects, now).await {
                    return engine_error(&error);
                }
                match self.state(&engine) {
                    Ok(state) => json_reply(if started { 201 } else { 200 }, &state),
                    Err(error) => engine_error(&error),
                }
            }
            Err(error) => engine_error(&error),
        }
    }
}

impl DurableObject for Flow {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            recovered: Cell::new(false),
        }
    }

    async fn fetch(&self, req: Request) -> worker::Result<Response> {
        self.handle(req).await
    }

    async fn alarm(&self) -> worker::Result<Response> {
        let now = now_ms();
        let mut engine = match self.engine() {
            Ok(engine) => engine,
            Err(error) => return Response::error(error, 500),
        };
        self.recover(&mut engine, now).await;
        let run_id = match flow::engine::FlowStore::load_run(engine.store()) {
            Ok(Some(run)) => run.run_id,
            _ => return Response::ok("no run"),
        };
        self.enforce(&mut engine, now).await;
        if engine.run_id().is_ok()
            && flow::engine::FlowStore::load_run(engine.store())
                .ok()
                .flatten()
                .is_some_and(|run| run.status.is_final())
        {
            // The budget just stopped it: nothing left to read.
            return Response::ok("ended");
        }
        self.poll(&mut engine, &run_id, now).await;
        match engine.alarm(now) {
            Ok(effects) => {
                if let Err(error) = self.apply(&mut engine, &run_id, effects, now).await {
                    worker::console_log!("flow {run_id}: alarm: {error}");
                }
            }
            Err(error) => worker::console_log!("flow {run_id}: alarm: {error}"),
        }
        Response::ok("ok")
    }
}
