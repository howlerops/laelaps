//! Native tests of flows as A2A agents (M5C-012) over the real migrations, with a fake Flow DO
//! whose run states the tests set (the HTTP surface on the real engine is
//! `tests/flow_agent.rs`).

use std::cell::RefCell;
use std::collections::BTreeMap;

use a2a_edge::server::rpc::handle as rpc;
use protocol::a2a::rpc::Id;
use serde_json::{Map, Value, json};

use super::flows::{FlowBackend, FlowHost, FlowStream, flow_by_id, flow_for, is_flows_path};
use super::*;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};
use crate::auth::service::issue_session;
use protocol::mapping::flow_turn::FlowState;

const ORIGIN: &str = "https://hub.example";

const PLAN: &str = "flow: plan\ndescription: Plans a change\ninputs:\n  task: string\n  depth:\n    type: integer\n    default: 2\nsteps:\n  - id: brief\n    action: notify\n";

/// One `start` call: the run, the flow file and its inputs.
type Start = (String, String, Map<String, Value>);

/// Flow DOs in memory: the runs started and their states.
#[derive(Default)]
struct Host {
    starts: RefCell<Vec<Start>>,
    states: RefCell<BTreeMap<String, Value>>,
    cancels: RefCell<Vec<String>>,
    refuse_start: RefCell<bool>,
}

impl FlowHost for Host {
    async fn check(&self, flow: &str) -> Result<Value, ApiError> {
        if flow.contains("broken") {
            return Err(ApiError::invalid_request("steps: at least one step"));
        }
        Ok(json!({
            "flow": "plan",
            "description": "Plans a change",
            "inputs": {
                "task": {"type": "string", "required": true},
                "depth": {"type": "integer", "required": false, "default": 2},
            },
        }))
    }

    async fn start(
        &self,
        org_id: &str,
        run_id: &str,
        flow: &str,
        inputs: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        assert!(!org_id.is_empty(), "a run starts for the caller's org");
        if *self.refuse_start.borrow() {
            return Err(ApiError::invalid_request("input task is required"));
        }
        self.starts
            .borrow_mut()
            .push((run_id.to_owned(), flow.to_owned(), inputs.clone()));
        self.states
            .borrow_mut()
            .entry(run_id.to_owned())
            .or_insert_with(|| state(run_id, "running", inputs, &[]));
        Ok(())
    }

    async fn state(&self, run_id: &str) -> Result<Option<Value>, ApiError> {
        Ok(self.states.borrow().get(run_id).cloned())
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ApiError> {
        self.cancels.borrow_mut().push(run_id.to_owned());
        let mut states = self.states.borrow_mut();
        if let Some(state) = states.get_mut(run_id)
            && state["status"] == "running"
        {
            state["status"] = json!("cancelled");
        }
        Ok(())
    }
}

/// A run's state as `Engine::state()` writes it: `rows` are `(step, status, output)`.
fn state(
    run_id: &str,
    status: &str,
    inputs: &Map<String, Value>,
    rows: &[(&str, &str, Value)],
) -> Value {
    json!({
        "run_id": run_id,
        "flow": "plan",
        "status": status,
        "inputs": inputs,
        "created_ms": T0,
        "updated_ms": T0 + 1000,
        "steps": rows.iter().map(|(step, status, output)| json!({
            "step_id": step,
            "iteration": 0,
            "attempt": 1,
            "status": status,
            "output": output,
            "idempotency_key": format!("{run_id}:{step}:0:1"),
        })).collect::<Vec<_>>(),
        "interrupts": [],
        "graph": [
            {"id": "brief", "path": "brief", "kind": "action", "status": "pending"},
            {"id": "plan", "path": "plan", "kind": "run", "status": "pending"},
        ],
    })
}

fn rows(db: &Fake, sql: &str) -> Vec<Row> {
    block_on(db.query(sql, &[])).expect("query")
}

struct World {
    db: Fake,
    host: Host,
    admin: String,
    member: String,
}

fn session(db: &Fake, owner: &Principal, role: &str) -> String {
    let body = json!({ "role": role, "display_name": role });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

fn world() -> World {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let member = session(&db, &owner, "member");
    World {
        db,
        host: Host::default(),
        admin,
        member,
    }
}

impl World {
    fn call(
        &self,
        bearer: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> Result<(u16, Value), ApiError> {
        block_on(async {
            let (caller, policy) = gate(&self.db, Some(bearer), false, method, path).await?;
            assert!(is_flows_path(path));
            flows::handle(
                &self.db, &self.host, &caller, &policy, method, &body, ORIGIN, T0, "req_t",
            )
            .await
        })
    }

    fn key(&self, name: &str) -> String {
        let (status, body) = block_on(async {
            let (caller, policy) = gate(&self.db, Some(&self.admin), false, "POST", "/v1/a2a/keys")
                .await
                .expect("gate");
            handle(
                &self.db,
                &caller,
                &policy,
                "POST",
                "/v1/a2a/keys",
                &json!({ "name": name }),
                ORIGIN,
                T0,
                "req_k",
            )
            .await
        })
        .expect("a key");
        assert_eq!(status, 201);
        body["secret"].as_str().expect("secret").to_owned()
    }

    fn publish(&self, name: &str) -> String {
        let (status, body) = self
            .call(
                &self.admin,
                "PUT",
                &format!("/v1/a2a/flows/{name}"),
                json!({ "flow": PLAN, "input": "task", "inputs": { "depth": 3 } }),
            )
            .expect("publish");
        assert_eq!(status, 201, "{body}");
        body["flow"]["id"].as_str().expect("flow id").to_owned()
    }

    fn rpc(&self, secret: &str, flow_id: &str, body: Value) -> Value {
        block_on(async {
            let key = authenticate_key(&self.db, Some(&format!("Bearer {secret}")), T0).await?;
            let flow = flow_for(&self.db, &key, flow_id).await?;
            let mut backend = FlowBackend {
                db: &self.db,
                host: &self.host,
                key: &key,
                flow: &flow,
                now_ms: T0,
            };
            Ok::<_, ApiError>(rpc(&mut backend, Some("1.0"), body.to_string().as_bytes()).await)
        })
        .expect("rpc")
    }
}

fn call(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

fn send(message_id: &str, parts: Value) -> Value {
    call(
        "SendMessage",
        json!({ "message": { "messageId": message_id, "role": "ROLE_USER", "parts": parts } }),
    )
}

#[test]
fn flows_are_published_checked_listed_carded_and_deleted() {
    let w = world();
    // Members list; only admins publish.
    let refused = w
        .call(
            &w.member,
            "PUT",
            "/v1/a2a/flows/plan",
            json!({ "flow": PLAN }),
        )
        .unwrap_err();
    assert_eq!(refused.status, 403);
    let id = w.publish("plan");
    assert!(id.starts_with("afl_"));

    // The Flow DO's check refuses a broken file; inputs are checked against the flow's.
    for (body, needle) in [
        (
            json!({ "flow": "flow: broken\n" }),
            "the flow file is refused",
        ),
        (
            json!({ "flow": PLAN, "input": "depth" }),
            "not a string input",
        ),
        (json!({ "flow": PLAN, "input": "nope" }), "no input nope"),
        (
            json!({ "flow": PLAN, "inputs": { "nope": 1 } }),
            "no input nope",
        ),
        (
            json!({ "flow": PLAN, "input": "task", "inputs": { "task": "x" } }),
            "leave it out",
        ),
        (json!({ "flow": PLAN, "extra": 1 }), "unknown field extra"),
        (json!({}), "flow (the flow file, YAML) is required"),
    ] {
        let error = w
            .call(&w.admin, "PUT", "/v1/a2a/flows/other", body)
            .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.message.contains(needle), "{}", error.message);
    }

    // A second PUT updates in place.
    let (status, body) = w
        .call(
            &w.admin,
            "PUT",
            "/v1/a2a/flows/plan",
            json!({ "flow": PLAN, "description": "Plans", "input": "task" }),
        )
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(body["flow"]["id"], json!(id));
    assert_eq!(body["flow"]["description"], json!("Plans"));

    let (_, list) = w
        .call(&w.member, "GET", "/v1/a2a/flows", Value::Null)
        .unwrap();
    assert_eq!(list["flows"].as_array().unwrap().len(), 1);
    assert_eq!(list["flows"][0]["flow_name"], json!("plan"));
    assert_eq!(
        list["flows"][0]["card_url"],
        json!(format!(
            "{ORIGIN}/a2a/flows/{id}/.well-known/agent-card.json"
        ))
    );

    let flow = block_on(flow_by_id(&w.db, &id)).unwrap().unwrap();
    let card = flow.card(ORIGIN);
    assert_eq!(card["name"], json!("plan"));
    assert_eq!(card["capabilities"]["streaming"], json!(true));
    assert_ne!(card["capabilities"]["pushNotifications"], json!(true));
    assert_eq!(card["skills"][0]["id"], json!("flow.plan"));

    let rows = rows(
        &w.db,
        "SELECT action FROM audit_log WHERE action LIKE 'a2a_flow.%' ORDER BY id",
    );
    assert_eq!(rows.len(), 2);

    let (_, deleted) = w
        .call(&w.admin, "DELETE", "/v1/a2a/flows/plan", Value::Null)
        .unwrap();
    assert_eq!(deleted["deleted"], json!("plan"));
    assert_eq!(
        w.call(&w.admin, "DELETE", "/v1/a2a/flows/plan", Value::Null)
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn send_message_starts_a_run_and_get_task_projects_its_steps() {
    let w = world();
    let id = w.publish("plan");
    let secret = w.key("client");

    let answer = w.rpc(
        &secret,
        &id,
        send(
            "m1",
            json!([{ "text": "add a cache" }, { "data": { "depth": 5, "extra": true } }]),
        ),
    );
    let task = &answer["result"]["task"];
    assert_eq!(
        task["status"]["state"],
        json!("TASK_STATE_WORKING"),
        "{answer}"
    );
    let task_id = task["id"].as_str().unwrap().to_owned();
    let run_id = task["contextId"].as_str().unwrap().to_owned();
    assert!(task_id.starts_with("tk_") && run_id.starts_with("fr_"));
    {
        let starts = w.host.starts.borrow();
        assert_eq!(starts.len(), 1);
        let (run, flow, inputs) = &starts[0];
        assert_eq!(run, &run_id);
        assert_eq!(flow, PLAN);
        // Defaults, then data, then the text in the text input.
        assert_eq!(
            Value::Object(inputs.clone()),
            json!({ "depth": 5, "extra": true, "task": "add a cache" })
        );
    }

    // A retry starts nothing new and answers the same task.
    let again = w.rpc(&secret, &id, send("m1", json!([{ "text": "add a cache" }])));
    assert_eq!(again["result"]["task"]["id"], json!(task_id));
    assert_eq!(w.host.starts.borrow()[1].0, run_id);
    assert_eq!(
        rows(&w.db, "SELECT task_id FROM a2a_tasks").len(),
        1,
        "one task"
    );

    // The run goes on: a step that succeeded is an artifact; the run's end completes the task.
    let inputs = w.host.starts.borrow()[0].2.clone();
    w.host.states.borrow_mut().insert(
        run_id.clone(),
        state(
            &run_id,
            "succeeded",
            &inputs,
            &[
                ("brief", "succeeded", json!({ "sent": "add a cache" })),
                ("plan", "succeeded", json!({ "plan": ["a", "b"] })),
            ],
        ),
    );
    let got = w.rpc(
        &secret,
        &id,
        call("GetTask", json!({ "id": task_id, "historyLength": 1 })),
    );
    let task = &got["result"];
    assert_eq!(
        task["status"]["state"],
        json!("TASK_STATE_COMPLETED"),
        "{got}"
    );
    let artifacts = task["artifacts"].as_array().unwrap();
    assert_eq!(artifacts.len(), 2);
    assert_eq!(artifacts[0]["artifactId"], json!("step:brief"));
    assert_eq!(artifacts[1]["artifactId"], json!("step:plan"));
    assert_eq!(
        artifacts[1]["parts"][0]["data"],
        json!({ "plan": ["a", "b"] })
    );

    // Listed for this flow.
    let listed = w.rpc(
        &secret,
        &id,
        call("ListTasks", json!({ "includeArtifacts": true })),
    );
    assert_eq!(listed["result"]["tasks"][0]["id"], json!(task_id));
    assert_eq!(listed["result"]["totalSize"], json!(1));
}

#[test]
fn send_message_refusals_are_json_rpc_errors() {
    let w = world();
    let id = w.publish("plan");
    let secret = w.key("client");
    let cases = [
        (
            call(
                "SendMessage",
                json!({ "message": { "messageId": "c", "role": "ROLE_USER", "contextId": "fr_x", "parts": [{ "text": "x" }] } }),
            ),
            -32004,
        ),
        (
            call(
                "SendMessage",
                json!({ "message": { "messageId": "t", "role": "ROLE_USER", "taskId": "tk_x", "parts": [{ "text": "x" }] } }),
            ),
            -32001,
        ),
        (
            send(
                "u",
                json!([{ "url": "https://x.example/a", "mediaType": "text/plain" }]),
            ),
            -32005,
        ),
        (send("d", json!([{ "data": [1, 2] }])), -32602),
        (send("e", json!([{ "text": "   " }])), -32602),
        (send("s", json!([{ "data": { "task": "x" } }])), -32602),
        (
            call(
                "SendMessage",
                json!({
                    "message": { "messageId": "p", "role": "ROLE_USER", "parts": [{ "text": "x" }] },
                    "configuration": { "taskPushNotificationConfig": { "url": "https://hook.example/a" } },
                }),
            ),
            -32003,
        ),
    ];
    for (body, code) in cases {
        let answer = w.rpc(&secret, &id, body.clone());
        assert_eq!(answer["error"]["code"], json!(code), "{body} -> {answer}");
    }
    assert!(w.host.starts.borrow().is_empty());

    // A start the engine refuses records no task.
    *w.host.refuse_start.borrow_mut() = true;
    let answer = w.rpc(&secret, &id, send("r", json!([{ "text": "x" }])));
    assert_eq!(answer["error"]["code"], json!(-32602), "{answer}");
    assert!(rows(&w.db, "SELECT task_id FROM a2a_tasks").is_empty());

    // A flow with no text input takes data only.
    let (_, body) = w
        .call(
            &w.admin,
            "PUT",
            "/v1/a2a/flows/data-only",
            json!({ "flow": PLAN }),
        )
        .unwrap();
    let data_only = body["flow"]["id"].as_str().unwrap().to_owned();
    *w.host.refuse_start.borrow_mut() = false;
    let answer = w.rpc(&secret, &data_only, send("x", json!([{ "text": "x" }])));
    assert_eq!(answer["error"]["code"], json!(-32602));
    let answer = w.rpc(
        &secret,
        &data_only,
        send("y", json!([{ "data": { "task": "x" } }])),
    );
    assert!(answer["result"]["task"]["id"].is_string(), "{answer}");
}

#[test]
fn another_orgs_key_does_not_reach_a_flow() {
    let w = world();
    let id = w.publish("plan");
    let other = seed_org(&w.db, "org_b", "usr_b");
    let other_admin = session(&w.db, &other, "admin");
    let (_, body) = block_on(async {
        let (caller, policy) = gate(&w.db, Some(&other_admin), false, "POST", "/v1/a2a/keys")
            .await
            .unwrap();
        handle(
            &w.db,
            &caller,
            &policy,
            "POST",
            "/v1/a2a/keys",
            &json!({ "name": "b" }),
            ORIGIN,
            T0,
            "req_b",
        )
        .await
    })
    .unwrap();
    let secret = body["secret"].as_str().unwrap();
    let error = block_on(async {
        let key = authenticate_key(&w.db, Some(&format!("Bearer {secret}")), T0).await?;
        flow_for(&w.db, &key, &id).await
    })
    .unwrap_err();
    assert_eq!(error.status, 404);
}

#[test]
fn cancel_task_cancels_the_run_and_is_idempotent() {
    let w = world();
    let id = w.publish("plan");
    let secret = w.key("client");
    let answer = w.rpc(&secret, &id, send("m1", json!([{ "text": "go" }])));
    let task_id = answer["result"]["task"]["id"].as_str().unwrap().to_owned();
    let cancelled = w.rpc(&secret, &id, call("CancelTask", json!({ "id": task_id })));
    assert_eq!(
        cancelled["result"]["status"]["state"],
        json!("TASK_STATE_CANCELED"),
        "{cancelled}"
    );
    let again = w.rpc(&secret, &id, call("CancelTask", json!({ "id": task_id })));
    assert_eq!(
        again["result"]["status"]["state"],
        json!("TASK_STATE_CANCELED")
    );
    assert_eq!(w.host.cancels.borrow().len(), 1);
    let missing = w.rpc(&secret, &id, call("CancelTask", json!({ "id": "tk_nope" })));
    assert_eq!(missing["error"]["code"], json!(-32001));
}

fn frames(text: &str) -> Vec<Value> {
    text.split("\n\n")
        .filter_map(|frame| frame.strip_prefix("data: "))
        .map(|data| serde_json::from_str::<Value>(data).expect("a frame")["result"].clone())
        .collect()
}

#[test]
fn a_stream_sends_the_task_then_step_artifacts_and_updates_until_the_run_ends() {
    let inputs: Map<String, Value> = json!({ "task": "go" }).as_object().unwrap().clone();
    let author = Actor {
        kind: protocol::tunnel::ActorKind::Agent,
        id: "a2k_1".to_owned(),
        name: None,
        device_id: None,
    };
    let mut stream = FlowStream::new(Id::Num(7), "tk_1", "fr_1", author, None);
    let parse = |value: Value| serde_json::from_value::<FlowState>(value).unwrap();

    let first = stream.read(
        &parse(state("fr_1", "running", &inputs, &[])),
        "2026-12-16T00:00:00.000Z",
    );
    let first = frames(&first);
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0]["task"]["status"]["state"],
        json!("TASK_STATE_WORKING")
    );
    assert!(!stream.done());

    // Nothing changed: nothing sent.
    assert!(
        stream
            .read(&parse(state("fr_1", "running", &inputs, &[])), "t")
            .is_empty()
    );

    let step = stream.read(
        &parse(state(
            "fr_1",
            "running",
            &inputs,
            &[("brief", "succeeded", json!({ "sent": "go" }))],
        )),
        "2026-12-16T00:00:01.000Z",
    );
    let step = frames(&step);
    assert_eq!(
        step[0]["artifactUpdate"]["artifact"]["artifactId"],
        json!("step:brief")
    );
    assert!(
        step.iter().any(
            |f| f["statusUpdate"]["status"]["message"]["parts"][0]["data"]["type"]
                == json!("StepFinished")
                || f.get("statusUpdate").is_some()
        ),
        "{step:?}"
    );

    let end = stream.read(
        &parse(state(
            "fr_1",
            "succeeded",
            &inputs,
            &[
                ("brief", "succeeded", json!({ "sent": "go" })),
                ("plan", "succeeded", json!({ "plan": [] })),
            ],
        )),
        "2026-12-16T00:00:02.000Z",
    );
    let end = frames(&end);
    assert_eq!(
        end[0]["artifactUpdate"]["artifact"]["artifactId"],
        json!("step:plan")
    );
    let last = end.last().unwrap();
    assert_eq!(
        last["statusUpdate"]["status"]["state"],
        json!("TASK_STATE_COMPLETED"),
        "{end:?}"
    );
    assert!(stream.done());
    // Every update has its number.
    assert!(
        end.iter()
            .filter_map(|f| f.get("statusUpdate"))
            .all(|u| u["metadata"]["ext/seq"].is_u64())
    );
}

#[test]
fn a_stream_without_our_extension_sends_no_flow_parts() {
    let inputs: Map<String, Value> = json!({ "task": "go" }).as_object().unwrap().clone();
    let author = Actor {
        kind: protocol::tunnel::ActorKind::Agent,
        id: "a2k_1".to_owned(),
        name: None,
        device_id: None,
    };
    let mut stream =
        FlowStream::new(Id::Num(1), "tk_1", "fr_1", author, None).with_extensions(false);
    let parse = |value: Value| serde_json::from_value::<FlowState>(value).unwrap();
    stream.read(&parse(state("fr_1", "running", &inputs, &[])), "t");
    let text = stream.read(
        &parse(state(
            "fr_1",
            "running",
            &inputs,
            &[("brief", "succeeded", json!({ "sent": "go" }))],
        )),
        "t",
    );
    assert!(
        !text.contains("StepStarted") && !text.contains("StepFinished"),
        "{text}"
    );
    assert!(text.contains("step:brief"));
}
