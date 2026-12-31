//! M4-007b: `POST /v1/workspaces` with a `task` launches it as the first task of a thread on the
//! workspace's sandbox machine, over the real D1 schema (an in-memory SQLite with every
//! migration), a Machine DO core in memory, the fake Workspace DO and the Thread DOs' own core in
//! memory (the same `api::handle` the Thread DO runs). The fixtures are those of
//! `tests/workspaces.rs`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::machines::core::MachineCore;
use hub::machines::store::MemoryStore;
use hub::threads::api::{self, ApiRequest};
use hub::threads::{ApiError, ThreadCore};
use hub::workspace_do::credential::{Rotation, SandboxMachines, sandbox_machine_id};
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{StatusRequest, WorkspaceControl};
use hub::workspaces::launch::{
    DEFAULT_AGENT, LAUNCH_THREAD_ENV, PROMPT_MAX_BYTES, launch_ids, launch_started,
};
use hub::workspaces::{Created, Limits};
use protocol::tunnel::Actor;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000_000;

/// A [`Db`] over an in-memory SQLite with every migration applied in order.
struct Fake {
    conn: RefCell<Connection>,
}

impl Fake {
    fn new() -> Self {
        let conn = Connection::open_in_memory().expect("open in-memory sqlite");
        conn.pragma_update(None, "foreign_keys", true)
            .expect("enable foreign keys, as D1 does");
        for (name, sql) in MIGRATIONS {
            conn.execute_batch(sql)
                .unwrap_or_else(|error| panic!("migration {name} failed: {error}"));
        }
        Self {
            conn: RefCell::new(conn),
        }
    }

    fn run_execute(&self, sql: &str, params: &[Param]) -> Result<u64, DbError> {
        let conn = self.conn.borrow();
        let mut statement = conn.prepare(sql).map_err(backend)?;
        let changed = statement
            .execute(params_from_iter(bind(params)))
            .map_err(backend)?;
        Ok(changed as u64)
    }

    fn run_query(&self, sql: &str, params: &[Param]) -> Result<Vec<Row>, DbError> {
        let conn = self.conn.borrow();
        let mut statement = conn.prepare(sql).map_err(backend)?;
        let names: Vec<String> = statement
            .column_names()
            .map(|name| name.to_string())
            .collect();
        let mut rows = statement
            .query(params_from_iter(bind(params)))
            .map_err(backend)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(backend)? {
            let mut object = Row::new();
            for (index, name) in names.iter().enumerate() {
                let value: SqlValue = row.get(index).map_err(backend)?;
                object.insert(name.clone(), to_json(value));
            }
            out.push(object);
        }
        Ok(out)
    }
}

fn backend(error: rusqlite::Error) -> DbError {
    DbError::Backend(error.to_string())
}

fn bind(params: &[Param]) -> Vec<SqlValue> {
    params
        .iter()
        .map(|param| match param {
            Param::Null => SqlValue::Null,
            Param::Int(value) => SqlValue::Integer(*value),
            Param::Real(value) => SqlValue::Real(*value),
            Param::Text(text) => SqlValue::Text(text.clone()),
        })
        .collect()
}

fn to_json(value: SqlValue) -> Value {
    match value {
        SqlValue::Null | SqlValue::Blob(_) => Value::Null,
        SqlValue::Integer(value) => json!(value),
        SqlValue::Real(value) => json!(value),
        SqlValue::Text(text) => Value::String(text),
    }
}

impl Db for Fake {
    fn execute(&self, sql: &str, params: &[Param]) -> impl Future<Output = Result<u64, DbError>> {
        ready(self.run_execute(sql, params))
    }

    fn query(
        &self,
        sql: &str,
        params: &[Param],
    ) -> impl Future<Output = Result<Vec<Row>, DbError>> {
        ready(self.run_query(sql, params))
    }
}

/// Drive a future that only ever returns `Ready` (the fake's). No runtime needed.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the in-memory fake never returns Pending"),
    }
}

/// The Machine DOs, in memory: the same core the Worker's Machine DO runs.
#[derive(Default)]
struct Machines {
    cores: RefCell<HashMap<String, MachineCore<MemoryStore>>>,
}

impl SandboxMachines for Machines {
    fn rotate(&self, rotation: &Rotation<'_>) -> impl Future<Output = Result<(), ApiError>> {
        let mut cores = self.cores.borrow_mut();
        let core = cores
            .entry(rotation.machine_id.to_owned())
            .or_insert_with(|| MachineCore::open(MemoryStore::new()).expect("open"));
        // The same calls, in the same order, as the Machine DO's `provision`.
        core.rotate_credential(
            rotation.machine_id,
            rotation.org_id,
            rotation.credential_hash,
            rotation.keep_resume,
        )
        .expect("provision");
        core.set_paired_user(rotation.paired_user_id)
            .expect("paired user");
        core.set_credential_expiry(Some(rotation.expires_ms))
            .expect("expiry");
        core.set_workspace(Some(rotation.workspace_id))
            .expect("workspace");
        ready(Ok(()))
    }

    fn revoke(&self, machine_id: &str) -> impl Future<Output = Result<(), ApiError>> {
        if let Some(core) = self.cores.borrow_mut().get_mut(machine_id) {
            core.revoke(NOW).expect("revoke");
        }
        ready(Ok(()))
    }
}

/// A workspace whose start can be made to fail, or to refuse its image as the Workspace Worker
/// refuses one it cannot resolve.
struct Workspace {
    inner: FakeWorkspace,
    fail_start: bool,
    refuse_image: bool,
    /// The `loginFrom` of each start, in order (M4-008c).
    login_from: RefCell<Vec<Option<String>>>,
    /// What `loginStatus` answers (`None`: the DO call fails).
    login: std::cell::Cell<Option<bool>>,
    /// Whether `loginStatus` says it has a ChatGPT sign-in to lend (M4-009b).
    chatgpt: std::cell::Cell<bool>,
    /// The `borrowChatgpt` of each start, in order (M4-009b).
    borrows: RefCell<Vec<bool>>,
    /// The `copySetup` of each start, in order (M4-008d).
    copies: RefCell<Vec<bool>>,
    /// The `forkFrom` of each start, in order (M4-013a).
    forks: RefCell<Vec<Option<String>>>,
    /// When `loginStatus` says it last looked (M7-012c).
    checked_at: std::cell::Cell<Option<i64>>,
}

impl WorkspaceControl for Workspace {
    async fn start(
        &self,
        req: hub::workspace_do::StartRequest,
    ) -> Result<hub::workspace_do::StartResponse, hub::workspace_do::WorkspaceError> {
        if self.refuse_image {
            return Err(hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::InvalidArgument,
                format!("image {:?} is not a configured image", req.image),
            ));
        }
        if self.fail_start {
            return Err(hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::SandboxError,
                "no capacity",
            ));
        }
        self.login_from.borrow_mut().push(req.login_from.clone());
        self.borrows.borrow_mut().push(req.borrow_chatgpt);
        self.copies.borrow_mut().push(req.copy_setup);
        self.forks.borrow_mut().push(req.fork_from.clone());
        self.inner.start(req).await
    }
    async fn login_present(&self) -> Result<bool, hub::workspace_do::WorkspaceError> {
        self.login.get().ok_or_else(|| {
            hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::SandboxError,
                "container unreachable",
            )
        })
    }
    async fn logins(
        &self,
    ) -> Result<hub::workspace_do::LoginKinds, hub::workspace_do::WorkspaceError> {
        Ok(hub::workspace_do::LoginKinds {
            claude: self.login_present().await?,
            chatgpt: self.chatgpt.get(),
            checked_at: self.checked_at.get(),
        })
    }
    async fn touch(
        &self,
        req: hub::workspace_do::TouchRequest,
    ) -> Result<hub::workspace_do::TouchResponse, hub::workspace_do::WorkspaceError> {
        self.inner.touch(req).await
    }
    async fn wake(
        &self,
        req: hub::workspace_do::WakeRequest,
    ) -> Result<hub::workspace_do::WakeResponse, hub::workspace_do::WorkspaceError> {
        if self.fail_start {
            return Err(hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::SandboxError,
                "no capacity",
            ));
        }
        self.inner.wake(req).await
    }
    async fn stop(
        &self,
        req: hub::workspace_do::StopRequest,
    ) -> Result<hub::workspace_do::StopResponse, hub::workspace_do::WorkspaceError> {
        self.inner.stop(req).await
    }
    async fn status(
        &self,
        req: StatusRequest,
    ) -> Result<hub::workspace_do::StatusResponse, hub::workspace_do::WorkspaceError> {
        self.inner.status(req).await
    }
    async fn snapshot(
        &self,
        req: hub::workspace_do::SnapshotRequest,
    ) -> Result<hub::workspace_do::SnapshotResponse, hub::workspace_do::WorkspaceError> {
        self.inner.snapshot(req).await
    }
    async fn restore(
        &self,
        req: hub::workspace_do::RestoreRequest,
    ) -> Result<hub::workspace_do::RestoreResponse, hub::workspace_do::WorkspaceError> {
        self.inner.restore(req).await
    }
    async fn backup(
        &self,
        req: hub::workspace_do::BackupRequest,
    ) -> Result<hub::workspace_do::BackupResponse, hub::workspace_do::WorkspaceError> {
        self.inner.backup(req).await
    }
    async fn restore_backup(
        &self,
        req: hub::workspace_do::RestoreBackupRequest,
    ) -> Result<hub::workspace_do::RestoreBackupResponse, hub::workspace_do::WorkspaceError> {
        self.inner.restore_backup(req).await
    }
    async fn exec(
        &self,
        req: hub::workspace_do::ExecRequest,
    ) -> Result<hub::workspace_do::ExecResponse, hub::workspace_do::WorkspaceError> {
        self.inner.exec(req).await
    }
    async fn preview(
        &self,
        req: hub::workspace_do::PreviewRequest,
    ) -> Result<hub::workspace_do::PreviewResponse, hub::workspace_do::WorkspaceError> {
        self.inner.preview(req).await
    }
    async fn forget(
        &self,
        req: hub::workspace_do::ForgetRequest,
    ) -> Result<hub::workspace_do::ForgetResponse, hub::workspace_do::WorkspaceError> {
        self.inner.forget(req).await
    }
}

fn workspace() -> Workspace {
    Workspace {
        inner: FakeWorkspace::new(),
        fail_start: false,
        refuse_image: false,
        login_from: RefCell::new(Vec::new()),
        login: std::cell::Cell::new(Some(true)),
        chatgpt: std::cell::Cell::new(false),
        borrows: RefCell::new(Vec::new()),
        copies: RefCell::new(Vec::new()),
        forks: RefCell::new(Vec::new()),
        checked_at: std::cell::Cell::new(None),
    }
}
fn seeded() -> Fake {
    let db = Fake::new();
    block_on(async {
        q::insert_org(
            &db,
            NewOrg {
                id: "org_acme",
                slug: "acme",
                name: "Acme",
            },
        )
        .await
        .unwrap();
        for (id, name) in [("u_ann", "Ann"), ("u_bob", "Bob")] {
            q::insert_user(
                &db,
                NewUser {
                    id,
                    github_login: None,
                    display_name: name,
                },
            )
            .await
            .unwrap();
        }
        q::set_member_role(&db, "org_acme", "u_ann", Role::Owner)
            .await
            .unwrap();
        q::set_member_role(&db, "org_acme", "u_bob", Role::Member)
            .await
            .unwrap();
        for (id, user) in [("dev_u_ann", "u_ann"), ("dev_u_bob", "u_bob")] {
            db.execute(
                "INSERT INTO devices (id, org_id, user_id, name) VALUES (?, 'org_acme', ?, 'laptop')",
                &[id.into(), user.into()],
            )
            .await
            .unwrap();
        }
    });
    db
}

fn principal(user: &str, role: Role) -> Principal {
    Principal {
        user_id: user.to_owned(),
        device_id: format!("dev_{user}"),
        org_id: "org_acme".to_owned(),
        role,
        display_name: user.to_owned(),
        session_id: None,
    }
}

fn owner() -> Principal {
    principal("u_ann", Role::Owner)
}

fn register_default(db: &Fake) {
    block_on(db.execute(
        "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
         VALUES ('org_acme', 'v1', 'sha256:aaaa', 'sbom/x.json', 1)",
        &[],
    ))
    .unwrap();
}

// ---- the Thread DOs ----------------------------------------------------------------------------

/// The Thread DOs in memory: each thread's core behind the same HTTP surface the Thread DO serves
/// (`api::handle`), reached at `POST /internal/threads/{id}/create` as the A2A Worker reaches it.
#[derive(Default)]
struct Threads {
    cores: RefCell<HashMap<String, ThreadCore<hub::threads::MemoryStore>>>,
    creates: std::cell::Cell<usize>,
    down: std::cell::Cell<bool>,
}

impl Threads {
    fn count(&self) -> usize {
        self.cores.borrow().len()
    }

    /// The thread's unacked commands, as the Machine DO would be told of them.
    fn commands(&self, thread_id: &str) -> Vec<Value> {
        self.cores.borrow()[thread_id]
            .pending_commands(100)
            .expect("commands")
    }

    fn machine_of(&self, thread_id: &str) -> Option<String> {
        self.cores.borrow()[thread_id].machine_id().expect("info")
    }
}

impl hub::a2a::Threads for Threads {
    fn create(
        &self,
        thread_id: &str,
        body: &Value,
        actor: &Actor,
        idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>> {
        self.creates.set(self.creates.get() + 1);
        if self.down.get() {
            return ready(Err(ApiError::internal("thread DO down")));
        }
        let mut cores = self.cores.borrow_mut();
        let core = cores
            .entry(thread_id.to_owned())
            .or_insert_with(|| ThreadCore::new_in_memory(thread_id));
        let request = ApiRequest {
            method: "POST".to_owned(),
            path: format!("/internal/threads/{thread_id}/create"),
            query: Vec::new(),
            actor: Some(actor.clone()),
            idempotency_key: Some(idempotency_key.to_owned()),
            body: body.clone(),
            dev_fixtures: false,
        };
        let answer = api::handle(core, &request, NOW);
        ready(if (200..300).contains(&answer.status) {
            Ok(())
        } else {
            Err(ApiError::new(
                answer.status,
                "invalid_request",
                answer.body.to_string(),
            ))
        })
    }

    fn prompt(
        &self,
        _thread_id: &str,
        _body: &Value,
        _actor: &Actor,
        _idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>> {
        ready(Err(ApiError::internal("a launch only creates")))
    }

    fn task_events(
        &self,
        _thread_id: &str,
        _task_id: &str,
    ) -> impl Future<Output = Result<hub::a2a::TaskLog, ApiError>> {
        ready(Err(ApiError::internal("a launch only creates")))
    }

    fn spend(&self, _thread_id: &str) -> impl Future<Output = Result<f64, ApiError>> {
        ready(Err(ApiError::internal("a launch only creates")))
    }

    fn cancel(
        &self,
        _thread_id: &str,
        _task_id: &str,
        _actor: &Actor,
        _idempotency_key: &str,
    ) -> impl Future<Output = Result<(), ApiError>> {
        ready(Err(ApiError::internal("a launch only creates")))
    }
}

// ---- the world ---------------------------------------------------------------------------------

/// A world: the database with a default image, the machines and the threads.
struct World {
    db: Fake,
    machines: Machines,
    threads: Threads,
    limits: Limits,
    /// When shared context is on (CTX-001), the time.
    context_at: Option<i64>,
}

fn world(limits: Limits) -> World {
    let db = seeded();
    register_default(&db);
    World {
        db,
        machines: Machines::default(),
        threads: Threads::default(),
        limits,
        context_at: None,
    }
}

impl World {
    /// `POST /v1/workspaces` as the A2A Worker serves it: create, then launch what started.
    fn create(&self, ws: &Workspace, id: &str, body: Value) -> Result<Created, ApiError> {
        let created = block_on(hub::workspaces::create(
            &self.db,
            &self.machines,
            ws,
            &owner(),
            &body,
            self.limits,
            None,
            id,
            NOW,
            "r",
        ))?;
        Ok(self.launch(id, created))
    }

    /// `POST /v1/workspaces/{id}/start`, the same way.
    fn start(&self, ws: &Workspace, id: &str) -> Result<Created, ApiError> {
        let created = block_on(hub::workspaces::start(
            &self.db,
            &self.machines,
            ws,
            &owner(),
            id,
            self.limits,
            None,
            NOW,
            "r",
        ))?;
        Ok(self.launch(id, created))
    }

    fn launch(&self, id: &str, created: Created) -> Created {
        block_on(launch_started(
            &self.db,
            &self.threads,
            &owner(),
            id,
            created,
            "r",
            self.context_at,
        ))
    }

    fn stop(&self, ws: &Workspace, id: &str) {
        block_on(hub::workspaces::stop(
            &self.db,
            &self.machines,
            ws,
            &owner(),
            id,
            false,
            "r",
        ))
        .expect("stop");
    }

    fn get(&self, id: &str) -> Value {
        block_on(hub::workspaces::get(&self.db, &owner(), id)).expect("get")
    }

    fn db_exec(&self, sql: &str) {
        block_on(self.db.execute(sql, &[])).expect("exec");
    }

    fn count(&self, sql: &str) -> i64 {
        block_on(self.db.query(sql, &[]))
            .unwrap()
            .first()
            .and_then(|row| row.values().next().cloned())
            .and_then(|v| v.as_i64())
            .unwrap_or_default()
    }

    fn row(&self, id: &str) -> Row {
        block_on(
            self.db
                .query("SELECT * FROM workspaces WHERE id = ?", &[id.into()]),
        )
        .unwrap()
        .into_iter()
        .next()
        .expect("the workspace row")
    }
}

/// Room for exactly one `standard-2` (1 vCPU, 6 GiB).
fn one_standard_2() -> Limits {
    Limits {
        vcpu_16ths: 16,
        memory_mib: 6 * 1024,
    }
}

/// The model key a workspace with a task binds (M4-008b): a Secrets Store secret on the API host.
fn model_key() -> Value {
    json!({
        "anthropic": {
            "host": "api.anthropic.com",
            "paths": ["/v1/*"],
            "header": "x-api-key",
            "source": "secrets_store:ANTHROPIC_API_KEY",
        }
    })
}

fn with_task(name: &str, task: Value) -> Value {
    json!({ "name": name, "task": task, "credentials": model_key() })
}

// ---- tests -------------------------------------------------------------------------------------

#[test]
fn a_create_with_a_task_starts_it_on_the_sandbox_machine_in_workspace() {
    let w = world(Limits::default());
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_a",
            with_task(
                "api",
                json!({ "prompt": "Fix the flaky test", "title": "Flaky test" }),
            ),
        )
        .expect("create");
    assert_eq!(created.status(), 201);
    let out = created.to_json();
    let machine = sandbox_machine_id("org_acme", "ws_a");
    let ids = launch_ids("org_acme", "ws_a");
    assert_eq!(out["thread_id"], json!(ids.thread_id));
    assert_eq!(out["task_id"], json!(ids.task_id));
    assert_eq!(out["runner"]["machine_id"], json!(machine));
    assert_eq!(out["workspace"]["machine_id"], json!(machine));
    assert_eq!(out["workspace"]["launch_thread_id"], json!(ids.thread_id));
    assert!(out.get("launch_error").is_none(), "{out}");

    // One thread, hosted on the sandbox machine, with one queued dispatch carrying the prompt.
    assert_eq!(w.threads.count(), 1);
    assert_eq!(w.threads.machine_of(&ids.thread_id), Some(machine.clone()));
    let commands = w.threads.commands(&ids.thread_id);
    assert_eq!(commands.len(), 1, "{commands:?}");
    let command = &commands[0]["command"];
    assert_eq!(command["kind"], "dispatch", "{command}");
    assert_eq!(commands[0]["machine_id"], json!(machine));
    assert_eq!(command["thread_id"], json!(ids.thread_id));
    assert_eq!(command["task_id"], json!(ids.task_id));
    assert_eq!(command["agent"], DEFAULT_AGENT);
    assert_eq!(
        command["workspace"],
        json!({ "path": "/workspace", "spawn": "same_dir" })
    );
    // M4-014a: a cloud task that names no mode asks no questions.
    assert_eq!(command["permission_mode"], "bypassPermissions");
    assert_eq!(
        command["parts"],
        json!([{ "type": "text", "text": "Fix the flaky test" }])
    );
    assert_eq!(command["author"]["id"], "u_ann");

    // The thread belongs to the org and its machine, and its create is audited as a thread's.
    let host = block_on(w.db.query(
        "SELECT org_id, machine_id FROM thread_hosts WHERE thread_id = ?",
        &[ids.thread_id.as_str().into()],
    ))
    .unwrap();
    assert_eq!(host[0]["org_id"], "org_acme");
    assert_eq!(host[0]["machine_id"], json!(machine));
    assert_eq!(
        w.count(&format!(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'thread.create' AND target_id = '{}'",
            ids.thread_id
        )),
        1
    );
    assert_eq!(
        w.count(
            "SELECT COUNT(*) FROM audit_log WHERE action = 'workspace.create' \
             AND json_extract(detail_json, '$.task') = 1"
        ),
        1
    );

    // The task left the row; GET shows the machine and the thread.
    assert_eq!(w.row("ws_a")["pending_task"], Value::Null);
    let got = w.get("ws_a");
    assert_eq!(got["machine_id"], json!(machine));
    assert_eq!(got["launch_thread_id"], json!(ids.thread_id));
}

/// CTX-001: with shared context on, the task starts with the note of what is kept for its repos,
/// and the note is stored with the thread.
#[test]
fn a_task_on_repos_starts_with_the_note_of_shared_context() {
    let mut w = world(Limits::default());
    w.context_at = Some(1_800_000_000_000);
    let ws = workspace();
    let mut body = with_task("api", json!({ "prompt": "Fix the flaky test" }));
    body["repos"] = json!([{ "repo": "Acme/api" }]);
    let created = w.create(&ws, "ws_a", body).expect("create").to_json();
    assert!(created.get("launch_error").is_none(), "{created}");
    let ids = launch_ids("org_acme", "ws_a");
    let commands = w.threads.commands(&ids.thread_id);
    let parts = commands[0]["command"]["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2, "{parts:?}");
    let note = parts[0]["text"].as_str().expect("a note");
    assert!(note.contains("acme/api"), "{note}");
    assert_eq!(parts[1]["text"], "Fix the flaky test");
    let rows = block_on(w.db.query(
        "SELECT note FROM context_notes WHERE thread_id = ?",
        &[ids.thread_id.as_str().into()],
    ))
    .unwrap();
    // The agent gets the note marked as Laelaps' own; the kept copy is the note itself.
    let kept = note
        .strip_prefix(hub::threads::CONTEXT_NOTE_HEAD)
        .expect("marked as a note");
    assert_eq!(rows[0]["note"], kept);
}

#[test]
fn the_agent_title_and_mode_given_reach_the_thread() {
    let w = world(Limits::default());
    let ws = workspace();
    w.create(
        &ws,
        "ws_a",
        with_task(
            "api",
            json!({ "prompt": "p", "agent": "claude", "permission_mode": "plan", "title": "T" }),
        ),
    )
    .expect("create");
    let ids = launch_ids("org_acme", "ws_a");
    let command = &w.threads.commands(&ids.thread_id)[0]["command"];
    assert_eq!(command["agent"], "claude");
    assert_eq!(command["permission_mode"], "plan");
}

#[test]
fn a_queued_workspace_keeps_its_task_and_its_start_makes_the_thread_once() {
    let w = world(one_standard_2());
    let (ws_a, ws_b) = (workspace(), workspace());
    w.create(&ws_a, "ws_a", json!({ "name": "first" }))
        .expect("first");
    let queued = w
        .create(
            &ws_b,
            "ws_b",
            with_task("second", json!({ "prompt": "Ship it" })),
        )
        .expect("second");
    assert_eq!(queued.status(), 429);
    let out = queued.to_json();
    assert!(out.get("thread_id").is_none(), "{out}");
    assert_eq!(out["workspace"]["launch_thread_id"], Value::Null);
    assert_eq!(w.threads.count(), 0);
    assert_eq!(w.threads.creates.get(), 0);
    let stored: Value =
        serde_json::from_str(w.row("ws_b")["pending_task"].as_str().expect("stored task")).unwrap();
    assert_eq!(
        stored,
        json!({ "prompt": "Ship it", "agent": DEFAULT_AGENT })
    );
    assert_eq!(w.get("ws_b")["launch_thread_id"], Value::Null);

    // Still no room: the start queues again and makes nothing.
    assert_eq!(w.start(&ws_b, "ws_b").expect("again").status(), 429);
    assert_eq!(w.threads.creates.get(), 0);

    // Room: the start that admits it makes the thread.
    w.stop(&ws_a, "ws_a");
    let started = w.start(&ws_b, "ws_b").expect("start");
    assert_eq!(started.status(), 201);
    let ids = launch_ids("org_acme", "ws_b");
    assert_eq!(started.to_json()["thread_id"], json!(ids.thread_id));
    assert_eq!(started.to_json()["task_id"], json!(ids.task_id));
    assert_eq!(w.threads.count(), 1);
    assert_eq!(w.threads.commands(&ids.thread_id).len(), 1);
    assert_eq!(w.row("ws_b")["pending_task"], Value::Null);

    // A second start (running: refused; stopped and started: no task left) makes no other.
    assert_eq!(w.start(&ws_b, "ws_b").expect_err("running").status, 409);
    w.stop(&ws_b, "ws_b");
    let again = w.start(&ws_b, "ws_b").expect("start again");
    assert_eq!(again.status(), 201);
    assert!(again.to_json().get("thread_id").is_none());
    assert_eq!(w.threads.creates.get(), 1);
    assert_eq!(w.threads.commands(&ids.thread_id).len(), 1);
    assert_eq!(w.get("ws_b")["launch_thread_id"], json!(ids.thread_id));
}

#[test]
fn a_bad_task_is_refused_and_nothing_is_written() {
    let w = world(Limits::default());
    let ws = workspace();
    let long = "x".repeat(PROMPT_MAX_BYTES + 1);
    for task in [
        json!("just text"),
        json!({}),
        json!({ "prompt": "" }),
        json!({ "prompt": " \n " }),
        json!({ "prompt": long }),
        json!({ "prompt": "p", "agent": "" }),
        json!({ "prompt": "p", "agent": "two words" }),
        json!({ "prompt": "p", "agent": 7 }),
        json!({ "prompt": "p", "permission_mode": "yolo" }),
        json!({ "prompt": "p", "title": "" }),
    ] {
        let error = w
            .create(&ws, "ws_a", with_task("api", task.clone()))
            .expect_err(&task.to_string());
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{task}"
        );
    }
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM audit_log"), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM thread_hosts"), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM machines"), 0);
    assert_eq!(w.threads.creates.get(), 0);
    assert!(ws.inner.started_env().is_none());

    // A prompt of exactly the limit is taken.
    let most = "x".repeat(PROMPT_MAX_BYTES);
    let ok = w
        .create(&ws, "ws_a", with_task("api", json!({ "prompt": most })))
        .expect("the limit");
    assert_eq!(ok.status(), 201);
}

#[test]
fn a_task_without_a_model_key_is_refused_with_what_to_do_and_nothing_is_written() {
    // M4-008b/M4-008c: a task needs a model key, or Claude Code on the owner's copied login
    // (`login_from`); a keyless workspace with neither is refused, `claude-code` included.
    let w = world(Limits::default());
    let ws = workspace();
    for body in [
        json!({ "name": "api", "task": { "prompt": "go", "agent": "claude-code" }, "egress": ["@claude-code"] }),
        json!({ "name": "api", "task": { "prompt": "go", "agent": "claude" }, "egress": ["@claude-code"] }),
        json!({ "name": "api", "task": { "prompt": "go", "agent": "omp" }, "credentials": {
            "npm": { "host": "registry.npmjs.org", "paths": ["/*"], "header": "authorization",
                     "format": "Bearer {}", "source": "secrets_store:NPM_TOKEN" }
        } }),
    ] {
        let error = w
            .create(&ws, "ws_a", body.clone())
            .expect_err(&body.to_string());
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{body}"
        );
        assert!(error.message.contains("model key"), "{}", error.message);
        assert!(error.message.contains("login_from"), "{}", error.message);
        assert!(error.message.contains("@claude-code"), "{}", error.message);
        assert!(
            error.message.contains("docs/ops/harness-login.md"),
            "{}",
            error.message
        );
    }
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM audit_log"), 0);
    assert!(ws.inner.started_env().is_none());
}

#[test]
fn teumi_is_the_default_and_a_task_with_nothing_for_it_to_run_on_is_refused_saying_what_to_sign_in_to()
 {
    // M4-009f: a task that names no agent runs Teumi, which runs on the copied Claude token, a
    // borrowed ChatGPT sign-in or a Claude API key. With none, the create is refused before
    // anything is written, naming what to sign in to; an OpenAI or other model key is not one.
    assert_eq!(DEFAULT_AGENT, "teumi");
    let w = world(Limits::default());
    let ws = workspace();
    for body in [
        json!({ "name": "api", "task": { "prompt": "go" } }),
        json!({ "name": "api", "task": { "prompt": "go", "agent": "teumi" }, "egress": ["@claude-code", "@openai"] }),
        json!({ "name": "api", "task": { "prompt": "go" }, "credentials": {
            "openai": { "host": "api.openai.com", "paths": ["/v1/*"], "header": "authorization",
                        "format": "Bearer {}", "source": "secrets_store:OPENAI_API_KEY" }
        } }),
    ] {
        let error = w
            .create(&ws, "ws_a", body.clone())
            .expect_err(&body.to_string());
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{body}"
        );
        for words in [
            "Teumi needs a sign-in",
            "Sign in to Claude",
            "Sign in with ChatGPT",
            "login_from",
            "Claude API key",
            "another agent",
        ] {
            assert!(error.message.contains(words), "{words}: {}", error.message);
        }
    }
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM audit_log"), 0);
    // On a Claude API key it runs, as Teumi.
    w.create(
        &workspace(),
        "ws_key",
        with_task("key", json!({ "prompt": "go" })),
    )
    .expect("Teumi on the key");
    let ids = launch_ids("org_acme", "ws_key");
    assert_eq!(
        w.threads.commands(&ids.thread_id)[0]["command"]["agent"],
        "teumi"
    );

    // Without a task, a keyless workspace for a Claude Code sign-in is made as before.
    let out = w
        .create(
            &ws,
            "ws_b",
            json!({ "name": "mine", "egress": ["@claude-code"] }),
        )
        .expect("keyless, no task")
        .to_json();
    assert_eq!(
        out["workspace"]["egress"],
        json!(["api.anthropic.com", "claude.ai", "platform.claude.com"])
    );
}

#[test]
fn only_the_workspace_owner_opens_its_terminal_and_each_opening_is_audited() {
    // M4-008b: a sign-in in the terminal is that person's own Claude account.
    let w = world(Limits::default());
    let ws = workspace();
    w.create(
        &ws,
        "ws_a",
        json!({ "name": "mine", "egress": ["@claude-code"] }),
    )
    .expect("create");
    let terminal = hub::workspaces::terminal::parse(Some("program=login")).unwrap();
    block_on(hub::workspaces::terminal::authorize(
        &w.db,
        &owner(),
        "ws_a",
    ))
    .expect("owner");
    let bob = principal("u_bob", Role::Member);
    let refused = block_on(hub::workspaces::terminal::authorize(&w.db, &bob, "ws_a"));
    assert_eq!(refused.unwrap_err().status, 403);
    let mut stranger = owner();
    stranger.org_id = "org_other".into();
    let missing = block_on(hub::workspaces::terminal::authorize(
        &w.db, &stranger, "ws_a",
    ));
    assert_eq!(missing.unwrap_err().status, 404);
    let nothing = block_on(hub::workspaces::terminal::authorize(
        &w.db,
        &owner(),
        "ws_none",
    ));
    assert_eq!(nothing.unwrap_err().status, 404);
    block_on(hub::workspaces::terminal::record(
        &w.db,
        &owner(),
        "ws_a",
        &terminal,
        "r",
    ))
    .expect("record");
    let audit = block_on(w.db.query(
        "SELECT action, target_id, detail_json FROM audit_log WHERE action = 'workspace.terminal'",
        &[],
    ))
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["target_id"], json!("ws_a"));
    assert!(
        audit[0]["detail_json"]
            .as_str()
            .unwrap()
            .contains("\"program\":\"login\"")
    );
    // An archived workspace has no terminal.
    w.db_exec("UPDATE workspaces SET status = 'archived' WHERE id = 'ws_a'");
    let archived = block_on(hub::workspaces::terminal::authorize(
        &w.db,
        &owner(),
        "ws_a",
    ));
    assert_eq!(archived.unwrap_err().status, 404);
}

#[test]
fn without_a_task_a_create_is_as_before() {
    let w = world(Limits::default());
    for body in [
        json!({ "name": "api" }),
        json!({ "name": "web", "task": null }),
    ] {
        let id = format!("ws_{}", body["name"].as_str().unwrap());
        let out = w.create(&workspace(), &id, body).expect("create").to_json();
        assert!(out.get("thread_id").is_none(), "{out}");
        assert!(out.get("task_id").is_none(), "{out}");
        assert_eq!(out["workspace"]["launch_thread_id"], Value::Null);
        assert_eq!(
            out["workspace"]["machine_id"],
            json!(sandbox_machine_id("org_acme", &id))
        );
        assert_eq!(w.row(&id)["pending_task"], Value::Null);
    }
    assert_eq!(w.threads.creates.get(), 0);
    assert_eq!(w.count("SELECT COUNT(*) FROM thread_hosts"), 0);
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action = 'thread.create'"),
        0
    );
}

#[test]
fn a_launch_that_fails_keeps_the_task_and_the_next_start_makes_the_one_thread() {
    let w = world(Limits::default());
    let ws = workspace();
    w.threads.down.set(true);
    let out = w
        .create(&ws, "ws_a", with_task("api", json!({ "prompt": "go" })))
        .expect("create")
        .to_json();
    assert_eq!(out["workspace"]["run_state"], "running");
    assert_eq!(out["launch_error"]["error"], "internal", "{out}");
    assert!(out.get("thread_id").is_none());
    assert!(w.row("ws_a")["pending_task"].is_string());
    assert_eq!(w.get("ws_a")["launch_thread_id"], Value::Null);

    w.threads.down.set(false);
    w.stop(&ws, "ws_a");
    let ids = launch_ids("org_acme", "ws_a");
    let out = w.start(&ws, "ws_a").expect("start").to_json();
    assert_eq!(out["thread_id"], json!(ids.thread_id));
    assert_eq!(w.threads.count(), 1);
    assert_eq!(w.threads.commands(&ids.thread_id).len(), 1);
    // The retry reached the same thread: still one host row.
    assert_eq!(w.count("SELECT COUNT(*) FROM thread_hosts"), 1);
}

#[test]
fn a_viewer_sees_the_machine_and_the_thread_in_the_list() {
    let w = world(Limits::default());
    let ws = workspace();
    w.create(&ws, "ws_a", with_task("api", json!({ "prompt": "go" })))
        .expect("create");
    let listed = block_on(hub::workspaces::list(
        &w.db,
        &principal("u_bob", Role::Member),
    ))
    .expect("list");
    let one = &listed["workspaces"][0];
    assert_eq!(
        one["machine_id"],
        json!(sandbox_machine_id("org_acme", "ws_a"))
    );
    assert_eq!(
        one["launch_thread_id"],
        json!(launch_ids("org_acme", "ws_a").thread_id)
    );
}

#[test]
fn the_runner_is_told_its_launch_thread_at_every_start_and_wake() {
    let w = world(one_standard_2());
    let (ws_a, ws_b) = (workspace(), workspace());
    // Made without a task: no launch thread in the env.
    w.create(&ws_a, "ws_a", json!({ "name": "plain" }))
        .expect("plain");
    let env = ws_a.inner.started_env().expect("an env");
    assert!(!env.contains_key(LAUNCH_THREAD_ENV), "{env:?}");

    // Queued with a task, then started: the thread to come is named at that start.
    let queued = w
        .create(
            &ws_b,
            "ws_b",
            with_task("tasked", json!({ "prompt": "go" })),
        )
        .expect("queued");
    assert_eq!(queued.status(), 429);
    w.stop(&ws_a, "ws_a");
    w.start(&ws_b, "ws_b").expect("start");
    let ids = launch_ids("org_acme", "ws_b");
    let env = ws_b.inner.started_env().expect("an env");
    assert_eq!(env.get(LAUNCH_THREAD_ENV), Some(&ids.thread_id));

    // A wake from sleep, and a later start, name it again (from the stored thread).
    ws_b.inner.sleep();
    block_on(hub::workspace_do::credential::wake_runner(
        &w.db,
        &w.machines,
        &ws_b,
        &owner(),
        "ws_b",
        NOW,
        "r",
    ))
    .expect("wake");
    assert_eq!(
        ws_b.inner.started_env().unwrap().get(LAUNCH_THREAD_ENV),
        Some(&ids.thread_id)
    );
    w.stop(&ws_b, "ws_b");
    w.start(&ws_b, "ws_b").expect("start again");
    assert_eq!(
        ws_b.inner.started_env().unwrap().get(LAUNCH_THREAD_ENV),
        Some(&ids.thread_id)
    );
    assert_eq!(w.threads.creates.get(), 1);
}

// ---- M4-008c: a new workspace starts with a copy of its owner's Claude login -------------------

/// Ann's signed-in workspace `ws_src` (Claude Code's hosts allowed, no task).
fn with_source(w: &World) -> Workspace {
    let src = workspace();
    w.create(
        &src,
        "ws_src",
        json!({ "name": "signed-in", "egress": ["@claude-code"] }),
    )
    .expect("source");
    src
}

fn create_as(
    w: &World,
    who: &Principal,
    ws: &Workspace,
    id: &str,
    body: Value,
) -> Result<Created, ApiError> {
    block_on(hub::workspaces::create(
        &w.db,
        &w.machines,
        ws,
        who,
        &body,
        w.limits,
        None,
        id,
        NOW,
        "r",
    ))
}

#[test]
fn login_from_copies_the_owners_login_and_its_task_runs_teumi_by_default_without_a_key() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_new",
            json!({ "name": "task", "egress": ["registry.npmjs.org"], "login_from": "ws_src",
                    "task": { "prompt": "Fix the flaky test" } }),
        )
        .expect("create with login_from and no model key");
    assert_eq!(created.status(), 201);
    // Claude Code's hosts come with the login.
    assert_eq!(
        created.to_json()["workspace"]["egress"],
        json!([
            "registry.npmjs.org",
            "api.anthropic.com",
            "claude.ai",
            "platform.claude.com"
        ])
    );
    // The DO is told only which workspace's DO to copy from: a name, no credential.
    assert_eq!(
        *ws.login_from.borrow(),
        [Some("org_acme:ws_src".to_owned())]
    );
    assert!(ws.inner.started_credentials().is_none());
    // The task names no agent, so it runs Teumi on that login (M4-009f).
    let ids = launch_ids("org_acme", "ws_new");
    let command = &w.threads.commands(&ids.thread_id)[0]["command"];
    assert_eq!(command["agent"], "teumi");
    // Recorded with ids only.
    assert_eq!(w.row("ws_new")["login_from"], "ws_src");
    assert_eq!(w.get("ws_new")["login_from"], "ws_src");
    let audit = block_on(w.db.query(
        "SELECT actor_user_id, target_id, detail_json FROM audit_log WHERE action = 'workspace.login_copied'",
        &[],
    ))
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["actor_user_id"], "u_ann");
    assert_eq!(audit[0]["target_id"], "ws_new");
    let detail: Value = serde_json::from_str(audit[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(detail, json!({ "from": "ws_src" }));

    // Claude Code, omp and Teumi run on the copied Claude token too (M4-009e), with no model key.
    for (id, agent) in [
        ("ws_cc", "claude-code"),
        ("ws_omp", "omp"),
        ("ws_teumi", "teumi"),
    ] {
        w.create(
            &workspace(),
            id,
            json!({ "name": id, "login_from": "ws_src", "task": { "prompt": "go", "agent": agent } }),
        )
        .unwrap_or_else(|e| panic!("{agent}: {e:?}"));
    }
}

// ---- M4-008d: Copy my setup ---------------------------------------------------------------------

#[test]
fn login_from_copies_the_setup_too_by_default_at_every_start_and_audits_counts_only() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_new",
            json!({ "name": "copy", "login_from": "ws_src" }),
        )
        .expect("create");
    // The DO is told to copy the settings with the login: a flag, nothing else.
    assert_eq!(*ws.copies.borrow(), [true]);
    assert_eq!(w.get("ws_new")["copies_setup"], true);
    assert_eq!(
        created.to_json()["runner"]["setup"],
        json!({ "copied": true, "files": 0, "skipped": 0 })
    );
    let audit = block_on(w.db.query(
        "SELECT target_id, detail_json FROM audit_log WHERE action = 'workspace.setup_copied'",
        &[],
    ))
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["target_id"], "ws_new");
    let detail: Value = serde_json::from_str(audit[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(
        detail,
        json!({ "from": "ws_src", "files": 0, "skipped": 0 })
    );
    // Every start copies again, like the login.
    w.stop(&ws, "ws_new");
    w.start(&ws, "ws_new").expect("start again");
    assert_eq!(*ws.copies.borrow(), [true, true]);
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action = 'workspace.setup_copied'"),
        2
    );
}

#[test]
fn copy_setup_false_copies_the_login_alone_and_copy_setup_needs_login_from() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_new",
            json!({ "name": "bare", "login_from": "ws_src", "copy_setup": false }),
        )
        .expect("create");
    assert_eq!(*ws.copies.borrow(), [false]);
    assert_eq!(
        *ws.login_from.borrow(),
        [Some("org_acme:ws_src".to_owned())]
    );
    assert_eq!(w.get("ws_new")["copies_setup"], false);
    assert!(created.to_json()["runner"].get("setup").is_none());
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action = 'workspace.setup_copied'"),
        0
    );
    // Without login_from there is nothing to copy from: false is taken, true and junk are not.
    let plain = workspace();
    w.create(
        &plain,
        "ws_plain",
        json!({ "name": "plain", "copy_setup": false }),
    )
    .expect("false is fine");
    assert_eq!(*plain.copies.borrow(), [false]);
    assert_eq!(w.get("ws_plain")["copies_setup"], false);
    let before = w.count("SELECT COUNT(*) FROM workspaces");
    for body in [
        json!({ "name": "x", "copy_setup": true }),
        json!({ "name": "x", "login_from": "ws_src", "copy_setup": "yes" }),
    ] {
        let error = w
            .create(&workspace(), "ws_x", body.clone())
            .expect_err(&body.to_string());
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{body}"
        );
        assert!(error.message.contains("copy_setup"), "{}", error.message);
    }
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), before);
}

// ---- M4-013a: Fork ------------------------------------------------------------------------------

#[test]
fn fork_from_starts_with_the_sources_files_at_every_start_and_audits_ids_only() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_fork",
            json!({ "name": "fork", "fork_from": "ws_src" }),
        )
        .expect("create a fork");
    assert_eq!(created.status(), 201);
    // The DO is told only which workspace's DO to copy the files from: a name.
    assert_eq!(*ws.forks.borrow(), [Some("org_acme:ws_src".to_owned())]);
    // No sign-in comes with the files: that is login_from's.
    assert_eq!(*ws.login_from.borrow(), [None]);
    assert_eq!(created.to_json()["runner"]["forked"], json!({ "dirs": 2 }));
    assert_eq!(w.row("ws_fork")["fork_from"], "ws_src");
    assert_eq!(w.get("ws_fork")["fork_from"], "ws_src");
    let audit = block_on(w.db.query(
        "SELECT actor_user_id, target_id, detail_json FROM audit_log WHERE action = 'workspace.forked'",
        &[],
    ))
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["actor_user_id"], "u_ann");
    assert_eq!(audit[0]["target_id"], "ws_fork");
    let detail: Value = serde_json::from_str(audit[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(detail, json!({ "from": "ws_src", "dirs": 2 }));
    // Every start forks again: a stop loses the disk, as for any workspace.
    w.stop(&ws, "ws_fork");
    w.start(&ws, "ws_fork").expect("start again");
    assert_eq!(ws.forks.borrow().len(), 2);
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action = 'workspace.forked'"),
        2
    );
    // With login_from and copy_setup too: the whole computer, files, settings and sign-ins.
    let full = workspace();
    w.create(
        &full,
        "ws_full",
        json!({ "name": "full", "fork_from": "ws_src", "login_from": "ws_src" }),
    )
    .expect("a full copy");
    assert_eq!(*full.forks.borrow(), [Some("org_acme:ws_src".to_owned())]);
    assert_eq!(
        *full.login_from.borrow(),
        [Some("org_acme:ws_src".to_owned())]
    );
    assert_eq!(*full.copies.borrow(), [true]);
    // A plain workspace is no fork.
    let plain = workspace();
    w.create(&plain, "ws_plain", json!({ "name": "plain" }))
        .expect("plain");
    assert_eq!(*plain.forks.borrow(), [None]);
    assert!(w.get("ws_plain")["fork_from"].is_null());
}

#[test]
fn only_the_sources_owner_may_fork_it_and_only_a_live_workspace_of_the_org() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let before = w.count("SELECT COUNT(*) FROM workspaces");
    let bob = principal("u_bob", Role::Admin);
    let refused = create_as(
        &w,
        &bob,
        &workspace(),
        "ws_bob",
        json!({ "name": "b", "fork_from": "ws_src" }),
    )
    .expect_err("not Bob's");
    assert_eq!((refused.status, refused.code), (403, "forbidden"));
    assert!(refused.message.contains("fork_from"), "{}", refused.message);
    for (body, status) in [
        (json!({ "name": "x", "fork_from": "ws_nope" }), 404),
        (json!({ "name": "x", "fork_from": 7 }), 400),
    ] {
        let error = w
            .create(&workspace(), "ws_x", body.clone())
            .expect_err(&body.to_string());
        assert_eq!(error.status, status, "{body}");
        assert!(error.message.contains("fork_from"), "{}", error.message);
    }
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), before);
    // An archived source cannot be forked.
    block_on(w.db.execute(
        "UPDATE workspaces SET status = 'archived' WHERE id = 'ws_src'",
        &[],
    ))
    .unwrap();
    let gone = w
        .create(
            &workspace(),
            "ws_y",
            json!({ "name": "y", "fork_from": "ws_src" }),
        )
        .expect_err("archived");
    assert_eq!(gone.status, 404);
}

#[test]
fn only_the_sources_owner_may_copy_it_and_only_from_a_live_workspace_of_the_org() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    let before = w.count("SELECT COUNT(*) FROM workspaces");
    // Bob is an admin of the same org: he may make workspaces, never with Ann's login.
    let bob = principal("u_bob", Role::Admin);
    let ws = workspace();
    let refused = create_as(
        &w,
        &bob,
        &ws,
        "ws_bob",
        json!({ "name": "bob", "login_from": "ws_src" }),
    )
    .expect_err("not his");
    assert_eq!((refused.status, refused.code), (403, "forbidden"));
    for (source, status) in [("ws_none", 404), ("bad id!", 400)] {
        let error = w
            .create(&ws, "ws_x", json!({ "name": "x", "login_from": source }))
            .expect_err(source);
        assert_eq!(error.status, status, "{source}");
    }
    // Another org's workspace of the same id is not found.
    let mut other = owner();
    other.org_id = "org_other".to_owned();
    assert_eq!(
        block_on(hub::workspaces::login::owned_source(
            &w.db, &other, "ws_src"
        ))
        .unwrap_err()
        .status,
        404
    );
    assert_eq!(w.count("SELECT COUNT(*) FROM workspaces"), before);
    assert!(ws.login_from.borrow().is_empty());
    // An archived source is gone.
    block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &_src,
        &owner(),
        "ws_src",
        true,
        "r",
    ))
    .expect("archive");
    let gone = w
        .create(&ws, "ws_y", json!({ "name": "y", "login_from": "ws_src" }))
        .expect_err("archived");
    assert_eq!(gone.status, 404);
}

#[test]
fn a_source_without_a_login_is_a_409_and_the_do_says_only_yes_or_no() {
    let src = workspace();
    block_on(hub::workspaces::login::require_login(&src)).expect("present");
    src.login.set(Some(false));
    let none = block_on(hub::workspaces::login::require_login(&src)).unwrap_err();
    assert_eq!(none.status, 409);
    assert!(none.message.contains("setup-token"), "{}", none.message);
    src.login.set(None);
    assert_eq!(
        block_on(hub::workspaces::login::require_login(&src))
            .unwrap_err()
            .status,
        502
    );
}

#[test]
fn a_workspace_with_a_copied_login_is_its_owners_alone() {
    let w = world(Limits::default());
    let src = with_source(&w);
    let ws = workspace();
    w.create(
        &ws,
        "ws_new",
        json!({ "name": "copy", "login_from": "ws_src" }),
    )
    .expect("create");
    let bob = principal("u_bob", Role::Admin);
    let copy_machine = sandbox_machine_id("org_acme", "ws_new");
    let src_machine = sandbox_machine_id("org_acme", "ws_src");
    let guard = |who: &Principal, machine: &str, agent: &str| {
        block_on(hub::workspaces::login::guard_thread(
            &w.db,
            who,
            machine,
            &json!({ "machine_id": machine, "agent": agent }),
        ))
    };
    // Nobody but Ann runs anything on the copy, and nobody but Ann runs an agent that can use her
    // sign-ins on her source.
    assert_eq!(guard(&bob, &copy_machine, "omp").unwrap_err().status, 403);
    assert_eq!(
        guard(&bob, &copy_machine, "claude-code")
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        guard(&bob, &src_machine, "claude-code").unwrap_err().status,
        403
    );
    // Codex, oh-my-pi and Teumi can run on the owner's ChatGPT sign-ins in the workspace (M4-009a).
    for agent in ["omp", "codex", "teumi"] {
        assert_eq!(
            guard(&bob, &src_machine, agent).unwrap_err().status,
            403,
            "{agent}"
        );
    }
    guard(&bob, &src_machine, "opencode").expect("a keyed harness on a workspace with no copy");
    let no_agent = block_on(hub::workspaces::login::guard_thread(
        &w.db,
        &bob,
        &src_machine,
        &json!({ "machine_id": src_machine }),
    ));
    assert_eq!(
        no_agent.unwrap_err().status,
        403,
        "no agent: the default can use the sign-ins"
    );
    guard(&owner(), &copy_machine, "claude-code").expect("the owner");
    guard(&bob, "mch_laptop", "claude-code").expect("not a cloud workspace's machine");
    // The thread route's check holds it too.
    let refused = block_on(hub::dispatch::claim_thread(
        &w.db,
        &bob,
        "th_bob",
        &copy_machine,
        &json!({ "machine_id": copy_machine, "agent": "claude-code" }),
        "thread.create",
        "r",
    ))
    .unwrap_err();
    assert_eq!(refused.status, 403);
    // So is the terminal (M4-008b).
    assert_eq!(
        block_on(hub::workspaces::terminal::authorize(&w.db, &bob, "ws_new"))
            .unwrap_err()
            .status,
        403
    );
    // Only Ann starts it again, which copies the login again; a gone source stops that.
    w.stop(&ws, "ws_new");
    let not_his = block_on(hub::workspaces::start(
        &w.db,
        &w.machines,
        &ws,
        &bob,
        "ws_new",
        w.limits,
        None,
        NOW,
        "r",
    ))
    .unwrap_err();
    assert_eq!(not_his.status, 403);
    w.start(&ws, "ws_new").expect("restart");
    assert_eq!(
        *ws.login_from.borrow(),
        [
            Some("org_acme:ws_src".to_owned()),
            Some("org_acme:ws_src".to_owned())
        ]
    );
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action = 'workspace.login_copied'"),
        2
    );
    w.stop(&ws, "ws_new");
    block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &src,
        &owner(),
        "ws_src",
        true,
        "r",
    ))
    .expect("archive the source");
    assert_eq!(w.start(&ws, "ws_new").unwrap_err().status, 409);
}

// ---- M4-009b: a copy borrows its owner's ChatGPT session ---------------------------------------

/// `POST /v1/workspaces` as the A2A Worker serves it with `login_from`: the source's logins first
/// (`require_logins` for the task's agent), then `create_with` them.
fn create_borrowing(
    w: &World,
    src: &Workspace,
    ws: &Workspace,
    id: &str,
    body: Value,
) -> Result<Created, ApiError> {
    let agent = body.get("task").map(|task| {
        task.get("agent")
            .and_then(Value::as_str)
            .unwrap_or("claude-code")
            .to_owned()
    });
    let kinds = block_on(hub::workspaces::login::require_logins(
        src,
        agent.as_deref(),
    ))?;
    let created = block_on(hub::workspaces::create::create_with(
        &w.db,
        &w.machines,
        ws,
        &owner(),
        &body,
        w.limits,
        None,
        id,
        NOW,
        "r",
        Some(kinds),
    ))?;
    Ok(w.launch(id, created))
}

#[test]
fn login_from_borrows_the_owners_chatgpt_session_and_a_codex_task_needs_no_key() {
    let w = world(Limits::default());
    let src = with_source(&w);
    src.chatgpt.set(true);
    let ws = workspace();
    let created = create_borrowing(
        &w,
        &src,
        &ws,
        "ws_new",
        json!({ "name": "task", "login_from": "ws_src",
                "task": { "prompt": "Fix the flaky test", "agent": "codex" } }),
    )
    .expect("a codex task on the borrowed session, no model key");
    assert_eq!(created.status(), 201);
    // OpenAI's hosts come with the borrowed session, Claude Code's with the copied token.
    assert_eq!(
        created.to_json()["workspace"]["egress"],
        json!([
            "api.anthropic.com",
            "claude.ai",
            "platform.claude.com",
            "api.openai.com",
            "auth.openai.com",
            "chatgpt.com"
        ])
    );
    // The DO is told which workspace to borrow from and that it borrows: a name and a flag.
    assert_eq!(
        *ws.login_from.borrow(),
        [Some("org_acme:ws_src".to_owned())]
    );
    assert_eq!(*ws.borrows.borrow(), [true]);
    assert!(ws.inner.started_credentials().is_none());
    let ids = launch_ids("org_acme", "ws_new");
    assert_eq!(
        w.threads.commands(&ids.thread_id)[0]["command"]["agent"],
        "codex"
    );
    assert_eq!(w.get("ws_new")["borrows_chatgpt"], true);
    let audit = block_on(w.db.query(
        "SELECT detail_json FROM audit_log WHERE action = 'workspace.login_copied'",
        &[],
    ))
    .unwrap();
    let detail: Value = serde_json::from_str(audit[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(detail, json!({ "from": "ws_src", "chatgpt": true }));
    // omp and Teumi run on it too; every start borrows again.
    for (id, agent) in [("ws_omp", "omp"), ("ws_teumi", "teumi")] {
        create_borrowing(
            &w,
            &src,
            &workspace(),
            id,
            json!({ "name": id, "login_from": "ws_src", "task": { "prompt": "go", "agent": agent } }),
        )
        .expect(agent);
    }
    w.stop(&ws, "ws_new");
    w.start(&ws, "ws_new").expect("restart");
    assert_eq!(*ws.borrows.borrow(), [true, true]);
    // A copy of a source without a ChatGPT sign-in does not borrow, and its codex task needs a key.
    let plain = workspace();
    w.create(
        &plain,
        "ws_plain",
        json!({ "name": "plain", "login_from": "ws_src" }),
    )
    .expect("plain copy");
    assert_eq!(*plain.borrows.borrow(), [false]);
    assert_eq!(w.get("ws_plain")["borrows_chatgpt"], false);
    let keyless = w
        .create(
            &workspace(),
            "ws_k",
            json!({ "name": "k", "login_from": "ws_src", "task": { "prompt": "go", "agent": "codex" } }),
        )
        .expect_err("codex without a borrowed session or a key");
    assert_eq!(keyless.status, 400);
}

#[test]
fn the_source_must_hold_what_the_tasks_agent_needs() {
    let src = workspace();
    let logins =
        |agent: Option<&str>| block_on(hub::workspaces::login::require_logins(&src, agent));
    // Claude token only. omp and Teumi run on it; Codex still needs ChatGPT.
    assert!(logins(Some("claude-code")).is_ok());
    assert!(logins(Some("omp")).is_ok());
    assert!(logins(Some("teumi")).is_ok());
    let no_chatgpt = logins(Some("codex")).unwrap_err();
    assert_eq!(no_chatgpt.status, 409);
    assert!(
        no_chatgpt.message.contains("codex-login"),
        "{}",
        no_chatgpt.message
    );
    // ChatGPT sign-in only.
    src.login.set(Some(false));
    src.chatgpt.set(true);
    for agent in ["codex", "omp", "teumi"] {
        assert_eq!(
            logins(Some(agent)).unwrap(),
            hub::workspace_do::LoginKinds {
                claude: false,
                chatgpt: true,
                checked_at: None,
            }
        );
    }
    assert!(logins(None).is_ok());
    let no_claude = logins(Some("claude-code")).unwrap_err();
    assert!(
        no_claude.message.contains("setup-token"),
        "{}",
        no_claude.message
    );
    // An agent on a model key needs neither.
    assert!(logins(Some("opencode")).is_ok());
    // Nothing at all.
    src.chatgpt.set(false);
    assert_eq!(logins(None).unwrap_err().status, 409);
    src.login.set(None);
    assert_eq!(logins(None).unwrap_err().status, 502);
}

#[test]
fn a_copy_may_borrow_only_while_it_is_its_owners_copy_of_a_live_source() {
    let w = world(Limits::default());
    let src = with_source(&w);
    src.chatgpt.set(true);
    let ws = workspace();
    create_borrowing(
        &w,
        &src,
        &ws,
        "ws_new",
        json!({ "name": "copy", "login_from": "ws_src" }),
    )
    .expect("copy");
    w.create(
        &workspace(),
        "ws_plain",
        json!({ "name": "plain", "login_from": "ws_src" }),
    )
    .expect("plain copy");
    w.create(&workspace(), "ws_other", json!({ "name": "other" }))
        .expect("unrelated");
    let check = |source: &str, copy: &str| {
        block_on(hub::workspaces::login::borrow_check(
            &w.db, "org_acme", source, copy,
        ))
    };
    check("ws_src", "ws_new").expect("its owner's copy");
    for (source, copy) in [
        ("ws_src", "ws_plain"),
        ("ws_src", "ws_other"),
        ("ws_other", "ws_new"),
        ("ws_src", "ws_none"),
    ] {
        let refused = check(source, copy).unwrap_err();
        assert_eq!(refused.status, 403, "{source} {copy}");
    }
    assert_eq!(
        block_on(hub::workspaces::login::borrow_check(
            &w.db,
            "org_other",
            "ws_src",
            "ws_new"
        ))
        .unwrap_err()
        .status,
        403
    );
    // Another owner: refused, checked at each refresh.
    block_on(w.db.execute(
        "UPDATE workspaces SET owner_user_id = 'u_bob' WHERE id = 'ws_new'",
        &[],
    ))
    .unwrap();
    assert!(
        check("ws_src", "ws_new")
            .unwrap_err()
            .message
            .contains("owner")
    );
    block_on(w.db.execute(
        "UPDATE workspaces SET owner_user_id = 'u_ann' WHERE id = 'ws_new'",
        &[],
    ))
    .unwrap();
    check("ws_src", "ws_new").expect("again");
    // An archived source stops the copy's refreshes.
    block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &src,
        &owner(),
        "ws_src",
        true,
        "r",
    ))
    .expect("archive the source");
    assert_eq!(check("ws_src", "ws_new").unwrap_err().status, 409);
    // An archived copy may not borrow either.
    block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &ws,
        &owner(),
        "ws_new",
        true,
        "r",
    ))
    .expect("archive the copy");
    assert_eq!(check("ws_src", "ws_new").unwrap_err().status, 403);
}

// ---- M7-012c: the New workspace page's sign-ins ------------------------------------------------

#[test]
fn a_workspaces_signins_are_yes_or_no_for_its_owner_only() {
    let w = world(Limits::default());
    let ws = workspace();
    w.create(
        &ws,
        "ws_home",
        json!({ "name": "home", "egress": ["@claude-code", "@openai"] }),
    )
    .expect("create");
    let signins =
        |who: &Principal, id: &str| block_on(hub::workspaces::login::signins(&w.db, who, id, &ws));
    // The saved Claude sign-in only, and when the Workspace DO looked.
    ws.checked_at.set(Some(1_800_000_000_123));
    assert_eq!(
        signins(&owner(), "ws_home").unwrap(),
        json!({ "claude": true, "chatgpt": false, "checked_at": 1_800_000_000_123_i64 })
    );
    // Both, then neither (never checked).
    ws.chatgpt.set(true);
    assert_eq!(
        signins(&owner(), "ws_home").unwrap(),
        json!({ "claude": true, "chatgpt": true, "checked_at": 1_800_000_000_123_i64 })
    );
    ws.login.set(Some(false));
    ws.chatgpt.set(false);
    ws.checked_at.set(None);
    let answer = signins(&owner(), "ws_home").unwrap();
    assert_eq!(
        answer,
        json!({ "claude": false, "chatgpt": false, "checked_at": null })
    );
    // Nothing else is in the answer.
    assert_eq!(answer.as_object().unwrap().len(), 3);
    // Another member of the org: 403, the DO is not asked.
    let bob = principal("u_bob", Role::Member);
    let refused = signins(&bob, "ws_home").unwrap_err();
    assert_eq!(refused.status, 403);
    assert!(refused.message.contains("owner"), "{}", refused.message);
    // Another org's, a missing one, an archived one: 404.
    let mut stranger = owner();
    stranger.org_id = "org_other".into();
    assert_eq!(signins(&stranger, "ws_home").unwrap_err().status, 404);
    assert_eq!(signins(&owner(), "ws_none").unwrap_err().status, 404);
    // The DO cannot say: 502.
    ws.login.set(None);
    assert_eq!(signins(&owner(), "ws_home").unwrap_err().status, 502);
    ws.login.set(Some(true));
    // Not audited.
    assert_eq!(
        w.count("SELECT COUNT(*) FROM audit_log WHERE action LIKE '%signin%'"),
        0
    );
    w.db_exec("UPDATE workspaces SET status = 'archived' WHERE id = 'ws_home'");
    assert_eq!(signins(&owner(), "ws_home").unwrap_err().status, 404);
}

// ---- M4-009d: Claude models on a Claude API key, never beside the Claude plan ------------------

/// A Claude API key the owner added (`org_credential:` in the app; a Secrets Store secret here,
/// which needs no master key), bound as the app binds it.
fn claude_key() -> Value {
    json!({
        "anthropic": {
            "host": "api.anthropic.com",
            "paths": ["/v1/*"],
            "header": "x-api-key",
            "source": "secrets_store:ANTHROPIC_KEY",
        }
    })
}

#[test]
fn a_claude_api_key_runs_omp_and_teumi_and_the_runner_is_told_at_every_start_and_wake() {
    use hub::workspaces::claude_key::EDGE_KEYS_ENV;
    let w = world(Limits::default());
    for (id, agent) in [("ws_omp", "omp"), ("ws_teumi", "teumi")] {
        let ws = workspace();
        let created = w
            .create(
                &ws,
                id,
                json!({ "name": id, "egress": ["@claude-code", "@openai"],
                        "credentials": claude_key(),
                        "task": { "prompt": "Fix the flaky test", "agent": agent } }),
            )
            .expect(agent);
        assert_eq!(created.status(), 201);
        let workspace = &created.to_json()["workspace"];
        assert_eq!(workspace["claude_api_key"], true, "{workspace}");
        assert_eq!(workspace["login_from"], Value::Null);
        assert_eq!(workspace["borrows_chatgpt"], false);
        // No sign-in copied, nothing borrowed; the runner is told the key's provider, not the key.
        assert_eq!(*ws.login_from.borrow(), [None]);
        assert_eq!(*ws.borrows.borrow(), [false]);
        let env = ws.inner.started_env().expect("an env");
        assert_eq!(
            env.get(EDGE_KEYS_ENV).map(String::as_str),
            Some("anthropic")
        );
        assert!(
            env.values().all(|v| !v.contains("ANTHROPIC_KEY")),
            "{env:?}"
        );
        let ids = launch_ids("org_acme", id);
        assert_eq!(
            w.threads.commands(&ids.thread_id)[0]["command"]["agent"],
            agent
        );
        assert_eq!(w.get(id)["claude_api_key"], true);
        // A wake names it again.
        ws.inner.sleep();
        block_on(hub::workspace_do::credential::wake_runner(
            &w.db,
            &w.machines,
            &ws,
            &owner(),
            id,
            NOW,
            "r",
        ))
        .expect("wake");
        assert_eq!(
            ws.inner
                .started_env()
                .unwrap()
                .get(EDGE_KEYS_ENV)
                .map(String::as_str),
            Some("anthropic")
        );
    }
    // Without the key, nothing is named, and the list says so.
    let plain = workspace();
    w.create(&plain, "ws_plain", json!({ "name": "plain" }))
        .expect("plain");
    assert!(
        !plain
            .inner
            .started_env()
            .unwrap()
            .contains_key(EDGE_KEYS_ENV)
    );
    assert_eq!(w.get("ws_plain")["claude_api_key"], false);
    // A key on another host is not a Claude API key.
    let openai = workspace();
    w.create(
        &openai,
        "ws_openai",
        json!({ "name": "openai", "credentials": { "openai": { "host": "api.openai.com",
            "paths": ["/v1/*"], "header": "authorization", "source": "secrets_store:OPENAI" } } }),
    )
    .expect("openai key");
    assert!(
        !openai
            .inner
            .started_env()
            .unwrap()
            .contains_key(EDGE_KEYS_ENV)
    );
    assert_eq!(w.get("ws_openai")["claude_api_key"], false);
}

#[test]
fn a_workspace_runs_on_the_claude_plan_or_a_claude_api_key_never_both() {
    let w = world(Limits::default());
    let src = with_source(&w);
    src.chatgpt.set(true);
    // login_from (the plan's copy and the ChatGPT borrow) with a key: 400, whatever the agent,
    // and before the source is asked anything (create_with gets no logins here).
    for task in [
        Value::Null,
        json!({ "prompt": "go", "agent": "omp" }),
        json!({ "prompt": "go", "agent": "teumi" }),
        json!({ "prompt": "go", "agent": "claude-code" }),
        json!({ "prompt": "go" }),
    ] {
        let ws = workspace();
        let body = json!({ "name": "both", "login_from": "ws_src", "credentials": claude_key(), "task": task });
        let error = w
            .create(&ws, "ws_both", body.clone())
            .expect_err(&body.to_string());
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{body}"
        );
        assert!(error.message.contains("never both"), "{}", error.message);
        assert!(error.message.contains("login_from"), "{}", error.message);
        assert!(ws.login_from.borrow().is_empty());
        // The A2A route's own check, before it asks the source's DO.
        let raw = hub::workspaces::claude_key::plan_or_key(
            true,
            None,
            hub::workspaces::claude_key::body_binds_key(&body),
        )
        .unwrap_err();
        assert_eq!(raw.status, 400);
    }
    // A claude-code task with a key: 400 (Claude Code is the plan's harness).
    let error = w
        .create(
            &workspace(),
            "ws_cc",
            json!({ "name": "cc", "credentials": claude_key(),
                    "task": { "prompt": "go", "agent": "claude-code" } }),
        )
        .expect_err("claude-code on a key");
    assert_eq!(error.status, 400);
    assert!(error.message.contains("omp or teumi"), "{}", error.message);
    // Nothing was written for any of them.
    assert_eq!(
        w.count("SELECT COUNT(*) FROM workspaces WHERE id IN ('ws_both', 'ws_cc')"),
        0
    );
    assert_eq!(w.count("SELECT COUNT(*) FROM workspace_credentials"), 0);
    // The plan without a key, and the key without the plan, are both fine.
    w.create(
        &workspace(),
        "ws_plan",
        json!({ "name": "plan", "login_from": "ws_src", "task": { "prompt": "go" } }),
    )
    .expect("the plan alone");
    w.create(
        &workspace(),
        "ws_key",
        json!({ "name": "key", "credentials": claude_key(), "task": { "prompt": "go" } }),
    )
    .expect("the key alone, default agent omp");
    // The claude adapter (Agent SDK, M1A-017a) on a key is not the plan either.
    w.create(
        &workspace(),
        "ws_sdk",
        json!({ "name": "sdk", "credentials": claude_key(), "task": { "prompt": "go", "agent": "claude" } }),
    )
    .expect("the claude adapter on a key");
}

fn put_key(w: &World, workspace_id: &str) -> Result<(u16, Value), ApiError> {
    block_on(hub::credentials::put(
        &w.db,
        &owner(),
        workspace_id,
        "anthropic",
        &claude_key()["anthropic"],
        1,
        "r",
    ))
}

#[test]
fn a_claude_api_key_added_later_follows_the_same_rule() {
    let w = world(Limits::default());
    let _src = with_source(&w);
    // A copy of the plan's sign-in: refused.
    w.create(
        &workspace(),
        "ws_copy",
        json!({ "name": "copy", "login_from": "ws_src" }),
    )
    .expect("copy");
    let error = put_key(&w, "ws_copy").expect_err("key on a copy");
    assert_eq!(error.status, 400);
    assert!(error.message.contains("never both"), "{}", error.message);
    // One waiting to launch a claude-code task: refused.
    let ws = workspace();
    w.create(&ws, "ws_waiting", json!({ "name": "waiting" }))
        .expect("plain");
    w.db_exec(
        "UPDATE workspaces SET pending_task = '{\"prompt\":\"go\",\"agent\":\"claude-code\"}' \
         WHERE id = 'ws_waiting'",
    );
    assert_eq!(put_key(&w, "ws_waiting").unwrap_err().status, 400);
    // A plain one: added, and its next start tells the runner.
    let plain = workspace();
    w.create(&plain, "ws_plain", json!({ "name": "plain" }))
        .expect("plain");
    assert_eq!(put_key(&w, "ws_plain").expect("added").0, 201);
    assert_eq!(w.get("ws_plain")["claude_api_key"], true);
    w.stop(&plain, "ws_plain");
    w.start(&plain, "ws_plain").expect("start");
    assert_eq!(
        plain
            .inner
            .started_env()
            .unwrap()
            .get(hub::workspaces::claude_key::EDGE_KEYS_ENV)
            .map(String::as_str),
        Some("anthropic")
    );
    // Other hosts are not checked.
    let other = json!({ "host": "api.openai.com", "paths": ["/v1/*"], "header": "authorization",
                        "source": "secrets_store:OPENAI" });
    block_on(hub::credentials::put(
        &w.db,
        &owner(),
        "ws_copy",
        "openai",
        &other,
        1,
        "r",
    ))
    .expect("an OpenAI key on a copy");
    // The route also asks the workspace's DO: a saved Claude sign-in there is a 409, a DO that
    // cannot say a 502, none fine; and only an admin gets that far.
    let do_check = |ws: &Workspace, who: &Principal| {
        block_on(hub::workspaces::claude_key::require_no_plan_sign_in(
            who, ws,
        ))
    };
    let signed_in = workspace();
    let held = do_check(&signed_in, &owner()).unwrap_err();
    assert_eq!((held.status, held.code), (409, "invalid_state"));
    assert!(held.message.contains("new workspace"), "{}", held.message);
    signed_in.login.set(None);
    assert_eq!(do_check(&signed_in, &owner()).unwrap_err().status, 502);
    signed_in.login.set(Some(false));
    do_check(&signed_in, &owner()).expect("no plan sign-in");
    let bob = principal("u_bob", Role::Member);
    assert_eq!(do_check(&signed_in, &bob).unwrap_err().status, 403);
    assert!(hub::workspaces::claude_key::names_key_host(
        &claude_key()["anthropic"]
    ));
}

#[test]
fn the_terminal_of_a_workspace_on_a_claude_api_key_runs_no_claude_plan_program() {
    let w = world(Limits::default());
    w.create(
        &workspace(),
        "ws_key",
        json!({ "name": "key", "egress": ["@claude-code", "@openai"], "credentials": claude_key() }),
    )
    .expect("key");
    w.create(
        &workspace(),
        "ws_plan",
        json!({ "name": "plan", "egress": ["@claude-code", "@openai"] }),
    )
    .expect("plan");
    let check = |id: &str, program: &str| {
        block_on(hub::workspaces::claude_key::check_terminal(
            &w.db, "org_acme", id, program,
        ))
    };
    for program in ["login", "setup-token", "claude", "continue"] {
        let error = check("ws_key", program).unwrap_err();
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{program}"
        );
        assert!(
            error.message.contains("Claude API key"),
            "{}",
            error.message
        );
        check("ws_plan", program).expect(program);
    }
    for program in [
        "status",
        "logout",
        "forget-token",
        "codex-login",
        "omp-login",
        "teumi-login",
    ] {
        check("ws_key", program).expect(program);
    }
}
