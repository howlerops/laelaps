//! The `claude-code` harness end to end through the runner's bridge (M4-008c), with a fake
//! `claude` that prints Claude Code's documented stream-json lines: a prompt becomes a run, a tool
//! call that needs approval becomes an `Interrupt{approval}` the hub answers, and the turn's
//! `result` line becomes `RunFinished{success}` (the event the PR flow, M6-001, and the
//! checkpoints, M1A-012, hang on).

use std::io::{BufRead, BufReader as StdBufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use protocol::tunnel::{Actor, ActorKind, Command, ContentPart, Outcome};
use protocol::turn_event::{Envelope, Event, RunOutcome};
use runner::claude_code::adapter::{self, Options};
use sidecar::acp::client::{ClientError, Transport};
use sidecar::bridge::{
    Bridge, Config, Connector, MemoryCommands, MemorySink, SequentialGenerator, SinkItem,
};
use sidecar::store::{ManualClock, Store};
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(20);

fn user() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_owner".into(),
        name: None,
        device_id: None,
    }
}

async fn until(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SinkItem>,
    log: &mut Vec<Envelope>,
    stop: impl Fn(&Envelope) -> bool,
) -> Envelope {
    loop {
        match timeout(STEP, events.recv()).await {
            Ok(Some(SinkItem::Events(envelopes))) => {
                for e in envelopes {
                    log.push(e.clone());
                    if stop(&e) {
                        return e;
                    }
                }
            }
            Ok(Some(SinkItem::Failure(f))) => panic!("command failed: {f:?}"),
            Ok(None) => panic!("the bridge stopped: {log:#?}"),
            Err(_) => panic!("timed out: {log:#?}"),
        }
    }
}

#[tokio::test]
async fn a_task_runs_claude_code_through_an_approval_to_run_finished() {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("claude");
    std::fs::create_dir(&config_dir).unwrap();
    let go = dir.path().join("approved");
    let fake = dir.path().join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
read line
echo '{{"type":"system","subtype":"init","session_id":"s"}}'
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Running the tests."}},{{"type":"tool_use","id":"toolu_1","name":"Bash","input":{{"command":"cargo test"}}}}]}}}}'
while [ ! -f {go} ]; do sleep 0.05; done
echo '{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"toolu_1","content":"ok","is_error":false}}]}}}}'
echo '{{"type":"result","subtype":"success","is_error":false,"result":"Tests pass."}}'
sleep 5
"#,
            go = go.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run_dir = dir.path().join("run");
    let opts = Options {
        claude: fake,
        sm: PathBuf::from(env!("CARGO_BIN_EXE_sm")),
        config_dir,
        run_dir: run_dir.clone(),
    };
    let (client_io, agent_io) = tokio::io::duplex(1 << 16);
    let (agent_r, agent_w) = tokio::io::split(agent_io);
    let agent = tokio::spawn(adapter::run(opts, agent_r, agent_w));
    let (client_r, client_w) = tokio::io::split(client_io);
    let mut transport = Some(Transport::new(client_r, client_w));
    let connector: Connector = Box::new(move || transport.take().ok_or(ClientError::Closed));

    let store = Arc::new(
        Store::open_with_clock(
            &dir.path().join("state"),
            Arc::new(ManualClock::new(1_700_000_000_000)),
        )
        .unwrap(),
    );
    let config = Config::new("mch_ws_1", "agt_claude", dir.path());
    let (sink, mut events) = MemorySink::new();
    let (commands, feed) = MemoryCommands::new();
    let bridge = Bridge::connect_with(
        config,
        connector,
        store,
        Arc::new(SequentialGenerator::new()),
        sink,
        commands,
    )
    .unwrap();
    let bridge = tokio::spawn(bridge.run());
    feed.send_with_key(
        "idk_1",
        Command::Prompt {
            thread_id: "th_1".into(),
            task_id: "tk_1".into(),
            message_id: "msg_1".into(),
            parts: vec![ContentPart::Text {
                text: "make the tests pass".into(),
            }],
            author: user(),
            fleet_token: None,
        },
    );
    let mut log = Vec::new();
    until(&mut events, &mut log, |e| {
        matches!(e.event, Event::ToolCallStart(_))
    })
    .await;

    // Claude Code asks through its permission prompt tool; `sm claude-approve` would carry this
    // line to the adapter's socket.
    let socket = run_dir.join("approve.sock");
    let asking = std::thread::spawn(move || {
        let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        writeln!(
            stream,
            r#"{{"tool_name":"Bash","input":{{"command":"cargo test"}},"tool_use_id":"toolu_1"}}"#
        )
        .unwrap();
        let mut answer = String::new();
        StdBufReader::new(stream).read_line(&mut answer).unwrap();
        answer
    });
    let interrupt = until(&mut events, &mut log, |e| {
        matches!(e.event, Event::Interrupt(_))
    })
    .await;
    let Event::Interrupt(interrupt) = interrupt.event else {
        unreachable!()
    };
    assert_eq!(interrupt.tool_call_id.as_deref(), Some("toolu_1"));
    feed.send(Command::Approval {
        thread_id: "th_1".into(),
        task_id: "tk_1".into(),
        interrupt_id: interrupt.interrupt_id.clone(),
        outcome: Outcome::Selected {
            option_id: "allow_once".into(),
        },
        resolved_by: user(),
    });
    let answer = tokio::task::spawn_blocking(move || asking.join().unwrap())
        .await
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(answer.trim()).unwrap();
    assert_eq!(answer["behavior"], "allow");
    assert_eq!(answer["updatedInput"]["command"], "cargo test");
    std::fs::write(&go, "").unwrap();

    let finished = until(&mut events, &mut log, |e| {
        matches!(&e.event, Event::RunFinished(f) if matches!(f.outcome, RunOutcome::Success { .. }))
    })
    .await;
    assert!(matches!(finished.event, Event::RunFinished(_)));
    assert!(
        log.iter().any(|e| matches!(
            &e.event,
            Event::TextMessageContent(_) | Event::TextMessageStart(_)
        )),
        "the text reached the hub: {log:#?}"
    );
    drop(feed);
    let _ = timeout(STEP, bridge).await;
    agent.abort();
}
