//! M1A-012: workspace checkpoints over the real D1 schema (an in-memory SQLite with every
//! migration) and the fake Workspace DO. A sandbox runner's turn backup is recorded; the 21st
//! unnamed one prunes the oldest (its backup deleted through `deleteBackup`); named ones are
//! kept; a restore calls `restoreBackup` with that checkpoint's handle, only for the caller's own
//! workspace, and writes the re-sync marker; roles and the machine credential are checked.

use std::cell::RefCell;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::checkpoints::{
    KEEP, MachineCaller, RESTORED_MARKER, create_named, list, machine_caller, record_turn, restore,
};
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::machines::credential::hash;
use hub::threads::ApiError;
use hub::workspace_do::credential::sandbox_machine_id;
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{
    BackupRequest, BackupResponse, DeleteBackupRequest, DeleteBackupResponse, ExecRequest,
    ExecResponse, PreviewRequest, PreviewResponse, RestoreBackupRequest, RestoreBackupResponse,
    RestoreRequest, RestoreResponse, SnapshotRequest, SnapshotResponse, StartRequest,
    StartResponse, StatusRequest, StatusResponse, StopRequest, StopResponse, TouchRequest,
    TouchResponse, WakeRequest, WakeResponse, WorkspaceControl, WorkspaceError,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const CREDENTIAL: &str = "smm_0123456789abcdef0123456789abcdef";
const OTHER_CREDENTIAL: &str = "smm_fedcba9876543210fedcba9876543210";

// ---- an in-memory D1 ---------------------------------------------------------------------------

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

/// Drives a future that only ever returns `Ready` (the fakes'). No runtime needed.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the in-memory fakes never return Pending"),
    }
}

// ---- the Workspace DO ----------------------------------------------------------------------------

/// The fake Workspace DO, whose sandbox also runs the marker script (`sh`), which the fake's
/// own `exec` does not know.
struct Workspace {
    inner: FakeWorkspace,
}

impl Workspace {
    fn running() -> Self {
        let inner = FakeWorkspace::new();
        block_on(inner.start(StartRequest {
            image: "workspace".to_owned(),
            instance: None,
            mode: None,
            env: None,
            sleep_after_ms: None,
            egress: None,
            credentials: None,
            credential_refresh: None,
            login_from: None,
            borrow_chatgpt: false,
            copy_setup: false,
            credential_check: None,
            fork_from: None,
        }))
        .expect("start");
        Self { inner }
    }
}

impl WorkspaceControl for Workspace {
    async fn start(&self, req: StartRequest) -> Result<StartResponse, WorkspaceError> {
        self.inner.start(req).await
    }
    async fn stop(&self, req: StopRequest) -> Result<StopResponse, WorkspaceError> {
        self.inner.stop(req).await
    }
    async fn status(&self, req: StatusRequest) -> Result<StatusResponse, WorkspaceError> {
        self.inner.status(req).await
    }
    async fn snapshot(&self, req: SnapshotRequest) -> Result<SnapshotResponse, WorkspaceError> {
        self.inner.snapshot(req).await
    }
    async fn restore(&self, req: RestoreRequest) -> Result<RestoreResponse, WorkspaceError> {
        self.inner.restore(req).await
    }
    async fn backup(&self, req: BackupRequest) -> Result<BackupResponse, WorkspaceError> {
        self.inner.backup(req).await
    }
    async fn restore_backup(
        &self,
        req: RestoreBackupRequest,
    ) -> Result<RestoreBackupResponse, WorkspaceError> {
        self.inner.restore_backup(req).await
    }
    async fn delete_backup(
        &self,
        req: DeleteBackupRequest,
    ) -> Result<DeleteBackupResponse, WorkspaceError> {
        self.inner.delete_backup(req).await
    }
    async fn exec(&self, req: ExecRequest) -> Result<ExecResponse, WorkspaceError> {
        let answer = self.inner.exec(req.clone()).await?;
        if req.cmd.first().map(String::as_str) == Some("sh") {
            return Ok(ExecResponse {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        Ok(answer)
    }
    async fn preview(&self, req: PreviewRequest) -> Result<PreviewResponse, WorkspaceError> {
        self.inner.preview(req).await
    }
    async fn touch(&self, req: TouchRequest) -> Result<TouchResponse, WorkspaceError> {
        self.inner.touch(req).await
    }
    async fn wake(&self, req: WakeRequest) -> Result<WakeResponse, WorkspaceError> {
        self.inner.wake(req).await
    }
}

// ---- fixtures ------------------------------------------------------------------------------------

fn seeded() -> Fake {
    let db = Fake::new();
    block_on(async {
        for (org, slug) in [("org_acme", "acme"), ("org_other", "other")] {
            q::insert_org(
                &db,
                NewOrg {
                    id: org,
                    slug,
                    name: slug,
                },
            )
            .await
            .unwrap();
        }
        for (id, name, org, role) in [
            ("u_ann", "Ann", "org_acme", Role::Owner),
            ("u_vic", "Vic", "org_acme", Role::Viewer),
            ("u_mel", "Mel", "org_acme", Role::Member),
            ("u_oz", "Oz", "org_other", Role::Owner),
        ] {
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
            q::set_member_role(&db, org, id, role).await.unwrap();
            db.execute(
                "INSERT INTO devices (id, org_id, user_id, name) VALUES (?, ?, ?, 'laptop')",
                &[format!("dev_{id}").into(), org.into(), id.into()],
            )
            .await
            .unwrap();
        }
        for (ws, org) in [
            ("ws_1", "org_acme"),
            ("ws_2", "org_acme"),
            ("ws_1", "org_other"),
        ] {
            // Two orgs may each have a `ws_1`: the id is unique per org only in the DO names, so
            // the other org's gets its own row id here.
            let row_id = if org == "org_other" { "ws_1o" } else { ws };
            db.execute(
                "INSERT INTO workspaces (id, org_id, name, kind) VALUES (?, ?, ?, 'cloud')",
                &[row_id.into(), org.into(), ws.into()],
            )
            .await
            .unwrap();
        }
        for (org, ws, credential) in [
            ("org_acme", "ws_1", CREDENTIAL),
            ("org_acme", "ws_2", OTHER_CREDENTIAL),
        ] {
            db.execute(
                "INSERT INTO machines (id, org_id, name, kind, credential_hash) \
                 VALUES (?, ?, 'sandbox', 'sandbox', ?)",
                &[
                    sandbox_machine_id(org, ws).into(),
                    org.into(),
                    hash(credential).into(),
                ],
            )
            .await
            .unwrap();
        }
    });
    db
}

fn principal(user: &str, org: &str, role: Role) -> Principal {
    Principal {
        user_id: user.to_owned(),
        device_id: format!("dev_{user}"),
        org_id: org.to_owned(),
        role,
        display_name: user.to_owned(),
        session_id: None,
    }
}

fn owner() -> Principal {
    principal("u_ann", "org_acme", Role::Owner)
}

fn runner(db: &Fake) -> MachineCaller {
    block_on(machine_caller(
        db,
        Some(&format!("Bearer {CREDENTIAL}")),
        "ws_1",
    ))
    .expect("the workspace's own machine")
}

fn turn(thread: &str, task: &str, n: u64) -> Value {
    json!({
        "thread_id": thread,
        "task_id": task,
        "turn": n,
        "label": format!("task:{task} turn:{n}"),
        "git_ref": format!("refs/sm/checkpoints/{thread}/{n}"),
        "commits": {"api": "0123456789abcdef0123456789abcdef01234567"},
    })
}

fn post_turn(db: &Fake, ws: &Workspace, n: u64) -> Value {
    let (status, answer) = block_on(record_turn(
        db,
        ws,
        &runner(db),
        "ws_1",
        &turn("th_1", "tk_1", n),
    ))
    .expect("turn checkpoint");
    assert_eq!(status, 201);
    answer
}

fn listed(db: &Fake, caller: &Principal, workspace: &str) -> Vec<Value> {
    block_on(list(db, caller, workspace)).expect("list")["checkpoints"]
        .as_array()
        .expect("an array")
        .clone()
}

fn status_of<T: std::fmt::Debug>(result: Result<T, ApiError>) -> u16 {
    result.expect_err("refused").status
}

// ---- tests ---------------------------------------------------------------------------------------

#[test]
fn a_turn_backup_is_taken_of_the_workspace_and_recorded() {
    let db = seeded();
    let ws = Workspace::running();
    let answer = post_turn(&db, &ws, 1);

    let id = answer["checkpoint_id"].as_str().unwrap();
    assert!(id.starts_with("cp_"), "{id}");
    let handle = answer["backup_handle"].as_str().unwrap();
    assert_eq!(ws.inner.backups(), [handle.to_owned()]);

    let rows = listed(&db, &owner(), "ws_1");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["id"], id);
    assert_eq!(row["workspace_id"], "ws_1");
    assert_eq!(row["thread_id"], "th_1");
    assert_eq!(row["task_id"], "tk_1");
    assert_eq!(row["turn"], 1);
    assert_eq!(row["label"], "task:tk_1 turn:1");
    assert_eq!(row["name"], Value::Null);
    assert_eq!(row["git_ref"], "refs/sm/checkpoints/th_1/1");
    assert_eq!(
        row["commits"],
        json!({"api": "0123456789abcdef0123456789abcdef01234567"})
    );
    assert_eq!(row["backup"]["id"], handle);
    assert_eq!(row["restored_at"], Value::Null);
    assert_eq!(answer["checkpoint"], *row);

    // The backup is of /workspace, under the turn's label.
    let stored: String = db.run_query("SELECT handle FROM checkpoints", &[]).unwrap()[0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["dir"], "/workspace");
    assert_eq!(stored["name"], "task:tk_1 turn:1");
}

#[test]
fn only_the_workspaces_own_live_sandbox_credential_may_ask() {
    let db = seeded();
    let ask = |authorization: Option<&str>, workspace: &str| {
        block_on(machine_caller(&db, authorization, workspace))
    };
    let caller = ask(Some(&format!("Bearer {CREDENTIAL}")), "ws_1").unwrap();
    assert_eq!(caller.org_id, "org_acme");
    assert_eq!(caller.machine_id, sandbox_machine_id("org_acme", "ws_1"));

    assert_eq!(status_of(ask(None, "ws_1")), 401);
    assert_eq!(status_of(ask(Some("Bearer smt_session"), "ws_1")), 401);
    let unknown = "Bearer smm_00000000000000000000000000000000";
    assert_eq!(status_of(ask(Some(unknown), "ws_1")), 401);
    // Another workspace's machine, even of the same org.
    assert_eq!(
        status_of(ask(Some(&format!("Bearer {OTHER_CREDENTIAL}")), "ws_1")),
        403
    );
    assert_eq!(
        status_of(ask(Some(&format!("Bearer {CREDENTIAL}")), "ws_2")),
        403
    );
    // A revoked machine.
    db.run_execute(
        "UPDATE machines SET revoked_at = '2026-12-20T00:00:00Z' WHERE id = ?",
        &[sandbox_machine_id("org_acme", "ws_1").into()],
    )
    .unwrap();
    assert_eq!(
        status_of(ask(Some(&format!("Bearer {CREDENTIAL}")), "ws_1")),
        401
    );
}

#[test]
fn a_bad_ask_or_a_failed_backup_records_nothing() {
    let db = seeded();
    let ws = Workspace::running();
    let caller = runner(&db);
    for body in [
        json!({"thread_id": "th_1", "task_id": "tk_1", "turn": 0, "label": "x"}),
        json!({"thread_id": "th 1", "task_id": "tk_1", "turn": 1, "label": "x"}),
        json!({"thread_id": "th_1", "task_id": "tk_1", "turn": 1}),
        json!({"thread_id": "th_1", "task_id": "tk_1", "turn": 1, "label": "x",
               "commits": {"api": "not a sha"}}),
    ] {
        assert_eq!(
            status_of(block_on(record_turn(&db, &ws, &caller, "ws_1", &body))),
            400,
            "{body}"
        );
    }
    // A stopped workspace cannot be backed up: the DO's `invalid_state`, and no row.
    block_on(ws.inner.stop(StopRequest {})).unwrap();
    let refused = block_on(record_turn(
        &db,
        &ws,
        &caller,
        "ws_1",
        &turn("th_1", "tk_1", 1),
    ))
    .unwrap_err();
    assert_eq!(refused.status, 409);
    assert_eq!(refused.code, "invalid_state");
    assert!(listed(&db, &owner(), "ws_1").is_empty());
}

#[test]
fn the_21st_turn_backup_prunes_the_oldest_and_named_ones_are_kept() {
    let db = seeded();
    let ws = Workspace::running();
    let (status, named) = block_on(create_named(
        &db,
        &ws,
        &owner(),
        "ws_1",
        &json!({"name": "before the refactor"}),
        "req_1",
    ))
    .expect("named checkpoint");
    assert_eq!(status, 201);
    let named_id = named["checkpoint"]["id"].as_str().unwrap().to_owned();
    let named_backup = named["checkpoint"]["backup"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(named["checkpoint"]["name"], "before the refactor");

    let mut handles = Vec::new();
    for n in 1..=KEEP as u64 {
        handles.push(
            post_turn(&db, &ws, n)["backup_handle"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert!(ws.inner.deleted_backups().is_empty(), "20 are kept");
    assert_eq!(listed(&db, &owner(), "ws_1").len(), KEEP + 1);

    let latest = post_turn(&db, &ws, KEEP as u64 + 1);
    assert_eq!(
        ws.inner.deleted_backups(),
        [handles[0].clone()],
        "the oldest turn backup is deleted from R2"
    );
    let rows = listed(&db, &owner(), "ws_1");
    assert_eq!(rows.len(), KEEP + 1, "20 turns and the named one");
    assert_eq!(rows[0]["id"], latest["checkpoint_id"], "newest first");
    assert!(rows.iter().any(|row| row["id"] == named_id.as_str()));
    assert!(!rows.iter().any(|row| row["turn"] == 1), "turn 1 is gone");
    assert!(ws.inner.backups().contains(&named_backup));

    // Another workspace's checkpoints are not counted against this one.
    let other_ws = Workspace::running();
    let other = block_on(machine_caller(
        &db,
        Some(&format!("Bearer {OTHER_CREDENTIAL}")),
        "ws_2",
    ))
    .unwrap();
    block_on(record_turn(
        &db,
        &other_ws,
        &other,
        "ws_2",
        &turn("th_2", "tk_2", 1),
    ))
    .unwrap();
    assert_eq!(listed(&db, &owner(), "ws_2").len(), 1);
    assert_eq!(listed(&db, &owner(), "ws_1").len(), KEEP + 1);
}

#[test]
fn a_restore_puts_that_checkpoints_backup_back_and_tells_the_runner() {
    let db = seeded();
    let ws = Workspace::running();
    let first = post_turn(&db, &ws, 1);
    let _second = post_turn(&db, &ws, 2);
    let id = first["checkpoint_id"].as_str().unwrap();
    let handle = first["backup_handle"].as_str().unwrap();

    let answer = block_on(restore(&db, &ws, &owner(), "ws_1", id, "req_9")).expect("restore");
    assert_eq!(answer["restored"], true);
    assert_eq!(answer["resync"], true);
    assert_eq!(ws.inner.restored_backups(), [handle.to_owned()]);
    assert!(answer["checkpoint"]["restored_at"].is_string());

    // The re-sync: the checkpoint and its label go to the marker as arguments.
    let execs = ws.inner.execs();
    let marker = execs.last().expect("the marker was written");
    assert_eq!(marker[0], "sh");
    assert!(marker[2].contains(RESTORED_MARKER));
    assert_eq!(marker[4], id);
    assert_eq!(marker[5], "task:tk_1 turn:1");

    let audited = db
        .run_query(
            "SELECT action, target_id FROM audit_log WHERE action = 'workspace.checkpoint_restore'",
            &[],
        )
        .unwrap();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0]["target_id"], "ws_1");
}

#[test]
fn a_restore_finds_only_the_callers_own_workspaces_checkpoint() {
    let db = seeded();
    let ws = Workspace::running();
    let id = post_turn(&db, &ws, 1)["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Another org's owner, with the same workspace id in the path.
    let stranger = principal("u_oz", "org_other", Role::Owner);
    let refused = block_on(restore(&db, &ws, &stranger, "ws_1", &id, "req_1")).unwrap_err();
    assert_eq!(refused.status, 404);
    assert_eq!(status_of(block_on(list(&db, &stranger, "ws_1"))), 404);
    // The same org, another workspace's path.
    assert_eq!(
        status_of(block_on(restore(&db, &ws, &owner(), "ws_2", &id, "req_2"))),
        404
    );
    assert_eq!(
        status_of(block_on(restore(
            &db,
            &ws,
            &owner(),
            "ws_1",
            "cp_nope",
            "req_3"
        ))),
        404
    );
    assert!(
        ws.inner.restored_backups().is_empty(),
        "nothing was restored"
    );
}

#[test]
fn viewers_list_and_only_admins_restore_or_name() {
    let db = seeded();
    let ws = Workspace::running();
    let id = post_turn(&db, &ws, 1)["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let viewer = principal("u_vic", "org_acme", Role::Viewer);
    let member = principal("u_mel", "org_acme", Role::Member);

    assert_eq!(listed(&db, &viewer, "ws_1").len(), 1);
    for caller in [&viewer, &member] {
        assert_eq!(
            status_of(block_on(restore(&db, &ws, caller, "ws_1", &id, "req_1"))),
            403
        );
        assert_eq!(
            status_of(block_on(create_named(
                &db,
                &ws,
                caller,
                "ws_1",
                &json!({"name": "mine"}),
                "req_2",
            ))),
            403
        );
    }
    assert!(ws.inner.restored_backups().is_empty());
    let admin = principal("u_ann", "org_acme", Role::Admin);
    block_on(restore(&db, &ws, &admin, "ws_1", &id, "req_3")).expect("an admin restores");
}
