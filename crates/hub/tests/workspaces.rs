//! M4-002: cloud workspace create, admission against the account's container limits, start,
//! stop and list, over the real D1 schema (an in-memory SQLite with every migration), a Machine
//! DO core in memory and the fake Workspace DO.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::machines::core::{Auth, MachineCore};
use hub::machines::store::MemoryStore;
use hub::threads::ApiError;
use hub::workspace_do::credential::{
    MACHINE_CREDENTIAL_ENV, Rotation, SandboxMachines, sandbox_machine_id,
};
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{InstanceType, StatusRequest, WorkspaceControl};
use hub::workspaces::admission::{Usage, size};
use hub::workspaces::{Created, Limits};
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
    fail_rotate: std::cell::Cell<bool>,
}

impl Machines {
    fn auth(&self, machine_id: &str, credential: &str, now_ms: u64) -> Auth {
        let cores = self.cores.borrow();
        let core = cores.get(machine_id).expect("the machine's object exists");
        core.authenticate(Some(&format!("Bearer {credential}")), now_ms)
    }
}

impl Machines {
    fn workspace_of(&self, machine_id: &str) -> Option<String> {
        self.cores.borrow()[machine_id].state().workspace_id.clone()
    }
}

impl SandboxMachines for Machines {
    fn rotate(&self, rotation: &Rotation<'_>) -> impl Future<Output = Result<(), ApiError>> {
        if self.fail_rotate.get() {
            return ready(Err(ApiError::internal("machine DO down")));
        }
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
        self.inner.start(req).await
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

fn credential_of(ws: &Workspace) -> String {
    ws.inner
        .started_env()
        .expect("the start had an env")
        .get(MACHINE_CREDENTIAL_ENV)
        .expect("the credential is in the env")
        .clone()
}

fn register_default(db: &Fake) {
    block_on(db.execute(
        "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
         VALUES ('org_acme', 'v1', 'sha256:aaaa', 'sbom/x.json', 1)",
        &[],
    ))
    .unwrap();
}

/// A world: the database with a default image, the machines, and one fake per workspace.
struct World {
    db: Fake,
    machines: Machines,
    limits: Limits,
}

fn world(limits: Limits) -> World {
    let db = seeded();
    register_default(&db);
    World {
        db,
        machines: Machines::default(),
        limits,
    }
}

impl World {
    fn create(&self, ws: &Workspace, id: &str, body: Value) -> Result<Created, ApiError> {
        self.create_as(&owner(), ws, id, body)
    }

    fn create_as(
        &self,
        caller: &Principal,
        ws: &Workspace,
        id: &str,
        body: Value,
    ) -> Result<Created, ApiError> {
        block_on(hub::workspaces::create(
            &self.db,
            &self.machines,
            ws,
            caller,
            &body,
            self.limits,
            None,
            id,
            NOW,
            "r",
        ))
    }

    fn start(&self, ws: &Workspace, id: &str) -> Result<Created, ApiError> {
        block_on(hub::workspaces::start(
            &self.db,
            &self.machines,
            ws,
            &owner(),
            id,
            self.limits,
            None,
            NOW,
            "r",
        ))
    }

    fn stop(&self, ws: &Workspace, id: &str) -> Value {
        block_on(hub::workspaces::stop(
            &self.db,
            &self.machines,
            ws,
            &owner(),
            id,
            true,
            "r",
        ))
        .expect("stop")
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

fn text(row: &Row, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Room for exactly one `standard-2` (1 vCPU, 6 GiB).
fn one_standard_2() -> Limits {
    Limits {
        vcpu_16ths: 16,
        memory_mib: 6 * 1024,
    }
}

// ---- tests -------------------------------------------------------------------------------------

#[test]
fn a_create_stores_the_workspace_and_starts_its_runner_with_the_egress_given() {
    let w = world(Limits::default());
    let ws = workspace();
    let created = w
        .create(
            &ws,
            "ws_a",
            json!({ "name": "api", "egress": ["api.github.com", "registry.npmjs.org", "api.github.com"] }),
        )
        .expect("create");
    assert_eq!(created.status(), 201);
    let out = created.to_json();
    assert_eq!(out["workspace"]["run_state"], "running");
    assert_eq!(out["workspace"]["instance"], "standard-2");
    assert_eq!(out["workspace"]["image_tag"], "v1");
    assert_eq!(
        out["workspace"]["egress"],
        json!(["api.github.com", "registry.npmjs.org"])
    );
    assert_eq!(
        out["runner"]["machine_id"],
        sandbox_machine_id("org_acme", "ws_a")
    );
    assert!(
        !out.to_string().contains(&credential_of(&ws)),
        "no credential in the answer"
    );
    // The runner's credential works, and its machine names the workspace for the keep-alive.
    let machine = sandbox_machine_id("org_acme", "ws_a");
    assert_eq!(
        w.machines.auth(&machine, &credential_of(&ws), NOW),
        Auth::Ok
    );
    assert_eq!(w.machines.workspace_of(&machine).as_deref(), Some("ws_a"));
    // The DO got the allowlist as stored, and the size.
    assert_eq!(
        ws.inner.egress(),
        Some(vec![
            "api.github.com".to_owned(),
            "registry.npmjs.org".to_owned()
        ])
    );
    assert_eq!(ws.inner.instance(), Some(InstanceType::Standard2));
    let row = w.row("ws_a");
    assert_eq!(text(&row, "kind").as_deref(), Some("cloud"));
    assert_eq!(text(&row, "owner_user_id").as_deref(), Some("u_ann"));
    assert_eq!(text(&row, "queued_at"), None);
}

#[test]
fn an_empty_allowlist_is_kept_empty_and_nothing_is_added() {
    let w = world(Limits::default());
    let ws = workspace();
    w.create(&ws, "ws_a", json!({ "name": "quiet", "egress": [] }))
        .expect("create");
    assert_eq!(ws.inner.egress(), Some(vec![]));
    let ws = workspace();
    w.create(&ws, "ws_b", json!({ "name": "none" }))
        .expect("create");
    assert_eq!(
        ws.inner.egress(),
        Some(vec![]),
        "a missing list is an empty one"
    );
}

#[test]
fn sizes_lite_to_standard_4_are_allowed_and_anything_else_is_400() {
    let w = world(Limits::default());
    for (i, size) in ["lite", "basic", "standard-1", "standard-3", "standard-4"]
        .iter()
        .enumerate()
    {
        let ws = workspace();
        let created = w
            .create(
                &ws,
                &format!("ws_{i}"),
                json!({ "name": format!("w{i}"), "instance": size }),
            )
            .expect("create");
        assert_eq!(created.to_json()["workspace"]["instance"], *size);
    }
    for bad in [json!("standard-5"), json!("dev"), json!(2)] {
        let error = w
            .create(
                &workspace(),
                "ws_bad",
                json!({ "name": "bad", "instance": bad }),
            )
            .expect_err("refused");
        assert_eq!(error.status, 400);
    }
    assert!(
        block_on(w.db.query("SELECT id FROM workspaces WHERE id = 'ws_bad'", &[]))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn bad_names_and_egress_entries_are_400() {
    let w = world(Limits::default());
    let cases = [
        json!({ "name": "" }),
        json!({ "name": "x".repeat(65) }),
        json!({ "name": "a/b" }),
        json!({ "name": "ok", "egress": "api.github.com" }),
        json!({ "name": "ok", "egress": ["https://api.github.com"] }),
        json!({ "name": "ok", "egress": ["API.github.com"] }),
        json!({ "name": "ok", "egress": ["-x.com"] }),
        json!({ "name": "ok", "egress": (0..65).map(|i| format!("h{i}.com")).collect::<Vec<_>>() }),
    ];
    for body in cases {
        let error = w
            .create(&workspace(), "ws_x", body.clone())
            .expect_err("refused");
        assert_eq!(error.status, 400, "{body}");
    }
}

#[test]
fn a_name_is_unique_in_the_org() {
    let w = world(Limits::default());
    w.create(&workspace(), "ws_a", json!({ "name": "api" }))
        .expect("first");
    let error = w
        .create(&workspace(), "ws_b", json!({ "name": "api" }))
        .expect_err("second");
    assert_eq!(error.status, 409);
}

#[test]
fn over_the_limits_a_create_waits_in_the_queue_with_its_place() {
    let w = world(one_standard_2());
    let first = workspace();
    assert_eq!(
        w.create(&first, "ws_1", json!({ "name": "one" }))
            .unwrap()
            .status(),
        201
    );
    let second = workspace();
    let queued = w.create(&second, "ws_2", json!({ "name": "two" })).unwrap();
    assert_eq!(queued.status(), 429);
    assert_eq!(queued.to_json()["position"], 1);
    assert_eq!(queued.to_json()["workspace"]["run_state"], "queued");
    assert_eq!(second.inner.starts(), 0, "nothing started");
    let third = workspace();
    let queued = w
        .create(&third, "ws_3", json!({ "name": "three" }))
        .unwrap();
    assert_eq!(queued.to_json()["position"], 2);
    // A machine credential is only minted for a start.
    assert!(
        block_on(w.db.query(
            "SELECT id FROM machines WHERE id = ?",
            &[sandbox_machine_id("org_acme", "ws_2").into()]
        ))
        .unwrap()
        .is_empty()
    );

    // Still full: a start again keeps its place.
    assert_eq!(w.start(&second, "ws_2").unwrap().to_json()["position"], 1);
    // The first stops: the queue moves in order, the third waits behind the second.
    w.stop(&first, "ws_1");
    assert_eq!(
        text(&w.row("ws_1"), "run_state").as_deref(),
        Some("stopped")
    );
    assert_eq!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(
        w.start(&third, "ws_3").unwrap().status(),
        429,
        "not its turn"
    );
    assert_eq!(w.start(&second, "ws_2").unwrap().status(), 201);
    assert_eq!(second.inner.starts(), 1);
    assert_eq!(w.start(&third, "ws_3").unwrap().to_json()["position"], 1);
}

#[test]
fn memory_counts_as_well_as_vcpu() {
    let limits = Limits {
        vcpu_16ths: 1_000,
        memory_mib: 8 * 1024,
    };
    let w = world(limits);
    assert_eq!(
        w.create(&workspace(), "ws_1", json!({ "name": "a" }))
            .unwrap()
            .status(),
        201
    );
    assert_eq!(
        w.create(&workspace(), "ws_2", json!({ "name": "b" }))
            .unwrap()
            .status(),
        429,
        "12 GiB is over 8 GiB"
    );
    // A small one still waits behind the queue: first in, first out.
    assert_eq!(
        w.create(
            &workspace(),
            "ws_3",
            json!({ "name": "c", "instance": "basic" })
        )
        .unwrap()
        .status(),
        429
    );
}

#[test]
fn a_failed_start_marks_the_workspace_stopped_and_frees_its_room() {
    let w = world(one_standard_2());
    let mut failing = workspace();
    failing.fail_start = true;
    let error = w
        .create(&failing, "ws_1", json!({ "name": "one" }))
        .expect_err("start failed");
    assert_eq!(error.status, 502);
    assert_eq!(
        text(&w.row("ws_1"), "run_state").as_deref(),
        Some("stopped")
    );
    assert_eq!(
        w.create(&workspace(), "ws_2", json!({ "name": "two" }))
            .unwrap()
            .status(),
        201
    );
    // A stopped workspace starts again with what it was created with.
    let again = workspace();
    w.stop(&workspace(), "ws_2");
    assert_eq!(w.start(&again, "ws_1").unwrap().status(), 201);
    assert_eq!(again.inner.instance(), Some(InstanceType::Standard2));
}

#[test]
fn a_running_workspace_does_not_start_twice() {
    let w = world(Limits::default());
    let ws = workspace();
    w.create(&ws, "ws_1", json!({ "name": "one" })).unwrap();
    assert_eq!(w.start(&ws, "ws_1").expect_err("running").status, 409);
}

#[test]
fn only_admins_create_start_or_stop_and_viewers_list() {
    let w = world(Limits::default());
    let member = principal("u_bob", Role::Member);
    assert_eq!(
        w.create_as(&member, &workspace(), "ws_m", json!({ "name": "m" }))
            .expect_err("member")
            .status,
        403
    );
    w.create(&workspace(), "ws_1", json!({ "name": "one" }))
        .unwrap();
    w.create(&workspace(), "ws_2", json!({ "name": "two" }))
        .unwrap();
    let viewer = principal("u_bob", Role::Viewer);
    let listed = block_on(hub::workspaces::list(&w.db, &viewer)).unwrap();
    let names: Vec<&str> = listed["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"one") && names.contains(&"two"));
    assert_eq!(
        block_on(hub::workspaces::get(&w.db, &viewer, "ws_1")).unwrap()["name"],
        "one"
    );
    // Archived workspaces leave the list; another org's id is not found.
    w.stop(&workspace(), "ws_1");
    let listed = block_on(hub::workspaces::list(&w.db, &viewer)).unwrap();
    assert_eq!(listed["workspaces"].as_array().unwrap().len(), 1);
    let mut stranger = owner();
    stranger.org_id = "org_other".to_owned();
    assert_eq!(
        block_on(hub::workspaces::get(&w.db, &stranger, "ws_2"))
            .expect_err("other org")
            .status,
        404
    );
}

#[test]
fn sizes_and_limits_follow_cloudflare() {
    assert_eq!(size(InstanceType::Lite), (1, 256));
    assert_eq!(size(InstanceType::Standard2), (16, 6 * 1024));
    assert_eq!(size(InstanceType::Standard4), (64, 12 * 1024));
    assert_eq!(
        Limits::default(),
        Limits {
            vcpu_16ths: 1_500 * 16,
            memory_mib: 6 * 1024 * 1024
        }
    );
    assert_eq!(
        Limits::from_vars(Some("10"), Some("4096")),
        Limits {
            vcpu_16ths: 160,
            memory_mib: 4096
        }
    );
    assert_eq!(Limits::from_vars(Some("x"), Some("0")), Limits::default());
    let full = Usage {
        vcpu_16ths: 160,
        memory_mib: 0,
    };
    assert!(!full.fits(InstanceType::Lite, Limits::from_vars(Some("10"), None)));
}

/// Dec 30 (Jacob: "Delete backups too"): a checkpoint row of `ws_1`, with its backup's handle.
fn checkpoint(w: &World, id: &str, name: Option<&str>) {
    let handle = json!({ "id": format!("bak-{id}"), "dir": "/workspace", "size": 1, "sha256": "0", "format": "tar+zstd/1" });
    block_on(w.db.execute(
        "INSERT INTO checkpoints (id, org_id, workspace_id, label, name, handle) VALUES (?, 'org_acme', 'ws_1', 'turn', ?, ?)",
        &[
            id.into(),
            name.map_or(Param::Null, |n| Param::Text(n.to_owned())),
            handle.to_string().into(),
        ],
    ))
    .unwrap();
}

fn checkpoints_of(w: &World, id: &str) -> usize {
    block_on(w.db.query(
        "SELECT id FROM checkpoints WHERE workspace_id = ?",
        &[id.into()],
    ))
    .unwrap()
    .len()
}

fn archive_audits(w: &World) -> Vec<Row> {
    block_on(w.db.query(
        "SELECT target_id, detail_json FROM audit_log WHERE action = 'workspace.archive'",
        &[],
    ))
    .unwrap()
}

#[test]
fn deleting_a_workspace_deletes_its_backups_and_checkpoints_and_records_it() {
    let w = world(one_standard_2());
    let ws = workspace();
    assert_eq!(
        w.create(&ws, "ws_1", json!({ "name": "one" }))
            .unwrap()
            .status(),
        201
    );
    checkpoint(&w, "ck_1", None);
    checkpoint(&w, "ck_2", Some("before the refactor"));
    w.stop(&ws, "ws_1");
    assert_eq!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    // The DO was asked to forget the workspace, named checkpoints too, and the rows are gone.
    assert_eq!(
        ws.inner.forgets(),
        vec![vec!["bak-ck_1".to_owned(), "bak-ck_2".to_owned()]]
    );
    assert_eq!(checkpoints_of(&w, "ws_1"), 0);
    let audits = archive_audits(&w);
    assert_eq!(audits.len(), 1);
    let detail: Value = serde_json::from_str(&text(&audits[0], "detail_json").unwrap()).unwrap();
    assert_eq!(
        detail,
        json!({ "owner_user_id": "u_ann", "backups_deleted": 2, "backups_waiting": 0 })
    );
}

#[test]
fn a_failed_delete_of_its_backups_leaves_it_unarchived_for_a_second_try() {
    let w = world(one_standard_2());
    let ws = workspace();
    assert_eq!(
        w.create(&ws, "ws_1", json!({ "name": "one" }))
            .unwrap()
            .status(),
        201
    );
    checkpoint(&w, "ck_1", None);
    ws.inner.fail_next_forget();
    let failed = block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &ws,
        &owner(),
        "ws_1",
        true,
        "r",
    ));
    assert!(failed.is_err(), "the delete answers the failure");
    assert_ne!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(checkpoints_of(&w, "ws_1"), 1, "nothing forgotten");
    assert!(archive_audits(&w).is_empty());
    // The second try finishes it.
    w.stop(&ws, "ws_1");
    assert_eq!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(checkpoints_of(&w, "ws_1"), 0);
}

#[test]
fn one_archived_before_keeps_what_it_has_and_a_plain_stop_deletes_nothing() {
    let w = world(one_standard_2());
    let ws = workspace();
    assert_eq!(
        w.create(&ws, "ws_1", json!({ "name": "one" }))
            .unwrap()
            .status(),
        201
    );
    checkpoint(&w, "ck_1", None);
    // The runner's own stop only stops it.
    block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &ws,
        &owner(),
        "ws_1",
        false,
        "r",
    ))
    .unwrap();
    assert!(ws.inner.forgets().is_empty());
    assert_eq!(checkpoints_of(&w, "ws_1"), 1);
    // A workspace archived before Dec 30: deleting it again leaves its backups alone.
    block_on(w.db.execute(
        "UPDATE workspaces SET status = 'archived' WHERE id = 'ws_1'",
        &[],
    ))
    .unwrap();
    w.stop(&ws, "ws_1");
    assert!(ws.inner.forgets().is_empty());
    assert_eq!(checkpoints_of(&w, "ws_1"), 1);
}

#[test]
fn only_the_workspaces_owner_may_delete_it_with_its_backups() {
    let w = world(one_standard_2());
    let ws = workspace();
    assert_eq!(
        w.create(&ws, "ws_1", json!({ "name": "one" }))
            .unwrap()
            .status(),
        201
    );
    checkpoint(&w, "ck_1", None);
    // Another admin of the org (#222: a person's cloud copy is theirs).
    let other = principal("u_other", Role::Admin);
    let refused = block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &ws,
        &other,
        "ws_1",
        true,
        "r",
    ))
    .expect_err("not theirs");
    assert_eq!(refused.status, 403);
    assert!(ws.inner.forgets().is_empty(), "nothing deleted");
    assert_eq!(checkpoints_of(&w, "ws_1"), 1);
    assert_ne!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(ws.inner.starts(), 1, "and it was not stopped either");
    // Its owner may.
    w.stop(&ws, "ws_1");
    assert_eq!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(checkpoints_of(&w, "ws_1"), 0);
}

#[test]
fn the_org_owner_may_delete_another_persons_workspace_and_the_log_says_whose() {
    let w = world(one_standard_2());
    let ws = workspace();
    let bob = principal("u_bob", Role::Admin);
    assert_eq!(
        w.create_as(&bob, &ws, "ws_1", json!({ "name": "bobs" }))
            .unwrap()
            .status(),
        201
    );
    checkpoint(&w, "ck_1", None);
    // Another admin may not.
    let other = principal("u_other", Role::Admin);
    let refused = block_on(hub::workspaces::stop(
        &w.db,
        &w.machines,
        &ws,
        &other,
        "ws_1",
        true,
        "r",
    ))
    .expect_err("not theirs");
    assert_eq!(refused.status, 403);
    assert!(ws.inner.forgets().is_empty());
    // The org owner (Ann) may: it runs on their account.
    w.stop(&ws, "ws_1");
    assert_eq!(text(&w.row("ws_1"), "status").as_deref(), Some("archived"));
    assert_eq!(ws.inner.forgets(), vec![vec!["bak-ck_1".to_owned()]]);
    let rows = block_on(w.db.query(
        "SELECT actor_user_id, detail_json FROM audit_log WHERE action = 'workspace.archive'",
        &[],
    ))
    .unwrap();
    assert_eq!(text(&rows[0], "actor_user_id").as_deref(), Some("u_ann"));
    let detail: Value = serde_json::from_str(&text(&rows[0], "detail_json").unwrap()).unwrap();
    assert_eq!(detail["owner_user_id"], "u_bob");
}

// ---- started while the task is typed (M7-020) ----------------------------------------------------

use hub::workspaces::early::{self, Began, State};

const AT: i64 = NOW as i64;

/// A [`world`] whose default image is known to take a task's branch: a workspace, deleted since, said
/// so.
fn typing_world(limits: Limits) -> World {
    let w = world(limits);
    let ws = workspace();
    w.create(&ws, "ws_first", json!({ "name": "first" }))
        .expect("the first workspace on the image");
    w.hello("ws_first", json!([early::FEATURE]));
    w.stop(&ws, "ws_first");
    w
}

impl World {
    /// Asks for a workspace ahead of the task, as `POST /v1/workspaces/early` does.
    fn early(
        &self,
        caller: &Principal,
        ws: &Workspace,
        id: &str,
        body: Value,
        now_ms: i64,
    ) -> Result<Began, ApiError> {
        let sources = hub::credentials::Sources::from(None);
        let checked = block_on(hub::workspaces::create::check(
            &self.db,
            caller,
            &early::body(&body),
            sources,
            NOW,
            None,
        ))?;
        block_on(early::begin(
            &self.db,
            &self.machines,
            ws,
            caller,
            checked,
            self.limits,
            hub::credentials::Sources::from(None),
            id,
            now_ms as u64,
            "r",
        ))
    }

    /// The runner of `id` says hello with `features`.
    fn hello(&self, id: &str, features: Value) {
        block_on(hub::machines::admin::record_capabilities(
            &self.db,
            &sandbox_machine_id("org_acme", id),
            &json!({ "features": features }),
        ))
        .unwrap();
    }

    fn checked(&self, caller: &Principal, body: Value) -> hub::workspaces::create::Checked {
        block_on(hub::workspaces::create::check(
            &self.db,
            caller,
            &body,
            hub::credentials::Sources::from(None),
            NOW,
            None,
        ))
        .expect("the body is fine")
    }

    /// The early workspace the create `body` would be given, if its runner is there.
    fn fitting(&self, caller: &Principal, body: Value) -> Option<String> {
        let checked = self.checked(caller, body);
        block_on(early::fitting(&self.db, caller, &checked, AT)).unwrap()
    }

    fn take(&self, ws: &Workspace, id: &str, body: Value) -> Result<Option<Created>, ApiError> {
        let checked = self.checked(&owner(), body);
        block_on(early::take(&self.db, ws, &owner(), &checked, id, AT, "r"))
    }

    fn early_of(&self, id: &str) -> Option<String> {
        text(&self.row(id), "early")
    }

    fn sweep(&self, ws: &Workspace, now_ms: i64) -> Vec<String> {
        let left = block_on(early::left(&self.db, now_ms)).unwrap();
        for one in &left {
            let _ = block_on(early::archive(&self.db, &self.machines, ws, one));
        }
        left.into_iter().map(|one| one.id).collect()
    }
}

fn on_repo(name: &str, repo: &str) -> Value {
    json!({ "name": name, "repos": [{ "repo": repo }] })
}

#[test]
fn a_workspace_started_while_typing_is_shown_nowhere_and_has_no_task() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    let began = w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT);
    assert_eq!(began.unwrap(), Began::Started);
    assert_eq!(ws.inner.starts(), 1);
    let row = w.row("ws_e");
    assert_eq!(text(&row, "early").as_deref(), Some("wanted"));
    assert_eq!(text(&row, "pending_task"), None);
    assert_eq!(text(&row, "run_state").as_deref(), Some("running"));
    let count = |sql: &str| block_on(w.db.query(sql, &[])).unwrap().len();
    assert_eq!(count("SELECT thread_id FROM thread_hosts"), 0);
    let listed = block_on(hub::workspaces::list(&w.db, &owner())).unwrap();
    assert_eq!(listed["workspaces"], json!([]), "{listed}");
    assert_eq!(count("SELECT id FROM machines WHERE revoked_at IS NULL"), 1);
    let machines = block_on(hub::machines::admin::list_machines(&w.db, &owner())).unwrap();
    assert_eq!(machines["machines"], json!([]), "{machines}");
}

#[test]
fn a_person_has_one_at_a_time_and_another_choice_replaces_it() {
    let w = typing_world(Limits::default());
    let (one, two, bobs) = (workspace(), workspace(), workspace());
    let ann = owner();
    w.early(&ann, &one, "ws_1", on_repo("x", "acme/api"), AT)
        .unwrap();
    // The same again keeps it.
    let again = w.early(&ann, &two, "ws_2", on_repo("y", "Acme/API"), AT + 60_000);
    assert_eq!(again.unwrap(), Began::Kept("ws_1".to_owned()));
    assert_eq!(w.row("ws_1")["early_at"], json!(AT + 60_000));
    assert_eq!(two.inner.starts(), 0);
    // Another person's is their own.
    let bob = principal("u_bob", Role::Admin);
    let other = w.early(&bob, &bobs, "ws_b", on_repo("x", "acme/api"), AT);
    assert_eq!(other.unwrap(), Began::Started);
    // Another repo starts another, and the first is let go.
    let other = w.early(&ann, &two, "ws_2", on_repo("x", "acme/web"), AT + 60_000);
    assert_eq!(other.unwrap(), Began::Started);
    assert_eq!(w.early_of("ws_1").as_deref(), Some("going"));
    assert_eq!(w.early_of("ws_b").as_deref(), Some("wanted"));
}

#[test]
fn the_database_holds_one_early_workspace_a_person() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_1", on_repo("x", "acme/api"), AT)
        .unwrap();
    let second = block_on(w.db.execute(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, early) \
         VALUES ('ws_2', 'org_acme', 'two', 'cloud', 'u_ann', 'wanted')",
        &[],
    ));
    assert!(second.is_err());
}

#[test]
fn typing_starts_only_so_many() {
    let w = typing_world(Limits::default());
    for n in 0..early::BURST {
        let ws = workspace();
        let repo = format!("acme/r{n}");
        let began = w
            .early(&owner(), &ws, &format!("ws_{n}"), on_repo("x", &repo), AT)
            .unwrap();
        assert_eq!(began, Began::Started, "{n}");
    }
    let ws = workspace();
    let more = w.early(&owner(), &ws, "ws_more", on_repo("x", "acme/more"), AT);
    assert_eq!(more.unwrap(), Began::Not);
    assert_eq!(ws.inner.starts(), 0);
    let later = AT + early::BURST_MS + 1;
    let more = w.early(&owner(), &ws, "ws_more", on_repo("x", "acme/more"), later);
    assert_eq!(more.unwrap(), Began::Started);
}

#[test]
fn a_full_copy_never_starts_early_and_nobody_without_the_right_starts_one() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.create(&ws, "ws_a", json!({ "name": "api" })).unwrap();
    let copy = workspace();
    let refused = w.early(
        &owner(),
        &copy,
        "ws_e",
        json!({ "name": "x", "fork_from": "ws_a" }),
        AT,
    );
    assert_eq!(refused.unwrap_err().status, 400);
    let refused = w.early(
        &principal("u_bob", Role::Member),
        &copy,
        "ws_e",
        on_repo("x", "acme/api"),
        AT,
    );
    assert_eq!(refused.unwrap_err().status, 403);
    assert_eq!(copy.inner.starts(), 0);
}

#[test]
fn nothing_waits_in_the_queue_for_words_and_a_failed_start_is_let_go() {
    let w = typing_world(one_standard_2());
    let (full, ws) = (workspace(), workspace());
    w.create(&full, "ws_a", json!({ "name": "api" })).unwrap();
    let began = w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT);
    assert_eq!(began.unwrap(), Began::Not);
    assert_eq!(
        text(&w.row("ws_e"), "run_state").as_deref(),
        Some("stopped")
    );
    assert_eq!(w.sweep(&ws, AT), ["ws_e"]);

    let w = typing_world(Limits::default());
    let broken = Workspace {
        fail_start: true,
        ..workspace()
    };
    assert!(
        w.early(&owner(), &broken, "ws_e", on_repo("x", "acme/api"), AT)
            .is_err()
    );
    assert_eq!(w.early_of("ws_e").as_deref(), Some("going"));
    assert_eq!(w.sweep(&broken, AT), ["ws_e"]);
    assert_eq!(text(&w.row("ws_e"), "status").as_deref(), Some("archived"));
}

#[test]
fn the_create_takes_the_one_that_fits_with_the_tasks_name_and_branch() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    let sent = on_repo("Fix login", "acme/api");
    assert_eq!(w.fitting(&owner(), sent.clone()).as_deref(), Some("ws_e"));
    let created = w.take(&ws, "ws_e", sent).unwrap().expect("taken");
    assert_eq!(created.status(), 201);
    let out = created.to_json();
    assert_eq!(out["workspace"]["workspace_id"], "ws_e");
    assert_eq!(out["workspace"]["name"], "Fix login");
    assert_eq!(
        out["runner"]["machine_id"],
        sandbox_machine_id("org_acme", "ws_e")
    );
    // The runner is told the branch the row has from now on.
    let repos: Value = serde_json::from_str(&text(&w.row("ws_e"), "repos").unwrap()).unwrap();
    let branch = repos[0]["work_branch"].as_str().unwrap();
    assert!(branch.starts_with("sm/fix-login"), "{branch}");
    let told = ws.inner.execs();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0][2], early::BRANCH_SCRIPT);
    assert_eq!(told[0].last().unwrap(), branch);
    // It is a workspace like any other now: shown, started once, and not the sweep's.
    let listed = block_on(hub::workspaces::list(&w.db, &owner())).unwrap();
    assert_eq!(listed["workspaces"][0]["workspace_id"], "ws_e");
    assert_eq!(ws.inner.starts(), 1);
    assert!(w.sweep(&ws, AT + 2 * early::KEEP_MS).is_empty());
    let again = w.take(&ws, "ws_e", on_repo("Another", "acme/api")).unwrap();
    assert!(again.is_none(), "two sends never share one");
}

#[test]
fn a_create_that_asks_for_anything_else_does_not_get_it() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    let same = on_repo("Fix login", "acme/api");
    let with = |key: &str, value: Value| {
        let mut body = same.clone();
        body[key] = value;
        body
    };
    for body in [
        on_repo("Fix login", "acme/web"),
        with("repos", json!([{ "repo": "acme/api", "branch": "next" }])),
        with("instance", json!("standard-4")),
        with("egress", json!(["example.com"])),
        with("credential_check", json!(false)),
        with("sleep_after_ms", json!(60_000)),
    ] {
        assert_eq!(w.fitting(&owner(), body.clone()), None, "{body}");
    }
    let bob = principal("u_bob", Role::Admin);
    assert_eq!(w.fitting(&bob, same.clone()), None, "another person's");
    assert!(w.fitting(&owner(), same).is_some());
}

#[test]
fn a_create_waits_for_the_runner_and_never_for_one_that_cannot_take_a_branch() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    let began = block_on(w.db.query(
        "SELECT CAST(strftime('%s', created_at) AS INTEGER) * 1000 AS at FROM workspaces \
         WHERE id = 'ws_e'",
        &[],
    ))
    .unwrap()[0]["at"]
        .as_i64()
        .unwrap();
    let state =
        |after: i64| block_on(early::ready(&w.db, "org_acme", "ws_e", began + after)).unwrap();
    assert_eq!(state(2_000), State::Starting(2_000));
    assert_eq!(state(early::READY_LIMIT_MS), State::Gone);
    w.hello("ws_e", json!(["cancel"]));
    assert_eq!(state(2_000), State::Gone, "a runner of an older image");
    w.hello("ws_e", json!(["cancel", early::FEATURE]));
    assert_eq!(state(2_000), State::Ready);
    block_on(early::let_go(&w.db, &owner())).unwrap();
    assert_eq!(state(2_000), State::Gone);
}

#[test]
fn one_whose_container_went_is_not_taken() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    ws.inner.sleep();
    let taken = w.take(&ws, "ws_e", on_repo("Fix login", "acme/api"));
    assert!(taken.unwrap().is_none());
    assert_eq!(w.early_of("ws_e").as_deref(), Some("wanted"));
}

#[test]
fn one_nobody_takes_is_archived_with_all_it_holds() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    let kept = workspace();
    w.create(&kept, "ws_a", json!({ "name": "api" })).unwrap();
    assert!(w.sweep(&ws, AT + early::KEEP_MS - 1).is_empty(), "too soon");
    // A failure leaves it for the next minute.
    ws.inner.fail_next_forget();
    assert_eq!(w.sweep(&ws, AT + early::KEEP_MS), ["ws_e"]);
    assert_ne!(text(&w.row("ws_e"), "status").as_deref(), Some("archived"));
    assert_eq!(w.sweep(&ws, AT + early::KEEP_MS), ["ws_e"]);
    let row = w.row("ws_e");
    assert_eq!(text(&row, "status").as_deref(), Some("archived"));
    assert_eq!(text(&row, "run_state").as_deref(), Some("stopped"));
    assert_eq!(ws.inner.forgets().len(), 1);
    assert!(w.sweep(&ws, AT + early::KEEP_MS).is_empty(), "once");
    // Nobody else's goes with it.
    assert_eq!(text(&w.row("ws_a"), "status").as_deref(), Some("active"));
    assert!(kept.inner.forgets().is_empty());
}

#[test]
fn a_new_key_for_the_org_lets_go_of_those_started_with_the_old_one() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
        .unwrap();
    block_on(early::credential_changed(&w.db, "org_other")).unwrap();
    assert_eq!(w.early_of("ws_e").as_deref(), Some("wanted"));
    block_on(early::credential_changed(&w.db, "org_acme")).unwrap();
    assert_eq!(w.early_of("ws_e").as_deref(), Some("going"));
}

#[test]
fn only_its_owner_wakes_a_workspace_by_typing() {
    let w = typing_world(Limits::default());
    let ws = workspace();
    w.create(&ws, "ws_a", json!({ "name": "api" })).unwrap();
    let machine = sandbox_machine_id("org_acme", "ws_a");
    let may = |who: &Principal| block_on(early::may_wake(&w.db, who, "ws_a"));
    assert_eq!(may(&owner()).unwrap(), Some(machine));
    let refused = may(&principal("u_bob", Role::Admin)).unwrap_err();
    assert_eq!(refused.status, 403);
    // One that was stopped by hand stays stopped, as it does for a message.
    block_on(w.db.execute("UPDATE workspaces SET run_state = 'stopped'", &[])).unwrap();
    assert_eq!(may(&owner()).unwrap(), None);
}

#[test]
fn nothing_starts_early_on_an_image_that_cannot_take_a_branch() {
    let w = world(Limits::default());
    let old = workspace();
    w.create(&old, "ws_a", json!({ "name": "api" })).unwrap();
    w.hello("ws_a", json!(["cancel"]));
    let ws = workspace();
    let ask = || {
        w.early(&owner(), &ws, "ws_e", on_repo("x", "acme/api"), AT)
            .unwrap()
    };
    assert_eq!(ask(), Began::Not);
    assert_eq!(ws.inner.starts(), 0);
    // The first workspace on a newer image says so, and the images after it are taken to.
    w.hello("ws_a", json!([early::FEATURE]));
    block_on(w.db.execute("UPDATE image_versions SET is_default = 0", &[])).unwrap();
    block_on(w.db.execute(
        "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default, created_at) \
         VALUES ('org_acme', 'v2', 'sha256:bbbb', 'sbom/y.json', 1, '2999-01-01T00:00:00Z'), \
         ('org_acme', 'v0', 'sha256:cccc', 'sbom/z.json', 0, '2001-01-01T00:00:00Z')",
        &[],
    ))
    .unwrap();
    assert_eq!(ask(), Began::Started);
    // Back on an image from before: no more.
    block_on(early::let_go(&w.db, &owner())).unwrap();
    block_on(w.db.execute("UPDATE image_versions SET is_default = (tag = 'v0')", &[])).unwrap();
    assert_eq!(
        w.early(&owner(), &ws, "ws_f", on_repo("x", "acme/api"), AT)
            .unwrap(),
        Began::Not
    );
}
