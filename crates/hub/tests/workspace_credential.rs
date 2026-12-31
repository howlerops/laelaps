//! M1A-016: the sandbox runner's short-lived machine credential, over the real D1 schema (an
//! in-memory SQLite with every migration, as in d1_schema.rs), a Machine DO core in memory and
//! the fake Workspace DO. Mint, rotate per start, expire, revoke on stop and on a failed start;
//! the credential reaches only the container's env.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::machines::core::{Auth, HelloInfo, MachineCore};
use hub::machines::store::MemoryStore;
use hub::threads::ApiError;
use hub::workspace_do::credential::{
    CREDENTIAL_TTL_MS, HUB_URL_ENV, MACHINE_CREDENTIAL_ENV, MACHINE_ID_ENV, MessageWake, Rotation,
    SANDBOX_HUB_URL, SandboxMachines, sandbox_machine_id, start_runner, stop_runner,
    wake_for_message, wake_runner,
};
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{SecretEnv, StatusRequest, WorkspaceControl, WorkspaceState};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const IMAGE: Option<&str> = Some("workspace");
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
    /// The runner says `hello`, so the object mints a resume token (as a tunnel connect does).
    fn hello(&self, machine_id: &str, now_ms: u64) {
        let mut cores = self.cores.borrow_mut();
        let core = cores
            .get_mut(machine_id)
            .expect("the machine's object exists");
        core.on_hello(
            HelloInfo {
                proto: protocol::tunnel::PROTO_VERSION,
                machine_id: machine_id.to_owned(),
                runner_version: "test".to_owned(),
                resume_token: None,
                last_down_seq: 0,
                capabilities: json!({}),
            },
            now_ms,
        )
        .expect("hello");
    }

    fn resume_hash(&self, machine_id: &str) -> Option<String> {
        self.cores.borrow()[machine_id].state().resume_hash.clone()
    }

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
    /// Wakes still to fail before one goes through (M0-011c).
    wake_failures: std::cell::Cell<u32>,
    /// The image each wake asked for (M4-001h).
    wake_images: std::cell::RefCell<Vec<Option<String>>>,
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
        self.wake_images.borrow_mut().push(req.image.clone());
        if self.fail_start {
            return Err(hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::SandboxError,
                "no capacity",
            ));
        }
        if self.wake_failures.get() > 0 {
            self.wake_failures.set(self.wake_failures.get() - 1);
            return Err(hub::workspace_do::WorkspaceError::new(
                hub::workspace_do::ErrorCode::SandboxError,
                "ENOENT restore /home/harness/.config/laelaps/claude-driven",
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
}

fn workspace() -> Workspace {
    Workspace {
        inner: FakeWorkspace::new(),
        fail_start: false,
        refuse_image: false,
        wake_failures: std::cell::Cell::new(0),
        wake_images: std::cell::RefCell::new(Vec::new()),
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

fn machine_row(db: &Fake, id: &str) -> Row {
    block_on(db.query("SELECT * FROM machines WHERE id = ?", &[id.into()]))
        .unwrap()
        .into_iter()
        .next()
        .expect("the machine row")
}

// ---- tests -------------------------------------------------------------------------------------

#[test]
fn a_start_mints_a_credential_that_only_the_container_sees() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    let started = block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        NOW,
        "req_1",
    ))
    .expect("start");
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(started.machine_id, machine_id);
    assert_eq!(started.expires_ms, NOW + CREDENTIAL_TTL_MS);
    assert_eq!(started.start.state, WorkspaceState::Running);

    let env = ws.inner.started_env().unwrap();
    assert_eq!(
        env.get(HUB_URL_ENV).map(String::as_str),
        Some(SANDBOX_HUB_URL)
    );
    assert_eq!(env.get(MACHINE_ID_ENV), Some(&machine_id));
    let credential = credential_of(&ws);
    assert!(credential.starts_with("smm_"));

    // Not in the API answer, the D1 row or the audit log: only its hash is stored.
    let answer = started.to_json().to_string();
    assert!(!answer.contains(&credential), "{answer}");
    let row = machine_row(&db, &machine_id);
    assert_eq!(row["kind"], "sandbox");
    assert_eq!(row["org_id"], "org_acme");
    assert!(row["revoked_at"].is_null());
    assert_eq!(
        row["credential_hash"],
        json!(hub::machines::credential::hash(&credential))
    );
    let audit = block_on(db.query("SELECT * FROM audit_log", &[])).unwrap();
    assert!(
        audit
            .iter()
            .any(|r| r["action"] == "workspace.runner_start")
    );
    assert!(!json!(audit).to_string().contains(&credential));
    // Nor in Debug output of the request type.
    let debug = format!("{:?}", SecretEnv(env.clone().into_iter().collect()));
    assert!(!debug.contains(&credential), "{debug}");

    assert_eq!(machines.auth(&machine_id, &credential, NOW), Auth::Ok);
}

#[test]
fn the_credential_expires() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        NOW,
        "r",
    ))
    .unwrap();
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let credential = credential_of(&ws);
    let expiry = NOW + CREDENTIAL_TTL_MS;
    assert_eq!(
        machines.auth(&machine_id, &credential, expiry - 1),
        Auth::Ok
    );
    assert_eq!(
        machines.auth(&machine_id, &credential, expiry),
        Auth::Expired
    );
}

#[test]
fn every_start_rotates_the_credential() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        NOW,
        "r1",
    ))
    .unwrap();
    let first = credential_of(&ws);
    block_on(stop_runner(&db, &machines, &ws, &owner(), "ws_1", "r2")).unwrap();
    let later = NOW + 60_000;
    block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        later,
        "r3",
    ))
    .unwrap();
    let second = credential_of(&ws);
    assert_ne!(first, second);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(machines.auth(&machine_id, &first, later), Auth::Invalid);
    assert_eq!(machines.auth(&machine_id, &second, later), Auth::Ok);
    // The same workspace keeps its machine: one row, lifted from the stop's revoke.
    let rows = block_on(db.query("SELECT id FROM machines", &[])).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(machine_row(&db, &machine_id)["revoked_at"].is_null());
    assert_eq!(ws.inner.starts(), 2);
}

#[test]
fn a_stop_revokes_the_credential() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        NOW,
        "r",
    ))
    .unwrap();
    let credential = credential_of(&ws);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let stopped = block_on(stop_runner(&db, &machines, &ws, &owner(), "ws_1", "r2")).unwrap();
    assert_eq!(stopped["was_running"], true);
    assert_eq!(machines.auth(&machine_id, &credential, NOW), Auth::Revoked);
    assert!(!machine_row(&db, &machine_id)["revoked_at"].is_null());
    // Again: idempotent.
    let again = block_on(stop_runner(&db, &machines, &ws, &owner(), "ws_1", "r3")).unwrap();
    assert_eq!(again["was_running"], false);
}

#[test]
fn a_failed_start_revokes_the_new_credential() {
    let db = seeded();
    let machines = Machines::default();
    let mut ws = workspace();
    ws.fail_start = true;
    let error = block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        None,
        NOW,
        "r",
    ))
    .unwrap_err();
    assert_eq!(error.status, 502);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert!(!machine_row(&db, &machine_id)["revoked_at"].is_null());
    let cores = machines.cores.borrow();
    assert!(cores.get(&machine_id).expect("object").state().revoked);
}

#[test]
fn a_failed_rotate_starts_nothing() {
    let db = seeded();
    let machines = Machines::default();
    machines.fail_rotate.set(true);
    let ws = workspace();
    assert!(
        block_on(start_runner(
            &db,
            &machines,
            &ws,
            &owner(),
            "ws_1",
            IMAGE,
            None,
            None,
            NOW,
            "r"
        ))
        .is_err()
    );
    assert_eq!(ws.inner.starts(), 0);
}

#[test]
fn only_admins_start_or_stop_and_ids_are_checked() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    let bob = principal("u_bob", Role::Member);
    let error = block_on(start_runner(
        &db, &machines, &ws, &bob, "ws_1", IMAGE, None, None, NOW, "r",
    ))
    .unwrap_err();
    assert_eq!(error.status, 403);
    assert_eq!(
        block_on(stop_runner(&db, &machines, &ws, &bob, "ws_1", "r"))
            .unwrap_err()
            .status,
        403
    );
    let error = block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "../x",
        IMAGE,
        None,
        None,
        NOW,
        "r",
    ))
    .unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(ws.inner.starts(), 0);
}

#[test]
fn machine_ids_are_stable_valid_and_per_org() {
    let a = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(a, sandbox_machine_id("org_acme", "ws_1"));
    assert_ne!(a, sandbox_machine_id("org_beta", "ws_1"));
    assert_ne!(a, sandbox_machine_id("org_acme", "ws_2"));
    assert!(a.starts_with("mch_ws_") && a.len() == 31, "{a}");
    assert!(
        a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "{a}"
    );
}

// ---- sleep and wake (M0-011) -------------------------------------------------------------------

fn start(db: &Fake, machines: &Machines, ws: &Workspace, sleep_after_ms: Option<u64>) {
    block_on(start_runner(
        db,
        machines,
        ws,
        &owner(),
        "ws_1",
        IMAGE,
        None,
        sleep_after_ms,
        NOW,
        "req_1",
    ))
    .expect("start");
}

fn wake(
    db: &Fake,
    machines: &Machines,
    ws: &Workspace,
    now_ms: u64,
) -> Result<hub::workspace_do::credential::RunnerWake, ApiError> {
    block_on(wake_runner(
        db,
        machines,
        ws,
        &owner(),
        "ws_1",
        now_ms,
        "req_wake",
    ))
}

#[test]
fn a_start_passes_the_sleep_time_and_names_the_workspace() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, Some(60_000));
    assert_eq!(ws.inner.sleep_after_ms(), Some(60_000));
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(machines.workspace_of(&machine_id).as_deref(), Some("ws_1"));
}

#[test]
fn a_wake_gives_a_new_credential_and_keeps_the_resume_token() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let first = credential_of(&ws);
    machines.hello(&machine_id, NOW);
    let resume = machines.resume_hash(&machine_id);
    assert!(resume.is_some());

    ws.inner.sleep();
    let later = NOW + 3_600_000;
    let woken = wake(&db, &machines, &ws, later).expect("wake");
    assert_eq!(woken.machine_id, machine_id);
    assert_eq!(woken.expires_ms, later + CREDENTIAL_TTL_MS);
    assert_eq!(woken.wake["state"], json!("running"));
    assert_eq!(woken.wake["restored"], json!(2));

    let second = credential_of(&ws);
    assert_ne!(first, second);
    assert!(!woken.to_json().to_string().contains(&second));
    assert_eq!(machines.auth(&machine_id, &second, later), Auth::Ok);
    assert_ne!(machines.auth(&machine_id, &first, later), Auth::Ok);
    // The restored runner resumes its tunnel.
    assert_eq!(machines.resume_hash(&machine_id), resume);
    assert_eq!(
        machine_row(&db, &machine_id)["credential_hash"],
        json!(hub::machines::credential::hash(&second))
    );
    let audit = block_on(db.query("SELECT action FROM audit_log", &[])).unwrap();
    assert!(audit.iter().any(|r| r["action"] == "workspace.runner_wake"));
    assert!(!json!(audit).to_string().contains(&second));
}

/// Dec 29, sorting-visualizer: a workspace given a sign-in (`login_from`) wakes with its source,
/// so a lost container's missing sign-in is copied again; a source that is gone is said so.
fn with_login_from(db: &Fake, source_owner: &str, source_status: &str) {
    block_on(async {
        db.execute(
            "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, login_from) VALUES \
             ('ws_1', 'org_acme', 'copy', 'cloud', 'u_ann', 'ws_src')",
            &[],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, status) VALUES \
             ('ws_src', 'org_acme', 'source', 'cloud', ?, ?)",
            &[source_owner.into(), source_status.into()],
        )
        .await
        .unwrap();
    });
}

#[test]
fn a_wake_copies_a_lost_sign_in_again_from_the_same_source_and_owner() {
    let db = seeded();
    with_login_from(&db, "u_ann", "active");
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.inner.lose_login();
    let woken = wake(&db, &machines, &ws, NOW + 60_000).expect("wake");
    assert_eq!(
        ws.inner.woke_login(),
        Some((Some("org_acme:ws_src".to_owned()), false, false))
    );
    assert_eq!(woken.wake["login"], json!("copied"));
    // The next wake finds it there and leaves it alone.
    ws.inner.sleep();
    let again = wake(&db, &machines, &ws, NOW + 120_000).expect("wake");
    assert_eq!(again.wake["login"], json!("kept"));
}

#[test]
fn a_wake_whose_sign_in_source_is_gone_or_someone_elses_says_it_is_lost() {
    for (owner, status) in [("u_ann", "archived"), ("u_bob", "active")] {
        let db = seeded();
        with_login_from(&db, owner, status);
        let machines = Machines::default();
        let ws = workspace();
        start(&db, &machines, &ws, None);
        ws.inner.sleep();
        ws.inner.lose_login();
        let woken = wake(&db, &machines, &ws, NOW + 60_000).expect("wake");
        assert_eq!(
            ws.inner.woke_login(),
            Some((None, false, true)),
            "{owner} {status}"
        );
        assert_eq!(woken.wake["login"], json!("missing"));
    }
}

/// Dec 30 live run: a bare runner start of a workspace given a sign-in copies it, as its start
/// does, and is its owner's alone.
#[test]
fn a_bare_runner_start_copies_the_given_sign_in_for_its_owner_only() {
    use hub::workspace_do::credential::start_login;
    let db = seeded();
    with_login_from(&db, "u_ann", "active");
    assert_eq!(
        block_on(start_login(&db, &owner(), "ws_1")).expect("owner"),
        (Some("org_acme:ws_src".to_owned()), false)
    );
    let other = block_on(start_login(&db, &principal("u_bob", Role::Admin), "ws_1"))
        .expect_err("not the owner");
    assert_eq!(other.status, 403);
    assert_eq!(
        block_on(start_login(&db, &owner(), "ws_other")).expect("none given"),
        (None, false)
    );
    let gone = seeded();
    with_login_from(&gone, "u_ann", "archived");
    assert_eq!(
        block_on(start_login(&gone, &owner(), "ws_1"))
            .expect_err("source gone")
            .status,
        409
    );
}

#[test]
fn a_wake_of_a_workspace_given_no_sign_in_says_nothing_of_one() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    let woken = wake(&db, &machines, &ws, NOW + 60_000).expect("wake");
    assert_eq!(ws.inner.woke_login(), None);
    assert!(woken.wake.get("login").is_none());
}

#[test]
fn a_fresh_start_forgets_the_resume_token() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    machines.hello(&machine_id, NOW);
    assert!(machines.resume_hash(&machine_id).is_some());
    block_on(stop_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        "req_stop",
    ))
    .expect("stop");
    start(&db, &machines, &ws, None);
    assert_eq!(machines.resume_hash(&machine_id), None);
}

#[test]
fn a_failed_wake_revokes_the_new_credential() {
    let db = seeded();
    let machines = Machines::default();
    let mut ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.fail_start = true;
    let error = wake(&db, &machines, &ws, NOW + 1_000).expect_err("the wake fails");
    assert_eq!(error.status, 502);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert!(!machine_row(&db, &machine_id)["revoked_at"].is_null());
    assert!(ws.inner.asleep());
}

#[test]
fn a_wake_that_fails_once_is_tried_again_and_goes_through() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.wake_failures.set(1);
    let woken = wake(&db, &machines, &ws, NOW + 1_000).expect("the second try wakes it");
    assert_eq!(woken.wake["state"], json!("running"));
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert!(machine_row(&db, &machine_id)["revoked_at"].is_null());
    let failed = block_on(db.query(
        "SELECT action FROM audit_log WHERE action = 'workspace.wake_failed'",
        &[],
    ))
    .unwrap();
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn a_wake_that_fails_twice_is_recorded_with_its_reason() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.wake_failures.set(2);
    let error = wake(&db, &machines, &ws, NOW + 1_000).expect_err("both tries fail");
    assert_eq!(error.status, 502);
    let rows = block_on(db.query(
        "SELECT target_id, detail_json FROM audit_log WHERE action = 'workspace.wake_failed'",
        &[],
    ))
    .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let detail: serde_json::Value =
        serde_json::from_str(rows[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(detail["workspace_id"], json!("ws_1"));
    assert_eq!(detail["attempts"], json!(2));
    assert_eq!(
        detail["error"],
        json!("ENOENT restore /home/harness/.config/laelaps/claude-driven")
    );
    assert!(ws.inner.asleep());
}

#[test]
fn only_a_sleeping_workspace_wakes_and_only_for_an_admin() {
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    let credential = credential_of(&ws);
    let error = wake(&db, &machines, &ws, NOW + 1_000).expect_err("it is running");
    assert_eq!(error.status, 409);
    // The running runner keeps its credential.
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(
        machines.auth(&machine_id, &credential, NOW + 1_000),
        Auth::Ok
    );

    ws.inner.sleep();
    let member = principal("u_bob", Role::Member);
    let error = block_on(wake_runner(
        &db, &machines, &ws, &member, "ws_1", NOW, "req_x",
    ))
    .expect_err("a member cannot wake it");
    assert_eq!(error.status, 403);
    assert!(ws.inner.asleep());
}

#[test]
fn each_org_has_its_own_workspace_object() {
    use hub::workspace_do::credential::workspace_object;
    assert_ne!(
        workspace_object("org_a", "ws_1"),
        workspace_object("org_b", "ws_1")
    );
    assert_eq!(workspace_object("org_a", "ws_1"), "org_a:ws_1");
}

// ---- the image a start asks for (registered versions, M4-001) ---------------------------------

const DIGEST: &str = "sha256:cacae1adc9b99a95a1637def02c3a0d0767830fab1a18e942848abbaa587b6c3";

fn register_version(db: &Fake, tag: &str, digest: &str, is_default: bool) {
    block_on(db.execute(
        "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
         VALUES ('org_acme', ?, ?, 'sbom/x.json', ?)",
        &[tag.into(), digest.into(), i64::from(is_default).into()],
    ))
    .unwrap();
}

fn start_with(db: &Fake, ws: &Workspace, image: Option<&str>) -> Result<Value, ApiError> {
    block_on(start_runner(
        db,
        &Machines::default(),
        ws,
        &owner(),
        "ws_1",
        image,
        None,
        None,
        NOW,
        "r",
    ))
    .map(|started| started.to_json())
}

#[test]
fn a_registered_tag_starts_its_digest() {
    let db = seeded();
    register_version(&db, "2026.12.18-2842901c91ad", DIGEST, true);
    let ws = workspace();
    let answer = start_with(&db, &ws, Some("2026.12.18-2842901c91ad")).expect("start");
    // The Workspace Worker pins the digest to the image CI pushed; the tag itself would not start.
    assert_eq!(answer["image"], DIGEST);
}

#[test]
fn no_image_starts_the_default_version() {
    let db = seeded();
    register_version(&db, "old", &format!("sha256:{}", "0".repeat(64)), false);
    register_version(&db, "new", DIGEST, true);
    let ws = workspace();
    assert_eq!(start_with(&db, &ws, None).expect("start")["image"], DIGEST);
}

#[test]
fn no_image_and_no_default_is_refused_before_anything_starts() {
    let db = seeded();
    let ws = workspace();
    let error = start_with(&db, &ws, None).unwrap_err();
    assert_eq!(error.status, 400);
    assert!(
        error.message.contains("no default image"),
        "{}",
        error.message
    );
    assert_eq!(ws.inner.starts(), 0);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let rows = block_on(db.query(
        "SELECT id FROM machines WHERE id = ?",
        &[machine_id.as_str().into()],
    ))
    .unwrap();
    assert!(rows.is_empty());
}

#[test]
fn an_unregistered_name_goes_to_the_workspace_unchanged() {
    let db = seeded();
    register_version(&db, "2026.12.18-2842901c91ad", DIGEST, true);
    let ws = workspace();
    // `workspace` is a key of the Worker's image map, not a registered version.
    let answer = start_with(&db, &ws, Some("workspace")).expect("start");
    assert_eq!(answer["image"], "workspace");
}

#[test]
fn a_start_the_workspace_refuses_is_a_4xx_and_revokes_the_credential() {
    let db = seeded();
    let machines = Machines::default();
    let mut ws = workspace();
    ws.refuse_image = true;
    let error = block_on(start_runner(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        Some("2026.12.18-unknown"),
        None,
        None,
        NOW,
        "r",
    ))
    .unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(error.code, "invalid_argument");
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert!(!machine_row(&db, &machine_id)["revoked_at"].is_null());
}

// ---- M1A-010b: the next message wakes a sleeping workspace ---------------------------------

/// `ws_1` as M4-002 stores a cloud workspace: Ann owns it, admission says `run_state`.
fn cloud_workspace(db: &Fake, run_state: &str) {
    block_on(db.execute(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, run_state) \
         VALUES ('ws_1', 'org_acme', 'one', 'cloud', 'u_ann', ?)",
        &[run_state.into()],
    ))
    .unwrap();
}

fn message_wake(
    db: &Fake,
    machines: &Machines,
    ws: &Workspace,
    machine_id: &str,
    now_ms: u64,
) -> Result<MessageWake, ApiError> {
    block_on(wake_for_message(
        db, machines, ws, "org_acme", "ws_1", machine_id, None, now_ms, "req_msg",
    ))
}

/// A prompt the Thread DO pushes to the machine, as `POST /internal/machines/{id}/push` does.
fn push_prompt(machines: &Machines, machine_id: &str, now_ms: u64) {
    use hub::machines::core::{PushBody, PushCommand};
    use hub::machines::store::HostKind;
    use protocol::tunnel::{Actor, ActorKind, Command, ContentPart};
    let body = PushBody {
        thread_id: "th_1".to_owned(),
        host: HostKind::Thread,
        snapshot: false,
        commands: vec![PushCommand {
            source_id: "1".to_owned(),
            idempotency_key: "idk_1".to_owned(),
            issued_at: protocol::turn_event::format_timestamp(now_ms),
            command: Command::Prompt {
                thread_id: "th_1".to_owned(),
                task_id: "tk_1".to_owned(),
                message_id: "msg_1".to_owned(),
                parts: vec![ContentPart::Text {
                    text: "fix the build".to_owned(),
                }],
                author: Actor {
                    kind: ActorKind::User,
                    id: "u_ann".to_owned(),
                    name: None,
                    device_id: None,
                },
                fleet_token: None,
            },
        }],
    };
    machines
        .cores
        .borrow_mut()
        .get_mut(machine_id)
        .expect("the machine's object exists")
        .push(body, now_ms)
        .expect("store")
        .expect("push");
}

#[test]
fn a_message_for_a_sleeping_workspace_wakes_it_as_its_owner_and_the_command_goes_down() {
    let db = seeded();
    cloud_workspace(&db, "running");
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, Some(60_000));
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let first = credential_of(&ws);
    machines.hello(&machine_id, NOW);
    let resume = machines.resume_hash(&machine_id);
    // The runner goes away with its workspace's sleep; a prompt waits in the outbox.
    ws.inner.sleep();
    let later = NOW + 3_600_000;
    {
        let mut cores = machines.cores.borrow_mut();
        let core = cores.get_mut(&machine_id).unwrap();
        let conn = core.state().cur_conn;
        core.connection_closed(conn, false, later).expect("close");
    }
    push_prompt(&machines, &machine_id, later);
    assert_eq!(machines.cores.borrow()[&machine_id].store().outbox_len(), 1);

    let woke = message_wake(&db, &machines, &ws, &machine_id, later).expect("wake");
    let MessageWake::Woke(woken) = &woke else {
        panic!("it should wake: {woke:?}");
    };
    assert_eq!(woken.machine_id, machine_id);
    assert_eq!(woken.expires_ms, later + CREDENTIAL_TTL_MS);
    assert!(!ws.inner.asleep());
    let second = credential_of(&ws);
    assert_ne!(first, second);
    assert!(!woke.to_json().to_string().contains(&second));
    assert_eq!(machines.auth(&machine_id, &second, later), Auth::Ok);
    assert_eq!(
        machines.resume_hash(&machine_id),
        resume,
        "resume token kept"
    );

    // Audited by the owner, with no device: no person asked.
    let audit = block_on(db.query(
        "SELECT actor_user_id, actor_device_id, detail_json FROM audit_log \
         WHERE action = 'workspace.runner_wake'",
        &[],
    ))
    .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["actor_user_id"], json!("u_ann"));
    assert!(audit[0]["actor_device_id"].is_null());
    let detail: Value = serde_json::from_str(audit[0]["detail_json"].as_str().unwrap()).unwrap();
    assert_eq!(detail["trigger"], json!("message"));

    // The runner is back: the queued prompt goes down.
    let effects = {
        let mut cores = machines.cores.borrow_mut();
        let core = cores.get_mut(&machine_id).unwrap();
        core.begin_connection(later + 1).expect("connect");
        core.on_hello(
            HelloInfo {
                proto: protocol::tunnel::PROTO_VERSION,
                machine_id: machine_id.clone(),
                runner_version: "test".to_owned(),
                resume_token: None,
                last_down_seq: 0,
                capabilities: json!({}),
            },
            later + 1,
        )
        .expect("hello")
    };
    let prompts = effects
        .out
        .iter()
        .filter(|out| {
            matches!(
                out,
                hub::machines::core::Out::Send(frame)
                    if matches!(**frame, protocol::tunnel::Frame::Command { .. })
            )
        })
        .count();
    assert_eq!(prompts, 1);
}

#[test]
fn asking_twice_wakes_once() {
    let db = seeded();
    cloud_workspace(&db, "running");
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    ws.inner.sleep();
    assert!(matches!(
        message_wake(&db, &machines, &ws, &machine_id, NOW + 1_000).unwrap(),
        MessageWake::Woke(_)
    ));
    let credential = credential_of(&ws);
    assert_eq!(
        message_wake(&db, &machines, &ws, &machine_id, NOW + 2_000).unwrap(),
        MessageWake::Left("not_asleep")
    );
    // The woken runner keeps its credential.
    assert_eq!(credential_of(&ws), credential);
    assert_eq!(
        machines.auth(&machine_id, &credential, NOW + 2_000),
        Auth::Ok
    );
}

#[test]
fn a_workspace_stopped_by_hand_queued_or_not_cloud_stays_as_it_is() {
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    for state in ["stopped", "queued"] {
        let db = seeded();
        cloud_workspace(&db, state);
        let machines = Machines::default();
        let ws = workspace();
        start(&db, &machines, &ws, None);
        ws.inner.sleep();
        assert_eq!(
            message_wake(&db, &machines, &ws, &machine_id, NOW + 1_000).unwrap(),
            MessageWake::Left("not_running"),
            "{state}"
        );
        assert!(ws.inner.asleep());
    }
    // A workspace started only through the runner route has no cloud row.
    let db = seeded();
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    assert_eq!(
        message_wake(&db, &machines, &ws, &machine_id, NOW + 1_000).unwrap(),
        MessageWake::Left("no_workspace")
    );
    assert!(ws.inner.asleep());
}

#[test]
fn an_owner_who_may_no_longer_start_it_wakes_nothing() {
    let db = seeded();
    cloud_workspace(&db, "running");
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    block_on(q::set_member_role(&db, "org_acme", "u_ann", Role::Member)).unwrap();
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    assert_eq!(
        message_wake(&db, &machines, &ws, &machine_id, NOW + 1_000).unwrap(),
        MessageWake::Left("owner_not_admin")
    );
    assert!(ws.inner.asleep());
}

#[test]
fn only_the_workspaces_own_machine_can_ask() {
    let db = seeded();
    cloud_workspace(&db, "running");
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    let other = sandbox_machine_id("org_other", "ws_1");
    let error = message_wake(&db, &machines, &ws, &other, NOW).expect_err("not its machine");
    assert_eq!(error.status, 400);
    assert!(ws.inner.asleep());
}

#[test]
fn a_failed_message_wake_revokes_the_new_credential() {
    let db = seeded();
    cloud_workspace(&db, "running");
    let machines = Machines::default();
    let mut ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.fail_start = true;
    let machine_id = sandbox_machine_id("org_acme", "ws_1");
    let error =
        message_wake(&db, &machines, &ws, &machine_id, NOW + 1_000).expect_err("the wake fails");
    assert_eq!(error.status, 502);
    assert!(!machine_row(&db, &machine_id)["revoked_at"].is_null());
    assert!(ws.inner.asleep());
}

// ---- M4-001h: an older workspace moves to the default image at its next wake -----------------

const NEW_DIGEST: &str = "sha256:beefe1adc9b99a95a1637def02c3a0d0767830fab1a18e942848abbaa587b6c3";

fn on_old_image(db: &Fake) {
    register_version(db, "2026.12.18-old", DIGEST, false);
    register_version(db, "2026.12.25-new", NEW_DIGEST, true);
    block_on(db.execute(
        "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, image_tag) \
         VALUES ('ws_1', 'org_acme', 'old', 'cloud', 'u_ann', '2026.12.18-old')",
        &[],
    ))
    .unwrap();
}

fn image_tag(db: &Fake) -> Value {
    block_on(db.query("SELECT image_tag FROM workspaces WHERE id = 'ws_1'", &[])).unwrap()[0]
        ["image_tag"]
        .clone()
}

#[test]
fn a_workspace_on_an_older_image_wakes_on_the_default_and_records_it() {
    let db = seeded();
    on_old_image(&db);
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    wake(&db, &machines, &ws, NOW + 1_000).expect("wake");
    assert_eq!(*ws.wake_images.borrow(), vec![Some(NEW_DIGEST.to_owned())]);
    assert_eq!(image_tag(&db), json!("2026.12.25-new"));
    let audit = block_on(db.query("SELECT action, detail_json FROM audit_log", &[])).unwrap();
    let moved = audit
        .iter()
        .find(|r| r["action"] == "workspace.image_moved")
        .expect("audited");
    assert!(
        moved["detail_json"]
            .as_str()
            .unwrap()
            .contains("2026.12.18-old"),
        "{moved:?}"
    );
    // On the default now: the next wake asks for nothing new.
    ws.inner.sleep();
    wake(&db, &machines, &ws, NOW + 2_000).expect("wake");
    assert_eq!(ws.wake_images.borrow().last(), Some(&None));
}

#[test]
fn a_failed_wake_on_the_default_tries_again_on_its_old_image_and_keeps_it() {
    let db = seeded();
    on_old_image(&db);
    let machines = Machines::default();
    let ws = workspace();
    start(&db, &machines, &ws, None);
    ws.inner.sleep();
    ws.wake_failures.set(1);
    wake(&db, &machines, &ws, NOW + 1_000).expect("the second try wakes it");
    assert_eq!(
        *ws.wake_images.borrow(),
        vec![Some(NEW_DIGEST.to_owned()), None]
    );
    assert_eq!(image_tag(&db), json!("2026.12.18-old"));
}
