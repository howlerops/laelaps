//! A waiting message handed to the agent in the middle of its task (`threads::steer`): it reaches
//! the agent once, as a steer or as a prompt of its own, whatever comes back and in what order.

use protocol::tunnel::{Actor, ActorKind};
use protocol::turn_event::{Envelope, Event, format_timestamp};
use serde_json::{Value, json};

use super::api::{self, ApiRequest, ApiResponse};
use super::{MemoryStore, ThreadCore};

const NOW: u64 = 1_793_138_403_000;

struct Thread {
    core: ThreadCore<MemoryStore>,
    calls: u32,
}

impl Thread {
    /// A thread whose agent works on `tk_1`.
    fn working() -> Self {
        let core = ThreadCore::open("th_1", MemoryStore::new()).expect("open");
        let mut t = Self { core, calls: 0 };
        assert_eq!(t.send("tk_1", "go", true).body["status"], "started");
        t.run("tk_1", json!({ "type": "RunStarted", "reason": "prompt" }));
        t
    }

    fn call(&mut self, method: &str, path: &str, body: Value) -> ApiResponse {
        self.calls += 1;
        let request = ApiRequest {
            method: method.to_owned(),
            path: format!("/v1/threads/th_1{path}"),
            query: Vec::new(),
            actor: Some(Actor {
                kind: ActorKind::User,
                id: "usr_1".to_owned(),
                name: None,
                device_id: None,
            }),
            idempotency_key: Some(format!("idk_{}", self.calls)),
            body,
            dev_fixtures: false,
        };
        api::handle(&mut self.core, &request, NOW)
    }

    fn send(&mut self, task: &str, text: &str, now: bool) -> ApiResponse {
        self.send_parts(task, json!([{ "type": "text", "text": text }]), now)
    }

    fn send_parts(&mut self, task: &str, parts: Value, now: bool) -> ApiResponse {
        let body = json!({
            "task_id": task, "message_id": format!("msg_{task}"), "parts": parts, "now": now,
        });
        let reply = self.call("POST", "/prompts", body);
        assert_eq!(reply.status, 202, "{:?}", reply.body);
        reply
    }

    fn event(&mut self, task: Option<&str>, run: Option<String>, event: Value) {
        let event: Event = serde_json::from_value(event).expect("an event");
        let task = task.map(str::to_owned);
        let envelope = Envelope::new("th_1", task, run, format_timestamp(NOW), event);
        self.core.append(envelope, NOW).expect("append accepted");
    }

    fn run(&mut self, task: &str, event: Value) {
        self.event(Some(task), Some(format!("run_{task}")), event);
    }

    fn ends(&mut self, task: &str) {
        self.run(
            task,
            json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
        );
    }

    /// The runner's word that the agent has the message of `task`.
    fn delivered(&mut self, task: &str, into: &str) {
        self.event(
            None,
            None,
            json!({ "type": "Custom", "name": "steer_delivered", "value": {
                "task_id": into, "message_id": format!("msg_{task}"),
                "parts": [], "author": { "kind": "user", "id": "usr_1" } } }),
        );
    }

    /// The Machine DO's word that a command was refused.
    fn refused(&mut self, command: &Value, code: &str) {
        let value = json!({ "command": command["idempotency_key"], "code": code });
        self.event(
            None,
            None,
            json!({ "type": "Custom", "name": "steer_refused", "value": value }),
        );
    }

    /// Every command so far of `kind`.
    fn commands(&mut self, kind: &str) -> Vec<Value> {
        self.core
            .pending_commands(100)
            .expect("commands")
            .into_iter()
            .filter(|command| command["command"]["kind"] == kind)
            .collect()
    }

    /// The tasks a prompt command started, in order.
    fn prompted(&mut self) -> Vec<Value> {
        self.commands("prompt")
            .iter()
            .map(|c| c["command"]["task_id"].clone())
            .collect()
    }

    /// `(task, on its way)` of each waiting message, as clients read it.
    fn waiting(&self) -> Vec<(String, bool)> {
        let states = self.core.states_at(self.core.head_seq()).expect("states");
        states["thread"]["pending_tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let task = p["task_id"].as_str().expect("task").to_owned();
                (task, p["sending"] == true)
            })
            .collect()
    }
}

fn one(task: &str, sending: bool) -> Vec<(String, bool)> {
    vec![(task.to_owned(), sending)]
}

#[test]
fn a_message_the_agent_takes_leaves_the_queue_and_is_never_a_prompt() {
    let mut t = Thread::working();
    let reply = t.send("tk_2", "use tabs", true);
    assert_eq!(
        reply.body,
        json!({ "task_id": "tk_2", "status": "pending", "position": 1, "sending": true })
    );
    assert_eq!(t.waiting(), one("tk_2", true));
    let steers = t.commands("steer");
    assert_eq!(steers.len(), 1);
    let command = &steers[0]["command"];
    assert_eq!(command["task_id"], "tk_1");
    assert_eq!(command["message_id"], "msg_tk_2");
    assert_eq!(command["parts"][0]["text"], "use tabs");
    // It can't be taken back while the agent may be reading it.
    let remove = t.call("DELETE", "/pending/tk_2", Value::Null);
    assert_eq!(
        (remove.status, &remove.body["error"]),
        (409, &json!("being_sent"))
    );

    t.delivered("tk_2", "tk_1");
    assert_eq!(t.waiting(), []);
    // Said again (a retransmit), or refused after all: nothing.
    t.delivered("tk_2", "tk_1");
    t.refused(&steers[0], "invalid");
    t.ends("tk_1");
    assert_eq!(t.prompted(), ["tk_1"]);
    assert_eq!(t.commands("steer").len(), 1);
    // Its id is used up, so a retry of the app does not send it once more.
    let again = json!({ "task_id": "tk_2", "parts": [{ "type": "text", "text": "use tabs" }] });
    assert_eq!(t.call("POST", "/prompts", again).status, 400);
}

#[test]
fn a_refused_message_waits_for_its_turn_and_is_sent_once() {
    let mut t = Thread::working();
    t.send("tk_2", "use tabs", true);
    let steer = t.commands("steer").remove(0);
    t.refused(&steer, "invalid");
    assert_eq!(t.waiting(), one("tk_2", false));
    assert_eq!(t.prompted(), ["tk_1"], "the task goes on");
    t.ends("tk_1");
    assert_eq!(t.prompted(), ["tk_1", "tk_2"]);
    assert_eq!(t.waiting(), []);
}

#[test]
fn a_task_that_ends_without_a_word_starts_the_message_and_a_late_refusal_changes_nothing() {
    let mut t = Thread::working();
    t.send("tk_2", "use tabs", true);
    t.send("tk_3", "and tests", true);
    let steers = t.commands("steer");
    assert_eq!(steers.len(), 2, "both are on their way, in order");
    t.ends("tk_1");
    assert_eq!(t.prompted(), ["tk_1", "tk_2"]);
    assert_eq!(t.waiting(), one("tk_3", false));
    for steer in &steers {
        t.refused(steer, "invalid");
    }
    assert_eq!(t.waiting(), one("tk_3", false));
    t.run("tk_2", json!({ "type": "RunStarted", "reason": "prompt" }));
    t.ends("tk_2");
    assert_eq!(t.prompted(), ["tk_1", "tk_2", "tk_3"]);
}

#[test]
fn an_agent_that_takes_no_message_is_not_asked_again_in_the_same_task() {
    let mut t = Thread::working();
    t.send("tk_2", "use tabs", true);
    let steer = t.commands("steer").remove(0);
    t.refused(&steer, "unsupported");
    let reply = t.send("tk_3", "and tests", true);
    assert_eq!(reply.body["sending"], Value::Null);
    assert_eq!(t.commands("steer").len(), 1);
    // The person may still press for it.
    assert_eq!(t.call("POST", "/pending/tk_3/now", Value::Null).status, 202);
    assert_eq!(t.commands("steer").len(), 2);
}

#[test]
fn a_message_goes_by_itself_only_after_those_before_it() {
    let mut t = Thread::working();
    // Without `now` (an agent's prompt, an older app) a message waits for its turn.
    t.send("tk_2", "first", false);
    let third = t.send("tk_3", "second", true);
    assert_eq!(third.body["sending"], Value::Null);
    assert!(t.commands("steer").is_empty());
    // Pressed: that one goes now, once.
    for _ in 0..2 {
        let pressed = t.call("POST", "/pending/tk_3/now", Value::Null);
        assert_eq!(
            (pressed.status, &pressed.body["status"]),
            (202, &json!("sending"))
        );
    }
    assert_eq!(t.commands("steer").len(), 1);
    t.delivered("tk_3", "tk_1");
    assert_eq!(t.waiting(), one("tk_2", false));
}

#[test]
fn files_and_commands_wait_for_a_turn_of_their_own() {
    let mut t = Thread::working();
    let photo = json!([{ "type": "text", "text": "this" }, { "type": "file", "name": "a.png",
        "mime_type": "image/png", "url": "https://files.example/a.png" }]);
    assert_eq!(
        t.send_parts("tk_2", photo, true).body["sending"],
        Value::Null
    );
    assert_eq!(t.call("POST", "/pending/tk_2/now", Value::Null).status, 400);
    assert_eq!(t.call("DELETE", "/pending/tk_2", Value::Null).status, 204);
    assert_eq!(
        t.send("tk_3", "/compact", true).body["sending"],
        Value::Null
    );
    assert!(t.commands("steer").is_empty());
}

#[test]
fn nothing_is_offered_to_a_task_that_is_being_stopped_or_over() {
    let mut t = Thread::working();
    t.send("tk_2", "wait", false);
    let cancel = t.call("POST", "/cancel", json!({ "task_id": "tk_1" }));
    assert_eq!(cancel.status, 202);
    let late = t.call("POST", "/pending/tk_2/now", Value::Null);
    assert_eq!(
        (late.status, &late.body["error"]),
        (409, &json!("not_working"))
    );
    assert_eq!(t.send("tk_3", "more", true).body["sending"], Value::Null);
    t.run(
        "tk_1",
        json!({ "type": "RunError", "reason": "cancelled", "message": "stopped" }),
    );
    let started = t.call("POST", "/pending/tk_2/now", Value::Null);
    assert_eq!(
        (started.status, &started.body["error"]),
        (409, &json!("task_started"))
    );
    assert_eq!(t.call("POST", "/pending/tk_9/now", Value::Null).status, 404);
}

#[test]
fn a_caller_that_says_nothing_of_now_keeps_its_turn() {
    // An A2A agent or an AG-UI run waits for the run of its task.
    let mut t = Thread::working();
    let body = json!({ "task_id": "tk_2", "parts": [{ "type": "text", "text": "and this" }] });
    assert_eq!(t.call("POST", "/prompts", body).status, 202);
    t.send("tk_3", "mine", false);
    let states = t.core.states_at(t.core.head_seq()).expect("states");
    let waiting = &states["thread"]["pending_tasks"];
    assert_eq!(waiting[0]["now"], Value::Null);
    assert_eq!(waiting[1]["now"], true);
    let refused = t.call("POST", "/pending/tk_2/now", Value::Null);
    assert_eq!(refused.status, 400);
    assert_eq!(t.call("POST", "/pending/tk_3/now", Value::Null).status, 202);
    t.delivered("tk_3", "tk_1");
    t.ends("tk_1");
    assert_eq!(t.prompted(), ["tk_1", "tk_2"]);
}
