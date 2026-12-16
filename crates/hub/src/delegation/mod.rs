//! Delegation (M5-014): a task hands work to another fleet agent as a **child task** in a
//! child thread, and the parent thread shows it as `Subagent*` events (turn-event.md §4.7).
//!
//! The fleet MCP server's `delegate` tool, a flow's agent step and a harness's own
//! subagent tool all end here. [`Delegator`] is runtime-agnostic like `ThreadCore`: no IO,
//! no clock (callers pass `now_ms`), links behind a [`LinkStore`]. It returns the
//! envelopes and commands its caller (the Thread Durable Objects) applies:
//!
//! - [`Delegator::delegate`]: checks the depth and fan-out limits, records the
//!   parent/child link, and returns `SubagentStarted` for the parent's open run plus the
//!   child thread's info and first prompt.
//! - [`Delegator::child_event`]: for each envelope the child thread stores, the parent gets
//!   it nested as `Raw{source: child}` while the parent's run is open, and
//!   `SubagentFinished` / `SubagentError` when the child task ends. A close that arrives
//!   while the parent is paused on an interrupt is held until the parent resumes.
//! - [`Delegator::parent_event`]: before the parent's task ends, every open child is
//!   closed (rule 7: `Subagent*` closed before `RunFinished` / `RunError`) and running
//!   children are cancelled, so cancellation cascades down the tree.

use std::collections::BTreeMap;

use protocol::tunnel::ContentPart;
use protocol::turn_event::{
    Envelope, Event, MAX_ENVELOPE_BYTES, Raw, RawEventSource, RunErrorReason, RunOutcome,
    RunReason, SubagentError, SubagentFinished, SubagentStarted, format_timestamp, is_valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::threads::PromptBody;

/// Default limits (PLAN §4.9 "Agent-initiated delegation").
pub const DEFAULT_MAX_DEPTH: u32 = 3;
pub const DEFAULT_MAX_FANOUT: u32 = 8;
/// The most of a child's final answer kept in `SubagentFinished.result.text`.
pub const MAX_RESULT_CHARS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How deep a chain of delegations may go: a top-level task is depth 0, its children 1.
    pub max_depth: u32,
    /// How many children one parent task may start, finished ones included.
    pub max_fanout: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_DEPTH,
            max_fanout: DEFAULT_MAX_FANOUT,
        }
    }
}

/// Where a link stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    /// The child task is running and the parent shows it as open.
    Open,
    /// The child ended while the parent was paused; the close waits for the parent's resume.
    Closing,
    /// Closed in the parent.
    Closed,
    /// `wait: false` and the parent finished first: closed in the parent as detached; the
    /// child carries on in its own thread and is no longer nested.
    Detached,
}

/// One parent/child link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub subagent_run_id: String,
    pub parent_thread_id: String,
    pub parent_task_id: String,
    /// The parent's open run, kept current as the parent pauses and resumes.
    pub parent_run_id: Option<String>,
    pub child_thread_id: String,
    pub child_task_id: String,
    pub agent_id: String,
    pub name: String,
    pub depth: u32,
    /// The parent waits for the child (`await_task`) rather than carrying on.
    pub wait: bool,
    pub status: LinkStatus,
    /// The close to append in the parent once it resumes (`Closing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_close: Option<Event>,
    /// The child's assistant text so far, for the result.
    #[serde(default)]
    pub text: String,
    /// The most the child may spend, in USD (M5-014c); `None` when its parent had no budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<f64>,
    /// What the child (and its own children) has spent so far, in USD, as it last reported.
    #[serde(default)]
    pub spent_usd: f64,
}

/// Where links live: the hub keeps a parent's links in its own Thread Durable Object
/// (`threads::subagents`, loaded into a [`MemoryLinks`] per request); tests use
/// [`MemoryLinks`] directly.
pub trait LinkStore {
    fn put(&mut self, link: Link);
    fn get(&self, subagent_run_id: &str) -> Option<Link>;
    fn by_child(&self, child_thread_id: &str, child_task_id: &str) -> Option<Link>;
    /// Every link whose parent is this task, in the order they were made.
    fn for_parent(&self, parent_thread_id: &str, parent_task_id: &str) -> Vec<Link>;
}

/// An in-memory [`LinkStore`].
#[derive(Debug, Default, Clone)]
pub struct MemoryLinks {
    links: BTreeMap<String, (u64, Link)>,
    next: u64,
}

impl MemoryLinks {
    /// A store holding `links`, in this order.
    pub fn from_links(links: impl IntoIterator<Item = Link>) -> Self {
        let mut store = Self::default();
        for link in links {
            store.put(link);
        }
        store
    }

    /// Every link, in the order they were made.
    pub fn all(&self) -> Vec<Link> {
        let mut out: Vec<&(u64, Link)> = self.links.values().collect();
        out.sort_by_key(|(order, _)| *order);
        out.into_iter().map(|(_, l)| l.clone()).collect()
    }
}

impl LinkStore for MemoryLinks {
    fn put(&mut self, link: Link) {
        let order = match self.links.get(&link.subagent_run_id) {
            Some((order, _)) => *order,
            None => {
                self.next += 1;
                self.next
            }
        };
        self.links
            .insert(link.subagent_run_id.clone(), (order, link));
    }

    fn get(&self, subagent_run_id: &str) -> Option<Link> {
        self.links.get(subagent_run_id).map(|(_, l)| l.clone())
    }

    fn by_child(&self, child_thread_id: &str, child_task_id: &str) -> Option<Link> {
        self.links
            .values()
            .find(|(_, l)| l.child_thread_id == child_thread_id && l.child_task_id == child_task_id)
            .map(|(_, l)| l.clone())
    }

    fn for_parent(&self, parent_thread_id: &str, parent_task_id: &str) -> Vec<Link> {
        let mut out: Vec<(u64, Link)> = self
            .links
            .values()
            .filter(|(_, l)| {
                l.parent_thread_id == parent_thread_id && l.parent_task_id == parent_task_id
            })
            .cloned()
            .collect();
        out.sort_by_key(|(order, _)| *order);
        out.into_iter().map(|(_, l)| l).collect()
    }
}

/// The task asking to delegate, as the hub sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parent {
    pub thread_id: String,
    pub task_id: String,
    /// The parent's open run; `SubagentStarted` goes in it.
    pub run_id: String,
    /// The harness tool call that asked (the fleet MCP `delegate` call), if any.
    pub tool_call_id: Option<String>,
}

/// What to delegate.
#[derive(Debug, Clone, PartialEq)]
pub struct DelegateRequest {
    /// The fleet agent that gets the child task.
    pub agent_id: String,
    /// Shown in the parent's timeline; defaults to the agent id.
    pub name: Option<String>,
    pub description: Option<String>,
    pub prompt: Vec<ContentPart>,
    /// `delegate(…, wait: true)`: the parent waits for the result.
    pub wait: bool,
    /// The child's budget in USD, already capped by what the parent has left (M5-014c).
    pub budget_usd: Option<f64>,
}

/// The ids for a new delegation, made by the caller (it owns id generation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIds {
    pub subagent_run_id: String,
    pub child_thread_id: String,
    pub child_task_id: String,
}

/// What [`Delegator::delegate`] asks the caller to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Delegation {
    /// `SubagentStarted` for the parent thread's open run.
    pub started: Envelope,
    pub child_thread_id: String,
    /// The child thread's info (`ThreadCore::init_thread`): the agent and the parent link.
    pub child_info: Map<String, Value>,
    /// The child task's first prompt (`ThreadCore::submit_prompt`).
    pub child_prompt: PromptBody,
    pub link: Link,
}

/// Why a delegation was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DelegationError {
    #[error("delegation is limited to {max} levels deep; this task is already at depth {depth}")]
    TooDeep { depth: u32, max: u32 },
    #[error("a task may start at most {max} subagents")]
    TooMany { max: u32 },
    #[error("`{field}` is not a valid id")]
    BadId { field: &'static str },
    #[error("the prompt is empty")]
    EmptyPrompt,
    #[error("subagent run {0} already exists")]
    Duplicate(String),
}

impl DelegationError {
    /// The client-api error code.
    pub fn code(&self) -> &'static str {
        match self {
            DelegationError::TooDeep { .. } | DelegationError::TooMany { .. } => "limit_exceeded",
            _ => "invalid_request",
        }
    }
}

/// A child task to cancel because its parent ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelChild {
    pub child_thread_id: String,
    pub child_task_id: String,
    pub subagent_run_id: String,
}

/// What a parent envelope asks for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParentEffects {
    /// Append these in the parent thread before the envelope (closes before the end).
    pub before: Vec<Envelope>,
    /// Append these right after it (closes held while the parent was paused).
    pub after: Vec<Envelope>,
    /// Cancel these child tasks (`ThreadCore::cancel` on each child thread).
    pub cancel: Vec<CancelChild>,
}

/// What a child envelope asks for: envelopes to append in the parent thread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChildEffects {
    pub parent_thread_id: Option<String>,
    pub parent: Vec<Envelope>,
}

/// Delegation logic over a [`LinkStore`].
#[derive(Debug, Clone)]
pub struct Delegator<L: LinkStore> {
    links: L,
    limits: Limits,
}

impl<L: LinkStore> Delegator<L> {
    pub fn new(links: L, limits: Limits) -> Self {
        Self { links, limits }
    }

    pub fn links(&self) -> &L {
        &self.links
    }

    /// The link that made this task a child, if any.
    pub fn parent_of(&self, thread_id: &str, task_id: &str) -> Option<Link> {
        self.links.by_child(thread_id, task_id)
    }

    /// Starts a child task for `parent`. Nothing is recorded when it is refused.
    pub fn delegate(
        &mut self,
        parent: &Parent,
        request: DelegateRequest,
        ids: NewIds,
        now_ms: u64,
    ) -> Result<Delegation, DelegationError> {
        for (field, id) in [
            ("subagent_run_id", &ids.subagent_run_id),
            ("child_thread_id", &ids.child_thread_id),
            ("child_task_id", &ids.child_task_id),
            ("agent_id", &request.agent_id),
        ] {
            if !is_valid_id(id) {
                return Err(DelegationError::BadId { field });
            }
        }
        if request.prompt.is_empty() {
            return Err(DelegationError::EmptyPrompt);
        }
        if self.links.get(&ids.subagent_run_id).is_some() {
            return Err(DelegationError::Duplicate(ids.subagent_run_id));
        }
        let above = self.links.by_child(&parent.thread_id, &parent.task_id);
        let depth = above.as_ref().map_or(0, |l| l.depth) + 1;
        if depth > self.limits.max_depth {
            return Err(DelegationError::TooDeep {
                depth: depth - 1,
                max: self.limits.max_depth,
            });
        }
        let siblings = self
            .links
            .for_parent(&parent.thread_id, &parent.task_id)
            .len();
        if siblings as u32 >= self.limits.max_fanout {
            return Err(DelegationError::TooMany {
                max: self.limits.max_fanout,
            });
        }

        let name = request
            .name
            .clone()
            .unwrap_or_else(|| request.agent_id.clone());
        let link = Link {
            subagent_run_id: ids.subagent_run_id.clone(),
            parent_thread_id: parent.thread_id.clone(),
            parent_task_id: parent.task_id.clone(),
            parent_run_id: Some(parent.run_id.clone()),
            child_thread_id: ids.child_thread_id.clone(),
            child_task_id: ids.child_task_id.clone(),
            agent_id: request.agent_id.clone(),
            name: name.clone(),
            depth,
            wait: request.wait,
            status: LinkStatus::Open,
            pending_close: None,
            text: String::new(),
            budget_usd: request.budget_usd,
            spent_usd: 0.0,
        };
        let started = Envelope::new(
            parent.thread_id.clone(),
            Some(parent.task_id.clone()),
            Some(parent.run_id.clone()),
            format_timestamp(now_ms),
            SubagentStarted {
                subagent_run_id: ids.subagent_run_id.clone(),
                name,
                description: request.description.clone(),
                child_thread_id: Some(ids.child_thread_id.clone()),
                child_task_id: Some(ids.child_task_id.clone()),
                agent_id: Some(request.agent_id.clone()),
                parent_tool_call_id: parent.tool_call_id.clone(),
                parent_subagent_run_id: above.map(|l| l.subagent_run_id),
            },
        );
        let mut child_info = Map::new();
        child_info.insert("agent".into(), json!(request.agent_id));
        child_info.insert(
            "parent".into(),
            json!({
                "thread_id": parent.thread_id,
                "task_id": parent.task_id,
                "subagent_run_id": ids.subagent_run_id,
                "child_task_id": ids.child_task_id,
                "depth": depth,
                "budget_usd": request.budget_usd,
            }),
        );
        let child_prompt = PromptBody {
            task_id: Some(ids.child_task_id.clone()),
            message_id: None,
            parts: request.prompt,
        };
        self.links.put(link.clone());
        Ok(Delegation {
            started,
            child_thread_id: ids.child_thread_id,
            child_info,
            child_prompt,
            link,
        })
    }

    /// An envelope the parent thread is about to store. Call it before appending; append
    /// `before`, then the envelope, then `after`, and cancel each child in `cancel`.
    pub fn parent_event(&mut self, envelope: &Envelope, now_ms: u64) -> ParentEffects {
        let mut out = ParentEffects::default();
        let Some(task_id) = envelope.task_id.as_deref() else {
            return out;
        };
        let links = self.links.for_parent(&envelope.thread_id, task_id);
        if links.is_empty() {
            return out;
        }
        let run_id = envelope.run_id.clone();
        match &envelope.event {
            Event::RunStarted(started) => {
                for mut link in links {
                    if matches!(link.status, LinkStatus::Open | LinkStatus::Closing) {
                        link.parent_run_id = run_id.clone();
                    }
                    if link.status == LinkStatus::Closing
                        && started.reason == RunReason::Resume
                        && let Some(event) = link.pending_close.take()
                    {
                        out.after.push(self.in_parent(&link, event, now_ms));
                        link.status = LinkStatus::Closed;
                    }
                    self.links.put(link);
                }
            }
            Event::RunFinished(finished) => match finished.outcome {
                // A pause may leave subagents open; the resume run closes them.
                RunOutcome::Interrupt { .. } => {
                    for mut link in links {
                        if link.status == LinkStatus::Open {
                            link.parent_run_id = None;
                            self.links.put(link);
                        }
                    }
                }
                RunOutcome::Success { .. } => {
                    self.close_all(links, run_id, false, now_ms, &mut out)
                }
            },
            Event::RunError(error) => self.close_all(
                links,
                run_id,
                error.reason == RunErrorReason::Cancelled,
                now_ms,
                &mut out,
            ),
            _ => {}
        }
        out
    }

    /// Before the parent's task ends: close every child still open in the parent.
    fn close_all(
        &mut self,
        links: Vec<Link>,
        run_id: Option<String>,
        cancelled: bool,
        now_ms: u64,
        out: &mut ParentEffects,
    ) {
        for mut link in links {
            if matches!(link.status, LinkStatus::Closed | LinkStatus::Detached) {
                continue;
            }
            // The closes go in the run that is ending.
            link.parent_run_id = run_id.clone();
            let close = match link.status {
                LinkStatus::Closed | LinkStatus::Detached => continue,
                // The child is done; its close was waiting for a resume that will not come.
                LinkStatus::Closing => link.pending_close.take().expect("closing link has a close"),
                LinkStatus::Open if link.wait || cancelled => {
                    out.cancel.push(CancelChild {
                        child_thread_id: link.child_thread_id.clone(),
                        child_task_id: link.child_task_id.clone(),
                        subagent_run_id: link.subagent_run_id.clone(),
                    });
                    let (message, code) = if cancelled {
                        ("the parent task was cancelled", "cancelled")
                    } else {
                        ("the parent task ended before this subagent", "parent_ended")
                    };
                    Event::from(SubagentError {
                        subagent_run_id: link.subagent_run_id.clone(),
                        message: message.into(),
                        code: Some(code.into()),
                    })
                }
                LinkStatus::Open => {
                    // `wait: false`: the child carries on in its own thread.
                    link.status = LinkStatus::Detached;
                    let event = Event::from(SubagentFinished {
                        subagent_run_id: link.subagent_run_id.clone(),
                        result: Some(json!({
                            "detached": true,
                            "child_thread_id": link.child_thread_id,
                            "child_task_id": link.child_task_id,
                        })),
                    });
                    out.before.push(self.in_parent(&link, event, now_ms));
                    self.links.put(link);
                    continue;
                }
            };
            out.before.push(self.in_parent(&link, close, now_ms));
            link.status = LinkStatus::Closed;
            self.links.put(link);
        }
    }

    /// An envelope the child thread stored (with its `seq`): what to append in the parent.
    pub fn child_event(&mut self, envelope: &Envelope, now_ms: u64) -> ChildEffects {
        let mut out = ChildEffects::default();
        let Some(task_id) = envelope.task_id.as_deref() else {
            return out;
        };
        let Some(mut link) = self.links.by_child(&envelope.thread_id, task_id) else {
            return out;
        };
        if link.status != LinkStatus::Open {
            return out;
        }
        out.parent_thread_id = Some(link.parent_thread_id.clone());
        let parent_open = link.parent_run_id.is_some();

        if parent_open && let Some(raw) = nested(envelope) {
            out.parent.push(self.in_parent(&link, raw, now_ms));
        }
        if let Event::TextMessageContent(content) = &envelope.event
            && link.text.chars().count() < MAX_RESULT_CHARS
        {
            link.text.push_str(&content.delta);
            link.text = link.text.chars().take(MAX_RESULT_CHARS).collect();
        }
        let close = match &envelope.event {
            Event::RunFinished(finished) => match finished.outcome {
                RunOutcome::Success { .. } => Some(Event::from(SubagentFinished {
                    subagent_run_id: link.subagent_run_id.clone(),
                    result: Some(json!({
                        "text": link.text,
                        "child_thread_id": link.child_thread_id,
                        "child_task_id": link.child_task_id,
                    })),
                })),
                RunOutcome::Interrupt { .. } => None,
            },
            Event::RunError(error) => Some(Event::from(SubagentError {
                subagent_run_id: link.subagent_run_id.clone(),
                message: error.message.clone(),
                code: Some(error.code.clone().unwrap_or_else(|| {
                    match error.reason {
                        RunErrorReason::Cancelled => "cancelled",
                        RunErrorReason::Error => "error",
                    }
                    .to_owned()
                })),
            })),
            _ => None,
        };
        if let Some(close) = close {
            if parent_open {
                out.parent.push(self.in_parent(&link, close, now_ms));
                link.status = LinkStatus::Closed;
            } else {
                link.status = LinkStatus::Closing;
                link.pending_close = Some(close);
            }
        }
        self.links.put(link);
        out
    }

    fn in_parent(&self, link: &Link, event: Event, now_ms: u64) -> Envelope {
        Envelope::new(
            link.parent_thread_id.clone(),
            Some(link.parent_task_id.clone()),
            link.parent_run_id.clone(),
            format_timestamp(now_ms),
            event,
        )
    }
}

/// A child envelope as `Raw{source: child}` for the parent, unless it is thread-scoped
/// (presence and session state are the child thread's business) or too big to nest.
fn nested(envelope: &Envelope) -> Option<Event> {
    if envelope.task_id.is_none()
        || matches!(
            envelope.event,
            Event::Presence(_) | Event::StateSnapshot(_) | Event::StateDelta(_)
        )
    {
        return None;
    }
    let Value::Object(event) = serde_json::to_value(envelope).ok()? else {
        return None;
    };
    // Room for the parent's own envelope around it.
    if serde_json::to_vec(&event).ok()?.len() > MAX_ENVELOPE_BYTES / 2 {
        return None;
    }
    Some(Event::from(Raw {
        source: RawEventSource::Child,
        child_thread_id: Some(envelope.thread_id.clone()),
        event,
    }))
}
