//! Delegation glue for one thread (M5-014b): the [`Delegator`] wired into [`ThreadCore`].
//!
//! A parent thread keeps the links of the subagents its tasks started in its own storage (meta
//! key `subagent_links`), so every write to them happens inside the parent Thread Durable
//! Object's own request, with no await between reading and writing them. A child thread knows
//! its parent from `info.parent` (written when the child is created); that also gives the
//! [`Delegator`] the depth of a task that is itself a child, through a synthetic closed link.
//!
//! - Every envelope this thread stores goes through [`ThreadCore::append_linked`]: a task with
//!   subagents gets their closes before its own end (rule 7) and the closes held while it was
//!   paused right after it resumes; children still running when it ends are queued for
//!   cancellation ([`ThreadCore::take_child_cancels`]).
//! - The child Durable Object forwards the envelopes of its delegated task
//!   ([`ThreadCore::for_parent`]) to `POST /internal/threads/{parent}/child-events`, where
//!   [`ThreadCore::child_events`] nests them and closes the subagent when the child task ends.
//! - `POST /internal/threads/{id}/delegate` ([`ThreadCore::delegate`]) records the link and
//!   appends `SubagentStarted`; the Worker then creates the child thread with
//!   `POST /internal/threads/{child}/create-child` ([`ThreadCore::create_child`]).

use protocol::tunnel::{Actor, ActorKind, ContentPart};
use protocol::turn_event::{Envelope, Event, RunError, RunErrorReason, format_timestamp};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{CreateThreadBody, PromptBody, Reply, ThreadCore, checked_id};
use crate::delegation::{
    CancelChild, DelegateRequest, Delegator, Limits, Link, LinkStatus, LinkStore, MemoryLinks,
    NewIds, Parent,
};
use crate::threads::{ApiError, TaskStatus, ThreadStore};

/// The meta key holding this thread's links to the subagents its tasks started.
const LINKS_KEY: &str = "subagent_links";

/// The meta key holding how `task_id` ended.
pub(super) fn outcome_key(task_id: &str) -> String {
    format!("outcome:{task_id}")
}

/// How a task-ending envelope ended its task: `{status, error?, code?}`.
pub(super) fn outcome_of(envelope: &Envelope) -> Value {
    match &envelope.event {
        Event::RunError(error) => json!({
            "status": match error.reason {
                RunErrorReason::Cancelled => "cancelled",
                RunErrorReason::Error => "failed",
            },
            "error": error.message,
            "code": error.code,
        }),
        _ => json!({ "status": "succeeded" }),
    }
}

/// `POST /internal/threads/{id}/delegate`: a task of this thread starts a subagent.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DelegateBody {
    /// The parent task (the caller's task token names it).
    pub task_id: String,
    /// The harness tool call that asked, if known.
    #[serde(default)]
    pub tool_call_id: Option<String>,
    pub agent_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub prompt: Vec<ContentPart>,
    #[serde(default = "yes")]
    pub wait: bool,
    /// The child's budget in USD, capped by the caller's remaining budget (M5-014c).
    #[serde(default)]
    pub budget_usd: Option<f64>,
}

fn yes() -> bool {
    true
}

/// `POST /internal/threads/{child}/create-child`: the child thread, made in one request.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CreateChildBody {
    pub create: CreateThreadBody,
    /// `info.parent` as [`ThreadCore::delegate`] answered it.
    pub parent: Map<String, Value>,
    /// Who the child's prompt is from (the delegating agent).
    pub actor: Actor,
}

impl<S: ThreadStore> ThreadCore<S> {
    /// This thread's `info.parent`, when it is a child thread.
    fn parent_info(&self) -> Result<Option<Map<String, Value>>, ApiError> {
        Ok(match self.store.get_meta("info")? {
            Some(Value::Object(info)) => match info.get("parent") {
                Some(Value::Object(parent)) => Some(parent.clone()),
                _ => None,
            },
            _ => None,
        })
    }

    pub(super) fn stored_links(&self) -> Result<Vec<Link>, ApiError> {
        match self.store.get_meta(LINKS_KEY)? {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(value) => serde_json::from_value(value)
                .map_err(|error| ApiError::internal(format!("stored subagent links: {error}"))),
        }
    }

    /// A [`Delegator`] over this thread's links, plus the closed link that made this thread a
    /// child (for the depth of its own delegations).
    fn delegator(&self) -> Result<Delegator<MemoryLinks>, ApiError> {
        let mut links = self.stored_links()?;
        if let Some(parent) = self.parent_info()? {
            let text = |key: &str| {
                parent
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            links.push(Link {
                subagent_run_id: text("subagent_run_id"),
                parent_thread_id: text("thread_id"),
                parent_task_id: text("task_id"),
                parent_run_id: None,
                child_thread_id: self.thread_id.clone(),
                child_task_id: text("child_task_id"),
                agent_id: String::new(),
                name: String::new(),
                depth: parent
                    .get("depth")
                    .and_then(Value::as_u64)
                    .and_then(|depth| u32::try_from(depth).ok())
                    .unwrap_or(1),
                wait: true,
                status: LinkStatus::Closed,
                pending_close: None,
                budget_usd: parent.get("budget_usd").and_then(Value::as_f64),
                spent_usd: 0.0,
                text: String::new(),
            });
        }
        Ok(Delegator::new(
            MemoryLinks::from_links(links),
            Limits::default(),
        ))
    }

    fn save_links(&mut self, delegator: &Delegator<MemoryLinks>) -> Result<(), ApiError> {
        let own: Vec<Link> = delegator
            .links()
            .all()
            .into_iter()
            .filter(|link| link.child_thread_id != self.thread_id)
            .collect();
        let value =
            serde_json::to_value(own).map_err(|error| ApiError::internal(error.to_string()))?;
        self.store.put_meta(LINKS_KEY, &value)?;
        Ok(())
    }

    /// An id no other thread makes: `new_id` is unique only within this thread, and a child
    /// thread's id names a Durable Object of its own.
    fn unique_id(&mut self, prefix: &str, now_ms: u64) -> Result<String, ApiError> {
        // FNV-1a of the thread id.
        let hash = self
            .thread_id
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
        Ok(format!("{}_{hash:016x}", self.new_id(prefix, now_ms)?))
    }

    /// The append path with the delegation glue: `before`, the envelope, `after`.
    pub(super) fn append_linked(
        &mut self,
        envelope: Envelope,
        now_ms: u64,
    ) -> Result<Envelope, ApiError> {
        let may_affect = envelope.task_id.is_some()
            && matches!(
                envelope.event,
                Event::RunStarted(_) | Event::RunFinished(_) | Event::RunError(_)
            );
        if !may_affect || self.stored_links()?.is_empty() {
            return self.append_one(envelope, now_ms);
        }
        let mut delegator = self.delegator()?;
        let effects = delegator.parent_event(&envelope, now_ms);
        for close in effects.before {
            self.append_one(close, now_ms)?;
        }
        // The closes are in the log: a retry of a refused envelope must not close them again.
        self.save_links(&delegator)?;
        let stored = self.append_one(envelope, now_ms)?;
        for close in effects.after {
            self.append_one(close, now_ms)?;
        }
        self.save_links(&delegator)?;
        self.child_cancels.extend(effects.cancel);
        Ok(stored)
    }

    /// Children to cancel because their parent task ended, since the last call. The Durable
    /// Object cancels each through `POST /internal/threads/{child}/tasks/{task}/cancel`.
    pub fn take_child_cancels(&mut self) -> Vec<CancelChild> {
        std::mem::take(&mut self.child_cancels)
    }

    /// When this is a child thread: its parent thread and the envelopes of `appended` that
    /// belong to the delegated task, for `POST /internal/threads/{parent}/child-events`.
    pub fn for_parent(
        &self,
        appended: &[Envelope],
    ) -> Result<Option<(String, Vec<Envelope>)>, ApiError> {
        let Some(parent) = self.parent_info()? else {
            return Ok(None);
        };
        let (Some(parent_thread), Some(child_task)) = (
            parent.get("thread_id").and_then(Value::as_str),
            parent.get("child_task_id").and_then(Value::as_str),
        ) else {
            return Ok(None);
        };
        let ours: Vec<Envelope> = appended
            .iter()
            .filter(|e| e.task_id.as_deref() == Some(child_task))
            .cloned()
            .collect();
        Ok((!ours.is_empty()).then(|| (parent_thread.to_owned(), ours)))
    }

    /// `POST /internal/threads/{id}/delegate`: starts a subagent for one of this thread's
    /// running tasks. Records the link and appends `SubagentStarted` in the task's open run;
    /// `201` with the ids and the body the Worker creates the child thread with. `409` when the
    /// task is not running or has no open run (it is paused on a person).
    pub fn delegate(&mut self, body: DelegateBody, now_ms: u64) -> Result<Reply, ApiError> {
        let task_id = checked_id("task_id", body.task_id)?;
        let Some(task) = self.store.get_task(&task_id)? else {
            return Err(ApiError::not_found(format!("no task {task_id}")));
        };
        if task.status != TaskStatus::Running {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("task {task_id} is not running"),
            ));
        }
        let run_id = match self.validator.open_run() {
            Some((open_task, run)) if open_task == task_id => run.to_owned(),
            _ => {
                return Err(ApiError::new(
                    409,
                    "conflict",
                    format!("task {task_id} has no open run; it may be waiting on a person"),
                ));
            }
        };
        let info = self.info()?;
        let ids = NewIds {
            subagent_run_id: self.unique_id("sar", now_ms)?,
            child_thread_id: self.unique_id("th", now_ms)?,
            child_task_id: self.unique_id("tk", now_ms)?,
        };
        let mut delegator = self.delegator()?;
        let delegation = delegator
            .delegate(
                &Parent {
                    thread_id: self.thread_id.clone(),
                    task_id: task_id.clone(),
                    run_id,
                    tool_call_id: body.tool_call_id,
                },
                DelegateRequest {
                    agent_id: body.agent_id,
                    name: body.name,
                    description: body.description,
                    prompt: body.prompt,
                    wait: body.wait,
                    budget_usd: body.budget_usd,
                },
                ids,
                now_ms,
            )
            .map_err(|error| {
                let status = if error.code() == "limit_exceeded" {
                    409
                } else {
                    400
                };
                ApiError::new(status, error.code(), error.to_string())
            })?;
        self.append_one(delegation.started, now_ms)?;
        self.save_links(&delegator)?;
        let link = &delegation.link;
        let prompt: &PromptBody = &delegation.child_prompt;
        Ok(Reply::new(
            201,
            json!({
                "subagent_run_id": link.subagent_run_id,
                "child_thread_id": link.child_thread_id,
                "child_task_id": link.child_task_id,
                "agent_id": link.agent_id,
                "depth": link.depth,
                "wait": link.wait,
                "machine_id": info.get("machine_id"),
                "create": {
                    "machine_id": info.get("machine_id"),
                    "agent": link.agent_id,
                    "workspace": info.get("workspace"),
                    "permission_mode": info.get("permission_mode"),
                    "title": link.name,
                    "prompt": { "task_id": prompt.task_id, "parts": prompt.parts },
                },
                "parent": delegation.child_info.get("parent"),
            }),
        ))
    }

    /// `POST /internal/threads/{id}/create-child`: creates this thread as the child of a
    /// delegation (`create_thread`, then `info.parent`), in one request so its first
    /// envelopes already know where to go.
    pub fn create_child(&mut self, body: CreateChildBody, now_ms: u64) -> Result<Reply, ApiError> {
        let run = body
            .parent
            .get("subagent_run_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::invalid_request("parent.subagent_run_id is required"))?;
        let key = format!("delegate:{run}");
        let mut create = body.create;
        create.parent_thread_id = body
            .parent
            .get("thread_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let reply = self.create_thread(&body.actor, &key, create, now_ms)?;
        let mut info = Map::new();
        info.insert("parent".to_owned(), Value::Object(body.parent));
        self.init_thread(&info, now_ms)?;
        Ok(reply)
    }

    /// `POST /internal/threads/{id}/child-events`: envelopes a child thread stored for a task
    /// this thread delegated to it. `200 {appended, refused}`; an envelope of a child this
    /// thread does not know is ignored.
    pub fn child_events(
        &mut self,
        envelopes: Vec<Envelope>,
        now_ms: u64,
    ) -> Result<Reply, ApiError> {
        let mut delegator = self.delegator()?;
        let mut appended = 0usize;
        let mut refused: Vec<String> = Vec::new();
        for envelope in envelopes {
            let effects = delegator.child_event(&envelope, now_ms);
            if effects.parent_thread_id.as_deref() != Some(self.thread_id.as_str()) {
                continue;
            }
            for event in effects.parent {
                match self.append_one(event, now_ms) {
                    Ok(_) => appended += 1,
                    Err(error) => refused.push(error.message),
                }
            }
        }
        self.save_links(&delegator)?;
        Ok(Reply::new(
            200,
            json!({ "appended": appended, "refused": refused }),
        ))
    }

    /// `POST /internal/threads/{id}/subagents/{subagent_run_id}/fail`: the child thread could
    /// not be created; the subagent ends with `SubagentError` as if its task had failed.
    pub fn fail_subagent(
        &mut self,
        subagent_run_id: &str,
        message: &str,
        now_ms: u64,
    ) -> Result<Reply, ApiError> {
        let Some(link) = self.delegator()?.links().get(subagent_run_id) else {
            return Err(ApiError::not_found(format!(
                "no subagent run {subagent_run_id}"
            )));
        };
        let failed = Envelope::new(
            link.child_thread_id.clone(),
            Some(link.child_task_id.clone()),
            None,
            format_timestamp(now_ms),
            RunError {
                reason: RunErrorReason::Error,
                code: Some("child_not_started".to_owned()),
                message: message.to_owned(),
            },
        );
        self.child_events(vec![failed], now_ms)
    }

    /// `GET /internal/threads/{id}/subagents?task_id=`: the subagents a task started.
    pub fn subagents(&self, task_id: &str) -> Result<Reply, ApiError> {
        let list: Vec<Value> = self
            .stored_links()?
            .into_iter()
            .filter(|link| link.parent_task_id == task_id)
            .map(|link| {
                json!({
                    "subagent_run_id": link.subagent_run_id,
                    "child_thread_id": link.child_thread_id,
                    "child_task_id": link.child_task_id,
                    "agent_id": link.agent_id,
                    "name": link.name,
                    "depth": link.depth,
                    "wait": link.wait,
                    "status": link.status,
                    "text": link.text,
                })
            })
            .collect();
        Ok(Reply::new(200, json!({ "subagents": list })))
    }

    /// `GET /internal/threads/{id}/tasks/{task_id}/state`: where a task stands, as the fleet
    /// tools see it: `pending`, `running`, `paused` (an interrupt is open), `succeeded`,
    /// `failed` or `cancelled`, with the error of a failed or cancelled one.
    pub fn task_state(&self, task_id: &str) -> Result<Reply, ApiError> {
        let Some(task) = self.store.get_task(task_id)? else {
            return Err(ApiError::not_found(format!("no task {task_id}")));
        };
        let answer = match task.status {
            TaskStatus::Pending => json!({ "status": "pending" }),
            TaskStatus::Running if !self.store.open_interrupts(task_id)?.is_empty() => {
                json!({ "status": "paused" })
            }
            TaskStatus::Running => json!({ "status": "running" }),
            TaskStatus::Finished => self
                .store
                .get_meta(&outcome_key(task_id))?
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({ "status": "succeeded" })),
        };
        let mut answer = answer;
        answer["task_id"] = json!(task_id);
        Ok(Reply::new(200, answer))
    }

    /// `POST /internal/threads/{id}/tasks/{task_id}/cancel`: a cancel the hub itself asked for
    /// (the parent task ended, or the parent agent called `cancel_task`).
    pub fn cancel_delegated(&mut self, task_id: &str, now_ms: u64) -> Result<Reply, ApiError> {
        let actor = Actor {
            kind: ActorKind::System,
            id: "delegation".to_owned(),
            name: Some("parent task".to_owned()),
            device_id: None,
        };
        let key = format!("cascade:{task_id}");
        self.cancel(&actor, &key, task_id, now_ms)
    }

    /// `GET /internal/threads/{id}/fleet-context`: what the fleet tools need of the caller's
    /// thread: its machine and its own agent, and for the running task (M5-014c) its id, its
    /// delegation depth, its budget in USD and what it has spent and has left.
    pub fn fleet_context(&self) -> Result<Reply, ApiError> {
        self.ensure_exists()?;
        let info = self.info()?;
        let parent = info.get("parent").and_then(Value::as_object);
        let depth = parent
            .and_then(|p| p.get("depth"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let budget = info.get("budget_usd").and_then(Value::as_f64).or_else(|| {
            parent
                .and_then(|p| p.get("budget_usd"))
                .and_then(Value::as_f64)
        });
        let running = self.running_task_id()?;
        let spent = match &running {
            Some(task_id) => self.task_spend_usd(task_id)?,
            None => 0.0,
        };
        let remaining = budget.map(|budget| round_usd((budget - spent).max(0.0)));
        Ok(Reply::new(
            200,
            json!({
                "machine_id": info.get("machine_id"),
                "agent": info.get("agent"),
                "parent": info.get("parent"),
                "running_task_id": running,
                "depth": depth,
                "budget_usd": budget,
                "spent_usd": round_usd(spent),
                "remaining_usd": remaining,
            }),
        ))
    }

    /// The task that is running now, if any (a thread runs one task at a time).
    fn running_task_id(&self) -> Result<Option<String>, ApiError> {
        if let Some((task, _)) = self.validator.open_run() {
            return Ok(Some(task.to_owned()));
        }
        Ok(self
            .store
            .tasks_with_status(TaskStatus::Running)?
            .into_iter()
            .map(|task| task.task_id)
            .min())
    }

    /// What a task has spent in USD (M5-014c): the thread's `usage.turn_cost` (the open or
    /// last task's share of the session cost, §4.6) plus what its subagents reported. A cost
    /// in another currency counts as nothing; a figure left from the task before counts until
    /// the next usage update replaces it, so the sum errs high, never low.
    pub fn task_spend_usd(&self, task_id: &str) -> Result<f64, ApiError> {
        let states = self.states_at(self.head)?;
        let own = states
            .pointer("/usage/turn_cost")
            .filter(|cost| cost.get("currency").and_then(Value::as_str) == Some("USD"))
            .and_then(|cost| cost.get("amount"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let children: f64 = self
            .stored_links()?
            .iter()
            .filter(|link| link.parent_task_id == task_id)
            .map(|link| link.spent_usd)
            .sum();
        Ok(own + children)
    }

    /// `GET /internal/threads/{id}/spend` (M5C-009b): what the whole thread has spent in USD,
    /// `{usd}`: the session's cumulative `usage.cost` (every task of the thread) plus what its
    /// subagents reported. A flow run's agent attempt has a thread of its own, so this is the
    /// attempt's spend, its correction included. A cost in another currency counts as nothing.
    pub fn spend(&self) -> Result<Reply, ApiError> {
        self.ensure_exists()?;
        Ok(Reply::new(
            200,
            json!({ "usd": round_usd(self.thread_spend_usd()?) }),
        ))
    }

    /// The thread's total spend in USD (see [`Self::spend`]).
    pub fn thread_spend_usd(&self) -> Result<f64, ApiError> {
        let states = self.states_at(self.head)?;
        let own = states
            .pointer("/usage/cost")
            .filter(|cost| cost.get("currency").and_then(Value::as_str) == Some("USD"))
            .and_then(|cost| cost.get("amount"))
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .unwrap_or(0.0);
        let children: f64 = self.stored_links()?.iter().map(|link| link.spent_usd).sum();
        Ok(own + children)
    }

    /// When this is a child thread: what its delegated task has spent, for the parent.
    pub fn spend_for_parent(&self) -> Result<Option<f64>, ApiError> {
        let Some(parent) = self.parent_info()? else {
            return Ok(None);
        };
        let Some(child_task) = parent.get("child_task_id").and_then(Value::as_str) else {
            return Ok(None);
        };
        self.task_spend_usd(child_task)
            .map(|spent| Some(round_usd(spent)))
    }

    /// A child's report of its task's total spend: kept on the link, never lowered.
    pub fn record_child_spend(
        &mut self,
        child_thread_id: &str,
        spent_usd: f64,
    ) -> Result<(), ApiError> {
        if !spent_usd.is_finite() || spent_usd < 0.0 {
            return Err(ApiError::invalid_request(
                "spent_usd must be a number, 0 or more",
            ));
        }
        let mut links = self.stored_links()?;
        let mut changed = false;
        for link in links
            .iter_mut()
            .filter(|link| link.child_thread_id == child_thread_id)
        {
            if spent_usd > link.spent_usd {
                link.spent_usd = spent_usd;
                changed = true;
            }
        }
        if changed {
            let value = serde_json::to_value(links)
                .map_err(|error| ApiError::internal(error.to_string()))?;
            self.store.put_meta(LINKS_KEY, &value)?;
        }
        Ok(())
    }
}

/// USD to a nanodollar, so sums of floats compare cleanly.
fn round_usd(amount: f64) -> f64 {
    (amount * 1e9).round() / 1e9
}
