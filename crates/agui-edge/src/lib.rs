//! AG-UI 1.0 edge adapter for third-party UIs (turn-event spec §7).
//!
//! [`Projector`] turns a thread's TurnEvent log, in `seq` order, into AG-UI events. It is the
//! only place outside `protocol::agui` that knows AG-UI.
//!
//! The mapping:
//!
//! - `threadId` is the envelope's `thread_id`; `runId` is its `run_id`. A task already has one
//!   run per interrupt round-trip, so prompt → approval → resume → completion is two AG-UI runs,
//!   and the resume run's `parentRunId` is the interrupted run.
//! - `UserMessage` becomes `TEXT_MESSAGE_START/CONTENT/END` with role `user`. It comes before
//!   its task's `RunStarted`, so it is held and sent right after the next `RUN_STARTED`. Thread
//!   state and checkpoints outside a run are held the same way; `Presence` outside a run is
//!   dropped.
//! - Reasoning is wrapped in `REASONING_START` / `REASONING_END` (same id as the message).
//! - A tool call opens with `TOOL_CALL_START`. Its arguments (TurnEvent replaces them, AG-UI
//!   streams them) are sent once, as the whole JSON, with `TOOL_CALL_END`, and the result
//!   follows as `TOOL_CALL_RESULT`. A call still open when its run pauses on an interrupt is
//!   closed in that run; its result comes in the resume run, which AG-UI allows.
//! - `Interrupt`s are held until `RunFinished{interrupt}`, which becomes
//!   `RUN_FINISHED{outcome:{type:"interrupt"}}`. Subagents and steps still open there are
//!   suspended (`SUBAGENT_FINISHED{suspended}` / `STEP_FINISHED`) and opened again after the
//!   resume `RUN_STARTED`. `InterruptResolved` is dropped: AG-UI resumes with a new run.
//! - `Activity` becomes `ACTIVITY_SNAPSHOT` / `ACTIVITY_DELTA` with an upper-case
//!   `activityType` and camelCase content. A diff sent in chunks is held until its last chunk
//!   and sent as one snapshot. Terminal output appends become a delta that sets `/output`.
//! - Thread state is one AG-UI state object keyed by scope: `StateSnapshot{scope}` is a
//!   `STATE_DELTA` that adds `/<scope>`, and `StateDelta` paths are moved under `/<scope>`.
//!   State values stay as they are (they are app data, not protocol fields).
//! - A child thread's events (`Raw{child}`) are attributed to their subagent with
//!   `subagentRunId`; the child's own runs, prompts, interrupts and state stay in the child.
//! - `Presence` and `Checkpoint` become `CUSTOM` (`sm.presence`, `sm.checkpoint`); other `Raw`
//!   events become `RAW`. `RunError{cancelled}` passes through as `RUN_ERROR` with code
//!   `cancelled`.
//!
//! Every run the projector emits passes `protocol::agui::pairing::Validator`. Output depends
//! only on the envelopes fed: a projector that starts at a task boundary gives the same events
//! as one that saw the whole thread, and [`Projector::prime`] catches up mid-task.

use std::collections::BTreeMap;

use protocol::agui::{self, EventKind, RunOutcome as AguiOutcome, SubagentOutcome, TextRole};
use protocol::turn_event::{
    self as te, ActivityMode, ActivityType, ContentPart, Envelope, Event as T, PatchOp,
    RawEventSource, parse_timestamp,
};
use serde_json::{Map, Value, json};

/// Crate name, used by the skeleton smoke test.
pub const CRATE: &str = env!("CARGO_PKG_NAME");

/// Most out-of-run events held for the next run; older ones are dropped first.
pub const MAX_HELD: usize = 256;

/// Maps one thread's TurnEvents to AG-UI events.
#[derive(Debug, Default, Clone)]
pub struct Projector {
    run: Option<Run>,
    /// Out-of-run events, sent right after the next `RUN_STARTED`.
    held: Vec<agui::Event>,
    /// Per open task: what outlives a paused run.
    tasks: BTreeMap<String, TaskMemory>,
}

type StepKey = (String, Option<u64>);

#[derive(Debug, Clone, Default)]
struct Run {
    run_id: String,
    task_id: Option<String>,
    texts: BTreeMap<String, Option<String>>,
    reasoning: BTreeMap<String, Option<String>>,
    tools: BTreeMap<String, Tool>,
    /// Open steps → (AG-UI step name, subagent).
    steps: BTreeMap<StepKey, (String, Option<String>)>,
    /// Open subagents by subagent run id.
    subagents: BTreeMap<String, Subagent>,
    /// Child thread id → subagent run id.
    children: BTreeMap<String, String>,
    interrupts: Vec<agui::Interrupt>,
    activities: BTreeMap<String, Activity>,
}

#[derive(Debug, Clone, Default)]
struct Tool {
    sub: Option<String>,
    args: Option<Value>,
    result: Option<String>,
}

#[derive(Debug, Clone)]
struct Subagent {
    started: agui::Event,
    child_thread_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Activity {
    /// Diff chunks so far, by index.
    chunks: BTreeMap<u64, Map<String, Value>>,
    /// Terminal output so far.
    output: String,
}

#[derive(Debug, Clone, Default)]
struct TaskMemory {
    /// Tool calls closed early by a pause; their result waits for `ToolCallEnd`.
    closed_tools: BTreeMap<String, Tool>,
    subagents: Vec<(String, Subagent)>,
    steps: Vec<(StepKey, (String, Option<String>))>,
}

/// Where an event belongs: the subagent it came from, and its timestamp.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    sub: Option<&'a str>,
    ts: Option<i64>,
}

fn millis(ts: &str) -> Option<i64> {
    parse_timestamp(ts).and_then(|ms| i64::try_from(ms).ok())
}

impl Projector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an AG-UI run is open.
    pub fn in_run(&self) -> bool {
        self.run.is_some()
    }

    /// Feeds one envelope and returns the AG-UI events it produces, in order.
    pub fn push(&mut self, env: &Envelope) -> Vec<agui::Event> {
        let mut out = Vec::new();
        self.top(env, &mut out);
        out
    }

    /// Feeds envelopes for their effect on state only, to catch up mid-task before a replay.
    pub fn prime<'a>(&mut self, envs: impl IntoIterator<Item = &'a Envelope>) {
        for env in envs {
            let mut sink = Vec::new();
            self.top(env, &mut sink);
        }
    }

    /// Projects a whole log.
    pub fn project<'a>(envs: impl IntoIterator<Item = &'a Envelope>) -> Vec<agui::Event> {
        let mut p = Self::new();
        envs.into_iter().flat_map(|e| p.push(e)).collect()
    }

    fn top(&mut self, env: &Envelope, out: &mut Vec<agui::Event>) {
        let ctx = Ctx {
            sub: None,
            ts: millis(&env.ts),
        };
        match &env.event {
            T::RunStarted(start) => self.run_started(env, start, ctx, out),
            T::RunFinished(fin) => self.run_finished(env, fin, ctx, out),
            T::RunError(err) => self.run_error(env, err, ctx, out),
            T::UserMessage(msg) => {
                let events = user_message(msg, ctx);
                self.emit_or_hold(events, out);
            }
            T::StateSnapshot(s) => {
                let op = json!({"op": "add", "path": format!("/{}", name_of(&s.scope)),
                    "value": Value::Object(s.snapshot.clone())});
                let e = event(EventKind::StateDelta { delta: vec![op] }, ctx);
                self.emit_or_hold(vec![e], out);
            }
            T::StateDelta(d) => {
                let prefix = format!("/{}", name_of(&d.scope));
                let delta = d
                    .patch
                    .iter()
                    .map(|op| patch_value(op, |p| format!("{prefix}{p}")))
                    .collect();
                let e = event(EventKind::StateDelta { delta }, ctx);
                self.emit_or_hold(vec![e], out);
            }
            T::Presence(p) => {
                if self.run.is_some() {
                    out.push(custom("sm.presence", camel(to_value(p)), ctx));
                }
            }
            T::Checkpoint(c) => {
                let e = custom("sm.checkpoint", camel(to_value(c)), ctx);
                self.emit_or_hold(vec![e], out);
            }
            T::InterruptResolved(_) | T::Unknown => {}
            other => self.in_run_event(other, ctx, out),
        }
    }

    fn emit_or_hold(&mut self, events: Vec<agui::Event>, out: &mut Vec<agui::Event>) {
        if self.run.is_some() {
            out.extend(events);
        } else {
            self.held.extend(events);
            if self.held.len() > MAX_HELD {
                let extra = self.held.len() - MAX_HELD;
                self.held.drain(..extra);
            }
        }
    }

    fn run_started(
        &mut self,
        env: &Envelope,
        start: &te::RunStarted,
        ctx: Ctx,
        out: &mut Vec<agui::Event>,
    ) {
        let Some(run_id) = env.run_id.clone() else {
            return;
        };
        if self.run.is_some() {
            // Not a valid log (one open run per thread); keep the open run.
            return;
        }
        out.push(event(
            EventKind::RunStarted {
                thread_id: env.thread_id.clone(),
                run_id: run_id.clone(),
                parent_run_id: start.parent_run_id.clone(),
                input: None,
            },
            ctx,
        ));
        let mut run = Run {
            run_id,
            task_id: env.task_id.clone(),
            ..Run::default()
        };
        // Open again what the pause suspended.
        if let Some(task) = env.task_id.as_ref().and_then(|t| self.tasks.get_mut(t)) {
            for (id, sub) in std::mem::take(&mut task.subagents) {
                let mut again = sub.started.clone();
                again.base.timestamp = ctx.ts;
                out.push(again);
                if let Some(child) = &sub.child_thread_id {
                    run.children.insert(child.clone(), id.clone());
                }
                run.subagents.insert(id, sub);
            }
            for (key, (name, sub)) in std::mem::take(&mut task.steps) {
                let kind = EventKind::StepStarted {
                    step_name: name.clone(),
                };
                out.push(event_in(kind, ctx, sub.as_deref()));
                run.steps.insert(key, (name, sub));
            }
        }
        out.append(&mut self.held);
        self.run = Some(run);
    }

    fn run_finished(
        &mut self,
        env: &Envelope,
        fin: &te::RunFinished,
        ctx: Ctx,
        out: &mut Vec<agui::Event>,
    ) {
        let Some(mut run) = self.take_run(env) else {
            return;
        };
        close_streams(&mut run, ctx, out);
        let task_key = run.task_id.clone().unwrap_or_default();
        let ids = match &fin.outcome {
            te::RunOutcome::Success { stop_reason } => {
                close_rest(&mut run, ctx, out);
                self.tasks.remove(&task_key);
                let result = stop_reason.map(|r| json!({ "stopReason": r }));
                out.push(event(
                    EventKind::RunFinished {
                        thread_id: env.thread_id.clone(),
                        run_id: run.run_id,
                        result,
                        outcome: Some(AguiOutcome::Success),
                    },
                    ctx,
                ));
                return;
            }
            te::RunOutcome::Interrupt { interrupt_ids } => interrupt_ids,
        };
        let mut interrupts: Vec<agui::Interrupt> = ids
            .iter()
            .map(|id| {
                run.interrupts
                    .iter()
                    .find(|i| &i.id == id)
                    .cloned()
                    .unwrap_or_else(|| bare_interrupt(id.clone()))
            })
            .collect();
        if interrupts.is_empty() {
            // AG-UI needs at least one; a valid log always names one.
            interrupts.push(bare_interrupt(format!("{}.interrupt", run.run_id)));
        }
        let names: Vec<String> = interrupts.iter().map(|i| i.id.clone()).collect();
        let memory = self.tasks.entry(task_key).or_default();
        // Suspend what stays open across the pause.
        for (key, (name, sub)) in std::mem::take(&mut run.steps) {
            let kind = EventKind::StepFinished {
                step_name: name.clone(),
            };
            out.push(event_in(kind, ctx, sub.as_deref()));
            memory.steps.push((key, (name, sub)));
        }
        for (id, tool) in std::mem::take(&mut run.tools) {
            close_tool(&id, &tool, false, ctx, out);
            memory.closed_tools.insert(id, tool);
        }
        for (id, sub) in std::mem::take(&mut run.subagents) {
            let kind = EventKind::SubagentFinished {
                result: None,
                outcome: Some(SubagentOutcome::Suspended {
                    interrupt_ids: names.clone(),
                }),
            };
            out.push(event_in(kind, ctx, Some(&id)));
            memory.subagents.push((id, sub));
        }
        out.push(event(
            EventKind::RunFinished {
                thread_id: env.thread_id.clone(),
                run_id: run.run_id,
                result: None,
                outcome: Some(AguiOutcome::Interrupt { interrupts }),
            },
            ctx,
        ));
    }

    fn run_error(
        &mut self,
        env: &Envelope,
        err: &te::RunError,
        ctx: Ctx,
        out: &mut Vec<agui::Event>,
    ) {
        let Some(run) = self.take_run(env) else {
            return;
        };
        if let Some(t) = &run.task_id {
            self.tasks.remove(t);
        }
        let code = err.code.clone().or_else(|| match err.reason {
            te::RunErrorReason::Cancelled => Some("cancelled".into()),
            te::RunErrorReason::Error => None,
        });
        out.push(event(
            EventKind::RunError {
                message: err.message.clone(),
                code,
            },
            ctx,
        ));
    }

    fn take_run(&mut self, env: &Envelope) -> Option<Run> {
        match &self.run {
            Some(run) if env.run_id.as_deref() == Some(run.run_id.as_str()) => self.run.take(),
            _ => None,
        }
    }

    /// Run-scoped events, at the top level or from a child thread (`ctx.sub`). Outside a run
    /// they are dropped (TurnEvent rule 3 keeps them inside one).
    fn in_run_event(&mut self, e: &T, ctx: Ctx, out: &mut Vec<agui::Event>) {
        if let T::Raw(raw) = e {
            return self.raw(raw, ctx, out);
        }
        let Some(run) = self.run.as_mut() else {
            return;
        };
        let memory = self
            .tasks
            .get_mut(run.task_id.as_deref().unwrap_or_default());
        let sub = ctx.sub.map(str::to_owned);
        match e {
            T::TextMessageStart(m) if !run.texts.contains_key(&m.message_id) => {
                run.texts.insert(m.message_id.clone(), sub);
                let kind = EventKind::TextMessageStart {
                    message_id: m.message_id.clone(),
                    role: TextRole::Assistant,
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            T::TextMessageContent(m)
                if run.texts.contains_key(&m.message_id) && !m.delta.is_empty() =>
            {
                let kind = EventKind::TextMessageContent {
                    message_id: m.message_id.clone(),
                    delta: m.delta.clone(),
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            T::TextMessageEnd(m) if run.texts.remove(&m.message_id).is_some() => {
                let kind = EventKind::TextMessageEnd {
                    message_id: m.message_id.clone(),
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            T::ReasoningMessageStart(m) if !run.reasoning.contains_key(&m.message_id) => {
                run.reasoning.insert(m.message_id.clone(), sub);
                let id = m.message_id.clone();
                let start = EventKind::ReasoningStart {
                    message_id: id.clone(),
                };
                out.push(event_in(start, ctx, ctx.sub));
                let kind = EventKind::ReasoningMessageStart {
                    message_id: id,
                    role: agui::ReasoningRole::Reasoning,
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            T::ReasoningMessageContent(m)
                if run.reasoning.contains_key(&m.message_id) && !m.delta.is_empty() =>
            {
                let kind = EventKind::ReasoningMessageContent {
                    message_id: m.message_id.clone(),
                    delta: m.delta.clone(),
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            T::ReasoningMessageEnd(m) if run.reasoning.remove(&m.message_id).is_some() => {
                close_reasoning(&m.message_id, ctx, ctx.sub, out);
            }
            T::ToolCallStart(s) => {
                let closed = memory.is_some_and(|t| t.closed_tools.contains_key(&s.tool_call_id));
                if closed || run.tools.contains_key(&s.tool_call_id) {
                    return;
                }
                let name = s
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .or_else(|| s.kind.as_ref().map(name_of))
                    .unwrap_or_else(|| "tool".into());
                let kind = EventKind::ToolCallStart {
                    tool_call_id: s.tool_call_id.clone(),
                    tool_call_name: name,
                    parent_message_id: s.parent_message_id.clone(),
                };
                out.push(event_in(kind, ctx, ctx.sub));
                let tool = Tool {
                    sub,
                    ..Tool::default()
                };
                run.tools.insert(s.tool_call_id.clone(), tool);
            }
            T::ToolCallArgs(a) => {
                if let Some(tool) = run.tools.get_mut(&a.tool_call_id) {
                    tool.args = Some(a.raw_input.clone());
                }
            }
            T::ToolCallResult(r) => {
                let text = result_text(&r.content, r.raw_output.as_ref());
                if let Some(tool) = run.tools.get_mut(&r.tool_call_id) {
                    tool.result = Some(text);
                } else if let Some(tool) =
                    memory.and_then(|t| t.closed_tools.get_mut(&r.tool_call_id))
                {
                    tool.result = Some(text);
                }
            }
            T::ToolCallEnd(end) => {
                if let Some(tool) = run.tools.remove(&end.tool_call_id) {
                    close_tool(&end.tool_call_id, &tool, true, ctx, out);
                } else if let Some(tool) =
                    memory.and_then(|t| t.closed_tools.remove(&end.tool_call_id))
                {
                    tool_result(&end.tool_call_id, &tool, ctx, out);
                }
            }
            T::Activity(a) => activity(run, a, ctx, out),
            T::Interrupt(i) if ctx.sub.is_none() => run.interrupts.push(interrupt(i)),
            T::SubagentStarted(s) if !run.subagents.contains_key(&s.subagent_run_id) => {
                let kind = EventKind::SubagentStarted {
                    name: s.name.clone(),
                    description: s.description.clone(),
                    parent_subagent_run_id: s.parent_subagent_run_id.clone().or(sub),
                    parent_tool_call_id: s.parent_tool_call_id.clone(),
                    parent_message_id: None,
                };
                let started = event_in(kind, ctx, Some(&s.subagent_run_id));
                out.push(started.clone());
                if let Some(child) = &s.child_thread_id {
                    run.children
                        .insert(child.clone(), s.subagent_run_id.clone());
                }
                let entry = Subagent {
                    started,
                    child_thread_id: s.child_thread_id.clone(),
                };
                run.subagents.insert(s.subagent_run_id.clone(), entry);
            }
            T::SubagentFinished(f) if run.subagents.remove(&f.subagent_run_id).is_some() => {
                let kind = EventKind::SubagentFinished {
                    result: f.result.clone(),
                    outcome: Some(SubagentOutcome::Success),
                };
                out.push(event_in(kind, ctx, Some(&f.subagent_run_id)));
            }
            T::SubagentError(f) if run.subagents.remove(&f.subagent_run_id).is_some() => {
                let kind = EventKind::SubagentError {
                    message: f.message.clone(),
                    code: f.code.clone(),
                };
                out.push(event_in(kind, ctx, Some(&f.subagent_run_id)));
            }
            T::StepStarted(s) => {
                let key = (s.step_id.clone(), s.iteration);
                if run.steps.contains_key(&key) {
                    return;
                }
                let label = |base: &str| match s.iteration {
                    Some(n) => format!("{base} #{n}"),
                    None => base.to_owned(),
                };
                let mut name = label(&s.step_name);
                if run.steps.values().any(|(n, _)| n == &name) {
                    name = label(&s.step_id);
                }
                let kind = EventKind::StepStarted {
                    step_name: name.clone(),
                };
                out.push(event_in(kind, ctx, ctx.sub));
                run.steps.insert(key, (name, sub));
            }
            T::StepFinished(s) => {
                if let Some((name, sub)) = run.steps.remove(&(s.step_id.clone(), s.iteration)) {
                    let kind = EventKind::StepFinished { step_name: name };
                    out.push(event_in(kind, ctx, sub.as_deref()));
                }
            }
            T::Checkpoint(c) => {
                let kind = EventKind::Custom {
                    name: "sm.checkpoint".into(),
                    value: camel(to_value(c)),
                };
                out.push(event_in(kind, ctx, ctx.sub));
            }
            _ => {}
        }
    }

    fn raw(&mut self, raw: &te::Raw, ctx: Ctx, out: &mut Vec<agui::Event>) {
        let Some(run) = self.run.as_ref() else {
            return;
        };
        let source = match raw.source {
            RawEventSource::Child => {
                let sub = raw
                    .child_thread_id
                    .as_ref()
                    .and_then(|c| run.children.get(c))
                    .filter(|s| run.subagents.contains_key(*s))
                    .cloned();
                let inner: Option<Envelope> =
                    serde_json::from_value(Value::Object(raw.event.clone())).ok();
                if let (Some(sub), Some(inner)) = (sub, inner) {
                    return self.child(&sub, &inner, out);
                }
                "child"
            }
            RawEventSource::Acp => "acp",
            RawEventSource::A2a => "a2a",
            RawEventSource::Flow => "flow",
        };
        let kind = EventKind::Raw {
            event: Value::Object(raw.event.clone()),
            source: Some(source.into()),
        };
        out.push(event_in(kind, ctx, ctx.sub));
    }

    /// A child thread's envelope, attributed to `sub`. The child's runs, prompts, interrupts
    /// and state belong to the child thread and are not repeated in the parent's stream.
    fn child(&mut self, sub: &str, inner: &Envelope, out: &mut Vec<agui::Event>) {
        let ctx = Ctx {
            sub: Some(sub),
            ts: millis(&inner.ts),
        };
        match &inner.event {
            T::UserMessage(_)
            | T::RunStarted(_)
            | T::RunFinished(_)
            | T::RunError(_)
            | T::Interrupt(_)
            | T::InterruptResolved(_)
            | T::StateSnapshot(_)
            | T::StateDelta(_)
            | T::Presence(_)
            | T::Unknown => {}
            e => self.in_run_event(e, ctx, out),
        }
    }
}

// ───────────────────────────── helpers ─────────────────────────────

fn event(kind: EventKind, ctx: Ctx) -> agui::Event {
    let mut e = agui::Event::new(kind);
    e.base.timestamp = ctx.ts;
    e
}

fn event_in(kind: EventKind, ctx: Ctx, sub: Option<&str>) -> agui::Event {
    let mut e = event(kind, ctx);
    e.base.subagent_run_id = sub.map(str::to_owned);
    e
}

fn custom(name: &str, value: Value, ctx: Ctx) -> agui::Event {
    let kind = EventKind::Custom {
        name: name.into(),
        value,
    };
    event(kind, ctx)
}

fn to_value<S: serde::Serialize>(s: &S) -> Value {
    serde_json::to_value(s).unwrap_or(Value::Null)
}

fn bare_interrupt(id: String) -> agui::Interrupt {
    agui::Interrupt {
        id,
        reason: "confirmation".into(),
        message: None,
        tool_call_id: None,
        response_schema: None,
        expires_at: None,
        metadata: None,
        subagent_run_id: None,
    }
}

fn user_message(msg: &te::UserMessage, ctx: Ctx) -> Vec<agui::Event> {
    let id = msg.message_id.clone();
    let text = result_text(&msg.parts, None);
    let start = EventKind::TextMessageStart {
        message_id: id.clone(),
        role: TextRole::User,
    };
    let mut events = vec![event(start, ctx)];
    if !text.is_empty() {
        let content = EventKind::TextMessageContent {
            message_id: id.clone(),
            delta: text,
        };
        events.push(event(content, ctx));
    }
    events.push(event(EventKind::TextMessageEnd { message_id: id }, ctx));
    events
}

/// Closes text and reasoning still open when a run ends (a child's, or a log that broke rule
/// 4): AG-UI rejects `RUN_FINISHED` over them.
fn close_streams(run: &mut Run, ctx: Ctx, out: &mut Vec<agui::Event>) {
    for (id, sub) in std::mem::take(&mut run.texts) {
        let kind = EventKind::TextMessageEnd { message_id: id };
        out.push(event_in(kind, ctx, sub.as_deref()));
    }
    for (id, sub) in std::mem::take(&mut run.reasoning) {
        close_reasoning(&id, ctx, sub.as_deref(), out);
    }
}

/// On success: anything still open is closed (TurnEvent rules 5 and 7 say it already is).
fn close_rest(run: &mut Run, ctx: Ctx, out: &mut Vec<agui::Event>) {
    for (id, tool) in std::mem::take(&mut run.tools) {
        close_tool(&id, &tool, true, ctx, out);
    }
    for (_, (name, sub)) in std::mem::take(&mut run.steps) {
        let kind = EventKind::StepFinished { step_name: name };
        out.push(event_in(kind, ctx, sub.as_deref()));
    }
    for (id, _) in std::mem::take(&mut run.subagents) {
        let kind = EventKind::SubagentFinished {
            result: None,
            outcome: Some(SubagentOutcome::Success),
        };
        out.push(event_in(kind, ctx, Some(&id)));
    }
}

fn close_reasoning(id: &str, ctx: Ctx, sub: Option<&str>, out: &mut Vec<agui::Event>) {
    let end = EventKind::ReasoningMessageEnd {
        message_id: id.to_owned(),
    };
    out.push(event_in(end, ctx, sub));
    let kind = EventKind::ReasoningEnd {
        message_id: id.to_owned(),
    };
    out.push(event_in(kind, ctx, sub));
}

/// `TOOL_CALL_ARGS` (the whole JSON, once) and `TOOL_CALL_END`, then the result if `with_result`.
fn close_tool(id: &str, tool: &Tool, with_result: bool, ctx: Ctx, out: &mut Vec<agui::Event>) {
    let sub = tool.sub.as_deref();
    if let Some(args) = &tool.args {
        let kind = EventKind::ToolCallArgs {
            tool_call_id: id.to_owned(),
            delta: args.to_string(),
        };
        out.push(event_in(kind, ctx, sub));
    }
    let end = EventKind::ToolCallEnd {
        tool_call_id: id.to_owned(),
    };
    out.push(event_in(end, ctx, sub));
    if with_result {
        tool_result(id, tool, ctx, out);
    }
}

fn tool_result(id: &str, tool: &Tool, ctx: Ctx, out: &mut Vec<agui::Event>) {
    if let Some(content) = &tool.result {
        let kind = EventKind::ToolCallResult {
            message_id: format!("{id}.result"),
            tool_call_id: id.to_owned(),
            content: content.clone(),
            role: Some(TextRole::Tool),
        };
        out.push(event_in(kind, ctx, tool.sub.as_deref()));
    }
}

/// Text parts joined by newlines, file parts as `name <url>`; with no parts, the raw output.
fn result_text(parts: &[ContentPart], raw_output: Option<&Value>) -> String {
    let lines: Vec<String> = parts
        .iter()
        .map(|p| match p {
            ContentPart::Text { text } => text.clone(),
            ContentPart::File { name, url, .. } => format!("{name} <{url}>"),
        })
        .collect();
    if !lines.is_empty() {
        return lines.join("\n");
    }
    match raw_output {
        Some(Value::String(s)) => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => String::new(),
    }
}

fn interrupt(i: &te::Interrupt) -> agui::Interrupt {
    let reason = match i.kind {
        te::InterruptKind::Approval => "confirmation",
        te::InterruptKind::Form => "sm:form",
        te::InterruptKind::Auth => "sm:auth",
    };
    let mut metadata = Map::new();
    metadata.insert("title".into(), Value::String(i.title.clone()));
    if let Some(options) = &i.options {
        metadata.insert("options".into(), camel(to_value(options)));
    }
    if let Some(url) = &i.url {
        metadata.insert("url".into(), Value::String(url.clone()));
    }
    agui::Interrupt {
        id: i.interrupt_id.clone(),
        reason: reason.into(),
        message: i.message.clone(),
        tool_call_id: i.tool_call_id.clone(),
        response_schema: i.response_schema.clone().map(Value::Object),
        expires_at: Some(i.expires_at.clone()),
        metadata: Some(metadata),
        subagent_run_id: None,
    }
}

fn activity(run: &mut Run, a: &te::Activity, ctx: Ctx, out: &mut Vec<agui::Event>) {
    let message_id = a.activity_id.clone();
    let activity_type = name_of(&a.activity_type).to_ascii_uppercase();
    let state = run.activities.entry(message_id.clone()).or_default();
    let content = a.content.clone().unwrap_or_default();
    let snapshot = |content: Map<String, Value>| {
        let kind = EventKind::ActivitySnapshot {
            message_id: message_id.clone(),
            activity_type: activity_type.clone(),
            content: camel(Value::Object(content)),
            replace: None,
        };
        event_in(kind, ctx, ctx.sub)
    };
    let delta = |patch: Vec<Value>| {
        let kind = EventKind::ActivityDelta {
            message_id: message_id.clone(),
            activity_type: activity_type.clone(),
            patch,
        };
        event_in(kind, ctx, ctx.sub)
    };
    let chunk: Option<te::Chunk> = content
        .get("chunk")
        .filter(|c| !c.is_null())
        .and_then(|c| serde_json::from_value(c.clone()).ok());
    match (a.activity_type, a.mode, chunk) {
        (ActivityType::Diff, ActivityMode::Snapshot | ActivityMode::Append, Some(chunk)) => {
            state.chunks.insert(chunk.index, content);
            if !chunk.last {
                return;
            }
            // The whole diff: the first chunk's fields, every chunk's new text in order.
            let chunks = std::mem::take(&mut state.chunks);
            let mut whole = chunks.values().next().cloned().unwrap_or_default();
            let text: String = chunks
                .values()
                .filter_map(|c| c.get("new_text").and_then(Value::as_str))
                .collect();
            whole.insert("new_text".into(), Value::String(text));
            whole.remove("chunk");
            out.push(snapshot(whole));
        }
        (ActivityType::Terminal, ActivityMode::Append, _) => {
            if let Some(more) = content.get("output").and_then(Value::as_str) {
                state.output.push_str(more);
                let op = json!({"op": "add", "path": "/output", "value": state.output});
                out.push(delta(vec![op]));
            }
        }
        (kind, ActivityMode::Snapshot, _) => {
            if kind == ActivityType::Terminal {
                let output = content.get("output").and_then(Value::as_str);
                state.output = output.unwrap_or_default().to_owned();
            }
            out.push(snapshot(content));
        }
        (_, ActivityMode::Append, _) => {
            let patch = content
                .into_iter()
                .map(|(k, v)| {
                    json!({"op": "add", "path": format!("/{}", to_camel(&k)), "value": camel(v)})
                })
                .collect();
            out.push(delta(patch));
        }
        (_, ActivityMode::Patch, _) => {
            let patch = a
                .patch
                .iter()
                .flatten()
                .map(|op| {
                    let mut v = patch_value(op, camel_path);
                    if let Some(value) = v.get_mut("value") {
                        *value = camel(value.take());
                    }
                    v
                })
                .collect();
            out.push(delta(patch));
        }
    }
}

fn patch_value(op: &PatchOp, path: impl Fn(&str) -> String) -> Value {
    let mut v = Map::new();
    v.insert("op".into(), Value::String(name_of(&op.op)));
    v.insert("path".into(), Value::String(path(&op.path)));
    if let Some(from) = &op.from {
        v.insert("from".into(), Value::String(path(from)));
    }
    if let Some(value) = &op.value {
        v.insert("value".into(), value.clone());
    }
    Value::Object(v)
}

/// The snake_case name serde gives a unit enum variant.
fn name_of<E: serde::Serialize>(e: &E) -> String {
    match to_value(e) {
        Value::String(s) => s,
        _ => String::new(),
    }
}

/// `old_text` → `oldText`.
pub fn to_camel(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' && !out.is_empty() {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Every object key in `value` to camelCase.
pub fn camel(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (to_camel(&k), camel(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(camel).collect()),
        v => v,
    }
}

fn camel_path(path: &str) -> String {
    path.split('/').map(to_camel).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_set() {
        assert_eq!(super::CRATE, "agui-edge");
    }

    #[test]
    fn camel_case() {
        assert_eq!(to_camel("old_text"), "oldText");
        assert_eq!(to_camel("tool_call_id"), "toolCallId");
        assert_eq!(to_camel("_private"), "_private");
        assert_eq!(camel_path("/entries/0/old_text"), "/entries/0/oldText");
        assert_eq!(
            camel(json!({"a_b": [{"c_d": 1}]})),
            json!({"aB": [{"cD": 1}]})
        );
    }
}
