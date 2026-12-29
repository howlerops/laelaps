//! `steer` through the bridge (tunnel.md §3.5): a message for an agent that works on a task gets
//! exactly one answer, `Custom{steer_delivered}` or `command_result`, before the task ends.
//!
//! The agent is acp-mock. With `"steer": true` it takes Teumi's steer extension; without it, it is
//! any other agent. The harness plays the hub, which appends `UserMessage` to the log.

use std::sync::Arc;
use std::time::Duration;

use acp_mock::Recorder;
use protocol::mapping::acp_turn::validate_complete;
use protocol::tunnel::{Actor, ActorKind, Command, CommandErrorCode, ContentPart, Outcome};
use protocol::turn_event::{Custom, Envelope, Event, RunOutcome, UserMessage};
use serde_json::{Value, json};
use sidecar::bridge::{
    Bridge, CommandFeed, Config, MemoryCommands, MemorySink, SequentialGenerator, SinkItem,
};
use sidecar::store::{ManualClock, Store};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(20);
const T0: u64 = 1_700_000_000_000;

fn user() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_1".into(),
        name: None,
        device_id: Some("dev_1".into()),
    }
}

fn text(text: &str) -> Vec<ContentPart> {
    vec![ContentPart::Text { text: text.into() }]
}

struct Rig {
    feed: CommandFeed,
    events: mpsc::UnboundedReceiver<SinkItem>,
    /// Everything the bridge said, in order.
    said: Vec<SinkItem>,
    recorder: Recorder,
    agent: JoinHandle<()>,
    _dirs: Vec<TempDir>,
}

impl Rig {
    fn start(script: &Value) -> Self {
        let (client_io, agent_io) = tokio::io::duplex(1 << 20);
        let (agent_r, agent_w) = tokio::io::split(agent_io);
        let script = acp_mock::Script::from_value(script).expect("a valid script");
        let recorder = Recorder::new();
        let agent_recorder = recorder.clone();
        let agent = tokio::spawn(async move {
            let _ = acp_mock::run_recorded(script, agent_recorder, agent_r, agent_w).await;
        });
        let (reader, writer) = tokio::io::split(client_io);
        let state = TempDir::new().expect("state dir");
        let work = TempDir::new().expect("work dir");
        let clock = Arc::new(ManualClock::new(T0));
        let store = Arc::new(Store::open_with_clock(state.path(), clock).expect("store"));
        let (sink, events) = MemorySink::new();
        let (commands, feed) = MemoryCommands::new();
        let bridge = Bridge::connect(
            Config::new("mch_1", "agt_fake", work.path()),
            reader,
            writer,
            store,
            Arc::new(SequentialGenerator::new()),
            sink,
            commands,
        );
        tokio::spawn(bridge.run());
        Self {
            feed,
            events,
            said: Vec::new(),
            recorder,
            agent,
            _dirs: vec![state, work],
        }
    }

    /// Takes what the bridge says up to and including the first item `stop` accepts.
    async fn until(&mut self, stop: impl Fn(&SinkItem) -> bool) {
        loop {
            let item = match timeout(STEP, self.events.recv()).await {
                Ok(Some(item)) => item,
                _ => panic!("nothing more came; so far: {:#?}", self.said),
            };
            let done = stop(&item);
            self.said.push(item);
            if done {
                return;
            }
        }
    }

    async fn until_event(&mut self, stop: impl Fn(&Event) -> bool) {
        self.until(|item| match item {
            SinkItem::Events(events) => events.iter().any(|e| stop(&e.event)),
            SinkItem::Failure(_) => false,
        })
        .await;
    }

    async fn until_answered(&mut self) {
        self.until(|item| !answers(std::slice::from_ref(item)).is_empty())
            .await;
    }

    async fn until_end(&mut self) {
        self.until_event(ends).await;
    }

    async fn prompt(&mut self, task: &str) {
        self.submit(task);
        self.until_event(|event| matches!(event, Event::TextMessageContent(_)))
            .await;
    }

    fn submit(&mut self, task: &str) {
        let message = UserMessage {
            message_id: format!("msg_{task}"),
            parts: text("go"),
            author: user(),
        };
        self.said.push(SinkItem::Events(vec![Envelope::new(
            "th_1",
            Some(task.to_owned()),
            None,
            "2023-11-14T22:13:20.000Z",
            message,
        )]));
        self.feed.send(Command::Prompt {
            thread_id: "th_1".into(),
            task_id: task.into(),
            message_id: format!("msg_{task}"),
            parts: text("go"),
            author: user(),
            fleet_token: None,
        });
    }

    fn steer(&self, task: &str, message: &str, parts: Vec<ContentPart>) -> String {
        self.feed.send(steer("th_1", task, message, parts))
    }

    /// The steers that reached the agent, as the wire had them.
    fn asked(&self) -> Vec<Value> {
        self.recorder
            .messages()
            .into_iter()
            .filter(|message| message["method"] == "_com.howlerops.teumi/steer")
            .map(|message| message["params"].clone())
            .collect()
    }

    /// The log is valid, and nothing is said of a steer after its task ended.
    fn check(&mut self) -> Vec<Said> {
        while let Ok(item) = self.events.try_recv() {
            self.said.push(item);
        }
        let log: Vec<Envelope> = self
            .said
            .iter()
            .filter_map(|item| match item {
                SinkItem::Events(events) => Some(events.clone()),
                SinkItem::Failure(_) => None,
            })
            .flatten()
            .collect();
        validate_complete(&log).unwrap_or_else(|error| panic!("{error}\n{log:#?}"));
        answers(&self.said)
    }
}

fn steer(thread: &str, task: &str, message: &str, parts: Vec<ContentPart>) -> Command {
    Command::Steer {
        thread_id: thread.into(),
        task_id: task.into(),
        message_id: message.into(),
        parts,
        author: user(),
    }
}

fn ends(event: &Event) -> bool {
    match event {
        Event::RunFinished(finished) => matches!(finished.outcome, RunOutcome::Success { .. }),
        Event::RunError(_) => true,
        _ => false,
    }
}

/// What the bridge said that matters here, in order.
#[derive(Debug, Clone, PartialEq)]
enum Said {
    Delivered(Value),
    Refused(String, CommandErrorCode, String),
}

fn answers(items: &[SinkItem]) -> Vec<Said> {
    let mut said = Vec::new();
    for item in items {
        match item {
            SinkItem::Failure(failure) => said.push(Said::Refused(
                failure.idempotency_key.clone(),
                failure.code,
                failure.message.clone(),
            )),
            SinkItem::Events(events) => {
                for envelope in events {
                    if let Event::Custom(custom) = &envelope.event {
                        assert_eq!(custom.name, Custom::STEER_DELIVERED);
                        assert_eq!((&envelope.task_id, &envelope.run_id), (&None, &None));
                        said.push(Said::Delivered(Value::Object(custom.value.clone())));
                    }
                }
            }
        }
    }
    said
}

fn delivered(task: &str, message: &str, words: &str) -> Said {
    Said::Delivered(json!({
        "task_id": task,
        "message_id": message,
        "parts": [{ "type": "text", "text": words }],
        "author": { "kind": "user", "id": "usr_1", "device_id": "dev_1" },
    }))
}

/// The position of the task's end among what was said, and of the first answer to a steer.
fn end_and_answer(said: &[SinkItem]) -> (usize, usize) {
    let end = said
        .iter()
        .position(|item| matches!(item, SinkItem::Events(e) if e.iter().any(|e| ends(&e.event))));
    let answer = said
        .iter()
        .position(|item| !answers(std::slice::from_ref(item)).is_empty());
    (end.expect("an end"), answer.expect("an answer"))
}

fn agent(steps: Value) -> Value {
    json!({ "steer": true, "turns": [{ "steps": steps }, { "steps": [{ "text": "next" }] }] })
}

// ---- the agent takes it -------------------------------------------------------------------------

#[tokio::test]
async fn a_message_reaches_the_agent_while_it_works_and_the_thread_is_told_once() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "delivered" }, { "text": "Done." }
    ])));
    rig.prompt("tk_1").await;
    rig.steer("tk_1", "msg_a", text("use tabs"));
    rig.until_end().await;

    assert_eq!(rig.check(), [delivered("tk_1", "msg_a", "use tabs")]);
    assert_eq!(
        rig.asked(),
        [json!({ "sessionId": "sess_mock_1", "prompt": [{ "type": "text", "text": "use tabs" }] })]
    );
    // It is in the thread where the agent took it: after "Working.", before the end.
    let (end, answer) = end_and_answer(&rig.said);
    assert!(answer < end, "{:#?}", rig.said);
    let heard = rig.said.iter().any(|item| {
        matches!(item, SinkItem::Events(e) if e.iter().any(|e| {
            matches!(&e.event, Event::TextMessageContent(t) if t.delta.contains("Heard: use tabs"))
        }))
    });
    assert!(heard, "the same prompt went on with it: {:#?}", rig.said);
}

#[tokio::test]
async fn several_messages_each_get_their_own_answer_in_the_order_the_agent_took_them() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "delivered" }, { "steer": "dropped" },
        { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    rig.steer("tk_1", "msg_a", text("one"));
    rig.until_answered().await;
    let second = rig.steer("tk_1", "msg_b", text("two"));
    rig.until_answered().await;
    rig.steer("tk_1", "msg_c", text("three"));
    rig.until_end().await;
    let said = rig.check();
    assert_eq!(said.len(), 3, "{said:?}");
    assert_eq!(said[0], delivered("tk_1", "msg_a", "one"));
    assert!(matches!(&said[1], Said::Refused(key, _, _) if *key == second));
    assert_eq!(said[2], delivered("tk_1", "msg_c", "three"));
}

/// The message stands where the agent took it: after all it said before, and before all it said
/// next, however fast that follows (Teumi 0.1.21 makes its next call at once).
#[tokio::test(flavor = "multi_thread")]
async fn a_message_stands_before_what_the_agent_does_next() {
    for _ in 0..20 {
        let mut rig = Rig::start(&agent(json!([
            { "text": "Working." }, { "steer": "delivered" }, { "text": "One." }, { "text": "Two." }
        ])));
        rig.prompt("tk_1").await;
        rig.steer("tk_1", "msg_a", text("use tabs"));
        rig.until_end().await;
        assert_eq!(rig.check(), [delivered("tk_1", "msg_a", "use tabs")]);
        let (_, answer) = end_and_answer(&rig.said);
        let words = |words: &str| {
            let place = rig.said.iter().position(|item| {
                matches!(item, SinkItem::Events(e) if e.iter().any(|e| {
                    matches!(&e.event, Event::TextMessageContent(t) if t.delta.contains(words))
                }))
            });
            place.expect("the words")
        };
        let place = words("Heard:") < answer && answer < words("One.");
        assert!(place, "{:#?}", rig.said);
    }
}

/// On several threads, as the runner has it: what waits for the prompt and for each other must not
/// overtake it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_sent_as_the_task_starts_come_after_its_prompt_and_in_order() {
    let words = ["one", "two", "three", "four"];
    for _ in 0..50 {
        let mut rig = Rig::start(&agent(json!([
            { "steer": "delivered" }, { "steer": "delivered" },
            { "steer": "delivered" }, { "steer": "delivered" }
        ])));
        rig.submit("tk_1");
        for word in words {
            rig.steer("tk_1", word, text(word));
        }
        rig.until_end().await;
        assert_eq!(rig.check(), words.map(|word| delivered("tk_1", word, word)));
        let read: Vec<Value> = rig
            .asked()
            .iter()
            .map(|params| params["prompt"][0]["text"].clone())
            .collect();
        assert_eq!(read, words);
    }
}

#[tokio::test]
async fn a_message_can_be_given_while_the_agent_waits_for_a_yes() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." },
        { "request_permission": {
            "toolCall": { "toolCallId": "call_1", "title": "Run tests", "kind": "execute" },
            "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }] },
          "expect": "allow" },
        { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    rig.until_event(|event| matches!(event, Event::RunFinished(_)))
        .await;
    rig.steer("tk_1", "msg_a", text("then stop"));
    let interrupt_id = rig
        .said
        .iter()
        .find_map(|item| match item {
            SinkItem::Events(events) => events.iter().find_map(|e| match &e.event {
                Event::Interrupt(interrupt) => Some(interrupt.interrupt_id.clone()),
                _ => None,
            }),
            SinkItem::Failure(_) => None,
        })
        .expect("an interrupt");
    let outcome = Outcome::Selected {
        option_id: "allow".into(),
    };
    // The hub says first who answered (client-api.md §6).
    rig.said.push(SinkItem::Events(vec![Envelope::new(
        "th_1",
        Some("tk_1".to_owned()),
        None,
        "2023-11-14T22:13:20.000Z",
        protocol::turn_event::InterruptResolved {
            interrupt_id: interrupt_id.clone(),
            outcome: protocol::turn_event::ResolvedOutcome::Selected {
                option_id: "allow".into(),
            },
            resolved_by: user(),
        },
    )]));
    rig.feed.send(Command::Approval {
        thread_id: "th_1".into(),
        task_id: "tk_1".into(),
        interrupt_id,
        outcome,
        resolved_by: user(),
    });
    rig.until_end().await;
    assert_eq!(rig.check(), [delivered("tk_1", "msg_a", "then stop")]);
}

#[tokio::test]
async fn the_end_of_the_task_waits_for_an_answer_that_comes_right_after_it() {
    let mut rig = Rig::start(&agent(json!([{ "text": "Working." }, { "steer": "late" }])));
    rig.prompt("tk_1").await;
    rig.steer("tk_1", "msg_a", text("one more thing"));
    rig.until_end().await;
    let (end, answer) = end_and_answer(&rig.said);
    assert!(answer < end, "{:#?}", rig.said);
    assert_eq!(rig.check(), [delivered("tk_1", "msg_a", "one more thing")]);
}

#[tokio::test]
async fn the_same_command_twice_reaches_the_agent_once() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "delivered" }, { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    let again = steer("th_1", "tk_1", "msg_a", text("once"));
    rig.feed.send_with_key("idk_same", again.clone());
    rig.feed.send_with_key("idk_same", again);
    rig.until_answered().await;
    rig.steer("tk_1", "msg_b", text("other"));
    rig.until_end().await;
    assert_eq!(rig.asked().len(), 2, "one per message: {:?}", rig.asked());
    assert_eq!(
        rig.check(),
        [
            delivered("tk_1", "msg_a", "once"),
            delivered("tk_1", "msg_b", "other")
        ]
    );
}

// ---- the agent does not -------------------------------------------------------------------------

/// The one refusal in `said`, for `key`: its code and message.
fn refused(said: &[Said], key: &str) -> (CommandErrorCode, String) {
    match said {
        [Said::Refused(of, code, message)] if of == key => (*code, message.clone()),
        other => panic!("one refusal of {key} expected, got {other:?}"),
    }
}

#[tokio::test]
async fn a_message_the_agent_never_read_is_given_back_before_the_task_ends() {
    // One the agent says it dropped, and one that it had not looked at when it finished.
    for steps in [
        json!([{ "text": "Working." }, { "steer": "dropped" }]),
        json!([{ "text": "Working." }, { "steer": "delivered" }]),
    ] {
        let looked = steps[1]["steer"] == "dropped";
        let mut rig = Rig::start(&agent(steps));
        rig.prompt("tk_1").await;
        if !looked {
            rig.steer("tk_1", "msg_first", text("first"));
        }
        let key = rig.steer("tk_1", "msg_a", text("too late"));
        rig.until_end().await;
        let (end, answer) = end_and_answer(&rig.said);
        assert!(answer < end, "{:#?}", rig.said);
        let said: Vec<Said> = rig
            .check()
            .into_iter()
            .filter(|said| matches!(said, Said::Refused(..)))
            .collect();
        let (code, message) = refused(&said, &key);
        assert_eq!(code, CommandErrorCode::Invalid);
        assert_eq!(message, "the agent finished before it took the message");
        // The thread goes on as ever: the message can be the next prompt.
        rig.prompt("tk_2").await;
        rig.until_end().await;
    }
}

#[tokio::test]
async fn an_agent_that_never_answers_does_not_hold_the_end_of_the_task() {
    let mut rig = Rig::start(&agent(
        json!([{ "text": "Working." }, { "steer": "silent" }]),
    ));
    rig.prompt("tk_1").await;
    let key = rig.steer("tk_1", "msg_a", text("hello?"));
    rig.until_end().await;
    let (code, message) = refused(&rig.check(), &key);
    assert_eq!(code, CommandErrorCode::Invalid);
    assert_eq!(message, "the agent did not say whether it took the message");
}

#[tokio::test]
async fn cancelling_the_task_gives_the_message_back() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "silent" }, { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    rig.steer("tk_1", "msg_a", text("first"));
    rig.until_event(|e| matches!(e, Event::TextMessageContent(_)))
        .await;
    rig.feed.send(Command::Cancel {
        thread_id: "th_1".into(),
        task_id: "tk_1".into(),
    });
    rig.until_end().await;
    assert!(matches!(rig.check()[..], [Said::Refused(..)]));
}

/// The thread is free for the next task as soon as one is cancelled, while the agent still winds
/// the old prompt down. A message for the next task must not land in the old prompt.
#[tokio::test]
async fn a_message_for_the_next_task_waits_until_a_cancelled_prompt_has_wound_down() {
    let slow = json!({ "request_permission_withdrawn": { "after_ms": 300, "request": {
        "toolCall": { "toolCallId": "call_1", "title": "Run tests", "kind": "execute" },
        "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }] } } });
    let mut rig = Rig::start(&json!({ "steer": true, "turns": [
        { "steps": [{ "text": "Working." }, slow] },
        { "steps": [{ "steer": "delivered" }] }
    ] }));
    rig.prompt("tk_1").await;
    rig.until_event(|event| matches!(event, Event::Interrupt(_)))
        .await;
    rig.feed.send(Command::Cancel {
        thread_id: "th_1".into(),
        task_id: "tk_1".into(),
    });
    rig.until_end().await;
    rig.submit("tk_2");
    rig.steer("tk_2", "msg_a", text("use tabs"));
    rig.until_end().await;
    assert_eq!(rig.check(), [delivered("tk_2", "msg_a", "use tabs")]);
    let sent: Vec<String> = rig
        .recorder
        .messages()
        .iter()
        .filter_map(|message| message["method"].as_str().map(str::to_owned))
        .filter(|method| method != "initialize" && method != "session/new")
        .collect();
    assert_eq!(
        sent,
        [
            "session/prompt",
            "session/cancel",
            "session/prompt",
            "_com.howlerops.teumi/steer"
        ]
    );
}

#[tokio::test]
async fn an_agent_that_dies_gives_the_message_back() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "silent" }, { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    let key = rig.steer("tk_1", "msg_a", text("first"));
    rig.until_event(|e| matches!(e, Event::TextMessageContent(_)))
        .await;
    rig.agent.abort();
    rig.until_end().await;
    let (code, message) = refused(&rig.check(), &key);
    assert_eq!(code, CommandErrorCode::Invalid);
    assert!(message.contains("connection is closed"), "{message}");
}

#[tokio::test]
async fn an_older_agent_says_not_yet_and_is_never_asked() {
    let mut rig = Rig::start(&json!({ "turns": [{ "steps": [
        { "text": "Working." }, { "elicitation": { "mode": "form", "message": "Which branch?",
            "requestedSchema": { "type": "object", "properties": {} } } }
    ] }] }));
    rig.prompt("tk_1").await;
    let key = rig.steer("tk_1", "msg_a", text("use tabs"));
    rig.until_answered().await;
    let said = answers(&rig.said);
    let (code, message) = refused(&said, &key);
    assert_eq!(code, CommandErrorCode::Unsupported);
    assert_eq!(
        message,
        "this agent cannot take a message while it works yet"
    );
    assert_eq!(rig.asked(), Vec::<Value>::new());
}

#[tokio::test]
async fn nothing_running_means_nothing_is_started() {
    let mut rig = Rig::start(&agent(json!([{ "text": "Working." }])));
    let nowhere = rig
        .feed
        .send(steer("th_other", "tk_1", "msg_a", text("hi")));
    rig.until_answered().await;
    assert_eq!(
        refused(&answers(&rig.said), &nowhere).0,
        CommandErrorCode::UnknownThread
    );
    rig.said.clear();

    rig.prompt("tk_1").await;
    rig.until_end().await;
    let over = rig.steer("tk_1", "msg_a", text("hi"));
    rig.until_answered().await;
    let (code, message) = refused(&rig.check(), &over);
    assert_eq!(code, CommandErrorCode::Invalid);
    assert_eq!(message, "the agent is not working on tk_1");
    assert_eq!(rig.asked(), Vec::<Value>::new());
}

#[tokio::test]
async fn files_empty_and_huge_messages_wait_for_their_turn() {
    let mut rig = Rig::start(&agent(json!([
        { "text": "Working." }, { "steer": "delivered" }
    ])));
    rig.prompt("tk_1").await;
    let file: ContentPart = serde_json::from_value(json!({
        "type": "file", "name": "log.txt", "mime_type": "text/plain",
        "url": "https://hub.example/att/a2", "size": 8
    }))
    .expect("a file part");
    let mut with_file = text("look");
    with_file.push(file);
    for (parts, expected) in [
        (with_file, CommandErrorCode::Unsupported),
        (Vec::new(), CommandErrorCode::Invalid),
        (text(" \n"), CommandErrorCode::Invalid),
        (text(&"x".repeat(256 * 1024)), CommandErrorCode::Invalid),
    ] {
        let from = rig.said.len();
        let key = rig.steer("tk_1", "msg_a", parts);
        rig.until_answered().await;
        assert_eq!(refused(&answers(&rig.said[from..]), &key).0, expected);
    }
    assert_eq!(rig.asked(), Vec::<Value>::new());
    rig.steer("tk_1", "msg_b", text("fine"));
    rig.until_end().await;
    assert_eq!(
        rig.check().last(),
        Some(&delivered("tk_1", "msg_b", "fine"))
    );
}
