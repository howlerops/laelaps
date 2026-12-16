//! Running the engine's [`Effects`] against a [`StepRunner`], with no async runtime of its
//! own: the hub's Flow DO awaits it on the Workers event loop, tests on a trivial executor.

use super::{Effects, Engine, EngineError, FlowStore, StartStep, StepOutcome, StepRef};

/// What starting a step did.
#[derive(Debug, Clone, PartialEq)]
pub enum Started {
    /// The step finished at once (a built-in action, a refusal).
    Finished(StepOutcome),
    /// The step runs elsewhere; its result arrives later through [`Engine::complete`].
    Pending,
}

/// The host side of leaf steps: agents, commands, people, actions.
#[allow(async_fn_in_trait)]
pub trait StepRunner {
    /// Starts one attempt. The same `idempotency_key` may come again after a restart
    /// ([`Engine::recover`]); the runner must not start the work twice.
    async fn start(&mut self, step: &StartStep) -> Started;
    /// Stops an attempt (the run was cancelled, failed, or the attempt timed out).
    async fn cancel(&mut self, run_id: &str, step: &StepRef);
}

/// Carries out `effects` and every effect that follows from steps finishing at once, and
/// returns the last effects (whose `alarm_at` the host sets).
pub async fn drive<S: FlowStore, R: StepRunner>(
    engine: &mut Engine<S>,
    runner: &mut R,
    run_id: &str,
    mut effects: Effects,
    now: u64,
) -> Result<Effects, EngineError> {
    // Each round finishes at least one step, so the number of rounds is bounded by the flow.
    for _ in 0..10_000 {
        for step in &effects.cancel {
            runner.cancel(run_id, step).await;
        }
        let mut finished = Vec::new();
        for step in &effects.start {
            if let Started::Finished(outcome) = runner.start(step).await {
                finished.push((step.step_ref.clone(), outcome));
            }
        }
        if finished.is_empty() {
            return Ok(effects);
        }
        let mut next = Effects {
            start: Vec::new(),
            cancel: Vec::new(),
            alarm_at: effects.alarm_at,
            status: effects.status,
        };
        for (step, outcome) in finished {
            let mut more = engine.complete(&step, outcome, now)?;
            next.start.append(&mut more.start);
            next.cancel.append(&mut more.cancel);
            next.alarm_at = more.alarm_at;
            next.status = more.status;
        }
        effects = next;
    }
    Ok(effects)
}
