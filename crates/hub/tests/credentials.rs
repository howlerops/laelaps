//! M4-004: credentials bound to a cloud workspace (hostname + path prefixes + header), resolved
//! at each start and wake and sent to the Workspace DO's outbound handler only. Over the real
//! D1 schema (an in-memory SQLite with every migration), a Machine DO core in memory and the
//! fake Workspace DO. Every credential here is an obviously fake value, built by concatenation
//! so no key-shaped literal sits in the source.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::{Future, ready};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::machines::core::MachineCore;
use hub::machines::store::MemoryStore;
use hub::secrets::envelope::{Keyring, MasterKey};
use hub::threads::ApiError;
use hub::workspace_do::credential::{
    Rotation, RunnerOptions, SandboxMachines, start_runner_with, wake_runner_with,
};
use hub::workspace_do::fake::FakeWorkspace;
use hub::workspace_do::{
    BackupRequest, BackupResponse, CredentialRule, ExecRequest, ExecResponse, PreviewRequest,
    PreviewResponse, RestoreBackupRequest, RestoreBackupResponse, RestoreRequest, RestoreResponse,
    SnapshotRequest, SnapshotResponse, StartRequest, StartResponse, StatusRequest, StatusResponse,
    StopRequest, StopResponse, TouchRequest, TouchResponse, WakeRequest, WakeResponse,
    WorkspaceControl, WorkspaceError,
};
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

    /// Every row of every table, as text: what D1 holds.
    fn dump(&self) -> String {
        let tables: Vec<String> = {
            let conn = self.conn.borrow();
            let mut statement = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
                .unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        tables
            .iter()
            .map(|t| {
                let rows = self
                    .run_query(&format!("SELECT * FROM \"{t}\""), &[])
                    .unwrap();
                format!("{t}: {}", serde_json::to_string(&rows).unwrap())
            })
            .collect::<Vec<_>>()
            .join("\n")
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

fn put(
    db: &Fake,
    caller: &Principal,
    ws: &str,
    binding: &str,
    body: Value,
) -> Result<(u16, Value), ApiError> {
    block_on(hub::credentials::put(
        db, caller, ws, binding, &body, NOW as i64, "r",
    ))
}

fn github_binding() -> Value {
    json!({
        "host": "api.github.com",
        "paths": ["/repos/acme/app/*"],
        "header": "authorization",
        "source": "org_credential:gh",
    })
}

fn git_binding() -> Value {
    json!({
        "host": "github.com",
        "paths": ["/acme/app.git/*", "/acme/app/*"],
        "header": "Authorization",
        "format": "Basic {basic:x-access-token}",
        "source": "org_credential:gh",
    })
}

fn model_binding() -> Value {
    json!({
        "host": "api.anthropic.com",
        "paths": ["/v1/*"],
        "header": "x-api-key",
        "source": "secrets_store:ANTHROPIC_API_KEY",
    })
}

/// A stopped cloud workspace `ws_1` with no bindings.
fn stopped_workspace(db: &Fake) -> Recorder {
    let ws = Recorder::default();
    create(
        db,
        &ws,
        "ws_1",
        json!({"name": "one", "egress": ["registry.npmjs.org"]}),
    )
    .expect("create");
    block_on(hub::workspaces::stop(
        db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        false,
        "r",
    ))
    .expect("stop");
    ws
}

fn start(db: &Fake, ws: &Recorder, k: Option<&Keyring>) -> Result<Created, ApiError> {
    block_on(hub::workspaces::start(
        db,
        &Machines::default(),
        ws,
        &owner(),
        "ws_1",
        Limits::from_vars(None, None),
        k,
        NOW,
        "r",
    ))
}

// ---- key shapes -------------------------------------------------------------------------------

fn run_of(text: &str, at: usize, ok: impl Fn(char) -> bool) -> usize {
    text[at..].chars().take_while(|c| ok(*c)).count()
}

/// A key-shaped value in `text`: `sk-ant-…`, a GitHub token (`ghp_…` and kin, `github_pat_…`).
fn key_in(text: &str) -> Option<String> {
    let alnum = |c: char| c.is_ascii_alphanumeric();
    let token = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    for (at, _) in text.match_indices("sk-ant-") {
        if run_of(text, at + 7, token) >= 8 {
            return Some(format!("sk-ant-… at {at}"));
        }
    }
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        for (at, _) in text.match_indices(prefix) {
            let word_start = at == 0 || !text[..at].ends_with(|c: char| c.is_ascii_alphanumeric());
            if word_start && run_of(text, at + 4, alnum) >= 16 {
                return Some(format!("{prefix}… at {at}"));
            }
        }
    }
    for (at, _) in text.match_indices("github_pat_") {
        if run_of(text, at + 11, |c| c.is_ascii_alphanumeric() || c == '_') >= 16 {
            return Some(format!("github_pat_… at {at}"));
        }
    }
    None
}

fn placeholder(value: &str) -> bool {
    let v = value.trim().trim_matches(['"', '\'']);
    v.is_empty()
        || v.starts_with('$')
        || (v.starts_with('<') && v.ends_with('>'))
        || (v.starts_with("__") && v.ends_with("__"))
        || ["placeholder", "changeme", "dummy", "unset", "none"]
            .contains(&v.to_ascii_lowercase().as_str())
        || v.chars().all(|c| c == 'x' || c == 'X')
}

/// An `*_API_KEY` given a value that is not a placeholder: `NAME=value` (env, shell) or
/// `ENV NAME value` / `ARG NAME=value` (Dockerfile).
fn api_key_assignment(line: &str) -> Option<String> {
    let line = line.trim();
    let line = line
        .strip_prefix("ENV ")
        .or_else(|| line.strip_prefix("ARG "))
        .or_else(|| line.strip_prefix("export "))
        .unwrap_or(line)
        .trim();
    let (name, value) = line.split_once('=').or_else(|| line.split_once(' '))?;
    let name = name.trim();
    let shaped = name.ends_with("_API_KEY") || name == "API_KEY";
    let valid_name = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (shaped && valid_name && !placeholder(value)).then(|| name.to_owned())
}

fn assert_no_keys(where_: &str, text: &str) {
    if let Some(found) = key_in(text) {
        panic!("{where_}: key-shaped value ({found})");
    }
    for line in text.lines() {
        if let Some(name) = api_key_assignment(line) {
            panic!("{where_}: {name} has a value that is not a placeholder");
        }
    }
    assert!(
        !text.contains(&fake_gh()),
        "{where_}: holds the GitHub token"
    );
}

#[test]
fn the_key_shape_checks_catch_what_they_should() {
    assert!(key_in(&fake_gh()).is_some());
    assert!(key_in(&format!("x=sk-{}api03-{}", "ant-", "FAKE".repeat(4))).is_some());
    assert!(key_in(&format!("github{}{}", "_pat_", "FAKE".repeat(5))).is_some());
    assert!(key_in("sha512-ghp_abc integrity").is_none());
    assert!(api_key_assignment("ANTHROPIC_API_KEY=made-up-value").is_some());
    assert!(api_key_assignment("ENV OPENAI_API_KEY made-up-value").is_some());
    for ok in [
        "ANTHROPIC_API_KEY=",
        "ANTHROPIC_API_KEY=${ANTHROPIC_API_KEY}",
        "ENV ANTHROPIC_API_KEY __PLACEHOLDER__",
        "SM_MACHINE_CREDENTIAL=abc",
    ] {
        assert!(api_key_assignment(ok).is_none(), "{ok}");
    }
}

// ---- the admin API ----------------------------------------------------------------------------

#[test]
fn bindings_are_set_listed_and_deleted_without_ever_returning_a_value() {
    let db = seeded();
    let _ws = stopped_workspace(&db);
    let (status, set) = put(&db, &owner(), "ws_1", "github", github_binding()).expect("put");
    assert_eq!(status, 201);
    assert_eq!(set["credential"]["host"], "api.github.com");
    assert_eq!(set["credential"]["paths"], json!(["/repos/acme/app/*"]));
    assert_eq!(set["credential"]["header"], "authorization");
    assert_eq!(
        set["credential"]["format"], "Bearer {}",
        "the default for authorization"
    );
    assert_eq!(set["credential"]["source"], "org_credential:gh");
    let (status, _) = put(&db, &owner(), "ws_1", "git", git_binding()).expect("put git");
    assert_eq!(status, 201);
    put(&db, &owner(), "ws_1", "anthropic", model_binding()).expect("put model");
    // Replacing answers 200.
    let mut narrower = github_binding();
    narrower["paths"] = json!(["/repos/acme/app/pulls/*", "/repos/acme/app/git/*"]);
    assert_eq!(
        put(&db, &owner(), "ws_1", "github", narrower)
            .expect("replace")
            .0,
        200
    );

    let list = block_on(hub::credentials::list(&db, &owner(), "ws_1")).expect("list");
    let ids: Vec<&str> = list["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["anthropic", "git", "github"]);
    assert_eq!(
        list["credentials"][1]["header"], "authorization",
        "lowercased"
    );
    assert_eq!(
        list["credentials"][0]["format"], "{}",
        "the default for other headers"
    );
    let one = block_on(hub::credentials::get(&db, &owner(), "ws_1", "github")).expect("get");
    assert_eq!(one["credential"]["paths"][0], "/repos/acme/app/pulls/*");
    assert_no_keys("list", &list.to_string());
    assert_no_keys("get", &one.to_string());

    let deleted =
        block_on(hub::credentials::delete(&db, &owner(), "ws_1", "git", "r")).expect("delete");
    assert_eq!(deleted, json!({"deleted": "git"}));
    let again = block_on(hub::credentials::delete(&db, &owner(), "ws_1", "git", "r")).unwrap_err();
    assert_eq!(again.status, 404);

    let actions = block_on(db.query(
        "SELECT action, detail_json FROM audit_log WHERE action LIKE 'workspace_credential.%' ORDER BY seq",
        &[],
    ))
    .unwrap();
    let names: Vec<&str> = actions
        .iter()
        .map(|r| r["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "workspace_credential.set",
            "workspace_credential.set",
            "workspace_credential.set",
            "workspace_credential.set",
            "workspace_credential.delete"
        ]
    );
    // Nothing in D1 holds the token in the clear: not the bindings, not the audit log.
    assert_no_keys("D1", &db.dump());
}

#[test]
fn only_admins_bind_and_only_to_their_own_cloud_workspaces() {
    let db = seeded();
    let _ws = stopped_workspace(&db);
    let member = principal("u_bob", Role::Member);
    assert_eq!(
        put(&db, &member, "ws_1", "github", github_binding())
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        block_on(hub::credentials::list(&db, &member, "ws_1"))
            .unwrap_err()
            .status,
        403
    );
    assert_eq!(
        put(&db, &owner(), "ws_nope", "github", github_binding())
            .unwrap_err()
            .status,
        404
    );
    let mut other_org = owner();
    other_org.org_id = "org_other".to_owned();
    assert_eq!(
        put(&db, &other_org, "ws_1", "github", github_binding())
            .unwrap_err()
            .status,
        404
    );
    let mut missing = github_binding();
    missing["source"] = json!("org_credential:nope");
    assert_eq!(
        put(&db, &owner(), "ws_1", "github", missing)
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn bindings_are_checked_and_github_ones_scoped_to_repos_with_admin_paths_blocked() {
    let db = seeded();
    let _ws = stopped_workspace(&db);
    let with = |key: &str, value: Value| {
        let mut body = github_binding();
        body[key] = value;
        body
    };
    let bad: Vec<(&str, Value)> = vec![
        ("value given", with("value", json!(fake_gh()))),
        ("upper host", with("host", json!("API.github.com"))),
        ("hub.internal", with("host", json!("hub.internal"))),
        // Claude's sign-in hosts (M4-008b): Claude Code signs in there by itself.
        ("claude.ai", with("host", json!("claude.ai"))),
        ("claude.com", with("host", json!("claude.com"))),
        (
            "platform.claude.com",
            with("host", json!("platform.claude.com")),
        ),
        (
            "console.anthropic.com",
            with("host", json!("console.anthropic.com")),
        ),
        // OpenAI's sign-in hosts (M4-009a): Codex, omp and Teumi sign in there by themselves.
        ("auth.openai.com", with("host", json!("auth.openai.com"))),
        ("chatgpt.com", with("host", json!("chatgpt.com"))),
        ("no paths", with("paths", json!([]))),
        ("relative", with("paths", json!(["repos/acme/app/*"]))),
        (
            "dot segment",
            with("paths", json!(["/repos/acme/app/../../*"])),
        ),
        ("escape", with("paths", json!(["/repos/acme%2fapp/*"]))),
        ("inner star", with("paths", json!(["/repos/*/app/*"]))),
        ("all of api.github.com", with("paths", json!(["/*"]))),
        ("user", with("paths", json!(["/user/*"]))),
        ("graphql", with("paths", json!(["/graphql"]))),
        ("org-wide", with("paths", json!(["/repos/acme/*"]))),
        ("hooks", with("paths", json!(["/repos/acme/app/hooks/*"]))),
        (
            "deploy keys",
            with("paths", json!(["/repos/acme/app/keys"])),
        ),
        (
            "secrets",
            with("paths", json!(["/repos/acme/app/actions/secrets/*"])),
        ),
        (
            "protection",
            with("paths", json!(["/repos/acme/app/branches/main/protection"])),
        ),
        ("host header", with("header", json!("host"))),
        ("bad header", with("header", json!("x api key"))),
        ("no placeholder", with("format", json!("Bearer"))),
        ("two placeholders", with("format", json!("{} {}"))),
        ("newline", with("format", json!("Bearer {}\r\nx-evil: 1"))),
        ("bad source", with("source", json!("env:GH_TOKEN"))),
        ("bad store name", with("source", json!("secrets_store:a b"))),
    ];
    for (what, body) in bad {
        let error = put(&db, &owner(), "ws_1", "github", body).unwrap_err();
        assert_eq!(error.status, 400, "{what}: {}", error.message);
        assert!(!error.message.contains(&fake_gh()), "{what}");
    }
    let settings = json!({
        "host": "github.com",
        "paths": ["/acme/app/settings"],
        "header": "authorization",
        "source": "org_credential:gh",
    });
    assert_eq!(
        put(&db, &owner(), "ws_1", "git", settings)
            .unwrap_err()
            .status,
        400
    );
    assert_eq!(
        put(&db, &owner(), "ws_1", "Bad Id", github_binding())
            .unwrap_err()
            .status,
        400
    );
    // Any path on other hosts.
    let mut wide = model_binding();
    wide["paths"] = json!(["/*"]);
    assert_eq!(
        put(&db, &owner(), "ws_1", "anthropic", wide)
            .expect("put")
            .0,
        201
    );
}

// ---- delivery to the Workspace DO -------------------------------------------------------------

#[test]
fn a_start_sends_the_resolved_rules_to_the_outbound_handler_and_no_key_to_the_sandbox() {
    let db = seeded();
    let ws = stopped_workspace(&db);
    put(&db, &owner(), "ws_1", "github", github_binding()).unwrap();
    put(&db, &owner(), "ws_1", "git", git_binding()).unwrap();
    put(&db, &owner(), "ws_1", "anthropic", model_binding()).unwrap();
    let mut via_model_key = model_binding();
    via_model_key["source"] = json!("org_credential:model");
    via_model_key["host"] = json!("api.anthropic.example");
    put(&db, &owner(), "ws_1", "model", via_model_key).unwrap();
    let k = keys();
    assert!(matches!(
        start(&db, &ws, Some(&k)).expect("start"),
        Created::Started(_)
    ));

    let request = ws.starts.borrow().last().cloned().expect("a start");
    let rules = request.credentials.clone().expect("rules were sent");
    let by_id = |id: &str| rules.iter().find(|r| r.id == id).cloned().unwrap();
    assert_eq!(
        by_id("github"),
        CredentialRule {
            id: "github".into(),
            host: "api.github.com".into(),
            paths: vec!["/repos/acme/app/*".into()],
            header: "authorization".into(),
            format: "Bearer {}".into(),
            value: Some(fake_gh()),
            secret: None,
            expires_ms: None,
        }
    );
    assert_eq!(by_id("git").format, "Basic {basic:x-access-token}");
    assert_eq!(by_id("git").value, Some(fake_gh()));
    // A Secrets Store secret goes by name; the Workspace Worker reads it.
    assert_eq!(
        by_id("anthropic").secret.as_deref(),
        Some("ANTHROPIC_API_KEY")
    );
    assert_eq!(by_id("anthropic").value, None);
    // An org credential that is a model key resolves to its Secrets Store name.
    assert_eq!(by_id("model").secret.as_deref(), Some("ANTHROPIC_API_KEY"));
    // The allowlist goes as stored; the DO adds the credential hosts.
    assert_eq!(request.egress, Some(vec!["registry.npmjs.org".to_owned()]));

    // Render what the sandbox gets: the start env, and the request without the rules (which
    // only the outbound handler's props hold). No key-shaped value in either.
    let env = request.env.clone().expect("an env").0;
    let rendered_env: String = env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    assert_no_keys("start env", &rendered_env);
    let mut sandbox_view = serde_json::to_value(&request).unwrap();
    sandbox_view.as_object_mut().unwrap().remove("credentials");
    assert_no_keys("start request without the rules", &sandbox_view.to_string());
    // Logs and panics show requests by Debug: the value is redacted there.
    let debug = format!("{request:?}");
    assert_no_keys("Debug of the start request", &debug);
    assert!(debug.contains("<redacted>"));
    // The values travel only in the rules.
    assert!(serde_json::to_string(&rules).unwrap().contains(&fake_gh()));
}

#[test]
fn the_image_files_hold_no_key() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/workspace");
    let mut stack: Vec<PathBuf> = vec![root.clone()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read images/workspace") {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "node_modules") {
                    continue;
                }
                stack.push(path);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                assert_no_keys(&path.display().to_string(), &text);
                seen += 1;
            }
        }
    }
    assert!(
        seen >= 3,
        "read the Dockerfile and its scripts ({seen} files)"
    );
}

#[test]
fn create_takes_bindings_and_its_first_start_carries_them() {
    let db = seeded();
    let ws = Recorder::default();
    let body = json!({
        "name": "two",
        "egress": [],
        "credentials": { "github": github_binding(), "anthropic": model_binding() },
    });
    assert!(matches!(
        create(&db, &ws, "ws_2", body).expect("create"),
        Created::Started(_)
    ));
    let rules = ws.inner.started_credentials().expect("rules");
    let ids: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["anthropic", "github"]);

    // A bad binding refuses the whole create: no workspace is written.
    let bad = json!({
        "name": "three",
        "credentials": { "github": { "host": "api.github.com", "paths": ["/*"], "header": "authorization", "source": "org_credential:gh" } },
    });
    let ws3 = Recorder::default();
    assert_eq!(create(&db, &ws3, "ws_3", bad).unwrap_err().status, 400);
    let rows = block_on(db.query("SELECT id FROM workspaces WHERE id = 'ws_3'", &[])).unwrap();
    assert!(rows.is_empty());
    assert_eq!(ws3.inner.starts(), 0);
}

#[test]
fn a_start_with_an_org_credential_and_no_master_key_fails_before_anything_is_minted() {
    let db = seeded();
    let ws = stopped_workspace(&db);
    put(&db, &owner(), "ws_1", "github", github_binding()).unwrap();
    let starts = ws.inner.starts();
    let error = start(&db, &ws, None).unwrap_err();
    assert_eq!(error.status, 503);
    assert_eq!(error.code, "not_configured");
    assert_eq!(ws.inner.starts(), starts, "the sandbox was not started");
    // A Secrets Store binding alone needs no master key.
    block_on(hub::credentials::delete(
        &db,
        &owner(),
        "ws_1",
        "github",
        "r",
    ))
    .unwrap();
    put(&db, &owner(), "ws_1", "anthropic", model_binding()).unwrap();
    assert!(matches!(
        start(&db, &ws, None).expect("start"),
        Created::Started(_)
    ));
}

#[test]
fn a_binding_whose_org_credential_is_gone_fails_the_start() {
    let db = seeded();
    let ws = stopped_workspace(&db);
    put(&db, &owner(), "ws_1", "github", github_binding()).unwrap();
    block_on(db.execute(
        "DELETE FROM org_secrets WHERE org_id = 'org_acme' AND name = 'gh'",
        &[],
    ))
    .unwrap();
    let k = keys();
    let error = start(&db, &ws, Some(&k)).unwrap_err();
    assert_eq!(error.status, 409);
    assert!(error.message.contains("github"), "{}", error.message);
}

#[test]
fn a_wake_sends_the_rules_again_since_the_do_never_keeps_them() {
    let db = seeded();
    let ws = stopped_workspace(&db);
    put(&db, &owner(), "ws_1", "github", github_binding()).unwrap();
    let machines = Machines::default();
    let k = keys();
    let options = RunnerOptions {
        keys: Some(&k),
        ..RunnerOptions::default()
    };
    block_on(start_runner_with(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        options,
        NOW,
        "r",
    ))
    .expect("runner start");
    assert_eq!(
        ws.starts
            .borrow()
            .last()
            .unwrap()
            .credentials
            .as_ref()
            .map(Vec::len),
        Some(1)
    );
    ws.inner.sleep();
    block_on(wake_runner_with(
        &db,
        &machines,
        &ws,
        &owner(),
        "ws_1",
        Some(&k),
        NOW,
        "r",
    ))
    .expect("wake");
    let wake = ws.wakes.borrow().last().cloned().expect("a wake");
    let rules = wake.credentials.clone().expect("rules on the wake");
    assert_eq!(rules[0].value, Some(fake_gh()));
    let env: String = wake
        .env
        .clone()
        .unwrap()
        .0
        .iter()
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect();
    assert_no_keys("wake env", &env);
}

#[test]
fn the_wire_shape_matches_types_ts() {
    let rule = CredentialRule {
        id: "anthropic".into(),
        host: "api.anthropic.com".into(),
        paths: vec!["/v1/*".into()],
        header: "x-api-key".into(),
        format: "{}".into(),
        value: None,
        secret: Some("ANTHROPIC_API_KEY".into()),
        expires_ms: None,
    };
    assert_eq!(
        serde_json::to_value(&rule).unwrap(),
        json!({"id": "anthropic", "host": "api.anthropic.com", "paths": ["/v1/*"], "header": "x-api-key", "format": "{}", "secret": "ANTHROPIC_API_KEY"})
    );
    let wake = WakeRequest {
        credentials: Some(vec![rule]),
        ..WakeRequest::default()
    };
    assert_eq!(
        serde_json::to_value(&wake).unwrap()["credentials"][0]["id"],
        "anthropic"
    );
    assert_eq!(
        serde_json::to_value(WakeRequest::default()).unwrap(),
        json!({})
    );
}
