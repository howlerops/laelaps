//! Native tests for delegation (M5-014): a task starts child tasks on other agents, the
//! parent thread shows them as `Subagent*` events, and every child is closed before the
//! parent's task ends. A small fleet of [`ThreadCore`]s over [`MemoryStore`]s plays the
//! Thread Durable Objects; it routes envelopes the way the DO glue does.

use std::collections::HashMap;

use hub::delegation::{
    DelegateRequest, Delegation, DelegationError, Delegator, Limits, LinkStatus, LinkStore,
    MemoryLinks, NewIds, Parent,
};
use hub::threads::{MemoryStore, ThreadCore};
use protocol::tunnel::{Actor, ActorKind, ContentPart};
use protocol::turn_event::{
    Envelope, Event, Interrupt, InterruptKind, InterruptOption, PermissionOptionKind,
    ResolvedOutcome, RunError, RunErrorReason, RunFinished, RunOutcome, RunReason, RunStarted,
    StopReason, TextMessageContent, TextMessageEnd, TextMessageStart, format_timestamp,
};
use serde_json::Value;

/// 2026-10-27T22:00:03Z.
const NOW: u64 = 1_793_138_403_000;

fn actor() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_1".into(),
        name: None,
        device_id: None,
    }
}

fn text(t: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text { text: t.into() }]
}

fn env(thread: &str, task: &str, run: &str, event: impl Into<Event>) -> Envelope {
    Envelope::new(
        thread,
        Some(task.into()),
        Some(run.into()),
        format_timestamp(NOW),
        event,
    )
}

fn run_started(reason: RunReason) -> RunStarted {
    RunStarted {
        reason,
        parent_run_id: None,
        agent_id: None,
        machine_id: None,
    }
}

fn success() -> RunFinished {
    RunFinished {
        outcome: RunOutcome::Success {
            stop_reason: Some(StopReason::EndTurn),
        },
    }
}

/// The Thread DOs plus the delegation glue.
struct Fleet {
    cores: HashMap<String, ThreadCore<MemoryStore>>,
    delegator: Delegator<MemoryLinks>,
    /// Every stored envelope, per thread, in order.
    log: HashMap<String, Vec<Envelope>>,
}

impl Fleet {
    fn new(limits: Limits) -> Self {
        Self {
            cores: HashMap::new(),
            delegator: Delegator::new(MemoryLinks::default(), limits),
            log: HashMap::new(),
        }
    }

    fn core(&mut self, thread: &str) -> &mut ThreadCore<MemoryStore> {
        self.cores
            .entry(thread.to_owned())
            .or_insert_with(|| ThreadCore::open(thread, MemoryStore::new()).expect("open"))
    }

    /// `POST /prompts` on a thread.
    fn prompt(&mut self, thread: &str, task: &str) {
        let core = self.core(thread);
        core.submit_prompt(
            &actor(),
            &format!("idk_{task}"),
            hub::threads::PromptBody {
                task_id: Some(task.into()),
                message_id: None,
                parts: text("go"),
            },
            NOW,
        )
        .expect("prompt");
        self.drain(thread);
    }

    /// A runner (or the hub) appends `envelope` to its thread: the closes the delegator asks
    /// for go in before it, held closes after it, and ended parents cancel their children.
    fn store(&mut self, envelope: Envelope) -> Result<(), String> {
        let effects = self.delegator.parent_event(&envelope, NOW);
        for before in effects.before {
            self.append(before)?;
        }
        self.append(envelope)?;
        for after in effects.after {
            self.append(after)?;
        }
        for child in effects.cancel {
            let reply = self
                .core(&child.child_thread_id)
                .cancel(
                    &actor(),
                    &format!("idk_cancel_{}", child.subagent_run_id),
                    &child.child_task_id,
                    NOW,
                )
                .map_err(|e| e.to_string())?;
            self.drain(&child.child_thread_id);
            // The child's runner answers the `cancel` command.
            if reply.body["status"] == "cancelling" {
                let run = self.open_run(&child.child_thread_id).expect("child run");
                self.store(env(
                    &child.child_thread_id,
                    &child.child_task_id,
                    &run,
                    RunError {
                        reason: RunErrorReason::Cancelled,
                        code: None,
                        message: "cancelled".into(),
                    },
                ))?;
            }
        }
        Ok(())
    }

    fn append(&mut self, envelope: Envelope) -> Result<(), String> {
        let thread = envelope.thread_id.clone();
        let result = self
            .core(&thread)
            .append(envelope, NOW)
            .map(|_| ())
            .map_err(|e| e.to_string());
        self.drain(&thread);
        result
    }

    /// Broadcasts what a thread stored: the delegator nests it in a parent, if any.
    fn drain(&mut self, thread: &str) {
        let stored = self.core(thread).take_appended();
        for envelope in stored {
            self.log
                .entry(thread.to_owned())
                .or_default()
                .push(envelope.clone());
            let effects = self.delegator.child_event(&envelope, NOW);
            for into_parent in effects.parent {
                self.store(into_parent)
                    .expect("parent accepts the child's events");
            }
        }
    }

    /// The run the last `RunStarted` in `thread` opened.
    fn open_run(&self, thread: &str) -> Option<String> {
        self.log
            .get(thread)?
            .iter()
            .rev()
            .find_map(|e| match e.event {
                Event::RunStarted(_) => e.run_id.clone(),
                _ => None,
            })
    }

    /// Asks the delegator for a child, and creates and prompts the child thread.
    fn delegate(
        &mut self,
        parent: (&str, &str, &str),
        agent: &str,
        n: &str,
        wait: bool,
    ) -> Result<Delegation, DelegationError> {
        let delegation = self.delegator.delegate(
            &Parent {
                thread_id: parent.0.into(),
                task_id: parent.1.into(),
                run_id: parent.2.into(),
                tool_call_id: Some(format!("call_{n}")),
            },
            DelegateRequest {
                agent_id: agent.into(),
                name: None,
                description: Some(format!("work {n}")),
                prompt: text("do the thing"),
                wait,
                budget_usd: None,
            },
            NewIds {
                subagent_run_id: format!("sub_{n}"),
                child_thread_id: format!("th_{n}"),
                child_task_id: format!("tk_{n}"),
            },
            NOW,
        )?;
        self.store(delegation.started.clone())
            .expect("SubagentStarted accepted");
        let child = delegation.child_thread_id.clone();
        self.core(&child)
            .init_thread(&delegation.child_info, NOW)
            .expect("init child");
        self.drain(&child);
        self.core(&child)
            .submit_prompt(
                &actor(),
                &format!("idk_{n}"),
                delegation.child_prompt.clone(),
                NOW,
            )
            .expect("child prompt");
        self.drain(&child);
        Ok(delegation)
    }

    /// The child's runner: starts the run and says `answer`.
    fn child_says(&mut self, thread: &str, task: &str, run: &str, answer: &str) {
        self.store(env(thread, task, run, run_started(RunReason::Prompt)))
            .unwrap();
        self.store(env(
            thread,
            task,
            run,
            TextMessageStart {
                message_id: format!("m_{run}"),
                role: Default::default(),
            },
        ))
        .unwrap();
        self.store(env(
            thread,
            task,
            run,
            TextMessageContent {
                message_id: format!("m_{run}"),
                delta: answer.into(),
            },
        ))
        .unwrap();
        self.store(env(
            thread,
            task,
            run,
            TextMessageEnd {
                message_id: format!("m_{run}"),
            },
        ))
        .unwrap();
    }

    fn types(&self, thread: &str) -> Vec<&'static str> {
        self.log
            .get(thread)
            .map(|log| log.iter().map(|e| e.event.type_name()).collect())
            .unwrap_or_default()
    }

    fn events(&self, thread: &str, name: &str) -> Vec<Envelope> {
        self.log
            .get(thread)
            .map(|log| {
                log.iter()
                    .filter(|e| e.event.type_name() == name)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A fleet with the parent task `tk_p` running as `run_p` in `th_p`.
fn fleet() -> Fleet {
    let mut fleet = Fleet::new(Limits::default());
    fleet.prompt("th_p", "tk_p");
    fleet
        .store(env("th_p", "tk_p", "run_p", run_started(RunReason::Prompt)))
        .unwrap();
    fleet
}

const PARENT: (&str, &str, &str) = ("th_p", "tk_p", "run_p");

fn json_of(event: &Event) -> Value {
    serde_json::to_value(event).unwrap()
}

#[test]
fn a_waited_child_runs_nested_and_its_answer_closes_it() {
    let mut fleet = fleet();
    let delegation = fleet.delegate(PARENT, "reviewer", "a", true).unwrap();
    assert_eq!(delegation.link.depth, 1);

    // The child thread records its agent and its parent.
    let info = fleet.core("th_a").thread_info().unwrap().body;
    assert_eq!(info["parent"]["thread_id"], "th_p");
    assert_eq!(info["parent"]["subagent_run_id"], "sub_a");
    assert_eq!(info["parent"]["depth"], 1);

    fleet.child_says("th_a", "tk_a", "run_a", "looks good");
    fleet
        .store(env("th_a", "tk_a", "run_a", success()))
        .unwrap();

    let started = fleet.events("th_p", "SubagentStarted");
    assert_eq!(started.len(), 1);
    let started = json_of(&started[0].event);
    assert_eq!(started["child_thread_id"], "th_a");
    assert_eq!(started["agent_id"], "reviewer");
    assert_eq!(started["parent_tool_call_id"], "call_a");

    // The child's run is nested in the parent's open run as Raw{source: child}.
    let raws = fleet.events("th_p", "Raw");
    assert!(!raws.is_empty());
    for raw in &raws {
        assert_eq!(raw.run_id.as_deref(), Some("run_p"));
        let raw = json_of(&raw.event);
        assert_eq!(raw["source"], "child");
        assert_eq!(raw["child_thread_id"], "th_a");
        assert_eq!(raw["event"]["thread_id"], "th_a");
    }
    let nested: Vec<_> = raws
        .iter()
        .map(|r| {
            json_of(&r.event)["event"]["event"]["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert!(nested.contains(&"RunStarted".to_owned()));
    assert!(nested.contains(&"TextMessageContent".to_owned()));

    let finished = fleet.events("th_p", "SubagentFinished");
    assert_eq!(finished.len(), 1);
    let finished = json_of(&finished[0].event);
    assert_eq!(finished["subagent_run_id"], "sub_a");
    assert_eq!(finished["result"]["text"], "looks good");
    assert_eq!(finished["result"]["child_task_id"], "tk_a");

    // With the child closed, the parent may finish.
    fleet
        .store(env("th_p", "tk_p", "run_p", success()))
        .unwrap();
    let types = fleet.types("th_p");
    assert_eq!(types.last(), Some(&"RunFinished"));
    assert_eq!(
        fleet.delegator.links().get("sub_a").unwrap().status,
        LinkStatus::Closed
    );
}

#[test]
fn the_parent_cannot_finish_over_an_open_subagent_without_the_delegator() {
    let mut fleet = fleet();
    fleet.delegate(PARENT, "reviewer", "a", true).unwrap();
    // Straight to the thread, skipping the delegator: rule 7 refuses it.
    let refused = fleet
        .core("th_p")
        .append(env("th_p", "tk_p", "run_p", success()), NOW);
    assert!(
        refused.is_err(),
        "RunFinished over an open subagent must be refused"
    );
}

#[test]
fn a_parent_that_ends_first_closes_and_cancels_a_waited_child() {
    let mut fleet = fleet();
    fleet.delegate(PARENT, "reviewer", "a", true).unwrap();
    fleet
        .store(env("th_a", "tk_a", "run_a", run_started(RunReason::Prompt)))
        .unwrap();

    fleet
        .store(env("th_p", "tk_p", "run_p", success()))
        .unwrap();

    let types = fleet.types("th_p");
    let error_at = types.iter().position(|t| *t == "SubagentError").unwrap();
    let finished_at = types.iter().rposition(|t| *t == "RunFinished").unwrap();
    assert!(
        error_at < finished_at,
        "the close comes before the parent's end: {types:?}"
    );
    let error = json_of(&fleet.events("th_p", "SubagentError")[0].event);
    assert_eq!(error["code"], "parent_ended");

    // The child was cancelled; its own end does not reach the parent again.
    let child = fleet.types("th_a");
    assert_eq!(child.last(), Some(&"RunError"));
    assert_eq!(fleet.events("th_p", "SubagentError").len(), 1);
}

#[test]
fn cancelling_the_parent_cascades_down_the_tree() {
    let mut fleet = fleet();
    fleet.delegate(PARENT, "planner", "a", false).unwrap();
    fleet
        .store(env("th_a", "tk_a", "run_a", run_started(RunReason::Prompt)))
        .unwrap();
    // The child delegates in turn: a grandchild.
    let grandchild = fleet
        .delegate(("th_a", "tk_a", "run_a"), "coder", "b", true)
        .unwrap();
    assert_eq!(grandchild.link.depth, 2);
    let started = json_of(&fleet.events("th_a", "SubagentStarted")[0].event);
    assert_eq!(started["parent_subagent_run_id"], "sub_a");
    fleet
        .store(env("th_b", "tk_b", "run_b", run_started(RunReason::Prompt)))
        .unwrap();

    // The user cancels the top task; its runner answers with RunError{cancelled}.
    fleet
        .store(env(
            "th_p",
            "tk_p",
            "run_p",
            RunError {
                reason: RunErrorReason::Cancelled,
                code: None,
                message: "cancelled by the user".into(),
            },
        ))
        .unwrap();

    // Even the `wait: false` child is cancelled, and it cancels the grandchild.
    for thread in ["th_p", "th_a", "th_b"] {
        assert_eq!(fleet.types(thread).last(), Some(&"RunError"), "{thread}");
    }
    let in_parent = json_of(&fleet.events("th_p", "SubagentError")[0].event);
    assert_eq!(in_parent["code"], "cancelled");
    let in_child = json_of(&fleet.events("th_a", "SubagentError")[0].event);
    assert_eq!(in_child["subagent_run_id"], "sub_b");
    for id in ["sub_a", "sub_b"] {
        assert_eq!(
            fleet.delegator.links().get(id).unwrap().status,
            LinkStatus::Closed
        );
    }
}

#[test]
fn an_unwaited_child_is_detached_when_the_parent_finishes() {
    let mut fleet = fleet();
    fleet.delegate(PARENT, "docs", "a", false).unwrap();
    fleet
        .store(env("th_p", "tk_p", "run_p", success()))
        .unwrap();

    let finished = json_of(&fleet.events("th_p", "SubagentFinished")[0].event);
    assert_eq!(finished["result"]["detached"], true);
    assert_eq!(finished["result"]["child_thread_id"], "th_a");
    assert_eq!(
        fleet.delegator.links().get("sub_a").unwrap().status,
        LinkStatus::Detached
    );

    // The child carries on in its own thread; nothing more lands in the parent.
    let before = fleet.types("th_p").len();
    fleet.child_says("th_a", "tk_a", "run_a", "done later");
    fleet
        .store(env("th_a", "tk_a", "run_a", success()))
        .unwrap();
    assert_eq!(fleet.types("th_p").len(), before);
    assert_eq!(fleet.types("th_a").last(), Some(&"RunFinished"));
}

#[test]
fn a_child_that_ends_while_the_parent_is_paused_closes_on_resume() {
    let mut fleet = fleet();
    fleet.delegate(PARENT, "reviewer", "a", true).unwrap();
    // The parent pauses on an approval while the child works.
    fleet
        .store(env(
            "th_p",
            "tk_p",
            "run_p",
            Interrupt {
                interrupt_id: "int_1".into(),
                kind: InterruptKind::Approval,
                title: "Allow?".into(),
                message: None,
                expires_at: format_timestamp(NOW + 3_600_000),
                tool_call_id: None,
                options: Some(vec![InterruptOption {
                    option_id: "allow".into(),
                    name: "Allow".into(),
                    kind: PermissionOptionKind::AllowOnce,
                }]),
                response_schema: None,
                url: None,
            },
        ))
        .unwrap();
    fleet
        .store(env(
            "th_p",
            "tk_p",
            "run_p",
            RunFinished {
                outcome: RunOutcome::Interrupt {
                    interrupt_ids: vec!["int_1".into()],
                },
            },
        ))
        .unwrap();

    let paused = fleet.types("th_p").len();
    fleet.child_says("th_a", "tk_a", "run_a", "found two bugs");
    fleet
        .store(env("th_a", "tk_a", "run_a", success()))
        .unwrap();
    // Nothing is nested in a paused parent, and the close waits.
    assert_eq!(fleet.types("th_p").len(), paused);
    assert_eq!(
        fleet.delegator.links().get("sub_a").unwrap().status,
        LinkStatus::Closing
    );

    // The user answers; the resume run gets the held close right after its RunStarted.
    fleet
        .core("th_p")
        .resolve_interrupt(
            "int_1",
            ResolvedOutcome::Selected {
                option_id: "allow".into(),
            },
            actor(),
            NOW,
        )
        .expect("resolve");
    fleet.drain("th_p");
    let mut resume = run_started(RunReason::Resume);
    resume.parent_run_id = Some("run_p".into());
    fleet.store(env("th_p", "tk_p", "run_p2", resume)).unwrap();

    let types = fleet.types("th_p");
    let resumed_at = types.iter().rposition(|t| *t == "RunStarted").unwrap();
    assert_eq!(types[resumed_at + 1], "SubagentFinished", "{types:?}");
    let finished = fleet.events("th_p", "SubagentFinished");
    assert_eq!(finished[0].run_id.as_deref(), Some("run_p2"));
    assert_eq!(
        json_of(&finished[0].event)["result"]["text"],
        "found two bugs"
    );
    fleet
        .store(env("th_p", "tk_p", "run_p2", success()))
        .unwrap();
    assert_eq!(fleet.types("th_p").last(), Some(&"RunFinished"));
}

#[test]
fn depth_and_fanout_are_limited() {
    let mut fleet = Fleet::new(Limits {
        max_depth: 2,
        max_fanout: 2,
    });
    fleet.prompt("th_p", "tk_p");
    fleet
        .store(env("th_p", "tk_p", "run_p", run_started(RunReason::Prompt)))
        .unwrap();

    fleet.delegate(PARENT, "a", "a", false).unwrap();
    fleet.delegate(PARENT, "b", "b", false).unwrap();
    let too_many = fleet.delegate(PARENT, "c", "c", false).unwrap_err();
    assert_eq!(too_many, DelegationError::TooMany { max: 2 });
    assert_eq!(too_many.code(), "limit_exceeded");

    fleet
        .store(env("th_a", "tk_a", "run_a", run_started(RunReason::Prompt)))
        .unwrap();
    fleet
        .delegate(("th_a", "tk_a", "run_a"), "d", "d", false)
        .unwrap();
    fleet
        .store(env("th_d", "tk_d", "run_d", run_started(RunReason::Prompt)))
        .unwrap();
    let too_deep = fleet
        .delegate(("th_d", "tk_d", "run_d"), "e", "e", false)
        .unwrap_err();
    assert_eq!(too_deep, DelegationError::TooDeep { depth: 2, max: 2 });
    // A refused delegation records nothing.
    assert!(fleet.delegator.links().get("sub_e").is_none());
    assert!(fleet.events("th_d", "SubagentStarted").is_empty());
}

#[test]
fn the_default_limits_are_three_deep_and_eight_wide() {
    let limits = Limits::default();
    assert_eq!((limits.max_depth, limits.max_fanout), (3, 8));
    let mut fleet = fleet();
    for n in 0..8 {
        fleet
            .delegate(PARENT, "w", &format!("w{n}"), false)
            .unwrap();
    }
    assert!(matches!(
        fleet.delegate(PARENT, "w", "w8", false),
        Err(DelegationError::TooMany { max: 8 })
    ));
}

#[test]
fn bad_requests_are_refused() {
    let mut delegator = Delegator::new(MemoryLinks::default(), Limits::default());
    let parent = Parent {
        thread_id: "th_p".into(),
        task_id: "tk_p".into(),
        run_id: "run_p".into(),
        tool_call_id: None,
    };
    let request = |prompt: Vec<ContentPart>| DelegateRequest {
        agent_id: "reviewer".into(),
        name: None,
        description: None,
        prompt,
        wait: true,
        budget_usd: None,
    };
    let ids = |sub: &str| NewIds {
        subagent_run_id: sub.into(),
        child_thread_id: "th_x".into(),
        child_task_id: "tk_x".into(),
    };
    assert_eq!(
        delegator.delegate(&parent, request(vec![]), ids("sub_x"), NOW),
        Err(DelegationError::EmptyPrompt)
    );
    assert!(matches!(
        delegator.delegate(&parent, request(text("hi")), ids("not an id!"), NOW),
        Err(DelegationError::BadId {
            field: "subagent_run_id"
        })
    ));
    delegator
        .delegate(&parent, request(text("hi")), ids("sub_x"), NOW)
        .unwrap();
    assert_eq!(
        delegator.delegate(&parent, request(text("hi")), ids("sub_x"), NOW),
        Err(DelegationError::Duplicate("sub_x".into()))
    );
}
