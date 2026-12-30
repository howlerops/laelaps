//! M4-003: a cloud workspace made from one or more GitHub repos. Over the real D1 schema (an
//! in-memory SQLite with every migration), a Machine DO core in memory and the fake Workspace
//! DO, as tests/credentials.rs: `repos` is checked and planned (directory, work branch), stored
//! and returned, adds the GitHub hosts to the egress list, binds the `github` credential to the
//! chosen repos only, and reaches the runner as `SM_REPOS` at every start and wake with no
//! credential in it. Every credential here is an obviously fake value, built by concatenation.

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
use hub::secrets::envelope::{Keyring, MasterKey};
use hub::threads::ApiError;
use hub::workspace_do::credential::{Rotation, SandboxMachines, wake_runner_with};
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{
    BackupRequest, BackupResponse, ExecRequest, ExecResponse, PreviewRequest, PreviewResponse,
    RestoreBackupRequest, RestoreBackupResponse, RestoreRequest, RestoreResponse, SnapshotRequest,
    SnapshotResponse, StartRequest, StartResponse, StatusRequest, StatusResponse, StopRequest,
    StopResponse, TouchRequest, TouchResponse, WakeRequest, WakeResponse, WorkspaceControl,
    WorkspaceError,
};
use hub::workspaces::repos::{REPOS_ENV, build_branch, parse_repos, plan, work_branch};
use hub::workspaces::{Created, Limits};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const NOW: u64 = 1_800_000_000_000;

fn fake_gh() -> String {
    format!("gh{}{}", "p_", "FAKE".repeat(9))
}

fn keys() -> Keyring {
    Keyring {
        current: MasterKey::from_bytes([7; 32]),
        previous: None,
    }
}

// ---- the harness: SQLite with every migration, as tests/workspaces.rs -------------------------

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

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the in-memory fake never returns Pending"),
    }
}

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
        core.rotate_credential(
            rotation.machine_id,
            rotation.org_id,
            rotation.credential_hash,
            rotation.keep_resume,
        )
        .expect("provision");
        ready(Ok(()))
    }

    fn revoke(&self, machine_id: &str) -> impl Future<Output = Result<(), ApiError>> {
        if let Some(core) = self.cores.borrow_mut().get_mut(machine_id) {
            core.revoke(NOW).expect("revoke");
        }
        ready(Ok(()))
    }
}

/// The fake Workspace DO, keeping the last start and wake requests as sent (JSON and `Debug`).
#[derive(Default)]
struct Recorder {
    inner: FakeWorkspace,
    starts: RefCell<Vec<StartRequest>>,
    wakes: RefCell<Vec<WakeRequest>>,
}

impl WorkspaceControl for Recorder {
    async fn start(&self, req: StartRequest) -> Result<StartResponse, WorkspaceError> {
        self.starts.borrow_mut().push(req.clone());
        self.inner.start(req).await
    }
    async fn wake(&self, req: WakeRequest) -> Result<WakeResponse, WorkspaceError> {
        self.wakes.borrow_mut().push(req.clone());
        self.inner.wake(req).await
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
    async fn exec(&self, req: ExecRequest) -> Result<ExecResponse, WorkspaceError> {
        self.inner.exec(req).await
    }
    async fn preview(&self, req: PreviewRequest) -> Result<PreviewResponse, WorkspaceError> {
        self.inner.preview(req).await
    }
    async fn touch(&self, req: TouchRequest) -> Result<TouchResponse, WorkspaceError> {
        self.inner.touch(req).await
    }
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

/// The org, two users, a default image, a GitHub token and a model key in the org's credentials.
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
        db.execute(
            "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
             VALUES ('org_acme', 'v1', 'sha256:aaaa', 'sbom/x.json', 1)",
            &[],
        )
        .await
        .unwrap();
    });
    set_org_credential(
        &db,
        "gh",
        json!({"kind": "github_token", "value": fake_gh()}),
    );
    set_org_credential(
        &db,
        "model",
        json!({"kind": "model_key", "secret_name": "ANTHROPIC_API_KEY"}),
    );
    db
}

fn set_org_credential(db: &Fake, name: &str, body: Value) {
    let path = format!("/v1/secrets/{name}");
    let policy = hub::secrets::secret_policy("PUT", &path).expect("policy");
    let k = keys();
    block_on(hub::secrets::handle(
        db,
        Some(&k),
        &owner(),
        &policy,
        "PUT",
        &body,
        NOW as i64,
        "r",
    ))
    .expect("org credential set");
}

fn create(db: &Fake, ws: &Recorder, id: &str, body: Value) -> Result<Created, ApiError> {
    let k = keys();
    block_on(hub::workspaces::create(
        db,
        &Machines::default(),
        ws,
        &owner(),
        &body,
        Limits::from_vars(None, None),
        Some(&k),
        id,
        NOW,
        "r",
    ))
}

// ---- helpers ----------------------------------------------------------------------------------

fn created(db: &Fake, ws: &Recorder, id: &str, body: Value) -> Value {
    let created = create(db, ws, id, body).expect("create");
    assert_eq!(created.status(), 201, "{}", created.to_json());
    created.to_json()
}

fn refused(db: &Fake, body: Value) -> ApiError {
    let ws = Recorder::default();
    let error = create(db, &ws, "ws_bad", body.clone()).expect_err(&body.to_string());
    assert_eq!(error.status, 400, "{body}: {}", error.message);
    assert!(ws.starts.borrow().is_empty(), "{body}: nothing started");
    let rows = block_on(db.query("SELECT id FROM workspaces WHERE id = 'ws_bad'", &[])).unwrap();
    assert!(rows.is_empty(), "{body}: nothing stored");
    error
}

fn with_repos(repos: Value) -> Value {
    json!({ "name": "fix login", "repos": repos })
}

fn last_env(ws: &Recorder) -> std::collections::BTreeMap<String, String> {
    ws.starts
        .borrow()
        .last()
        .and_then(|s| s.env.clone())
        .expect("a start with an env")
        .0
}

fn bindings(db: &Fake, id: &str) -> Vec<Value> {
    block_on(hub::credentials::list(db, &owner(), id)).expect("list")["credentials"]
        .as_array()
        .unwrap()
        .clone()
}

/// The outbound handler's prefix match (workers/workspace/src/outbound.ts `pathMatches`).
fn covers(prefix: &str, path: &str) -> bool {
    match prefix.strip_suffix("/*") {
        Some(base) => path == base || path.starts_with(&format!("{base}/")),
        None => path == prefix,
    }
}

fn covered(rules: &[Value], host: &str, path: &str) -> bool {
    rules.iter().any(|rule| {
        rule["host"] == host
            && rule["paths"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| covers(p.as_str().unwrap(), path))
    })
}

/// A key-shaped value: a GitHub token (`ghp_…` and kin) or this test's fake token.
fn has_key(text: &str) -> bool {
    text.contains(&fake_gh())
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]
            .iter()
            .any(|p| text.contains(p))
}

// ---- validation -------------------------------------------------------------------------------

#[test]
fn repos_are_checked_before_anything_is_written() {
    let db = seeded();
    let eleven: Vec<Value> = (0..11)
        .map(|i| json!({ "repo": format!("acme/r{i}") }))
        .collect();
    let cases = [
        ("none", json!([])),
        ("eleven", Value::Array(eleven)),
        ("not a list", json!("acme/app")),
        ("not an object", json!(["acme/app"])),
        ("no slash", json!([{ "repo": "acme" }])),
        ("two slashes", json!([{ "repo": "acme/app/x" }])),
        ("owner leading hyphen", json!([{ "repo": "-acme/app" }])),
        ("owner trailing hyphen", json!([{ "repo": "acme-/app" }])),
        ("owner double hyphen", json!([{ "repo": "ac--me/app" }])),
        ("owner underscore", json!([{ "repo": "ac_me/app" }])),
        (
            "owner too long",
            json!([{ "repo": format!("{}/app", "a".repeat(40)) }]),
        ),
        ("empty owner", json!([{ "repo": "/app" }])),
        ("empty name", json!([{ "repo": "acme/" }])),
        ("dot name", json!([{ "repo": "acme/." }])),
        ("dot dot name", json!([{ "repo": "acme/.." }])),
        ("space in name", json!([{ "repo": "acme/my app" }])),
        (
            "name too long",
            json!([{ "repo": format!("acme/{}", "a".repeat(101)) }]),
        ),
        (
            "unknown field",
            json!([{ "repo": "acme/app", "token": "x" }]),
        ),
        (
            "twice",
            json!([{ "repo": "acme/app" }, { "repo": "acme/app" }]),
        ),
        (
            "twice, other case",
            json!([{ "repo": "acme/app" }, { "repo": "ACME/App" }]),
        ),
        (
            "twice, .git",
            json!([{ "repo": "acme/app" }, { "repo": "acme/app.git" }]),
        ),
        (
            "branch dot dot",
            json!([{ "repo": "acme/app", "branch": "a..b" }]),
        ),
        (
            "branch leading hyphen",
            json!([{ "repo": "acme/app", "branch": "-b" }]),
        ),
        (
            "branch leading slash",
            json!([{ "repo": "acme/app", "branch": "/b" }]),
        ),
        (
            "branch trailing slash",
            json!([{ "repo": "acme/app", "branch": "b/" }]),
        ),
        (
            "branch .lock",
            json!([{ "repo": "acme/app", "branch": "b.lock" }]),
        ),
        (
            "branch space",
            json!([{ "repo": "acme/app", "branch": "a b" }]),
        ),
        (
            "branch tilde",
            json!([{ "repo": "acme/app", "branch": "a~1" }]),
        ),
        (
            "branch colon",
            json!([{ "repo": "acme/app", "branch": "a:b" }]),
        ),
        (
            "branch reflog",
            json!([{ "repo": "acme/app", "branch": "a@{1}" }]),
        ),
        (
            "branch control",
            json!([{ "repo": "acme/app", "branch": "a\u{7}" }]),
        ),
        (
            "branch empty",
            json!([{ "repo": "acme/app", "branch": "" }]),
        ),
        (
            "branch too long",
            json!([{ "repo": "acme/app", "branch": "b".repeat(201) }]),
        ),
        (
            "branch not text",
            json!([{ "repo": "acme/app", "branch": 7 }]),
        ),
        ("issue zero", json!([{ "repo": "acme/app", "issue": 0 }])),
        (
            "issue negative",
            json!([{ "repo": "acme/app", "issue": -3 }]),
        ),
        ("issue text", json!([{ "repo": "acme/app", "issue": "3" }])),
        (
            "issue fraction",
            json!([{ "repo": "acme/app", "issue": 1.5 }]),
        ),
        (
            "issue too big",
            json!([{ "repo": "acme/app", "issue": 5_000_000_000u64 }]),
        ),
    ];
    for (what, repos) in cases {
        let error = refused(&db, with_repos(repos));
        assert!(!error.message.is_empty(), "{what}");
    }
}

#[test]
fn ten_repos_and_good_branches_are_taken() {
    let db = seeded();
    let ten: Vec<Value> = (0..10)
        .map(|i| json!({ "repo": format!("acme/r{i}") }))
        .collect();
    created(
        &db,
        &Recorder::default(),
        "ws_10",
        json!({ "name": "ten", "repos": ten }),
    );
    let ws = Recorder::default();
    let out = created(
        &db,
        &ws,
        "ws_b",
        with_repos(json!([
            { "repo": "a-b-c/x.y_z-1", "branch": "feature/login-v2", "issue": 42 },
            { "repo": "acme/app.git", "branch": "release-1.0" },
        ])),
    );
    let repos = &out["workspace"]["repos"];
    assert_eq!(repos[0]["repo"], "a-b-c/x.y_z-1");
    assert_eq!(repos[0]["branch"], "feature/login-v2");
    assert_eq!(repos[0]["issue"], 42);
    assert_eq!(
        repos[1]["repo"], "acme/app",
        ".git is dropped from the name"
    );
    assert_eq!(repos[1]["branch"], "release-1.0");
    assert!(repos[1].get("issue").is_none());
}

// ---- planning ---------------------------------------------------------------------------------

#[test]
fn repos_sharing_a_name_clone_into_owner_name_directories() {
    let db = seeded();
    let out = created(
        &db,
        &Recorder::default(),
        "ws_1",
        with_repos(json!([
            { "repo": "acme/app" },
            { "repo": "Other/App" },
            { "repo": "acme/web" },
        ])),
    );
    let dirs: Vec<&str> = out["workspace"]["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["dir"].as_str().unwrap())
        .collect();
    assert_eq!(dirs, ["acme-app", "Other-App", "web"]);
    // A name that still lands on another repo's directory is refused.
    refused(
        &db,
        with_repos(json!([
            { "repo": "a/b" },
            { "repo": "z/b" },
            { "repo": "q/a-b" },
        ])),
    );
}

#[test]
fn the_work_branch_is_sm_and_a_slug_of_the_workspace_name() {
    // A build of an idea: nothing of the idea.
    assert_eq!(build_branch(3, "ws_0A1b2c3d4e5f"), "sm/build-3-0a1b2c3d");
    let chosen = parse_repos(Some(&json!([{ "repo": "acme/api" }]))).expect("repos");
    let of =
        |brief| plan(&chosen, "build a secret", "ws_0A1b2c3d4e5f", brief).expect("plan")[0].clone();
    assert!(
        !serde_json::to_string(&of(Some(3)))
            .expect("json")
            .contains("secret")
    );
    assert_eq!(of(Some(3)).brief, Some(3));
    let other = serde_json::to_value(of(None)).expect("json");
    assert_eq!(other["work_branch"], "sm/build-a-secret");
    assert!(other.get("brief").is_none());
    assert_eq!(work_branch("Fix login", "ws_1"), "sm/fix-login");
    assert_eq!(
        work_branch("  My Feature: fix #12!! ", "ws_1"),
        "sm/my-feature-fix-12"
    );
    assert_eq!(work_branch("a__b..c", "ws_1"), "sm/a-b-c");
    assert_eq!(work_branch("Café déjà", "ws_1"), "sm/caf-d-j");
    let long = work_branch(&"word ".repeat(20), "ws_1");
    let slug = long.strip_prefix("sm/").unwrap();
    assert!(slug.len() <= 40 && !slug.ends_with('-'), "{long}");
    // Nothing usable in the name: the workspace id.
    assert_eq!(work_branch("___", "ws_AbC1"), "sm/ws-abc1");
    assert_eq!(work_branch("...", "___"), "sm/workspace");
    let db = seeded();
    let out = created(
        &db,
        &Recorder::default(),
        "ws_1",
        json!({ "name": "Fix Login", "repos": [{ "repo": "acme/app" }, { "repo": "acme/web" }] }),
    );
    for repo in out["workspace"]["repos"].as_array().unwrap() {
        assert_eq!(repo["work_branch"], "sm/fix-login");
    }
}

// ---- stored, listed, egress -------------------------------------------------------------------

#[test]
fn repos_are_stored_and_returned_by_get_and_list() {
    let db = seeded();
    let ws = Recorder::default();
    let out = created(
        &db,
        &ws,
        "ws_1",
        with_repos(json!([{ "repo": "acme/app", "branch": "main", "issue": 7 }])),
    );
    let expected = json!([{
        "repo": "acme/app",
        "branch": "main",
        "issue": 7,
        "dir": "app",
        "work_branch": "sm/fix-login",
    }]);
    assert_eq!(out["workspace"]["repos"], expected);
    let got = block_on(hub::workspaces::get(&db, &owner(), "ws_1")).expect("get");
    assert_eq!(got["repos"], expected);
    let listed = block_on(hub::workspaces::list(&db, &owner())).expect("list");
    assert_eq!(listed["workspaces"][0]["repos"], expected);
    let viewer = Principal {
        role: Role::Viewer,
        ..owner()
    };
    let got = block_on(hub::workspaces::get(&db, &viewer, "ws_1")).expect("viewer get");
    assert_eq!(got["repos"], expected);
}

#[test]
fn repos_add_the_github_hosts_to_the_egress_list_once() {
    let db = seeded();
    let ws = Recorder::default();
    let out = created(
        &db,
        &ws,
        "ws_1",
        json!({
            "name": "app",
            "egress": ["registry.npmjs.org", "api.github.com"],
            "repos": [{ "repo": "acme/app" }],
        }),
    );
    let expected = json!(["registry.npmjs.org", "api.github.com", "github.com"]);
    assert_eq!(out["workspace"]["egress"], expected);
    let sent = ws.starts.borrow().last().unwrap().egress.clone().unwrap();
    assert_eq!(json!(sent), expected);
    // 63 hosts plus the two GitHub hosts is over the limit.
    let many: Vec<String> = (0..63).map(|i| format!("h{i}.example.com")).collect();
    refused(
        &db,
        json!({ "name": "big", "egress": many, "repos": [{ "repo": "acme/app" }] }),
    );
    let many: Vec<String> = (0..62).map(|i| format!("h{i}.example.com")).collect();
    created(
        &db,
        &Recorder::default(),
        "ws_2",
        json!({ "name": "big", "egress": many, "repos": [{ "repo": "acme/app" }] }),
    );
}

#[test]
fn a_workspace_without_repos_is_as_before() {
    let db = seeded();
    let ws = Recorder::default();
    let out = created(
        &db,
        &ws,
        "ws_1",
        json!({ "name": "plain", "egress": ["registry.npmjs.org"] }),
    );
    assert_eq!(out["workspace"]["repos"], json!([]));
    assert_eq!(out["workspace"]["egress"], json!(["registry.npmjs.org"]));
    let env = last_env(&ws);
    assert!(!env.contains_key(REPOS_ENV));
    assert_eq!(
        env.len(),
        4,
        "the runner's sign-in details and its workspace id (M1A-012) only"
    );
    assert_eq!(env.get("SM_WORKSPACE_ID").map(String::as_str), Some("ws_1"));
    assert!(ws.starts.borrow()[0].credentials.is_none());
    assert!(bindings(&db, "ws_1").is_empty());
    let row = block_on(db.query("SELECT repos FROM workspaces WHERE id = 'ws_1'", &[])).unwrap();
    assert_eq!(row[0]["repos"], Value::Null);
    // `repos: null` is the same as none.
    let out = created(
        &db,
        &Recorder::default(),
        "ws_2",
        json!({ "name": "plain2", "repos": null }),
    );
    assert_eq!(out["workspace"]["repos"], json!([]));
    assert_eq!(out["workspace"]["egress"], json!([]));
}

// ---- the GitHub credential --------------------------------------------------------------------

#[test]
fn github_binds_the_credential_to_the_chosen_repos_only() {
    let db = seeded();
    let ws = Recorder::default();
    created(
        &db,
        &ws,
        "ws_1",
        json!({
            "name": "two",
            "repos": [{ "repo": "acme/app" }, { "repo": "acme/web", "branch": "dev" }],
            "github": "org_credential:gh",
        }),
    );
    let stored = bindings(&db, "ws_1");
    let ids: Vec<&str> = stored.iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "github-api-1",
            "github-api-2",
            "github-git-1",
            "github-git-2"
        ]
    );
    let by_id = |id: &str| stored.iter().find(|b| b["id"] == id).unwrap().clone();
    assert_eq!(by_id("github-git-1")["host"], "github.com");
    assert_eq!(
        by_id("github-git-1")["paths"],
        json!(["/acme/app.git/*", "/acme/app/*"])
    );
    assert_eq!(
        by_id("github-git-1")["format"],
        "Basic {basic:x-access-token}"
    );
    assert_eq!(by_id("github-git-1")["header"], "authorization");
    assert_eq!(by_id("github-api-2")["host"], "api.github.com");
    assert_eq!(by_id("github-api-2")["paths"], json!(["/repos/acme/web/*"]));
    assert_eq!(by_id("github-api-2")["format"], "Bearer {}");
    for b in &stored {
        assert_eq!(b["source"], "org_credential:gh");
    }
    // Git's smart HTTP for the chosen repos is covered, nothing else is.
    for path in [
        "/acme/app.git/info/refs",
        "/acme/app.git/git-upload-pack",
        "/acme/app.git/git-receive-pack",
        "/acme/web.git/info/refs",
        "/acme/app/info/refs",
    ] {
        assert!(covered(&stored, "github.com", path), "{path}");
    }
    for path in [
        "/repos/acme/app",
        "/repos/acme/app/issues/3",
        "/repos/acme/web/pulls",
    ] {
        assert!(covered(&stored, "api.github.com", path), "{path}");
    }
    for (host, path) in [
        ("github.com", "/acme/other.git/info/refs"),
        ("github.com", "/acme/app-old.git/info/refs"),
        ("github.com", "/acme/apps.git/info/refs"),
        ("github.com", "/other/app.git/info/refs"),
        ("api.github.com", "/repos/acme/other/issues/1"),
        ("api.github.com", "/user/repos"),
        ("api.github.com", "/orgs/acme/repos"),
    ] {
        assert!(!covered(&stored, host, path), "{host}{path}");
    }
    // The start gave the outbound handler those rules, with the token resolved.
    let start = ws.starts.borrow().last().cloned().unwrap();
    let rules = start.credentials.expect("rules");
    assert_eq!(rules.len(), 4);
    assert!(rules.iter().all(|r| r.value.as_deref() == Some(&fake_gh())));
    // The create was audited per binding, as a PUT is.
    let audited = block_on(db.query(
        "SELECT count(*) AS n FROM audit_log WHERE action = 'workspace_credential.set'",
        &[],
    ))
    .unwrap();
    assert_eq!(audited[0]["n"], 4);
}

#[test]
fn github_needs_repos_a_valid_source_and_room() {
    let db = seeded();
    refused(&db, json!({ "name": "x", "github": "org_credential:gh" }));
    refused(
        &db,
        json!({ "name": "x", "repos": [{ "repo": "acme/app" }], "github": "ghp_nope" }),
    );
    refused(
        &db,
        json!({ "name": "x", "repos": [{ "repo": "acme/app" }], "github": 5 }),
    );
    // A user binding with the id the repos' bindings use.
    refused(
        &db,
        json!({
            "name": "x",
            "repos": [{ "repo": "acme/app" }],
            "github": "org_credential:gh",
            "credentials": { "github-git-1": {
                "host": "github.com", "paths": ["/acme/app/*"], "header": "authorization",
                "source": "org_credential:gh",
            }},
        }),
    );
    // A missing org credential is a 404, and nothing is written.
    let ws = Recorder::default();
    let error = create(
        &db,
        &ws,
        "ws_bad",
        json!({ "name": "x", "repos": [{ "repo": "acme/app" }], "github": "org_credential:nope" }),
    )
    .expect_err("missing org credential");
    assert_eq!(error.status, 404);
    assert!(ws.starts.borrow().is_empty());
    let rows = block_on(db.query("SELECT id FROM workspaces WHERE id = 'ws_bad'", &[])).unwrap();
    assert!(rows.is_empty());
    // A Secrets Store source works as for any binding.
    let ws = Recorder::default();
    created(
        &db,
        &ws,
        "ws_ss",
        json!({ "name": "ss", "repos": [{ "repo": "acme/app" }], "github": "secrets_store:GITHUB_TOKEN" }),
    );
    let rules = ws.starts.borrow()[0].credentials.clone().unwrap();
    assert!(
        rules
            .iter()
            .all(|r| r.secret.as_deref() == Some("GITHUB_TOKEN"))
    );
}

#[test]
fn without_github_no_binding_is_written() {
    let db = seeded();
    let ws = Recorder::default();
    created(
        &db,
        &ws,
        "ws_1",
        with_repos(json!([{ "repo": "acme/app" }])),
    );
    assert!(bindings(&db, "ws_1").is_empty());
    assert!(ws.starts.borrow()[0].credentials.is_none());
}

// ---- SM_REPOS ---------------------------------------------------------------------------------

#[test]
fn the_plan_reaches_the_runner_at_every_start_and_wake_with_no_credential() {
    let db = seeded();
    let ws = Recorder::default();
    created(
        &db,
        &ws,
        "ws_1",
        json!({
            "name": "Fix Login",
            "repos": [{ "repo": "acme/app", "issue": 12 }, { "repo": "acme/web", "branch": "dev" }],
            "github": "org_credential:gh",
        }),
    );
    let expected = json!([
        { "repo": "acme/app", "issue": 12, "dir": "app", "work_branch": "sm/fix-login" },
        { "repo": "acme/web", "branch": "dev", "dir": "web", "work_branch": "sm/fix-login" },
    ]);
    let check = |env: &std::collections::BTreeMap<String, String>, what: &str| {
        let plan = env
            .get(REPOS_ENV)
            .unwrap_or_else(|| panic!("{what}: SM_REPOS"));
        assert_eq!(
            serde_json::from_str::<Value>(plan).unwrap(),
            expected,
            "{what}"
        );
        assert!(!has_key(plan), "{what}: no credential in SM_REPOS");
        for (key, value) in env {
            if key != "SM_MACHINE_CREDENTIAL" {
                assert!(!has_key(value), "{what}: {key} holds no token");
            }
        }
    };
    check(&last_env(&ws), "create");
    // Stop, then start again: the plan comes from the row.
    block_on(hub::workspaces::stop(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        false,
        "r",
    ))
    .expect("stop");
    let again = block_on(hub::workspaces::start(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Limits::from_vars(None, None),
        Some(&keys()),
        NOW,
        "r",
    ))
    .expect("start");
    assert_eq!(again.status(), 201);
    assert_eq!(ws.starts.borrow().len(), 2);
    check(&last_env(&ws), "start");
    // A wake from sleep brings it again.
    ws.inner.sleep();
    block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Some(&keys()),
        NOW,
        "r",
    ))
    .expect("wake");
    let wake = ws.wakes.borrow().last().cloned().expect("a wake");
    check(&wake.env.unwrap().0, "wake");
    // The whole start request, as the DO gets it, holds the token only in the rules.
    let start = ws.starts.borrow().last().cloned().unwrap();
    let mut env_only = start.clone();
    env_only.credentials = None;
    let text = serde_json::to_string(&env_only).unwrap();
    assert!(!text.contains(&fake_gh()));
}

// ---- M7-017: the test model --------------------------------------------------------------------

#[test]
fn a_test_model_workspace_says_so_and_tells_its_runner_at_every_start_and_wake() {
    let db = seeded();
    let ws = Recorder::default();
    let body = json!({ "name": "check the path", "test_model": true, "task": { "prompt": "run the demo", "agent": "teumi" } });
    let made = created(&db, &ws, "ws_1", body);
    assert_eq!(made["workspace"]["test_model"], json!(true), "{made}");
    assert_eq!(
        last_env(&ws).get("SM_TEST_MODEL").map(String::as_str),
        Some("1")
    );
    ws.inner.sleep();
    block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Some(&keys()),
        NOW,
        "r",
    ))
    .expect("wake");
    let wake = ws.wakes.borrow().last().cloned().expect("a wake");
    assert_eq!(
        wake.env.unwrap().0.get("SM_TEST_MODEL").map(String::as_str),
        Some("1")
    );
}

#[test]
fn the_test_model_is_off_unless_asked_for_and_is_teumi_only() {
    let db = seeded();
    let ws = Recorder::default();
    let made = created(&db, &ws, "ws_1", json!({ "name": "real task" }));
    assert_eq!(made["workspace"]["test_model"], json!(false), "{made}");
    assert!(!last_env(&ws).contains_key("SM_TEST_MODEL"));
    refused(
        &db,
        json!({ "name": "x", "test_model": true, "task": { "prompt": "p", "agent": "codex" } }),
    );
    refused(&db, json!({ "name": "x", "test_model": "yes" }));
}

#[test]
fn the_credential_check_is_on_unless_its_creator_turns_it_off_at_every_start_and_wake() {
    let db = seeded();
    let ws = Recorder::default();
    let made = created(&db, &ws, "ws_1", json!({ "name": "checked" }));
    assert_eq!(made["workspace"]["credential_check"], json!(true), "{made}");
    assert!(!last_env(&ws).contains_key("SM_CREDENTIAL_CHECK"));
    assert_eq!(
        ws.starts.borrow().last().expect("a start").credential_check,
        None
    );
    let ws = Recorder::default();
    let off = created(
        &db,
        &ws,
        "ws_2",
        json!({ "name": "unchecked", "credential_check": false }),
    );
    assert_eq!(off["workspace"]["credential_check"], json!(false), "{off}");
    assert_eq!(
        last_env(&ws).get("SM_CREDENTIAL_CHECK").map(String::as_str),
        Some("off")
    );
    assert_eq!(
        ws.starts.borrow().last().expect("a start").credential_check,
        Some(false)
    );
    ws.inner.sleep();
    block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_2",
        Some(&keys()),
        NOW,
        "r",
    ))
    .expect("wake");
    let wake = ws.wakes.borrow().last().cloned().expect("a wake");
    assert_eq!(wake.credential_check, Some(false));
    assert_eq!(
        wake.env
            .unwrap()
            .0
            .get("SM_CREDENTIAL_CHECK")
            .map(String::as_str),
        Some("off")
    );
    refused(&db, json!({ "name": "x", "credential_check": "no" }));
}
