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
//! | `POST /internal/flows/{run}/start` | `{flow: <yaml>, inputs}` |
//! | `POST /internal/flows/{run}/steps/{step}/complete` | `{attempt, iteration?, output? \| error?, retryable?}` |
//! | `POST /internal/flows/{run}/cancel`, `pause`, `resume` | |
//! | `POST /internal/flows/{any}/check` | `{flow: <yaml>}`: its name, description and inputs, or `400` with its problems; starts nothing (M5C-012) |
//!
//! After an eviction or a restart the first request or alarm calls [`Engine::recover`], which
//! starts again only the steps that were running, with their idempotency keys.

use std::cell::Cell;

use flow::Flow as FlowFile;
use flow::engine::drive::{Started, StepRunner, drive};
use flow::engine::{Effects, Engine, EngineError, StartStep, StepRef};
use serde_json::{Value, json};
// `#[durable_object]` expands to wasm-bindgen code that expects `wasm_bindgen` in scope.
use worker::wasm_bindgen;
use worker::{DurableObject, Env, Request, Response, State, durable_object};

use crate::builtin::{CheckBody, CompleteBody, StartBody, check, start_builtin};
use crate::store::SqlFlowStore;

/// The shortest alarm delay; the engine's deadlines are whole seconds.
const MIN_ALARM_MS: u64 = 50;

#[durable_object]
pub struct Flow {
    state: State,
    _env: Env,
    recovered: Cell<bool>,
}

/// The leaf runner for now: built-in actions finish at once, the rest wait for
/// `complete` (an agent step's task comes with M5C-003b, commands with M5C-006).
struct BuiltinRunner;

impl StepRunner for BuiltinRunner {
    async fn start(&mut self, step: &StartStep) -> Started {
        start_builtin(step)
    }

    async fn cancel(&mut self, run_id: &str, step: &StepRef) {
        worker::console_log!(
            "flow {run_id}: cancel {} attempt {}",
            step.step_id,
            step.attempt
        );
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

    /// Runs the effects and sets (or clears) the alarm.
    async fn apply(
        &self,
        engine: &mut Engine<SqlFlowStore>,
        run_id: &str,
        effects: Effects,
        now: u64,
    ) -> Result<(), EngineError> {
        let effects = drive(engine, &mut BuiltinRunner, run_id, effects, now).await?;
        let storage = self.state.storage();
        let result = match effects.alarm_at {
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
        let effects = match (method.as_str(), rest) {
            ("GET", []) => {
                return match engine.state() {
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
                match engine.state() {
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
            _env: env,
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
