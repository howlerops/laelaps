//! The `subflow` step: another flow run as one step. The engine renders the step's
//! `inputs` templates and hands the runner a budget slice; the host starts the child run
//! with them and posts its result back through `complete`.
//!
//! **Budget slice.** A child never gets more than its parent has left: the engine passes
//! what remains of the parent's budget when the step starts ([`crate::budget::remaining`]),
//! and the host takes the smaller of that and the child flow's own ([`budget_slice`]) when it
//! loads the child flow. When the child ends, the host reports what it used in the step's
//! output as `usage: {agent_tasks, iterations, usd}`, and the parent counts it against its own
//! limits, the dollars on top of what the host's [`crate::budget::UsageSource`] reads for the
//! parent's own work. A running child stays inside its slice.

use serde_json::{Map, Value};

use crate::schema::{Budget, SubflowSpec};

/// Each limit the smaller of the two; a limit only one side sets is kept. `None` when
/// neither sets any.
pub fn budget_slice(parent: Option<&Budget>, child: Option<&Budget>) -> Option<Budget> {
    fn least<T: PartialOrd + Clone>(a: Option<&T>, b: Option<&T>) -> Option<T> {
        match (a, b) {
            (Some(a), Some(b)) => Some(if b < a { b.clone() } else { a.clone() }),
            (a, b) => a.or(b).cloned(),
        }
    }
    let slice = Budget {
        usd: least(
            parent.and_then(|b| b.usd.as_ref()),
            child.and_then(|b| b.usd.as_ref()),
        ),
        wall_clock: match (
            parent.and_then(|b| b.wall_clock.as_ref()),
            child.and_then(|b| b.wall_clock.as_ref()),
        ) {
            (Some(a), Some(b)) => Some(if b.as_secs() < a.as_secs() { b } else { a }.clone()),
            (a, b) => a.or(b).cloned(),
        },
        max_agent_tasks: least(
            parent.and_then(|b| b.max_agent_tasks.as_ref()),
            child.and_then(|b| b.max_agent_tasks.as_ref()),
        ),
        max_iterations: least(
            parent.and_then(|b| b.max_iterations.as_ref()),
            child.and_then(|b| b.max_iterations.as_ref()),
        ),
    };
    crate::budget::any_limit(&slice).then_some(slice)
}

/// The child's inputs, rendered by `render` (each value is a template; the child's input
/// types convert the text when its run starts).
pub fn inputs(
    spec: &SubflowSpec,
    mut render: impl FnMut(&str) -> Result<String, String>,
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    if let SubflowSpec::Full { inputs, .. } = spec {
        for (name, template) in inputs {
            let text = render(template).map_err(|error| format!("inputs.{name}: {error}"))?;
            out.insert(name.clone(), Value::String(text));
        }
    }
    Ok(out)
}
