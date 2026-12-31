//! Native tests of the A2A edge over the real migrations, with fake Thread DOs (the HTTP surface
//! is `tests/a2a_basic.rs`).

use std::cell::RefCell;
use std::collections::BTreeMap;

use a2a_edge::server::rpc::handle as rpc;
use protocol::turn_event::Envelope;
use serde_json::{Value, json};

use super::*;
use crate::auth::service::issue_session;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};

const ORIGIN: &str = "https://hub.example";

/// Thread DOs in memory: each thread's create body, its prompts, and its log.
#[derive(Default)]
struct Fakes {
    created: RefCell<BTreeMap<String, (Value, Actor, String)>>,
    prompts: RefCell<Vec<(String, Value, String)>>,
    events: RefCell<BTreeMap<String, Vec<Envelope>>>,
    refuse: RefCell<bool>,
    cancels: RefCell<Vec<(String, String, String)>>,
    dropped: RefCell<std::collections::BTreeSet<String>>,
    spends: RefCell<BTreeMap<String, f64>>,
}

fn envelope(thread: &str, task: &str, seq: u64, event: Value) -> Envelope {
    serde_json::from_value(json!({
        "v": 1,
        "seq": seq,
        "thread_id": thread,
        "task_id": task,
        "run_id": format!("run_{task}"),
        "ts": format!("2026-12-16T00:00:{:02}.000Z", seq % 60),
        "event": event,
    }))
    .expect("an envelope")
}

impl Fakes {
    fn log(&self, thread: &str, task: &str, event: Value) {
        let mut events = self.events.borrow_mut();
        let log = events.entry(thread.to_owned()).or_default();
        let seq = log.len() as u64 + 1;
        log.push(envelope(thread, task, seq, event));
    }

    fn user_message(&self, thread: &str, prompt: &Value) {
        let task = prompt["task_id"].as_str().expect("task id");
        self.log(
            thread,
            task,
            json!({
                "type": "UserMessage",
                "message_id": prompt["message_id"],
                "parts": prompt["parts"],
                "author": { "kind": "agent", "id": "a2k" },
            }),
        );
    }
}

impl Threads for Fakes {
    async fn create(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        if *self.refuse.borrow() {
            return Err(ApiError::invalid_request("the machine is gone"));
        }
        self.created.borrow_mut().insert(
            thread_id.to_owned(),
            (body.clone(), actor.clone(), idempotency_key.to_owned()),
        );
        self.user_message(thread_id, &body["prompt"]);
        Ok(())
    }

    async fn prompt(
        &self,
        thread_id: &str,
        body: &Value,
        _actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        if *self.refuse.borrow() {
            return Err(ApiError::invalid_request("busy"));
        }
        self.prompts.borrow_mut().push((
            thread_id.to_owned(),
            body.clone(),
            idempotency_key.to_owned(),
        ));
        self.user_message(thread_id, body);
        Ok(())
    }

    async fn cancel(
        &self,
        thread_id: &str,
        task_id: &str,
        _actor: &Actor,
        idempotency_key: &str,
    ) -> Result<(), ApiError> {
        self.cancels.borrow_mut().push((
            thread_id.to_owned(),
            task_id.to_owned(),
            idempotency_key.to_owned(),
        ));
        Ok(())
    }

    async fn spend(&self, thread_id: &str) -> Result<f64, ApiError> {
        Ok(self.spends.borrow().get(thread_id).copied().unwrap_or(0.0))
    }

    async fn task_events(&self, thread_id: &str, task_id: &str) -> Result<TaskLog, ApiError> {
        let events = self
            .events
            .borrow()
            .get(thread_id)
            .map(|log| {
                log.iter()
                    .filter(|e| e.task_id.as_deref() == Some(task_id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        Ok(TaskLog {
            events,
            dropped: self.dropped.borrow().contains(task_id),
        })
    }
}

fn session(db: &Fake, owner: &Principal, role: &str) -> String {
    let body = json!({ "role": role, "display_name": role });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

struct World {
    db: Fake,
    threads: Fakes,
    admin: String,
    member: String,
}

fn machine(db: &Fake, id: &str, org: &str, capabilities: Option<&str>) {
    db.exec(&format!(
        "INSERT INTO machines (id, org_id, name, kind, credential_hash, capabilities) \
         VALUES ('{id}', '{org}', 'm', 'local', '{}', {})",
        "0".repeat(64),
        capabilities.map_or("NULL".to_owned(), |c| format!("'{c}'")),
    ));
}

const CAPS: &str = r#"{"host_mode":"daemon","harnesses":["omp","claude"],"max_sessions":4,"spawn":["none","worktree"]}"#;

fn world() -> World {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let member = session(&db, &owner, "member");
    machine(&db, "mch_a", "org_a", Some(CAPS));
    // The admin's own computer: only its person publishes what runs on it.
    db.exec(
        "UPDATE machines SET approved_by_user_id = (SELECT user_id FROM members \
         WHERE org_id = 'org_a' AND role = 'admin') WHERE id = 'mch_a'",
    );
    World {
        db,
        threads: Fakes::default(),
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
            handle(
                &self.db, &caller, &policy, method, path, &body, ORIGIN, T0, "req_t",
            )
            .await
        })
    }

    fn key(&self, name: &str) -> String {
        let (status, body) = self
            .call(&self.admin, "POST", "/v1/a2a/keys", json!({ "name": name }))
            .expect("a key");
        assert_eq!(status, 201);
        body["secret"].as_str().expect("secret").to_owned()
    }

    fn publish(&self, name: &str) -> String {
        let (_, body) = self
            .call(
                &self.admin,
                "PUT",
                &format!("/v1/a2a/agents/{name}"),
                json!({
                    "machine_id": "mch_a",
                    "harness": "omp",
                    "workspace": { "path": "/work/app" },
                    "description": "Fixes bugs in the app.",
                    "skills": [{ "id": "fix", "name": "Fix a bug", "tags": ["code"] }],
                }),
            )
            .expect("publish");
        body["agent"]["id"].as_str().expect("agent id").to_owned()
    }

    /// One JSON-RPC call to `agent_id` with `secret`, at `now`.
    fn rpc_at(
        &self,
        secret: &str,
        agent_id: &str,
        version: Option<&str>,
        body: Value,
        now: i64,
    ) -> Result<Value, ApiError> {
        block_on(async {
            let key = authenticate_key(&self.db, Some(&format!("Bearer {secret}")), now).await?;
            let agent = agent_for(&self.db, &key, agent_id).await?;
            let mut backend = AgentBackend {
                db: &self.db,
                threads: &self.threads,
                key: &key,
                agent: &agent,
                now_ms: now,
                urls: &a2a_edge::client::registry::UrlPolicy {
                    allow_loopback: false,
                    relayed: None,
                },
            };
            Ok(rpc(&mut backend, version, body.to_string().as_bytes()).await)
        })
    }

    fn rpc(&self, secret: &str, agent_id: &str, body: Value) -> Value {
        self.rpc_at(secret, agent_id, Some("1.0"), body, T0)
            .expect("rpc")
    }
}

fn send(message_id: &str, text: &str, context: Option<&str>) -> Value {
    let mut message = json!({
        "messageId": message_id,
        "role": "ROLE_USER",
        "parts": [{ "text": text }],
    });
    if let Some(context) = context {
        message["contextId"] = json!(context);
    }
    json!({ "jsonrpc": "2.0", "id": 1, "method": "SendMessage", "params": { "message": message } })
}

fn get(task: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": 2, "method": "GetTask", "params": { "id": task } })
}

fn rows(db: &Fake, sql: &str) -> Vec<Row> {
    block_on(db.query(sql, &[])).expect("query")
}

#[test]
fn keys_are_made_listed_and_revoked_by_admins() {
    let w = world();
    let secret = w.key("ci");
    assert!(secret.starts_with("sma_") && secret.len() == 68);
    let stored = rows(&w.db, "SELECT key_hash, prefix FROM a2a_keys");
    assert_eq!(text(&stored[0], "key_hash").unwrap(), hash_token(&secret));
    assert_eq!(text(&stored[0], "prefix").unwrap(), &secret[..12]);

    let (_, listed) = w
        .call(&w.admin, "GET", "/v1/a2a/keys", Value::Null)
        .unwrap();
    let key = &listed["keys"][0];
    assert_eq!(key["name"], "ci");
    assert!(key.get("secret").is_none(), "the secret is shown once");
    assert!(!listed.to_string().contains(&secret));

    // A second key with the same name is a conflict; a member may not make or list keys.
    let status = |bearer: &str, method: &str, path: &str, body: Value| {
        w.call(bearer, method, path, body).unwrap_err().status
    };
    assert_eq!(
        status(&w.admin, "POST", "/v1/a2a/keys", json!({ "name": "ci" })),
        409
    );
    assert_eq!(
        status(&w.member, "POST", "/v1/a2a/keys", json!({ "name": "x" })),
        403
    );
    assert_eq!(status(&w.member, "GET", "/v1/a2a/keys", Value::Null), 403);
    assert_eq!(
        status(
            &w.admin,
            "POST",
            "/v1/a2a/keys",
            json!({ "name": "Bad Name" })
        ),
        400
    );

    let id = key["id"].as_str().unwrap();
    let (_, revoked) = w
        .call(
            &w.admin,
            "DELETE",
            &format!("/v1/a2a/keys/{id}"),
            Value::Null,
        )
        .unwrap();
    assert_eq!(revoked["key"]["revoked_at_ms"], T0);
    let err = block_on(authenticate_key(
        &w.db,
        Some(&format!("Bearer {secret}")),
        T0,
    ))
    .unwrap_err();
    assert_eq!(err.status, 401);
    let audit = rows(
        &w.db,
        "SELECT action FROM audit_log WHERE action LIKE 'a2a_key.%' ORDER BY rowid",
    );
    let actions: Vec<String> = audit.iter().map(|r| text(r, "action").unwrap()).collect();
    assert_eq!(actions, ["a2a_key.create", "a2a_key.revoke"]);
    assert_eq!(
        status(&w.admin, "DELETE", "/v1/a2a/keys/a2k_nope", Value::Null),
        404
    );
}

#[test]
fn a_bad_key_is_401() {
    let w = world();
    let zeros = format!("Bearer sma_{}", "0".repeat(64));
    for bad in [
        None,
        Some("Bearer nope"),
        Some("Basic abc"),
        Some(zeros.as_str()),
    ] {
        assert_eq!(
            block_on(authenticate_key(&w.db, bad, T0))
                .unwrap_err()
                .status,
            401
        );
    }
}

#[test]
fn agents_are_published_checked_and_carded() {
    let w = world();
    let id = w.publish("fixer");
    assert!(id.starts_with("aa_"));
    let (_, listed) = w
        .call(&w.member, "GET", "/v1/a2a/agents", Value::Null)
        .unwrap();
    let agent = &listed["agents"][0];
    assert_eq!(agent["harness"], "omp");
    assert_eq!(agent["url"], format!("{ORIGIN}/a2a/agents/{id}"));

    // Updating keeps the id; a member may not publish.
    let (status, again) = w
        .call(
            &w.admin,
            "PUT",
            "/v1/a2a/agents/fixer",
            json!({
                "machine_id": "mch_a", "harness": "claude", "workspace": { "path": "/work/app" },
            }),
        )
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(again["agent"]["id"], id);
    assert_eq!(again["agent"]["harness"], "claude");
    let body = json!({ "machine_id": "mch_a", "harness": "omp", "workspace": { "path": "/w" } });
    assert_eq!(
        w.call(&w.member, "PUT", "/v1/a2a/agents/x", body)
            .unwrap_err()
            .status,
        403
    );

    // A harness the machine does not offer, an unknown machine, another org's machine, a spawn
    // mode it does not offer, no workspace and unknown fields are refused.
    let other = seed_org(&w.db, "org_b", "usr_b");
    let _ = other;
    machine(&w.db, "mch_b", "org_b", Some(CAPS));
    let refusals = [
        (
            json!({ "machine_id": "mch_a", "harness": "goose", "workspace": { "path": "/w" } }),
            400,
        ),
        (
            json!({ "machine_id": "mch_zz", "harness": "omp", "workspace": { "path": "/w" } }),
            404,
        ),
        (
            json!({ "machine_id": "mch_b", "harness": "omp", "workspace": { "path": "/w" } }),
            404,
        ),
        (json!({ "machine_id": "mch_a", "harness": "omp" }), 400),
        (
            json!({ "machine_id": "mch_a", "harness": "omp",
                    "workspace": { "path": "/w", "spawn": "clone" } }),
            400,
        ),
        (
            json!({ "machine_id": "mch_a", "harness": "omp", "workspace": { "path": "/w" },
                    "secret": 1 }),
            400,
        ),
    ];
    for (body, status) in refusals {
        let error = w
            .call(&w.admin, "PUT", "/v1/a2a/agents/x", body.clone())
            .unwrap_err();
        assert_eq!(error.status, status, "{body}");
    }

    // The card a key of the org reads.
    let secret = w.key("ci");
    let key = block_on(authenticate_key(
        &w.db,
        Some(&format!("Bearer {secret}")),
        T0,
    ))
    .unwrap();
    let agent = block_on(agent_for(&w.db, &key, &id)).unwrap();
    let card = agent.card(ORIGIN);
    assert_eq!(card["name"], "fixer");
    assert_eq!(
        card["supportedInterfaces"][0]["url"],
        format!("{ORIGIN}/a2a/agents/{id}")
    );
    assert_eq!(card["supportedInterfaces"][0]["protocolVersion"], "1.0");
    assert_eq!(
        block_on(agent_for(&w.db, &key, "aa_unknown"))
            .unwrap_err()
            .status,
        404
    );

    let (_, deleted) = w
        .call(&w.admin, "DELETE", "/v1/a2a/agents/fixer", Value::Null)
        .unwrap();
    assert_eq!(deleted["deleted"], "fixer");
    assert_eq!(
        block_on(agent_for(&w.db, &key, &id)).unwrap_err().status,
        404
    );
    let audit = rows(
        &w.db,
        "SELECT action FROM audit_log WHERE action LIKE 'a2a_agent.%' ORDER BY rowid",
    );
    assert_eq!(audit.len(), 3);
}

#[test]
fn another_orgs_key_does_not_reach_an_agent() {
    let w = world();
    let id = w.publish("fixer");
    let other = seed_org(&w.db, "org_b", "usr_b");
    let other_admin = session(&w.db, &other, "admin");
    let (_, made) = w
        .call(
            &other_admin,
            "POST",
            "/v1/a2a/keys",
            json!({ "name": "ci" }),
        )
        .unwrap();
    let secret = made["secret"].as_str().unwrap();
    assert_eq!(
        w.rpc_at(secret, &id, Some("1.0"), get("tk_x"), T0)
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn send_message_makes_a_thread_and_get_task_projects_it() {
    let w = world();
    let id = w.publish("fixer");
    let secret = w.key("ci");

    let prompt = "Fix the login bug\nIt fails on Safari.";
    let answer = w.rpc(&secret, &id, send("m1", prompt, None));
    let task = &answer["result"]["task"];
    let task_id = task["id"].as_str().expect("task id").to_owned();
    let context = task["contextId"].as_str().expect("context").to_owned();
    assert!(task_id.starts_with("tk_") && context.starts_with("th_"));
    assert_eq!(task["status"]["state"], "TASK_STATE_SUBMITTED", "{answer}");
    assert_eq!(task["history"][0]["parts"][0]["text"], prompt, "{answer}");

    // The thread runs omp on the agent's machine, in its workspace, as the key.
    {
        let created = w.threads.created.borrow();
        let (body, actor, idem) = created.get(&context).expect("created");
        assert_eq!(body["machine_id"], "mch_a");
        assert_eq!(body["agent"], "omp");
        assert_eq!(body["workspace"]["path"], "/work/app");
        assert_eq!(body["title"], "Fix the login bug");
        assert_eq!(body["prompt"]["task_id"], task_id);
        assert_eq!(actor.kind, ActorKind::Agent);
        assert_eq!(actor.name.as_deref(), Some("A2A key ci"));
        assert!(idem.starts_with("a2a.") && idem.len() <= 128);
    }
    let host = rows(&w.db, "SELECT machine_id FROM thread_hosts");
    assert_eq!(text(&host[0], "machine_id").unwrap(), "mch_a");

    // The agent works, then answers.
    w.threads.log(
        &context,
        &task_id,
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );
    let working = w.rpc(&secret, &id, get(&task_id));
    assert_eq!(
        working["result"]["status"]["state"], "TASK_STATE_WORKING",
        "{working}"
    );
    for event in [
        json!({ "type": "TextMessageStart", "message_id": "a1", "role": "assistant" }),
        json!({ "type": "TextMessageContent", "message_id": "a1", "delta": "Fixed: " }),
        json!({ "type": "TextMessageContent", "message_id": "a1", "delta": "the cookie flag." }),
        json!({ "type": "TextMessageEnd", "message_id": "a1" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
    ] {
        w.threads.log(&context, &task_id, event);
    }
    let done = w.rpc(&secret, &id, get(&task_id));
    let task = &done["result"];
    assert_eq!(task["status"]["state"], "TASK_STATE_COMPLETED", "{done}");
    assert_eq!(
        task["status"]["message"]["parts"][0]["text"],
        "Fixed: the cookie flag."
    );

    // A retried message is the same task, and nothing new is made.
    let again = w.rpc(&secret, &id, send("m1", prompt, None));
    assert_eq!(again["result"]["task"]["id"], task_id);
    assert_eq!(
        again["result"]["task"]["status"]["state"],
        "TASK_STATE_COMPLETED"
    );
    assert_eq!(w.threads.created.borrow().len(), 1);

    // A follow-up in the context is the thread's next prompt, naming the task before it.
    let next = w.rpc(
        &secret,
        &id,
        send("m2", "Add a test for it.", Some(&context)),
    );
    let next = &next["result"]["task"];
    assert_eq!(next["contextId"], context);
    assert_ne!(next["id"], task_id);
    assert_eq!(next["history"][0]["referenceTaskIds"][0], task_id, "{next}");
    {
        let prompts = w.threads.prompts.borrow();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].0, context);
        assert_eq!(prompts[0].1["task_id"], next["id"]);
    }

    // GetTask with historyLength keeps the last messages.
    let short = w.rpc(
        &secret,
        &id,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "GetTask",
                "params": { "id": task_id, "historyLength": 1 } }),
    );
    assert_eq!(short["result"]["history"].as_array().unwrap().len(), 1);
}

#[test]
fn send_message_refusals_are_json_rpc_errors() {
    let w = world();
    let id = w.publish("fixer");
    let secret = w.key("ci");
    let code = |answer: Value| answer["error"]["code"].as_i64().unwrap_or_default();
    let a2a = |error: A2aError| RpcError::a2a(error, "").code;

    // The version header is required.
    let answer = w
        .rpc_at(&secret, &id, None, send("m1", "hi", None), T0)
        .unwrap();
    assert_eq!(answer["id"], 1);
    assert_eq!(code(answer), a2a(A2aError::VersionNotSupported));

    // An agent role, no text, a file part, an unknown context and an unknown task.
    let invalid = codes::INVALID_PARAMS;
    let mut agent_role = send("m2", "hi", None);
    agent_role["params"]["message"]["role"] = json!("ROLE_AGENT");
    assert_eq!(code(w.rpc(&secret, &id, agent_role)), invalid);
    assert_eq!(code(w.rpc(&secret, &id, send("m3", "", None))), invalid);
    let mut file = send("m4", "hi", None);
    file["params"]["message"]["parts"] =
        json!([{ "url": "https://x.example/a.png", "mediaType": "image/png" }]);
    assert_eq!(
        code(w.rpc(&secret, &id, file)),
        a2a(A2aError::ContentTypeNotSupported)
    );
    assert_eq!(
        code(w.rpc(&secret, &id, send("m5", "hi", Some("th_unknown")))),
        invalid
    );
    let mut answering = send("m6", "hi", None);
    answering["params"]["message"]["taskId"] = json!("tk_unknown");
    assert_eq!(
        code(w.rpc(&secret, &id, answering)),
        a2a(A2aError::TaskNotFound)
    );
    assert_eq!(
        code(w.rpc(&secret, &id, get("tk_unknown"))),
        a2a(A2aError::TaskNotFound)
    );
    assert!(w.threads.created.borrow().is_empty());

    // A thread the DO refuses leaves no task behind, and the same message can be sent again.
    *w.threads.refuse.borrow_mut() = true;
    assert_eq!(code(w.rpc(&secret, &id, send("m7", "hi", None))), invalid);
    assert!(rows(&w.db, "SELECT task_id FROM a2a_tasks").is_empty());
    *w.threads.refuse.borrow_mut() = false;
    let ok = w.rpc(&secret, &id, send("m7", "hi", None));
    assert_eq!(
        ok["result"]["task"]["status"]["state"], "TASK_STATE_SUBMITTED",
        "{ok}"
    );

    // Another agent's task and context are not this agent's.
    let other = w.publish("other");
    let task = ok["result"]["task"]["id"].as_str().unwrap();
    let context = ok["result"]["task"]["contextId"].as_str().unwrap();
    assert_eq!(
        code(w.rpc(&secret, &other, get(task))),
        a2a(A2aError::TaskNotFound)
    );
    assert_eq!(
        code(w.rpc(&secret, &other, send("m8", "hi", Some(context)))),
        invalid
    );
}

#[test]
fn last_used_is_written_at_most_once_a_minute() {
    let w = world();
    let secret = w.key("ci");
    let auth = format!("Bearer {secret}");
    let used = || {
        opt_int(
            &rows(&w.db, "SELECT last_used_at_ms FROM a2a_keys")[0],
            "last_used_at_ms",
        )
    };
    block_on(authenticate_key(&w.db, Some(&auth), T0)).unwrap();
    assert_eq!(used(), Some(T0));
    block_on(authenticate_key(&w.db, Some(&auth), T0 + 30_000)).unwrap();
    assert_eq!(used(), Some(T0));
    block_on(authenticate_key(&w.db, Some(&auth), T0 + 61_000)).unwrap();
    assert_eq!(used(), Some(T0 + 61_000));
}

#[test]
fn the_policy_table() {
    assert_eq!(
        a2a_policy("GET", "/v1/a2a/agents").unwrap().role,
        Role::Member
    );
    assert_eq!(
        a2a_policy("PUT", "/v1/a2a/agents/x")
            .unwrap()
            .target
            .as_deref(),
        Some("x")
    );
    assert_eq!(
        a2a_policy("POST", "/v1/a2a/keys").unwrap().action,
        Some("a2a_key.create")
    );
    assert!(a2a_policy("PATCH", "/v1/a2a/keys/x").is_none());
    assert!(a2a_policy("GET", "/v1/a2a").is_none());
}

// ---- ListTasks and CancelTask (M1A-005c) ---------------------------------------------------

fn call(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 9, "method": method, "params": params })
}

/// Three tasks of one agent, made a second apart: (task, context) oldest first.
fn three_tasks(w: &World, secret: &str, agent: &str) -> Vec<(String, String)> {
    (0..3)
        .map(|i| {
            let answer = w
                .rpc_at(
                    secret,
                    agent,
                    Some("1.0"),
                    send(&format!("m_list_{i}"), &format!("task {i}"), None),
                    T0 + i * 1_000,
                )
                .expect("send");
            let task = &answer["result"]["task"];
            (
                task["id"].as_str().expect("id").to_owned(),
                task["contextId"].as_str().expect("context").to_owned(),
            )
        })
        .collect()
}

fn ids(answer: &Value) -> Vec<String> {
    answer["result"]["tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("no tasks: {answer}"))
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn list_tasks_pages_newest_first_and_filters() {
    let w = world();
    let secret = w.key("ci");
    let agent = w.publish("fixer");
    let tasks = three_tasks(&w, &secret, &agent);
    let other = w.publish("other");
    three_tasks(&w, &secret, &other);

    let first = w.rpc(&secret, &agent, call("ListTasks", json!({ "pageSize": 2 })));
    assert_eq!(ids(&first), [tasks[2].0.clone(), tasks[1].0.clone()]);
    assert_eq!(first["result"]["totalSize"], 3, "{first}");
    assert_eq!(first["result"]["pageSize"], 2);
    let token = first["result"]["nextPageToken"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!token.is_empty());
    let second = w.rpc(
        &secret,
        &agent,
        call("ListTasks", json!({ "pageSize": 2, "pageToken": token })),
    );
    assert_eq!(ids(&second), [tasks[0].0.clone()]);
    assert_eq!(second["result"]["nextPageToken"], "");

    // One finished task; the status filter finds it, the context filter its context.
    let (done, context) = &tasks[1];
    for event in [
        json!({ "type": "RunStarted", "reason": "prompt" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
    ] {
        w.threads.log(context, done, event);
    }
    let finished = w.rpc(
        &secret,
        &agent,
        call("ListTasks", json!({ "status": "TASK_STATE_COMPLETED" })),
    );
    assert_eq!(ids(&finished), std::slice::from_ref(done));
    assert!(finished["result"].get("totalSize").is_none(), "{finished}");
    let in_context = w.rpc(
        &secret,
        &agent,
        call(
            "ListTasks",
            json!({ "contextId": context, "historyLength": 0 }),
        ),
    );
    assert_eq!(ids(&in_context), std::slice::from_ref(done));
    assert!(in_context["result"]["tasks"][0].get("history").is_none());

    let bad = w.rpc(
        &secret,
        &agent,
        call("ListTasks", json!({ "pageToken": "zz" })),
    );
    assert_eq!(bad["error"]["code"], -32602, "{bad}");
}

#[test]
fn cancel_task_goes_through_the_thread_and_is_idempotent() {
    let w = world();
    let secret = w.key("ci");
    let agent = w.publish("fixer");
    let tasks = three_tasks(&w, &secret, &agent);
    let (task, context) = &tasks[0];
    w.threads.log(
        context,
        task,
        json!({ "type": "RunStarted", "reason": "prompt" }),
    );

    let asked = w.rpc(&secret, &agent, call("CancelTask", json!({ "id": task })));
    assert_eq!(asked["result"]["id"], task.as_str(), "{asked}");
    {
        let cancels = w.threads.cancels.borrow();
        assert_eq!(cancels.len(), 1);
        assert_eq!((&cancels[0].0, &cancels[0].1), (context, task));
    }
    // The runner ends it; a cancel again answers it as it is and asks nothing more.
    w.threads.log(
        context,
        task,
        json!({ "type": "RunError", "reason": "cancelled", "message": "cancelled" }),
    );
    let again = w.rpc(&secret, &agent, call("CancelTask", json!({ "id": task })));
    assert_eq!(
        again["result"]["status"]["state"], "TASK_STATE_CANCELED",
        "{again}"
    );
    assert_eq!(w.threads.cancels.borrow().len(), 1);

    // A finished task cannot be cancelled; an unknown one is not found.
    let (done, done_context) = &tasks[1];
    for event in [
        json!({ "type": "RunStarted", "reason": "prompt" }),
        json!({ "type": "RunFinished", "outcome": { "type": "success" } }),
    ] {
        w.threads.log(done_context, done, event);
    }
    let refused = w.rpc(&secret, &agent, call("CancelTask", json!({ "id": done })));
    assert_eq!(refused["error"]["code"], -32002, "{refused}");
    let unknown = w.rpc(
        &secret,
        &agent,
        call("CancelTask", json!({ "id": "tk_nope" })),
    );
    assert_eq!(unknown["error"]["code"], -32001, "{unknown}");

    // A task dropped from its thread's queue before it started reads as cancelled.
    let (queued, _) = &tasks[2];
    w.threads.dropped.borrow_mut().insert(queued.clone());
    let got = w.rpc(&secret, &agent, get(queued));
    assert_eq!(
        got["result"]["status"]["state"], "TASK_STATE_CANCELED",
        "{got}"
    );
}

#[test]
fn push_configs_are_made_read_listed_and_deleted_per_task() {
    let w = world();
    let secret = w.key("ci");
    let agent = w.publish("fixer");
    let card = block_on(agent_by_id(&w.db, &agent))
        .expect("db")
        .expect("agent");
    assert_eq!(card.card(ORIGIN)["capabilities"]["pushNotifications"], true);

    // A push config on the message comes with the task.
    let mut message = send("m-push", "Fix it", None);
    message["params"]["configuration"] = json!({
        "taskPushNotificationConfig": { "url": "https://hooks.example/a2a", "token": "t1" },
    });
    let answer = w.rpc(&secret, &agent, message.clone());
    let task = answer["result"]["task"]["id"]
        .as_str()
        .expect("task")
        .to_owned();
    assert_eq!(
        answer["result"]["task"]["metadata"]["pushNotificationConfigs"][0]["state"],
        "active"
    );
    // A retry replaces it rather than adding one.
    w.rpc(&secret, &agent, message);
    let listed = w.rpc(
        &secret,
        &agent,
        call("ListTaskPushNotificationConfigs", json!({ "taskId": task })),
    );
    let configs = listed["result"]["configs"].as_array().expect("configs");
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0]["url"], "https://hooks.example/a2a");
    assert_eq!(configs[0]["token"], "t1");

    // Create, get, delete.
    let made = w.rpc(
        &secret,
        &agent,
        call(
            "CreateTaskPushNotificationConfig",
            json!({ "taskId": task, "id": "second", "url": "https://other.example/h" }),
        ),
    );
    assert_eq!(made["result"]["id"], "second");
    assert_eq!(made["result"]["taskId"], json!(task));
    let got = w.rpc(
        &secret,
        &agent,
        call(
            "GetTaskPushNotificationConfig",
            json!({ "taskId": task, "id": "second" }),
        ),
    );
    assert_eq!(got["result"]["url"], "https://other.example/h");
    let deleted = w.rpc(
        &secret,
        &agent,
        call(
            "DeleteTaskPushNotificationConfig",
            json!({ "taskId": task, "id": "second" }),
        ),
    );
    assert_eq!(deleted["result"], Value::Null);
    let gone = w.rpc(
        &secret,
        &agent,
        call(
            "GetTaskPushNotificationConfig",
            json!({ "taskId": task, "id": "second" }),
        ),
    );
    assert_eq!(gone["error"]["code"], -32602);

    // Refused: plain http, a private address, authentication, someone else's task.
    for (url, extra) in [
        ("http://hooks.example/a2a", json!({})),
        ("https://10.0.0.5/a2a", json!({})),
        (
            "https://hooks.example/a2a",
            json!({ "authentication": { "scheme": "Bearer", "credentials": "x" } }),
        ),
    ] {
        let mut params = json!({ "taskId": task, "url": url });
        params
            .as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        let refused = w.rpc(
            &secret,
            &agent,
            call("CreateTaskPushNotificationConfig", params),
        );
        assert_eq!(refused["error"]["code"], -32602, "{url}: {refused}");
    }
    let unknown = w.rpc(
        &secret,
        &agent,
        call(
            "CreateTaskPushNotificationConfig",
            json!({ "taskId": "tk_nope", "url": "https://hooks.example/a2a" }),
        ),
    );
    assert_eq!(unknown["error"]["code"], -32001);
    // A bad config on a message makes no task.
    let mut bad = send("m-bad", "Fix it", None);
    bad["params"]["configuration"] = json!({
        "taskPushNotificationConfig": { "url": "http://hooks.example/a2a" },
    });
    assert_eq!(w.rpc(&secret, &agent, bad)["error"]["code"], -32602);
    assert_eq!(rows(&w.db, "SELECT task_id FROM a2a_tasks").len(), 1);
}

#[test]
fn a_flow_runs_spend_is_its_child_threads_spend() {
    // M5C-009b: the Flow DO's budget reads the sum over the threads its run made.
    let w = world();
    let _other = seed_org(&w.db, "org_b", "usr_b");
    for (thread, org) in [
        ("th_one", "org_a"),
        ("th_two", "org_a"),
        ("th_theirs", "org_b"),
    ] {
        let mapped = block_on(crate::db::queries::claim_thread_host(
            &w.db, thread, org, "mch_a",
        ))
        .expect("claim");
        assert!(mapped);
    }
    w.threads.spends.borrow_mut().insert("th_one".into(), 1.25);
    w.threads.spends.borrow_mut().insert("th_two".into(), 0.5);
    let spend = |ids: &[&str]| {
        let request = flow_steps::SpendRequest {
            org_id: "org_a".into(),
            thread_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        };
        block_on(flow_steps::spend(&w.db, &w.threads, &request))
    };
    // A thread named twice counts once; one not mapped yet has spent nothing.
    let answer = spend(&["th_one", "th_two", "th_one", "th_later"]).expect("spend");
    assert_eq!(answer["usd"], 1.75);
    assert_eq!(answer["threads"], 3);
    assert_eq!(spend(&[]).expect("none")["usd"], 0.0);
    // Another org's thread is not this run's.
    let refused = spend(&["th_one", "th_theirs"]).expect_err("other org");
    assert_eq!(refused.status, 404);
    let bad = spend(&["not a thread"]).expect_err("bad id");
    assert_eq!(bad.status, 400);
}
