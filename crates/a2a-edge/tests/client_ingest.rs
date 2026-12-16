//! The ingest driver (M2-005) against a fake agent: one stream to the end, a stream that drops
//! mid-event and is resubscribed, an agent that gives up, a JSON answer, and the SSE reader.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use a2a_edge::client::ingest::{
    Answer, Body, EXTENSIONS_HEADER, IngestError, Request, Sink, SseReader, Transport, ingest,
};
use a2a_edge::client::registry::NetError;
use protocol::a2a::{Message, Part, Role, StreamResponse, Task, TaskStatus};
use protocol::mapping::a2a_turn::{A2aTurn, Ingested};
use protocol::mapping::turn_a2a::{EXT_TURN_EVENT, TurnA2a};
use protocol::tunnel::{Actor, ActorKind};
use protocol::turn_event::Envelope;
use serde_json::{Value, json};

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

/// What the fake agent answers to one call: chunks, then the end or a break.
struct Script {
    status: u16,
    content_type: &'static str,
    chunks: Vec<Vec<u8>>,
    breaks: bool,
}

struct FakeBody {
    chunks: VecDeque<Vec<u8>>,
    breaks: bool,
}

impl Body for FakeBody {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        match self.chunks.pop_front() {
            Some(chunk) => Ok(Some(chunk)),
            None if self.breaks => Err(NetError::Other("connection reset".into())),
            None => Ok(None),
        }
    }
}

/// One call as the agent saw it: its headers and its JSON body.
type Call = (Vec<(String, String)>, Value);

#[derive(Default)]
struct FakeAgent {
    scripts: RefCell<VecDeque<Script>>,
    calls: RefCell<Vec<Call>>,
}

impl Transport for FakeAgent {
    type Body = FakeBody;
    async fn post(
        &self,
        _url: &str,
        headers: &[(&str, &str)],
        body: String,
    ) -> Result<Answer<FakeBody>, NetError> {
        self.calls.borrow_mut().push((
            headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            serde_json::from_str(&body).unwrap(),
        ));
        let script = self
            .scripts
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| NetError::Other("no more answers".into()))?;
        Ok(Answer {
            status: script.status,
            content_type: Some(script.content_type.to_owned()),
            body: FakeBody {
                chunks: script.chunks.into(),
                breaks: script.breaks,
            },
        })
    }
}

#[derive(Default)]
struct Collect(Vec<Ingested>);

impl Sink for Collect {
    async fn append(&mut self, events: Vec<Ingested>) -> Result<(), String> {
        self.0.extend(events);
        Ok(())
    }
}

fn mapper() -> A2aTurn {
    A2aTurn::new(
        "tk_7",
        Actor {
            kind: ActorKind::Agent,
            id: "agt_byo".into(),
            name: None,
            device_id: None,
        },
        "2026-12-16T12:00:00.000Z",
    )
}

fn message() -> Message {
    Message {
        message_id: "msg_1".into(),
        context_id: None,
        task_id: None,
        role: Role::User,
        parts: vec![Part::text("fix the build")],
        metadata: None,
        extensions: Vec::new(),
        reference_task_ids: Vec::new(),
    }
}

/// What our own server streams for a golden task: the task first, then its updates.
fn our_stream(case: &str) -> Vec<StreamResponse> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../protocol/tests/golden/turn_a2a")
        .join(case)
        .join("input.json");
    let input: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut out = TurnA2a::new(
        input["task_id"].as_str().unwrap(),
        input["context_id"].as_str().unwrap(),
    );
    let envelopes: Vec<Envelope> = serde_json::from_value(input["events"].clone()).unwrap();
    let updates: Vec<StreamResponse> = envelopes.iter().flat_map(|e| out.push(e)).collect();
    let mut items = vec![leading(&updates[0])];
    items.extend(updates);
    items
}

fn leading(first: &StreamResponse) -> StreamResponse {
    let StreamResponse::StatusUpdate(update) = first else {
        panic!("not a status update")
    };
    StreamResponse::Task(Task {
        id: update.task_id.clone(),
        context_id: Some(update.context_id.clone()),
        status: TaskStatus {
            state: update.status.state,
            message: None,
            timestamp: None,
        },
        artifacts: Vec::new(),
        history: Vec::new(),
        metadata: None,
    })
}

fn sse(items: &[StreamResponse]) -> Vec<u8> {
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        let response = json!({"jsonrpc": "2.0", "id": index, "result": item});
        out.push_str(&format!("data: {response}\n\n"));
    }
    out.into_bytes()
}

fn stream(bytes: Vec<u8>, breaks: bool) -> Script {
    Script {
        status: 200,
        content_type: "text/event-stream",
        chunks: bytes.chunks(37).map(<[u8]>::to_vec).collect(),
        breaks,
    }
}

fn request() -> Request<'static> {
    Request {
        url: "https://agent.example/a2a",
        headers: &[("authorization", "Bearer x")],
        message: message(),
        max_resubscribes: 2,
        streaming: true,
        push: None,
    }
}

fn plain(events: &[Ingested]) -> Vec<(Option<String>, Value)> {
    events
        .iter()
        .map(|e| (e.run_id.clone(), serde_json::to_value(&e.event).unwrap()))
        .collect()
}

#[test]
fn one_stream_to_the_end_appends_its_events_with_the_version_and_extension() {
    let items = our_stream("completed_with_tools");
    let agent = FakeAgent::default();
    agent
        .scripts
        .borrow_mut()
        .push_back(stream(sse(&items), false));
    let mut sink = Collect::default();
    let mut ours = mapper();
    let report = block_on(ingest(&agent, &mut sink, &mut ours, request())).unwrap();
    assert!(report.ended && !report.paused);
    assert_eq!(report.resubscribes, 0);
    assert_eq!(report.appended, sink.0.len());

    let mut once = mapper();
    let expected: Vec<Ingested> = items.iter().flat_map(|i| once.push(i)).collect();
    assert_eq!(sink.0, expected);

    let calls = agent.calls.borrow();
    assert_eq!(calls.len(), 1);
    let (headers, body) = &calls[0];
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    assert_eq!(header("A2A-Version").as_deref(), Some("1.0"));
    assert_eq!(header(EXTENSIONS_HEADER).as_deref(), Some(EXT_TURN_EVENT));
    assert_eq!(header("authorization").as_deref(), Some("Bearer x"));
    assert_eq!(body["method"], "SendStreamingMessage");
    assert_eq!(body["params"]["message"]["messageId"], "msg_1");
}

#[test]
fn a_stream_dropped_mid_event_is_resubscribed_without_duplicates() {
    for case in [
        "completed_with_tools",
        "diff_terminal_checkpoint",
        "subagents_and_steps",
    ] {
        let items = our_stream(case);
        let whole = sse(&items);
        for cut in [whole.len() / 3, whole.len() / 2, whole.len() * 4 / 5] {
            let agent = FakeAgent::default();
            agent
                .scripts
                .borrow_mut()
                .push_back(stream(whole[..cut].to_vec(), true));
            // The new stream: the task first, then every update again from the start.
            agent
                .scripts
                .borrow_mut()
                .push_back(stream(sse(&items), false));
            let mut sink = Collect::default();
            let mut ours = mapper();
            let report = block_on(ingest(&agent, &mut sink, &mut ours, request())).unwrap();
            assert!(report.ended, "{case} cut at {cut}");
            assert_eq!(report.resubscribes, 1);

            let mut once = mapper();
            let expected: Vec<Ingested> = items.iter().flat_map(|i| once.push(i)).collect();
            assert_eq!(plain(&sink.0), plain(&expected), "{case} cut at {cut}");
            let keys: HashSet<&str> = sink.0.iter().map(|e| e.key.as_str()).collect();
            assert_eq!(keys.len(), sink.0.len(), "{case}: a key twice");

            let calls = agent.calls.borrow();
            assert_eq!(calls[1].1["method"], "SubscribeToTask");
            assert_eq!(calls[1].1["params"]["id"], "tk_1");
        }
    }
}

#[test]
fn a_paused_task_ends_the_ingest_without_resubscribing() {
    let items = our_stream("approval_then_resume");
    // Our server ends the stream at the pause: the task, then up to the bare input-required.
    let pause = items
        .iter()
        .position(|item| {
            matches!(item, StreamResponse::StatusUpdate(u)
                if u.status.state == protocol::a2a::TaskState::InputRequired
                    && u.status.message.is_none())
        })
        .unwrap();
    let agent = FakeAgent::default();
    agent
        .scripts
        .borrow_mut()
        .push_back(stream(sse(&items[..=pause]), false));
    let mut sink = Collect::default();
    let mut ours = mapper();
    let report = block_on(ingest(&agent, &mut sink, &mut ours, request())).unwrap();
    assert!(report.paused && !report.ended);
    assert_eq!(agent.calls.borrow().len(), 1);
    let last = serde_json::to_value(&sink.0.last().unwrap().event).unwrap();
    assert_eq!(last["outcome"]["type"], "interrupt");
}

#[test]
fn an_agent_that_keeps_dropping_is_given_up_on_and_what_came_is_kept() {
    let items = our_stream("completed_with_tools");
    let whole = sse(&items);
    let agent = FakeAgent::default();
    for _ in 0..3 {
        agent
            .scripts
            .borrow_mut()
            .push_back(stream(whole[..whole.len() / 2].to_vec(), true));
    }
    let mut sink = Collect::default();
    let mut ours = mapper();
    let error = block_on(ingest(&agent, &mut sink, &mut ours, request())).unwrap_err();
    assert_eq!(error, IngestError::Dropped { resubscribes: 2 });
    assert_eq!(error.code(), "agent_stream_dropped");
    assert!(!sink.0.is_empty());
    assert_eq!(agent.calls.borrow().len(), 3);
}

#[test]
fn a_json_answer_is_read_as_one_response() {
    let agent = FakeAgent::default();
    let reply = json!({"jsonrpc": "2.0", "id": 1, "result": {"message": {
        "messageId": "m_1", "role": "ROLE_AGENT", "parts": [{"text": "hello"}]}}});
    agent.scripts.borrow_mut().push_back(Script {
        status: 200,
        content_type: "application/json",
        chunks: vec![reply.to_string().into_bytes()],
        breaks: false,
    });
    let mut sink = Collect::default();
    let mut ours = mapper();
    let report = block_on(ingest(&agent, &mut sink, &mut ours, request())).unwrap();
    assert!(report.ended);
    let types: Vec<&str> = sink.0.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(
        types,
        [
            "RunStarted",
            "TextMessageStart",
            "TextMessageContent",
            "TextMessageEnd",
            "RunFinished"
        ]
    );

    let agent = FakeAgent::default();
    let error = json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32009, "message": "no"}});
    agent.scripts.borrow_mut().push_back(Script {
        status: 200,
        content_type: "application/json",
        chunks: vec![error.to_string().into_bytes()],
        breaks: false,
    });
    let error = block_on(ingest(
        &agent,
        &mut Collect::default(),
        &mut mapper(),
        request(),
    ))
    .unwrap_err();
    assert_eq!(
        error,
        IngestError::Rpc {
            code: -32009,
            message: "no".into()
        }
    );

    let agent = FakeAgent::default();
    agent.scripts.borrow_mut().push_back(Script {
        status: 502,
        content_type: "text/html",
        chunks: Vec::new(),
        breaks: false,
    });
    let error = block_on(ingest(
        &agent,
        &mut Collect::default(),
        &mut mapper(),
        request(),
    ))
    .unwrap_err();
    assert_eq!(error, IngestError::Status(502));
}

#[test]
fn the_sse_reader_joins_data_lines_and_skips_the_rest() {
    let text =
        ": a comment\r\nevent: message\r\ndata: one\r\ndata: two\r\n\r\nid: 3\ndata:three\n\n\n";
    for split in 1..text.len() {
        let mut reader = SseReader::new();
        let mut events = reader.feed(&text.as_bytes()[..split]).unwrap();
        events.extend(reader.feed(&text.as_bytes()[split..]).unwrap());
        assert_eq!(events, ["one\ntwo", "three"], "split at {split}");
    }
    let mut reader = SseReader::new();
    let big = vec![b'x'; a2a_edge::client::ingest::MAX_EVENT_BYTES + 1];
    assert!(reader.feed(&big).is_err());
}

#[test]
fn a_push_config_rides_along_with_a_plain_message() {
    let agent = FakeAgent::default();
    let reply = json!({"jsonrpc": "2.0", "id": 1, "result": {"task": {
        "id": "rt_1", "contextId": "rc_1", "status": {"state": "TASK_STATE_WORKING"}}}});
    agent.scripts.borrow_mut().push_back(Script {
        status: 200,
        content_type: "application/json",
        chunks: vec![reply.to_string().into_bytes()],
        breaks: false,
    });
    let mut sink = Collect::default();
    let mut ours = mapper();
    let mut ask = request();
    ask.streaming = false;
    ask.max_resubscribes = 0;
    ask.push = Some(a2a_edge::client::push::config(
        "https://hub.example",
        "pcf_1",
        "smp_t",
    ));
    let report = block_on(ingest(&agent, &mut sink, &mut ours, ask)).unwrap();
    assert!(!report.ended && !report.paused, "{report:?}");
    assert_eq!(report.remote_task_id.as_deref(), Some("rt_1"));
    let calls = agent.calls.borrow();
    let (_, body) = &calls[0];
    assert_eq!(body["method"], "SendMessage");
    let push = &body["params"]["configuration"]["taskPushNotificationConfig"];
    assert_eq!(push["url"], "https://hub.example/a2a/push/pcf_1", "{body}");
    assert_eq!(push["token"], "smp_t");
}
