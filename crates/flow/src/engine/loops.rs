//! `loop` steps (M5C-005): repeat a body until a condition, a ceiling, or no progress.
//!
//! Iteration `i` (0, 1, ...) runs the body as rows at iteration `i + 1`, with `iteration`
//! set to `i`. Before each iteration `while` (if set) must be true; after each, `until`
//! (if set) ends the loop when true. Either way the loop ends after `max_iterations`.
//!
//! **No progress.** With `no_progress.same_diff_twice`, the loop ends when an iteration's
//! `diff` is the same as the one before; with `same_failing_tests`, when its set of
//! `failing_tests` is. Those are fields a body step's output may carry (a `run` or agent
//! step reporting the workspace diff, or the tests that failed); an iteration where no step
//! reported one never counts as no progress.
//!
//! **Output.** `status`, `iterations` (how many ran) and `stop_reason`: `condition`,
//! `max_iterations`, `no_progress` or `failed`. The loop succeeds on the first three, so a
//! later step can read why it stopped; it fails when an iteration fails. After the loop,
//! `steps.<id>` is a body step's last iteration and `steps.<id>[i]` its iteration `i`; inside
//! the loop the same holds up to the current iteration.

use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

use super::{Ctx, Pass, StepRow, StepStatus, Walk, descendant_ids};
use crate::budget::Next;
use crate::schema::{LoopSpec, Step};

impl Pass<'_> {
    pub(super) fn walk_loop(&mut self, step: &Step, row: StepRow, ctx: &Ctx, paused: bool) -> Walk {
        let Some(spec) = &step.r#loop else {
            return Walk::Failed(format!("step {} has no loop", step.id));
        };
        let body = step.steps.as_deref().unwrap_or_default();
        let mut row = row;
        let mut started = row
            .output
            .as_ref()
            .and_then(|o| o.get("iterations"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        loop {
            if started > 0 {
                let inner = iteration_ctx(ctx, started, started - 1);
                match self.walk(body, &inner, paused) {
                    Walk::Blocked => return Walk::Blocked,
                    Walk::Failed(error) => {
                        let error = format!("iteration {}: {error}", started - 1);
                        return self.end_loop(step, row, started, "failed", Some(error));
                    }
                    Walk::Done => {}
                }
                if let Some(until) = &spec.until {
                    match self.scope(&inner).condition(until) {
                        Err(error) => {
                            let error = format!("until: {error}");
                            return self.end_loop(step, row, started, "failed", Some(error));
                        }
                        Ok(true) => return self.end_loop(step, row, started, "condition", None),
                        Ok(false) => {}
                    }
                }
                if self.no_progress(spec, body, started) {
                    return self.end_loop(step, row, started, "no_progress", None);
                }
                if started >= spec.max_iterations {
                    return self.end_loop(step, row, started, "max_iterations", None);
                }
            }
            if paused {
                return Walk::Blocked;
            }
            if let Some(cond) = &spec.r#while {
                // What the iterations so far left, with `iteration` the one about to run.
                let before = iteration_ctx(ctx, started, started);
                match self.scope(&before).condition(cond) {
                    Err(error) => {
                        let error = format!("while: {error}");
                        return self.end_loop(step, row, started, "failed", Some(error));
                    }
                    Ok(false) => return self.end_loop(step, row, started, "condition", None),
                    Ok(true) => {}
                }
            }
            if let Some(reason) = self.over_budget(Next::Iteration) {
                return Walk::Failed(reason);
            }
            started += 1;
            row.output = Some(json!({"status": "running", "iterations": started}));
            self.put(row.clone());
        }
    }

    /// Whether iteration `n` (1-based rows) repeated iteration `n - 1`'s diff or failing tests.
    fn no_progress(&self, spec: &LoopSpec, body: &[Step], n: u32) -> bool {
        let Some(check) = &spec.no_progress else {
            return false;
        };
        if n < 2 {
            return false;
        }
        let mut ids = HashSet::new();
        descendant_ids(body, &mut ids);
        let reported = |iteration: u32, field: &str| -> Vec<Value> {
            self.rows
                .values()
                .filter(|r| r.iteration == iteration && ids.contains(&r.step_id))
                .filter_map(|r| r.output.as_ref()?.get(field).cloned())
                .filter(|v| !v.is_null())
                .collect()
        };
        if check.same_diff_twice {
            let (last, now) = (reported(n - 1, "diff"), reported(n, "diff"));
            if !now.is_empty() && now == last {
                return true;
            }
        }
        if check.same_failing_tests {
            let set = |values: Vec<Value>| -> BTreeSet<String> {
                values
                    .iter()
                    .flat_map(|v| v.as_array().cloned().unwrap_or_default())
                    .map(|t| t.as_str().map_or_else(|| t.to_string(), str::to_owned))
                    .collect()
            };
            let last = set(reported(n - 1, "failing_tests"));
            let now = set(reported(n, "failing_tests"));
            if !now.is_empty() && now == last {
                return true;
            }
        }
        false
    }

    fn end_loop(
        &mut self,
        step: &Step,
        row: StepRow,
        iterations: u32,
        reason: &str,
        error: Option<String>,
    ) -> Walk {
        let status = if error.is_some() {
            StepStatus::Failed
        } else {
            StepStatus::Succeeded
        };
        let mut row = row;
        row.error = error.clone();
        self.finish_row(
            row,
            status,
            json!({"status": status.as_str(), "iterations": iterations, "stop_reason": reason}),
        );
        match error {
            Some(error) => Walk::Failed(format!("step {}: {error}", step.id)),
            None => Walk::Done,
        }
    }
}

/// A loop's scope over its rows up to iteration `rows` (iteration `i` is rows at `i + 1`),
/// with `iteration` set to `index`.
fn iteration_ctx(ctx: &Ctx, rows: u32, index: u32) -> Ctx {
    let mut locals = ctx.locals.clone();
    locals.insert("iteration".into(), Value::from(index));
    Ctx {
        iteration: rows,
        locals,
        item: false,
    }
}
