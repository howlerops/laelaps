//! Golden tests for the TurnEvent → AG-UI projection (M2-007, turn-event spec §7).
//!
//! `UPDATE_GOLDEN=1 cargo test -p agui-edge --test golden` rewrites the expected files.

use std::path::{Path, PathBuf};

use agui_edge::Projector;
use protocol::agui::{self, EventKind, RunOutcome, pairing::Validator};
use protocol::turn_event::{Envelope, Event as T, RunOutcome as TeOutcome};
use serde_json::{Value, json};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

/// Splits a projection into runs; nothing may sit outside one.
fn runs(events: &[agui::Event]) -> Vec<Vec<agui::Event>> {
    let mut out: Vec<Vec<agui::Event>> = Vec::new();
    for e in events {
        match e.kind {
            EventKind::RunStarted { .. } => out.push(vec![e.clone()]),
            _ => out
                .last_mut()
                .unwrap_or_else(|| panic!("{} outside a run", e.type_name()))
                .push(e.clone()),
        }
    }
    out
}

fn check_pairing(name: &str, events: &[agui::Event]) {
    for (i, run) in runs(events).iter().enumerate() {
        if let Err(err) = Validator::check_all(run) {
            let dump: Vec<String> = run.iter().map(|e| e.type_name()).collect();
            panic!("{name}: run {i} breaks AG-UI pairing: {err}\n{dump:?}");
        }
    }
}

/// Output per envelope from one projector over the whole log.
fn per_envelope(envs: &[Envelope]) -> Vec<Vec<agui::Event>> {
    let mut p = Projector::new();
    envs.iter().map(|e| p.push(e)).collect()
}

fn ends_task(e: &Envelope) -> bool {
    matches!(
        &e.event,
        T::RunError(_)
            | T::RunFinished(protocol::turn_event::RunFinished {
                outcome: TeOutcome::Success { .. }
            })
    )
}

/// Replay from every task boundary with no history, and from every run boundary primed with
/// what came before, gives what the whole-log projection gave from there on.
fn check_replay(name: &str, envs: &[Envelope]) {
    let parts = per_envelope(envs);
    let tail = |k: usize| -> Vec<agui::Event> { parts[k..].iter().flatten().cloned().collect() };
    for k in 0..=envs.len() {
        let task_boundary = k == 0 || ends_task(&envs[k - 1]);
        if task_boundary {
            let fresh = Projector::project(&envs[k..]);
            assert_eq!(fresh, tail(k), "{name}: replay from task boundary {k}");
        }
        if k < envs.len() && matches!(envs[k].event, T::RunStarted(_)) {
            let mut p = Projector::new();
            p.prime(&envs[..k]);
            let replay: Vec<agui::Event> = envs[k..].iter().flat_map(|e| p.push(e)).collect();
            assert_eq!(
                replay,
                tail(k),
                "{name}: primed replay from run boundary {k}"
            );
        }
    }
}

/// threadId and runId come straight from the envelopes.
fn check_ids(name: &str, envs: &[Envelope], events: &[agui::Event]) {
    let run_ids: Vec<&str> = envs
        .iter()
        .filter(|e| matches!(e.event, T::RunStarted(_)))
        .filter_map(|e| e.run_id.as_deref())
        .collect();
    let mut seen = Vec::new();
    for e in events {
        if let EventKind::RunStarted {
            thread_id, run_id, ..
        }
        | EventKind::RunFinished {
            thread_id, run_id, ..
        } = &e.kind
        {
            assert_eq!(thread_id, &envs[0].thread_id, "{name}");
            if matches!(e.kind, EventKind::RunStarted { .. }) {
                seen.push(run_id.clone());
            }
        }
    }
    assert_eq!(seen, run_ids, "{name}: one AG-UI run per TurnEvent run");
}

fn golden(name: &str, events: &[agui::Event]) {
    let path = root().join("tests/golden").join(format!("{name}.jsonl"));
    let lines: Vec<String> = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{}: missing; run with UPDATE_GOLDEN=1", path.display()));
    let want: Vec<Value> = want
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let got: Vec<Value> = events
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(got.len(), want.len(), "{name}: event count");
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, w, "{name}: event {i}");
    }
    // And every line reads back as an AG-UI event.
    for w in want {
        let _: agui::Event = serde_json::from_value(w).unwrap();
    }
}

#[test]
fn every_acp_turn_golden_projects_to_valid_agui() {
    let dir = root().join("../protocol/tests/golden/acp_turn");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    cases.sort();
    assert!(cases.len() >= 30, "found {} cases", cases.len());
    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(case.join("expected.json")).unwrap();
        let envs: Vec<Envelope> = serde_json::from_str(&text).unwrap();
        let events = Projector::project(&envs);
        check_pairing(&name, &events);
        check_ids(&name, &envs, &events);
        check_replay(&name, &envs);
    }
}

// ───────────────────────────── a hand-built thread ─────────────────────────────

struct Log {
    envs: Vec<Envelope>,
    thread: String,
}

impl Log {
    fn new(thread: &str) -> Self {
        Self {
            envs: Vec::new(),
            thread: thread.into(),
        }
    }

    fn at(&mut self, task: Option<&str>, run: Option<&str>, event: Value) -> &mut Self {
        let seq = self.envs.len() as u64 + 1;
        let env = json!({
            "v": 1, "seq": seq, "thread_id": self.thread, "task_id": task, "run_id": run,
            "ts": format!("2026-12-16T10:00:{:02}.000Z", seq % 60), "event": event,
        });
        self.envs
            .push(serde_json::from_value(env).expect("valid envelope"));
        self
    }

    fn child(&self, thread: &str, task: &str, run: Option<&str>, seq: u64, event: Value) -> Value {
        json!({
            "v": 1, "seq": seq, "thread_id": thread, "task_id": task, "run_id": run,
            "ts": format!("2026-12-16T10:01:{:02}.000Z", seq), "event": event,
        })
    }
}

fn user(text: &str, id: &str) -> Value {
    json!({"type": "UserMessage", "message_id": id, "parts": [{"type": "text", "text": text}],
        "author": {"kind": "user", "id": "usr_1"}})
}

fn text(log: &mut Log, task: &str, run: &str, id: &str, words: &str) {
    log.at(
        Some(task),
        Some(run),
        json!({"type": "TextMessageStart", "message_id": id, "role": "assistant"}),
    )
    .at(
        Some(task),
        Some(run),
        json!({"type": "TextMessageContent", "message_id": id, "delta": words}),
    )
    .at(
        Some(task),
        Some(run),
        json!({"type": "TextMessageEnd", "message_id": id}),
    );
}

fn thread() -> Log {
    let (t1, r1, r2) = (Some("tk_1"), Some("run_1"), Some("run_2"));
    let mut log = Log::new("th_9");
    // Thread state before any run is held for the first one; presence outside a run is dropped.
    log.at(
        None,
        None,
        json!({"type": "StateSnapshot", "scope": "thread",
            "snapshot": {"title": "Parser", "pending_tasks": []}}),
    )
    .at(
        None,
        None,
        json!({"type": "Presence", "machine_id": "mch_1", "state": "online",
            "since": "2026-12-16T09:00:00.000Z"}),
    )
    .at(t1, None, user("Fix the parser", "msg_1"))
    .at(
        t1,
        r1,
        json!({"type": "RunStarted", "reason": "prompt", "agent_id": "omp"}),
    );
    text(&mut log, "tk_1", "run_1", "msg_2", "I'll edit parser.rs.");
    log.at(t1, r1, json!({"type": "ReasoningMessageStart", "message_id": "rsn_1", "role": "reasoning"}))
        .at(t1, r1, json!({"type": "ReasoningMessageContent", "message_id": "rsn_1", "delta": "The bug is the comma."}))
        .at(t1, r1, json!({"type": "ReasoningMessageEnd", "message_id": "rsn_1"}))
        .at(t1, r1, json!({"type": "ToolCallStart", "tool_call_id": "tc_1", "title": "Edit parser.rs",
            "kind": "edit", "status": "pending", "parent_message_id": "msg_2"}))
        .at(t1, r1, json!({"type": "ToolCallArgs", "tool_call_id": "tc_1", "raw_input": {"path": "src/parser.rs"}}))
        .at(t1, r1, json!({"type": "Activity", "activity_id": "tc_1:src/parser.rs", "activity_type": "diff",
            "mode": "snapshot", "content": {"tool_call_id": "tc_1", "path": "src/parser.rs",
            "old_text": "a,b", "new_text": "fn parse() {\n", "chunk": {"index": 0, "last": false}}}))
        .at(t1, r1, json!({"type": "Activity", "activity_id": "tc_1:src/parser.rs", "activity_type": "diff",
            "mode": "append", "content": {"tool_call_id": "tc_1", "path": "src/parser.rs",
            "new_text": "}\n", "chunk": {"index": 1, "last": true}}}))
        .at(t1, r1, json!({"type": "Activity", "activity_id": "plan", "activity_type": "plan",
            "mode": "snapshot", "content": {"entries": [{"content": "Edit", "priority": "high",
            "status": "in_progress"}]}}))
        .at(t1, r1, json!({"type": "Interrupt", "interrupt_id": "int_1", "kind": "approval",
            "title": "Edit parser.rs", "expires_at": "2026-12-16T10:10:00.000Z", "tool_call_id": "tc_1",
            "options": [{"option_id": "allow", "name": "Allow", "kind": "allow_once"},
                        {"option_id": "reject", "name": "Reject", "kind": "reject_once"}]}))
        .at(t1, r1, json!({"type": "RunFinished", "outcome": {"type": "interrupt", "interrupt_ids": ["int_1"]}}))
        .at(t1, None, json!({"type": "InterruptResolved", "interrupt_id": "int_1",
            "outcome": {"type": "selected", "option_id": "allow"}, "resolved_by": {"kind": "user", "id": "usr_1"}}))
        .at(t1, r2, json!({"type": "RunStarted", "reason": "resume", "parent_run_id": "run_1"}))
        .at(t1, r2, json!({"type": "ToolCallStart", "tool_call_id": "tc_1", "status": "in_progress"}))
        .at(t1, r2, json!({"type": "ToolCallResult", "tool_call_id": "tc_1", "content": [{"type": "text", "text": "edited"}]}))
        .at(t1, r2, json!({"type": "ToolCallEnd", "tool_call_id": "tc_1", "status": "completed"}))
        .at(t1, r2, json!({"type": "Activity", "activity_id": "plan", "activity_type": "plan", "mode": "patch",
            "patch": [{"op": "replace", "path": "/entries/0/status", "value": "completed"}]}))
        .at(t1, r2, json!({"type": "SubagentStarted", "subagent_run_id": "sub_1", "name": "reviewer",
            "child_thread_id": "th_child", "child_task_id": "tk_c1", "agent_id": "reviewer"}));
    let child = [
        log.child("th_child", "tk_c1", None, 1, user("Review the diff", "msg_c1")),
        log.child("th_child", "tk_c1", Some("run_c1"), 2, json!({"type": "RunStarted", "reason": "prompt"})),
        log.child("th_child", "tk_c1", Some("run_c1"), 3, json!({"type": "TextMessageStart", "message_id": "msg_c2", "role": "assistant"})),
        log.child("th_child", "tk_c1", Some("run_c1"), 4, json!({"type": "TextMessageContent", "message_id": "msg_c2", "delta": "Looks good."})),
        log.child("th_child", "tk_c1", Some("run_c1"), 5, json!({"type": "TextMessageEnd", "message_id": "msg_c2"})),
        log.child("th_child", "tk_c1", Some("run_c1"), 6, json!({"type": "RunFinished", "outcome": {"type": "success", "stop_reason": "end_turn"}})),
    ];
    for c in child {
        log.at(
            t1,
            r2,
            json!({"type": "Raw", "source": "child", "child_thread_id": "th_child", "event": c}),
        );
    }
    log.at(t1, r2, json!({"type": "SubagentFinished", "subagent_run_id": "sub_1", "result": "Looks good."}))
        .at(t1, r2, json!({"type": "StateDelta", "scope": "usage", "patch": [{"op": "replace", "path": "/context_used", "value": 900}]}))
        .at(t1, r2, json!({"type": "Checkpoint", "checkpoint_id": "ck_1", "kind": "shadow_git",
            "git_ref": "refs/sm/checkpoints/th_9/1", "files_changed": 1}));
    text(&mut log, "tk_1", "run_2", "msg_3", "Fixed.");
    log.at(
        t1,
        r2,
        json!({"type": "RunFinished", "outcome": {"type": "success", "stop_reason": "end_turn"}}),
    );
    // A second task, cancelled while a tool runs.
    let (t2, r3) = (Some("tk_2"), Some("run_3"));
    log.at(None, None, json!({"type": "StateDelta", "scope": "thread", "patch": [{"op": "replace", "path": "/title", "value": "Parser fix"}]}))
        .at(t2, None, user("Run the tests", "msg_4"))
        .at(t2, r3, json!({"type": "RunStarted", "reason": "prompt"}))
        .at(t2, r3, json!({"type": "ToolCallStart", "tool_call_id": "tc_2", "title": "cargo test", "kind": "execute"}))
        .at(t2, r3, json!({"type": "Activity", "activity_id": "term_1", "activity_type": "terminal", "mode": "snapshot",
            "content": {"terminal_id": "term_1", "tool_call_id": "tc_2", "command": "cargo test"}}))
        .at(t2, r3, json!({"type": "Activity", "activity_id": "term_1", "activity_type": "terminal", "mode": "append",
            "content": {"terminal_id": "term_1", "output": "running 3 tests\n"}}))
        .at(t2, r3, json!({"type": "Presence", "machine_id": "mch_1", "state": "online", "since": "2026-12-16T09:00:00.000Z"}))
        .at(t2, r3, json!({"type": "ToolCallEnd", "tool_call_id": "tc_2", "status": "failed"}))
        .at(t2, r3, json!({"type": "RunError", "reason": "cancelled", "message": "Cancelled by usr_1"}));
    log
}

#[test]
fn prompt_approval_resume_completion_then_cancel() {
    let log = thread();
    let events = Projector::project(&log.envs);
    check_pairing("thread", &events);
    check_ids("thread", &log.envs, &events);
    check_replay("thread", &log.envs);
    golden("thread", &events);

    let runs = runs(&events);
    assert_eq!(
        runs.len(),
        3,
        "two runs for the approved task, one for the cancelled one"
    );
    // The resume run points at the run it resumes.
    match &runs[1][0].kind {
        EventKind::RunStarted { parent_run_id, .. } => {
            assert_eq!(parent_run_id.as_deref(), Some("run_1"))
        }
        k => panic!("{k:?}"),
    }
    // The first run ends on the interrupt, with the approval's options.
    match &runs[0].last().unwrap().kind {
        EventKind::RunFinished {
            outcome: Some(RunOutcome::Interrupt { interrupts }),
            ..
        } => {
            assert_eq!(interrupts.len(), 1);
            assert_eq!(interrupts[0].id, "int_1");
            assert_eq!(interrupts[0].tool_call_id.as_deref(), Some("tc_1"));
            let meta = interrupts[0].metadata.as_ref().unwrap();
            assert_eq!(meta["options"][0]["optionId"], "allow");
        }
        k => panic!("{k:?}"),
    }
    // The held state and user message come right after RUN_STARTED.
    assert!(matches!(runs[0][1].kind, EventKind::StateDelta { .. }));
    assert!(matches!(
        runs[0][2].kind,
        EventKind::TextMessageStart {
            role: agui::TextRole::User,
            ..
        }
    ));
    // The diff is one snapshot, sent with its last chunk, holding all the new text.
    let diffs: Vec<&agui::Event> = events
        .iter()
        .filter(|e| matches!(&e.kind, EventKind::ActivitySnapshot { activity_type, .. } if activity_type == "DIFF"))
        .collect();
    assert_eq!(diffs.len(), 1);
    match &diffs[0].kind {
        EventKind::ActivitySnapshot { content, .. } => {
            assert_eq!(content["newText"], "fn parse() {\n}\n");
            assert_eq!(content["oldText"], "a,b");
            assert!(content.get("chunk").is_none());
        }
        _ => unreachable!(),
    }
    let last_chunk = log
        .envs
        .iter()
        .position(|e| matches!(&e.event, T::Activity(a) if a.content.as_ref().is_some_and(|c| c["chunk"]["last"] == true)))
        .unwrap();
    assert_eq!(
        per_envelope(&log.envs)[last_chunk].len(),
        1,
        "the snapshot comes with the last chunk"
    );
    // The tool call closes in the paused run; its result comes in the resume run.
    assert!(runs[0].iter().any(
        |e| matches!(&e.kind, EventKind::ToolCallEnd { tool_call_id } if tool_call_id == "tc_1")
    ));
    assert!(runs[1].iter().any(
        |e| matches!(&e.kind, EventKind::ToolCallResult { content, .. } if content == "edited")
    ));
    assert!(
        !runs[1]
            .iter()
            .any(|e| matches!(e.kind, EventKind::ToolCallStart { .. }))
    );
    // The child's text is attributed to the subagent; the child's own run is not repeated.
    let child_text: Vec<&agui::Event> = runs[1]
        .iter()
        .filter(|e| e.base.subagent_run_id.as_deref() == Some("sub_1"))
        .collect();
    let names: Vec<String> = child_text.iter().map(|e| e.type_name()).collect();
    assert_eq!(
        names,
        [
            "SUBAGENT_STARTED",
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_CONTENT",
            "TEXT_MESSAGE_END",
            "SUBAGENT_FINISHED"
        ]
    );
    assert_eq!(
        runs[1]
            .iter()
            .filter(|e| matches!(e.kind, EventKind::RunStarted { .. }))
            .count(),
        1
    );
    // Cancel passes through.
    match &runs[2].last().unwrap().kind {
        EventKind::RunError { code, .. } => assert_eq!(code.as_deref(), Some("cancelled")),
        k => panic!("{k:?}"),
    }
    // Presence outside a run is dropped; inside one it is CUSTOM.
    let presence = events
        .iter()
        .filter(|e| matches!(&e.kind, EventKind::Custom { name, .. } if name == "sm.presence"))
        .count();
    assert_eq!(presence, 1);
}

#[test]
fn a_pause_suspends_open_subagents_and_steps_and_reopens_them() {
    let (t, r1, r2) = (Some("tk_1"), Some("run_1"), Some("run_2"));
    let mut log = Log::new("th_5");
    log.at(t, None, user("Deploy", "msg_1"))
        .at(t, r1, json!({"type": "RunStarted", "reason": "prompt"}))
        .at(t, r1, json!({"type": "StepStarted", "step_id": "deploy", "step_name": "Deploy"}))
        .at(t, r1, json!({"type": "SubagentStarted", "subagent_run_id": "sub_1", "name": "deployer", "child_thread_id": "th_c"}))
        .at(t, r1, json!({"type": "Interrupt", "interrupt_id": "int_1", "kind": "form", "title": "Which region?",
            "expires_at": "2026-12-16T10:10:00.000Z", "response_schema": {"type": "object"}}))
        .at(t, r1, json!({"type": "RunFinished", "outcome": {"type": "interrupt", "interrupt_ids": ["int_1"]}}))
        .at(t, None, json!({"type": "InterruptResolved", "interrupt_id": "int_1",
            "outcome": {"type": "submitted", "data": {"region": "us"}}, "resolved_by": {"kind": "user", "id": "usr_1"}}))
        .at(t, r2, json!({"type": "RunStarted", "reason": "resume", "parent_run_id": "run_1"}));
    let c = log.child(
        "th_c",
        "tk_c",
        Some("run_c"),
        1,
        json!({"type": "TextMessageStart", "message_id": "m_c", "role": "assistant"}),
    );
    log.at(
        t,
        r2,
        json!({"type": "Raw", "source": "child", "child_thread_id": "th_c", "event": c}),
    );
    let c = log.child(
        "th_c",
        "tk_c",
        Some("run_c"),
        2,
        json!({"type": "TextMessageEnd", "message_id": "m_c"}),
    );
    log.at(t, r2, json!({"type": "Raw", "source": "child", "child_thread_id": "th_c", "event": c}))
        .at(t, r2, json!({"type": "SubagentFinished", "subagent_run_id": "sub_1"}))
        .at(t, r2, json!({"type": "StepFinished", "step_id": "deploy", "step_name": "Deploy", "outcome": "success"}))
        .at(t, r2, json!({"type": "RunFinished", "outcome": {"type": "success"}}));
    let events = Projector::project(&log.envs);
    check_pairing("pause", &events);
    check_replay("pause", &log.envs);
    let names: Vec<String> = events.iter().map(|e| e.type_name()).collect();
    assert_eq!(
        names,
        [
            "RUN_STARTED",
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_CONTENT",
            "TEXT_MESSAGE_END",
            "STEP_STARTED",
            "SUBAGENT_STARTED",
            "STEP_FINISHED",
            "SUBAGENT_FINISHED",
            "RUN_FINISHED",
            "RUN_STARTED",
            "SUBAGENT_STARTED",
            "STEP_STARTED",
            "TEXT_MESSAGE_START",
            "TEXT_MESSAGE_END",
            "SUBAGENT_FINISHED",
            "STEP_FINISHED",
            "RUN_FINISHED",
        ]
    );
    let suspended = &events[7];
    assert_eq!(
        serde_json::to_value(suspended).unwrap()["outcome"],
        json!({"type": "suspended", "interruptIds": ["int_1"]})
    );
    match &events[8].kind {
        EventKind::RunFinished {
            outcome: Some(RunOutcome::Interrupt { interrupts }),
            ..
        } => {
            assert_eq!(interrupts[0].reason, "sm:form");
            assert_eq!(
                interrupts[0].response_schema,
                Some(json!({"type": "object"}))
            );
        }
        k => panic!("{k:?}"),
    }
}
