//! Native tests of the push webhook and its consumer, over the real migrations.

use protocol::mapping::a2a_turn::Ingested;
use protocol::tunnel::{Actor, ActorKind};
use serde_json::{Value, json};

use super::*;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};

#[derive(Default)]
struct Collect {
    events: Vec<Ingested>,
    fail: bool,
}

impl Sink for Collect {
    async fn append(&mut self, events: Vec<Ingested>) -> Result<(), String> {
        if self.fail {
            return Err("thread down".into());
        }
        self.events.extend(events);
        Ok(())
    }
}

fn mapper() -> A2aTurn {
    let agent = Actor {
        kind: ActorKind::Agent,
        id: "agt_b".into(),
        name: Some("outside".into()),
        device_id: None,
    };
    A2aTurn::new("tk_1", agent, "2026-12-17T00:00:00.000Z")
}

fn item(value: Value) -> StreamResponse {
    serde_json::from_value(value).expect("an item")
}

fn task(id: &str, state: &str) -> StreamResponse {
    item(json!({ "task": { "id": id, "contextId": "rc", "status": { "state": state } } }))
}

fn status(id: &str, state: &str, text: Option<&str>) -> StreamResponse {
    let mut status = json!({ "state": state });
    if let Some(text) = text {
        status["message"] = json!({ "messageId": format!("m_{state}"), "role": "ROLE_AGENT",
            "parts": [{ "text": text }] });
    }
    item(json!({ "statusUpdate": { "taskId": id, "contextId": "rc", "status": status } }))
}

fn setup() -> (Fake, NewConfig) {
    let db = Fake::new();
    seed_org(&db, "org_a", "usr_a");
    let config = block_on(create(&db, "org_a", "agt_b", "th_1", "tk_1", &mapper(), T0)).unwrap();
    (db, config)
}

fn body(item: &StreamResponse) -> Vec<u8> {
    serde_json::to_vec(item).unwrap()
}

#[test]
fn the_route() {
    assert_eq!(push_target("POST", "/a2a/push/pcf_1"), Some("pcf_1"));
    assert_eq!(push_target("GET", "/a2a/push/pcf_1"), None);
    assert_eq!(push_target("POST", "/a2a/push/"), None);
    assert_eq!(push_target("POST", "/a2a/push/a/b"), None);
    assert_eq!(push_target("POST", "/a2a/agents/x"), None);
}

#[test]
fn the_webhook_checks_the_token_and_the_body() {
    let (db, config) = setup();
    assert!(config.token.starts_with("smp_"));
    let stored = db.rows("SELECT token_hash FROM a2a_push_configs");
    assert_ne!(
        stored[0]["token_hash"],
        config.token.as_str(),
        "only the hash is kept"
    );

    let push = body(&status("rt_1", "TASK_STATE_WORKING", None));
    let ok = block_on(accept(&db, &config.id, Some(&config.token), &push)).unwrap();
    assert_eq!(ok.agent_id, "agt_b");
    assert_eq!(ok.queued.config_id, config.id);

    let wrong = block_on(accept(&db, &config.id, Some("smp_nope"), &push)).unwrap_err();
    assert_eq!(wrong.status, 401);
    let missing = block_on(accept(&db, &config.id, None, &push)).unwrap_err();
    assert_eq!(missing.status, 401);
    let unknown = block_on(accept(&db, "pcf_x", Some(&config.token), &push)).unwrap_err();
    assert_eq!(unknown.status, 404);
    let garbage = block_on(accept(&db, &config.id, Some(&config.token), b"{}")).unwrap_err();
    assert_eq!(garbage.status, 400);
    let big = vec![b' '; MAX_PUSH_BYTES + 1];
    let too_large = block_on(accept(&db, &config.id, Some(&config.token), &big)).unwrap_err();
    assert_eq!(
        too_large.status, 413,
        "a push has to fit in one Queue message"
    );

    block_on(close(&db, &config.id, T0 + 1)).unwrap();
    let closed = block_on(accept(&db, &config.id, Some(&config.token), &push)).unwrap_err();
    assert_eq!(closed.status, 410);
    assert_eq!(closed.code, "push_closed");
}

#[test]
fn pushes_wait_for_the_first_answer_then_append_once_and_close_at_the_end() {
    let (db, config) = setup();
    let mut sink = Collect::default();
    let first = status("rt_1", "TASK_STATE_WORKING", Some("on it"));

    // Before the ask read the agent's answer: the Queue retries.
    let early = block_on(load(&db, &config.id)).unwrap().unwrap();
    let outcome = block_on(apply(&db, &early, &mut sink, &first, T0)).unwrap();
    assert!(matches!(outcome, Outcome::Retry(_)), "{outcome:?}");
    assert!(sink.events.is_empty());

    // The ask read the agent's first answer (its task, working).
    let mut asked = mapper();
    let opened = asked.push(&task("rt_1", "TASK_STATE_WORKING"));
    assert!(!opened.is_empty());
    block_on(ready(&db, &config.id, &asked, T0 + 1)).unwrap();

    let now = block_on(load(&db, &config.id)).unwrap().unwrap();
    assert_eq!(now.remote_task_id.as_deref(), Some("rt_1"));
    let outcome = block_on(apply(&db, &now, &mut sink, &first, T0 + 2)).unwrap();
    let Outcome::Applied { events, ended } = outcome else {
        panic!("{outcome:?}")
    };
    assert!(events > 0 && !ended);
    let after_first = sink.events.len();

    // The same push again adds nothing; a push about another task is dropped.
    let now = block_on(load(&db, &config.id)).unwrap().unwrap();
    let again = block_on(apply(&db, &now, &mut sink, &first, T0 + 3)).unwrap();
    assert_eq!(
        again,
        Outcome::Applied {
            events: 0,
            ended: false
        }
    );
    let now = block_on(load(&db, &config.id)).unwrap().unwrap();
    let foreign = status("rt_other", "TASK_STATE_COMPLETED", None);
    assert_eq!(
        block_on(apply(&db, &now, &mut sink, &foreign, T0 + 4)).unwrap(),
        Outcome::Dropped("foreign")
    );
    assert_eq!(sink.events.len(), after_first);

    // A stale reader (another push saved since) is told to retry.
    let stale = now.clone();
    let done = status("rt_1", "TASK_STATE_COMPLETED", Some("done"));
    let fresh = block_on(load(&db, &config.id)).unwrap().unwrap();
    let outcome = block_on(apply(&db, &fresh, &mut sink, &done, T0 + 5)).unwrap();
    assert!(
        matches!(outcome, Outcome::Applied { ended: true, .. }),
        "{outcome:?}"
    );
    let types: Vec<&str> = sink.events.iter().map(|e| e.event.type_name()).collect();
    assert_eq!(types.last(), Some(&"RunFinished"), "{types:?}");
    let raced = block_on(apply(&db, &stale, &mut Collect::default(), &done, T0 + 6)).unwrap();
    assert!(matches!(raced, Outcome::Retry(_)), "{raced:?}");

    // The task ended: the token no longer works and later pushes are dropped.
    let closed = block_on(accept(&db, &config.id, Some(&config.token), &body(&done)));
    assert_eq!(closed.unwrap_err().status, 410);
    let now = block_on(load(&db, &config.id)).unwrap().unwrap();
    assert!(now.closed);
    assert_eq!(
        block_on(apply(&db, &now, &mut sink, &done, T0 + 7)).unwrap(),
        Outcome::Dropped("closed")
    );
}

#[test]
fn a_failed_append_saves_nothing() {
    let (db, config) = setup();
    let mut asked = mapper();
    asked.push(&task("rt_1", "TASK_STATE_WORKING"));
    block_on(ready(&db, &config.id, &asked, T0)).unwrap();
    let now = block_on(load(&db, &config.id)).unwrap().unwrap();
    let push = status("rt_1", "TASK_STATE_COMPLETED", Some("done"));
    let mut down = Collect {
        fail: true,
        ..Collect::default()
    };
    assert!(block_on(apply(&db, &now, &mut down, &push, T0 + 1)).is_err());
    let after = block_on(load(&db, &config.id)).unwrap().unwrap();
    assert_eq!(after.pushes, 0);
    assert!(!after.closed);
    let mut sink = Collect::default();
    let outcome = block_on(apply(&db, &after, &mut sink, &push, T0 + 2)).unwrap();
    assert!(
        matches!(outcome, Outcome::Applied { ended: true, .. }),
        "{outcome:?}"
    );
}

#[test]
fn an_ask_that_ends_at_once_closes_its_config() {
    let (db, config) = setup();
    let mut asked = mapper();
    asked.push(&task("rt_1", "TASK_STATE_COMPLETED"));
    assert!(asked.ended());
    block_on(ready(&db, &config.id, &asked, T0)).unwrap();
    let push = body(&status("rt_1", "TASK_STATE_COMPLETED", None));
    let closed = block_on(accept(&db, &config.id, Some(&config.token), &push)).unwrap_err();
    assert_eq!(closed.status, 410);
}
