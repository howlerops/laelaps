//! `parallel` and `map` steps (M5C-004): fan out, join, and cancel the losers.
//!
//! A **parallel** step runs its branches at the same time; each branch is a sequence with a
//! row of its own under the branch id. A **map** step evaluates `over` once when it starts
//! (the items are kept in its row, so a restart sees the same list) and runs its body once
//! per item, item `i` as iteration `i + 1` with `<as>` and `index` in scope. An object's
//! items are its `{key, value}` pairs in key order.
//!
//! **Join.** `all` (the default) needs every member to succeed, `any` one, `quorum(n)` n.
//! The step succeeds as soon as that many have, and the members still running are the
//! losers: their running rows are cancelled (leaves through [`super::Effects::cancel`]) and
//! members that never started are reported as skipped. It fails as soon as too many have
//! failed for the join to be met, and cancels the rest the same way.
//!
//! **Concurrency.** At most `concurrency` members run at once (no limit when unset); the
//! next one starts, in order, when one finishes. A paused run lets running members finish
//! but starts no new ones.
//!
//! **Output.** `status` and `results`: for a parallel step a map from branch id, for a map
//! a list in item order, each `{status, steps: {<id>: <output>}}` with the member's own step
//! outputs. A parallel branch's step outputs are also readable as `steps.<id>` after the
//! parallel step; a map body's only through `results`.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::eval::Scope;
use super::{Ctx, Pass, StepRow, StepStatus, Walk, descendant_ids, leaf_id};
use crate::schema::{Join, ParallelBranch, Step};

/// The items a map step runs over.
pub(super) fn map_items(step: &Step, scope: &Scope) -> Result<Vec<Value>, String> {
    let Some(spec) = &step.map else {
        return Ok(Vec::new());
    };
    match scope.eval(&spec.over).map_err(|e| format!("over: {e}"))? {
        Value::Array(items) => Ok(items),
        Value::Object(map) => Ok(map
            .into_iter()
            .map(|(key, value)| json!({"key": key, "value": value}))
            .collect()),
        other => Err(format!("over: expected a list, got {other}")),
    }
}

/// How many members must succeed.
fn needed(join: Option<Join>, total: usize) -> Result<usize, String> {
    match join.unwrap_or(Join::All) {
        Join::All => Ok(total),
        Join::Any => Ok(total.min(1)),
        Join::Quorum(n) => {
            let n = n as usize;
            if n > total {
                Err(format!(
                    "quorum({n}) needs at least {n} members, got {total}"
                ))
            } else {
                Ok(n)
            }
        }
    }
}

fn join_name(join: Option<Join>) -> String {
    match join.unwrap_or(Join::All) {
        Join::All => "all".into(),
        Join::Any => "any".into(),
        Join::Quorum(n) => format!("quorum({n})"),
    }
}

/// The members of a parallel or map step.
enum Fan<'s> {
    Parallel(&'s [ParallelBranch]),
    Map {
        body: &'s [Step],
        items: Vec<Value>,
        name: &'s str,
    },
}

impl Fan<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Parallel(branches) => branches.len(),
            Self::Map { items, .. } => items.len(),
        }
    }
}

impl Pass<'_> {
    /// One pass over a running parallel or map step: settle the started members, start the
    /// next ones up to the limit, and end the step when its join is met or cannot be.
    pub(super) fn walk_fan(&mut self, step: &Step, row: StepRow, ctx: &Ctx, paused: bool) -> Walk {
        let (fan, join, concurrency) = if let Some(p) = &step.parallel {
            (Fan::Parallel(&p.branches), p.join, p.concurrency)
        } else if let Some(m) = &step.map {
            let items = row
                .output
                .as_ref()
                .and_then(|o| o.get("items"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let fan = Fan::Map {
                body: step.steps.as_deref().unwrap_or_default(),
                items,
                name: &m.r#as,
            };
            (fan, m.join, m.concurrency)
        } else {
            return Walk::Failed(format!("step {} has no members", step.id));
        };
        let total = fan.len();
        let needed = match needed(join, total) {
            Ok(needed) => needed,
            Err(error) => return self.end_fan(step, row, ctx, &fan, Err(error)),
        };
        let limit = concurrency.map_or(usize::MAX, |c| c.max(1) as usize);

        let mut states: Vec<Option<StepStatus>> = vec![None; total];
        for (i, state) in states.iter_mut().enumerate() {
            if self.started(&fan, i, ctx) {
                *state = Some(self.run_member(&fan, i, ctx, paused));
            }
        }
        loop {
            let succeeded = states
                .iter()
                .filter(|s| **s == Some(StepStatus::Succeeded))
                .count();
            let failed = states
                .iter()
                .filter(|s| matches!(s, Some(StepStatus::Failed | StepStatus::Cancelled)))
                .count();
            if succeeded >= needed {
                return self.end_fan(step, row, ctx, &fan, Ok(()));
            }
            if failed > total - needed {
                let error = format!(
                    "{failed} of {total} failed, so join {} cannot be met",
                    join_name(join)
                );
                return self.end_fan(step, row, ctx, &fan, Err(error));
            }
            let running = states
                .iter()
                .filter(|s| **s == Some(StepStatus::Running))
                .count();
            if paused || running >= limit {
                return Walk::Blocked;
            }
            let Some(next) = states.iter().position(Option::is_none) else {
                return Walk::Blocked;
            };
            states[next] = Some(self.run_member(&fan, next, ctx, paused));
        }
    }

    /// The context member `i`'s steps run in.
    fn member_ctx(fan: &Fan, i: usize, ctx: &Ctx) -> Ctx {
        match fan {
            Fan::Parallel(_) => ctx.clone(),
            Fan::Map { items, name, .. } => {
                let mut locals = ctx.locals.clone();
                locals.insert((*name).to_owned(), items[i].clone());
                locals.insert("index".into(), Value::from(i));
                Ctx {
                    iteration: i as u32 + 1,
                    locals,
                    item: true,
                }
            }
        }
    }

    fn started(&self, fan: &Fan, i: usize, ctx: &Ctx) -> bool {
        match fan {
            Fan::Parallel(branches) => self
                .rows
                .contains_key(&(branches[i].id.clone(), ctx.iteration)),
            Fan::Map { body, .. } => body
                .first()
                .is_none_or(|first| self.rows.contains_key(&(first.id.clone(), i as u32 + 1))),
        }
    }

    /// Walks member `i` (starting it if it has not started): running, succeeded or failed.
    fn run_member(&mut self, fan: &Fan, i: usize, ctx: &Ctx, paused: bool) -> StepStatus {
        let inner = Self::member_ctx(fan, i, ctx);
        match fan {
            Fan::Map { body, .. } => match self.walk(body, &inner, paused) {
                Walk::Done => StepStatus::Succeeded,
                Walk::Blocked => StepStatus::Running,
                Walk::Failed(_) => StepStatus::Failed,
            },
            Fan::Parallel(branches) => {
                let branch = &branches[i];
                let key = (branch.id.clone(), ctx.iteration);
                let row = match self.rows.get(&key) {
                    Some(row) if row.status.is_final() => return row.status,
                    Some(row) => row.clone(),
                    None => {
                        let row = self.new_row(
                            &branch.id,
                            ctx.iteration,
                            StepStatus::Running,
                            Some(json!({"status": "running"})),
                        );
                        self.put(row.clone());
                        row
                    }
                };
                match self.walk(&branch.steps, &inner, paused) {
                    Walk::Done => {
                        self.finish_row(row, StepStatus::Succeeded, json!({"status": "succeeded"}));
                        StepStatus::Succeeded
                    }
                    Walk::Blocked => StepStatus::Running,
                    Walk::Failed(error) => {
                        let mut row = row;
                        row.error = Some(error);
                        self.finish_row(row, StepStatus::Failed, json!({"status": "failed"}));
                        StepStatus::Failed
                    }
                }
            }
        }
    }

    /// The member's direct steps and their outputs.
    fn member_steps(&self, fan: &Fan, i: usize, ctx: &Ctx) -> Map<String, Value> {
        let inner = Self::member_ctx(fan, i, ctx);
        let steps = match fan {
            Fan::Parallel(branches) => branches[i].steps.as_slice(),
            Fan::Map { body, .. } => body,
        };
        steps
            .iter()
            .filter_map(|s| {
                let row = self.rows.get(&(s.id.clone(), inner.iteration))?;
                Some((s.id.clone(), row.output.clone()?))
            })
            .collect()
    }

    /// Cancels member `i`'s open rows; true if it had any (it was running).
    fn cancel_member(&mut self, fan: &Fan, i: usize, ctx: &Ctx) -> bool {
        let mut ids = HashSet::new();
        // A map inside a parallel branch runs its body at other iterations; a map's own
        // items (and anything inside one) are all at the item's iteration.
        let iteration = match fan {
            Fan::Parallel(branches) => {
                ids.insert(branches[i].id.clone());
                descendant_ids(&branches[i].steps, &mut ids);
                (ctx.iteration > 0).then_some(ctx.iteration)
            }
            Fan::Map { body, .. } => {
                descendant_ids(body, &mut ids);
                Some(i as u32 + 1)
            }
        };
        let open: Vec<StepRow> = self
            .rows
            .values()
            .filter(|r| {
                !r.status.is_final()
                    && ids.contains(&r.step_id)
                    && iteration.is_none_or(|it| r.iteration == it)
            })
            .cloned()
            .collect();
        let any = !open.is_empty();
        for mut row in open {
            if row.status == StepStatus::Running && leaf_id(&self.run.flow.steps, &row.step_id) {
                self.cancel.push(row.step_ref());
            }
            row.status = StepStatus::Cancelled;
            row.due_ms = None;
            row.finished_ms = Some(self.now);
            match &mut row.output {
                Some(Value::Object(output)) => {
                    output.insert("status".into(), "cancelled".into());
                }
                _ => row.output = Some(json!({"status": "cancelled"})),
            }
            self.put(row);
        }
        any
    }

    /// Ends the step: cancels the members still running, records `results`, and answers.
    fn end_fan(
        &mut self,
        step: &Step,
        row: StepRow,
        ctx: &Ctx,
        fan: &Fan,
        outcome: Result<(), String>,
    ) -> Walk {
        let mut results = Vec::with_capacity(fan.len());
        for i in 0..fan.len() {
            let started = self.started(fan, i, ctx);
            let status = if !started {
                "skipped".to_owned()
            } else if self.cancel_member(fan, i, ctx) {
                "cancelled".to_owned()
            } else {
                self.member_status(fan, i, ctx)
            };
            let steps = self.member_steps(fan, i, ctx);
            results.push(json!({"status": status, "steps": steps}));
        }
        let results = match fan {
            Fan::Parallel(branches) => {
                Value::Object(branches.iter().map(|b| b.id.clone()).zip(results).collect())
            }
            Fan::Map { .. } => Value::Array(results),
        };
        match outcome {
            Ok(()) => {
                self.finish_row(
                    row,
                    StepStatus::Succeeded,
                    json!({"status": "succeeded", "results": results}),
                );
                Walk::Done
            }
            Err(error) => {
                let mut row = row;
                row.error = Some(error.clone());
                self.finish_row(
                    row,
                    StepStatus::Failed,
                    json!({"status": "failed", "results": results}),
                );
                Walk::Failed(format!("step {}: {error}", step.id))
            }
        }
    }

    /// A finished member's status, as `results` reports it.
    fn member_status(&self, fan: &Fan, i: usize, ctx: &Ctx) -> String {
        match fan {
            Fan::Parallel(branches) => self
                .rows
                .get(&(branches[i].id.clone(), ctx.iteration))
                .map_or("skipped", |r| r.status.as_str())
                .to_owned(),
            Fan::Map { body, .. } => {
                let it = i as u32 + 1;
                let failed = body.iter().any(|s| {
                    self.rows.get(&(s.id.clone(), it)).is_some_and(|r| {
                        matches!(r.status, StepStatus::Failed | StepStatus::Cancelled)
                    })
                });
                if failed { "failed" } else { "succeeded" }.to_owned()
            }
        }
    }
}
