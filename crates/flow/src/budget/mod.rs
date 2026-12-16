//! Budgets across a flow run (M5C-009, PLAN §4.9 Guardrails).
//!
//! A flow's `budget` sets up to four limits: `usd` (container usage plus model spend),
//! `wall_clock` (from the run's start), `max_agent_tasks` (agent and judge attempts) and
//! `max_iterations` (loop iterations, all loops together). The engine checks them before it
//! starts each step attempt and each loop iteration, and again after every event while the
//! run waits: past a limit it starts nothing more, cancels what is still running and fails
//! the run with the reason (`budget: ...`).
//!
//! **Where the numbers come from.** Agent tasks and iterations the engine counts from its own
//! rows, plus what finished subflows report in their output (`usage`). Elapsed time is `now`
//! minus the run's start; the engine also sets an alarm at the wall-clock deadline, so a run
//! that is only waiting still stops on time. Dollars come from outside: the host reads them
//! from a [`UsageSource`] and hands them to the engine ([`enforce`], or
//! [`Engine::set_usd_spent`] before an event). A source that fails leaves the last known
//! figure in place.
//!
//! **Subflows** draw from the parent: a subflow step gets what remains of each limit
//! ([`remaining`]) as its budget slice.

use std::future::Future;

use serde::Serialize;

use crate::engine::{Effects, Engine, EngineError, FlowStore};
use crate::schema::{Budget, Duration};

/// Where a run's dollars come from: in production the hub's usage records (container usage
/// and model spend for the run and its subflows); a fake in tests.
pub trait UsageSource {
    /// Dollars the run has spent so far.
    fn usd_spent(&self, run_id: &str) -> impl Future<Output = Result<f64, String>>;
}

/// What a run has used so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Spent {
    pub usd: f64,
    pub elapsed_ms: u64,
    pub agent_tasks: u32,
    pub iterations: u32,
}

/// What is about to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// A step attempt; `agent` when it is an agent or judge attempt (it counts as a task).
    Step { agent: bool },
    /// Another iteration of a loop.
    Iteration,
    /// Nothing: the run is waiting. Only dollars and the clock are checked.
    Wait,
}

/// Whether `budget` sets any limit.
pub fn any_limit(budget: &Budget) -> bool {
    budget.usd.is_some()
        || budget.wall_clock.is_some()
        || budget.max_agent_tasks.is_some()
        || budget.max_iterations.is_some()
}

/// `None` when `next` may start; otherwise why not, as the run's error.
pub fn check(budget: Option<&Budget>, spent: &Spent, next: Next) -> Option<String> {
    let budget = budget?;
    if let Some(limit) = budget.usd
        && spent.usd >= limit
    {
        return Some(format!(
            "budget: spent ${:.2} of the ${limit:.2} limit",
            spent.usd
        ));
    }
    if let Some(limit) = &budget.wall_clock
        && spent.elapsed_ms >= limit.as_secs() * 1_000
    {
        return Some(format!(
            "budget: the run has used its {limit} of wall clock"
        ));
    }
    match next {
        Next::Step { agent: true } => {
            if let Some(limit) = budget.max_agent_tasks
                && spent.agent_tasks >= limit
            {
                return Some(format!(
                    "budget: all {limit} agent tasks are used ({} started)",
                    spent.agent_tasks
                ));
            }
        }
        Next::Iteration => {
            if let Some(limit) = budget.max_iterations
                && spent.iterations >= limit
            {
                return Some(format!(
                    "budget: all {limit} loop iterations are used ({} started)",
                    spent.iterations
                ));
            }
        }
        Next::Step { agent: false } | Next::Wait => {}
    }
    None
}

/// What is left of each limit after `spent`: a subflow's slice. `None` when the budget sets
/// no limit. A used-up limit is left at its smallest (one cent, one second, one task, one
/// iteration); the child stops at its first check, since the parent stops before it starts
/// a subflow past a dollar or clock limit.
pub fn remaining(budget: Option<&Budget>, spent: &Spent) -> Option<Budget> {
    let budget = budget?;
    let left = Budget {
        usd: budget.usd.map(|usd| (usd - spent.usd).max(0.01)),
        wall_clock: budget.wall_clock.as_ref().and_then(|limit| {
            let left = (limit.as_secs() * 1_000).saturating_sub(spent.elapsed_ms) / 1_000;
            Duration::from_secs(left.max(1))
        }),
        max_agent_tasks: budget
            .max_agent_tasks
            .map(|n| n.saturating_sub(spent.agent_tasks).max(1)),
        max_iterations: budget
            .max_iterations
            .map(|n| n.saturating_sub(spent.iterations).max(1)),
    };
    any_limit(&left).then_some(left)
}

/// What [`enforce`] did.
#[derive(Debug, Clone, PartialEq)]
pub struct Enforced {
    pub effects: Effects,
    /// The usage source failed: the check ran with the last known dollars.
    pub usage_error: Option<String>,
}

/// Reads the run's dollars from `usage` and checks the run against its budget; past a
/// limit the run stops. A failed read keeps the last figure.
pub async fn enforce<S: FlowStore, U: UsageSource>(
    engine: &mut Engine<S>,
    usage: &U,
    now: u64,
) -> Result<Enforced, EngineError> {
    let run_id = engine.run_id()?;
    let usage_error = match usage.usd_spent(&run_id).await {
        Ok(usd) => {
            engine.set_usd_spent(usd);
            None
        }
        Err(error) => Some(error),
    };
    let effects = engine.check_budget(now)?;
    Ok(Enforced {
        effects,
        usage_error,
    })
}
