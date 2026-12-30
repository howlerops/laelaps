//! M6-001b: GitHub App access for cloud workspaces. Over the real D1 schema (an in-memory SQLite
//! with every migration), a Machine DO core in memory, the fake Workspace DO and a fake GitHub:
//! the app JWT's header, claims and signature; PKCS#1 and PKCS#8 keys; the installation found per
//! repo owner; one installation token per owner naming only the workspace's repos of that owner
//! with the agreed permissions; bindings for only those repos; a refresh grant that holds only for
//! the workspace's current sandbox credential; `503 not_configured` before anything starts when
//! the app is not configured; and no token in the start answer, the audit log or D1.
//!
//! The RSA key is made in the test (a throwaway, never a real key) and the tokens are obviously
//! fake values.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::{Pin, pin};
use std::sync::OnceLock;
use std::task::{Context, Poll, Waker};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hub::auth::Principal;
use hub::auth::github::Grant;
use hub::credentials::Sources;
use hub::db::queries::{self as q, NewOrg, NewUser};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::github::accounts::{self, AccountsHttp, Call, Linked, RepoAccess};
use hub::github::app::{
    AppKey, AppTokens, GithubApp, GithubHttp, GithubRequest, GithubResponse, RefreshGrant, Rs256,
    TOKEN_PERMISSIONS, Unconfigured, jwt_signing_input, parse_utc, pem_to_pkcs8, pkcs1_to_pkcs8,
};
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
use hub::workspaces::{Created, Limits};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};
use sha2::Sha256;

const NOW: u64 = 1_800_000_000_000;
const APP_ID: &str = "424242";

// ---- a throwaway RSA key ----------------------------------------------------------------------

/// A deterministic test-only RNG (splitmix64), for the key below. Never for anything real.
struct TestRng(u64);

impl rand_core::RngCore for TestRng {
    fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for chunk in dest.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for TestRng {}

/// The test's throwaway 2048-bit key, made once.
fn test_key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| {
        RsaPrivateKey::new(&mut TestRng(0x7e57_0001), 2048).expect("make a test-only RSA key")
    })
}

fn pem(label: &str, der: &[u8]) -> String {
    let body = STANDARD.encode(der);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// The key as GitHub's download has it: PKCS#1.
fn pkcs1_pem() -> String {
    pem(
        "RSA PRIVATE KEY",
        test_key().to_pkcs1_der().expect("pkcs1").as_bytes(),
    )
}

fn pkcs8_pem() -> String {
    pem(
        "PRIVATE KEY",
        test_key().to_pkcs8_der().expect("pkcs8").as_bytes(),
    )
}

/// RS256 with the `rsa` crate, from the PKCS#8 DER the hub hands WebCrypto.
struct RsaSigner;

impl Rs256 for RsaSigner {
    async fn sign(&self, pkcs8_der: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
        let key = RsaPrivateKey::from_pkcs8_der(pkcs8_der).map_err(|e| e.to_string())?;
        let signing = rsa::pkcs1v15::SigningKey::<Sha256>::new(key);
        Ok(signing.sign(message).to_vec())
    }
}

// ---- a fake GitHub ----------------------------------------------------------------------------

/// GitHub's API as the token flow uses it: installations by owner, tokens numbered per call.
#[derive(Default)]
struct FakeGithub {
    /// owner (lowercase) -> installation id; an owner not here has no installation (404).
    installations: HashMap<String, u64>,
    /// Answer 422 to token requests (the app cannot reach a repo).
    refuse_tokens: bool,
    /// Answer 422 to a token request that asks for `workflows` (the app was not given it).
    no_workflows: bool,
    /// The app was not given read on checks, actions and statuses (M1A-017g): 422 when asked.
    no_ci_read: bool,
    /// The installation answer leaves out its permissions, so the token flow has to ask.
    hide_permissions: bool,
    log: RefCell<Vec<GithubRequest>>,
    minted: Cell<u32>,
}

impl FakeGithub {
    fn with(owners: &[(&str, u64)]) -> Self {
        Self {
            installations: owners
                .iter()
                .map(|(o, id)| (o.to_ascii_lowercase(), *id))
                .collect(),
            ..Self::default()
        }
    }
}

/// The fake token GitHub gives for installation `id`, call `n`.
fn fake_token(id: u64, n: u32) -> String {
    format!("ghs_{}{id}x{n}", "TESTONLYFAKE")
}

const EXPIRES_AT: &str = "2027-01-15T08:30:00Z";

impl GithubHttp for FakeGithub {
    fn send(&self, request: GithubRequest) -> impl Future<Output = Result<GithubResponse, String>> {
        self.log.borrow_mut().push(request.clone());
        let answer = |status: u16, body: Value| Ok(GithubResponse { status, body });
        let segments: Vec<&str> = request.path.split('/').skip(1).collect();
        let out = match (request.method, segments.as_slice()) {
            ("GET", ["repos", owner, _repo, "installation"]) => {
                match self.installations.get(&owner.to_ascii_lowercase()) {
                    Some(id) => {
                        let mut installed = json!({
                            "contents": "write", "pull_requests": "write",
                            "issues": "read", "metadata": "read",
                        });
                        if !self.no_workflows {
                            installed["workflows"] = json!("write");
                        }
                        if !self.no_ci_read {
                            for name in ["checks", "actions", "statuses"] {
                                installed[name] = json!("read");
                            }
                        }
                        let mut body = json!({ "id": id, "account": { "login": owner } });
                        if !self.hide_permissions {
                            body["permissions"] = installed;
                        }
                        answer(200, body)
                    }
                    None => answer(404, json!({ "message": "Not Found" })),
                }
            }
            ("POST", ["app", "installations", id, "access_tokens"]) => {
                let asks_workflows = request
                    .body
                    .as_ref()
                    .is_some_and(|b| b["permissions"].get("workflows").is_some());
                let asks_ci_read = request.body.as_ref().is_some_and(|b| {
                    ["checks", "actions", "statuses"]
                        .iter()
                        .any(|name| b["permissions"].get(*name).is_some())
                });
                if (self.no_workflows && asks_workflows) || (self.no_ci_read && asks_ci_read) {
                    answer(
                        422,
                        json!({ "message": "The permissions requested are not granted to this installation." }),
                    )
                } else if self.refuse_tokens {
                    answer(
                        422,
                        json!({ "message": "There is at least one repository that does not exist or is not accessible to the parent installation." }),
                    )
                } else {
                    let n = self.minted.get() + 1;
                    self.minted.set(n);
                    let id: u64 = id.parse().unwrap();
                    answer(
                        201,
                        json!({
                            "token": fake_token(id, n),
                            "expires_at": EXPIRES_AT,
                            "permissions": request.body.as_ref().unwrap()["permissions"],
                        }),
                    )
                }
            }
            ("POST", ["orgs", _, "repos"]) => {
                let taken = request.body.as_ref().is_some_and(|b| b["name"] == "taken");
                let why = json!({ "message": "Repository creation failed.",
                    "errors": [{ "message": "name already exists on this account" }] });
                answer(if taken { 422 } else { 201 }, why)
            }
            _ => answer(404, json!({ "message": "Not Found" })),
        };
        ready(out)
    }
}

fn app(github: FakeGithub) -> GithubApp<RsaSigner, FakeGithub> {
    let key = AppKey::parse(Some(APP_ID), Some(&pkcs1_pem())).expect("the test key parses");
    GithubApp::new(key, RsaSigner, github)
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

/// The org, its owner and a default image.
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
        q::insert_user(
            &db,
            NewUser {
                id: "u_ann",
                github_login: None,
                display_name: "Ann",
            },
        )
        .await
        .unwrap();
        q::set_member_role(&db, "org_acme", "u_ann", Role::Owner)
            .await
            .unwrap();
        db.execute(
            "INSERT INTO devices (id, org_id, user_id, name) VALUES ('dev_u_ann', 'org_acme', 'u_ann', 'laptop')",
            &[],
        )
        .await
        .unwrap();
        db.execute(
            "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
             VALUES ('org_acme', 'v1', 'sha256:aaaa', 'sbom/x.json', 1)",
            &[],
        )
        .await
        .unwrap();
    });
    db
}

/// The creator's own GitHub access reaches every repo.
struct PushAll;

impl RepoAccess for PushAll {
    fn can_push<'a>(
        &'a self,
        _user_id: &'a str,
        _repo: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(ready(Ok(true)))
    }

    fn is_admin<'a>(
        &'a self,
        _user_id: &'a str,
        repo: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        // An admin of every repo but acme/notmine on GitHub.
        Box::pin(ready(Ok(repo != "acme/notmine")))
    }
}

/// The owner's GitHub access no longer reaches acme/lib (they were removed from it).
struct LostLib;

impl RepoAccess for LostLib {
    fn can_push<'a>(
        &'a self,
        _user_id: &'a str,
        repo: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(ready(Ok(!repo.eq_ignore_ascii_case("acme/lib"))))
    }
}

/// GitHub can't be reached for the check.
struct Unreachable;

impl RepoAccess for Unreachable {
    fn can_push<'a>(
        &'a self,
        _user_id: &'a str,
        _repo: &'a str,
        _now_ms: i64,
    ) -> Pin<Box<dyn Future<Output = Result<bool, ApiError>> + 'a>> {
        Box::pin(ready(Err(ApiError::new(502, "upstream", "GitHub is down"))))
    }
}

fn create_with(
    db: &Fake,
    ws: &Recorder,
    github: Option<&dyn AppTokens>,
    body: Value,
) -> Result<Created, ApiError> {
    // The creator can push to every repo here (the real check is tested below, M6-001c).
    create_checked(db, ws, github, Some(&PushAll), body)
}

fn create_checked(
    db: &Fake,
    ws: &Recorder,
    github: Option<&dyn AppTokens>,
    access: Option<&dyn RepoAccess>,
    body: Value,
) -> Result<Created, ApiError> {
    let k = keys();
    block_on(hub::workspaces::create(
        db,
        &Machines::default(),
        ws,
        &owner(),
        &body,
        Limits::from_vars(None, None),
        Sources {
            keys: Some(&k),
            github,
            access,
        },
        "ws_1",
        NOW,
        "r",
    ))
}

/// Three repos of two owners, with GitHub App access.
fn three_repos() -> Value {
    json!({
        "name": "fix login",
        "repos": [{ "repo": "acme/app" }, { "repo": "Acme/lib" }, { "repo": "other/tool" }],
        "github": "github_app",
    })
}

fn last_start(ws: &Recorder) -> StartRequest {
    ws.starts.borrow().last().cloned().expect("a start")
}

/// Every text value in every table of the database, one per line.
fn all_of_d1(db: &Fake) -> String {
    let tables =
        block_on(db.query("SELECT name FROM sqlite_master WHERE type = 'table'", &[])).unwrap();
    let mut out = String::new();
    for table in tables {
        let name = table["name"].as_str().unwrap().to_owned();
        for row in block_on(db.query(&format!("SELECT * FROM \"{name}\""), &[])).unwrap() {
            out.push_str(&serde_json::to_string(&row).unwrap());
            out.push('\n');
        }
    }
    out
}

/// The outbound handler's prefix match (workers/workspace/src/outbound.ts `pathMatches`).
fn covers(prefix: &str, path: &str) -> bool {
    match prefix.strip_suffix("/*") {
        Some(base) => path == base || path.starts_with(&format!("{base}/")),
        None => path == prefix,
    }
}

// ---- the key and the JWT ----------------------------------------------------------------------

#[test]
fn the_app_jwt_has_the_right_header_claims_and_signature() {
    let app = app(FakeGithub::default());
    let jwt = block_on(app.jwt(NOW)).expect("jwt");
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let decode = |part: &str| -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).expect("base64url")).unwrap()
    };
    assert_eq!(decode(parts[0]), json!({ "alg": "RS256", "typ": "JWT" }));
    let now = NOW / 1000;
    assert_eq!(
        decode(parts[1]),
        json!({ "iat": now - 60, "exp": now + 540, "iss": 424242 })
    );
    assert_eq!(
        format!("{}.{}", parts[0], parts[1]),
        jwt_signing_input(424242, NOW)
    );
    // The signature is RS256 by the app's key over the first two parts.
    let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let verifying =
        rsa::pkcs1v15::VerifyingKey::<Sha256>::new(RsaPublicKey::from(test_key().clone()));
    let signature = rsa::pkcs1v15::Signature::try_from(signature.as_slice()).unwrap();
    verifying
        .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
        .expect("the JWT verifies with the app's public key");
    // The key never shows in Debug.
    let shown = format!("{app:?} {:?}", app.key);
    assert!(shown.contains("424242") && shown.contains("<redacted>"));
    assert!(!shown.contains(&pkcs1_pem()[40..80]));
}

#[test]
fn pkcs1_and_pkcs8_keys_are_both_read() {
    let pkcs8 = test_key().to_pkcs8_der().unwrap();
    let want = pkcs8.as_bytes().to_vec();
    // GitHub's PKCS#1 download, wrapped into PKCS#8 in code.
    assert_eq!(pem_to_pkcs8(&pkcs1_pem()).unwrap(), want);
    assert_eq!(
        pkcs1_to_pkcs8(test_key().to_pkcs1_der().unwrap().as_bytes()),
        want
    );
    // A PKCS#8 key as is; one pasted with literal \n; one with text around it.
    assert_eq!(pem_to_pkcs8(&pkcs8_pem()).unwrap(), want);
    assert_eq!(
        pem_to_pkcs8(&pkcs1_pem().replace('\n', "\\n")).unwrap(),
        want
    );
    assert_eq!(
        pem_to_pkcs8(&format!("key for the app\n{}\n", pkcs1_pem())).unwrap(),
        want
    );
    // The wrapped key is one RSA key: the rsa crate reads it.
    RsaPrivateKey::from_pkcs8_der(&pem_to_pkcs8(&pkcs1_pem()).unwrap()).unwrap();
    // Not keys.
    for bad in [
        "",
        "ghp_notakey",
        "-----BEGIN RSA PRIVATE KEY-----\nnot base64!\n-----END RSA PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
    ] {
        assert!(pem_to_pkcs8(bad).is_err(), "{bad:?} is refused");
    }
}

#[test]
fn a_missing_or_bad_configuration_is_503_not_configured() {
    let pem = pkcs1_pem();
    let cases = [
        (None, Some(pem.as_str()), "GITHUB_APP_ID"),
        (Some(""), Some(pem.as_str()), "GITHUB_APP_ID"),
        (Some("my-app"), Some(pem.as_str()), "GITHUB_APP_ID"),
        (Some(APP_ID), None, "GITHUB_APP_PRIVATE_KEY"),
        (Some(APP_ID), Some("  "), "GITHUB_APP_PRIVATE_KEY"),
        (Some(APP_ID), Some("not a pem"), "GITHUB_APP_PRIVATE_KEY"),
    ];
    for (app_id, key, names) in cases {
        let error = AppKey::parse(app_id, key).expect_err("refused");
        assert_eq!((error.status, error.code), (503, "not_configured"));
        assert!(error.message.contains(names), "{}", error.message);
        assert!(error.message.contains("docs/ops/github-app.md"));
    }
}

#[test]
fn a_new_repo_is_private_and_its_token_can_do_nothing_else() {
    let app = app(FakeGithub::with(&[("acme", 11)]));
    let make = |name: &str| block_on(app.make_repo(11, ("acme", name, "Bars"), NOW));
    assert_eq!(make("bars"), Ok(true));
    assert_eq!(make("taken"), Ok(false));
    let log = app.http.log.borrow();
    assert_eq!(log[0].path, "/app/installations/11/access_tokens");
    assert_eq!(
        log[0].body,
        Some(json!({ "permissions": { "repository_creation": "write" } }))
    );
    assert_eq!(
        (log[1].method, log[1].path.as_str()),
        ("POST", "/orgs/acme/repos")
    );
    assert_eq!(log[1].bearer, fake_token(11, 1));
    assert_eq!(
        log[1].body,
        Some(json!({ "name": "bars", "description": "Bars", "private": true, "auto_init": true }))
    );
    drop(log);
    let refused = FakeGithub {
        refuse_tokens: true,
        ..FakeGithub::with(&[("acme", 11)])
    };
    let app = self::app(refused);
    let error = block_on(app.make_repo(11, ("acme", "bars", "Bars"), NOW)).unwrap_err();
    assert_eq!(error.status, 502);
}

#[test]
fn github_times_are_read() {
    assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_utc("2027-01-15T08:30:00Z"), Some(1_800_001_800_000));
    assert_eq!(parse_utc("2024-02-29T23:59:59Z"), Some(1_709_251_199_000));
    assert_eq!(parse_utc("2024-02-29 23:59:59"), None);
    assert_eq!(parse_utc("soon"), None);
}

// ---- tokens at start --------------------------------------------------------------------------

#[test]
fn a_start_mints_one_token_per_owner_for_only_its_repos() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    let created = create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    assert_eq!(created.status(), 201, "{}", created.to_json());

    // Per owner: its installation, then a token for its repos only, with the agreed permissions.
    let log = app.http.log.borrow().clone();
    let calls: Vec<(String, String)> = log
        .iter()
        .map(|r| (r.method.to_owned(), r.path.clone()))
        .collect();
    assert_eq!(
        calls,
        [
            ("GET".into(), "/repos/acme/app/installation".into()),
            ("POST".into(), "/app/installations/11/access_tokens".into()),
            ("GET".into(), "/repos/other/tool/installation".into()),
            ("POST".into(), "/app/installations/22/access_tokens".into()),
        ]
    );
    let mut permissions: serde_json::Map<String, Value> = TOKEN_PERMISSIONS
        .iter()
        .map(|(k, v)| ((*k).to_owned(), json!(v)))
        .collect();
    assert_eq!(
        permissions,
        json!({"contents": "write", "pull_requests": "write", "issues": "read", "metadata": "read"})
            .as_object()
            .unwrap()
            .clone()
    );
    // M1A-017e: every repo may have its CI files changed unless turned off, so its token asks
    // for `workflows` too.
    permissions.insert("workflows".into(), json!("write"));
    // M1A-017g: and read on the CI results, so an agent can see its own pull request's checks.
    for name in hub::github::app::CI_READ_PERMISSIONS {
        permissions.insert(name.into(), json!("read"));
    }
    assert_eq!(
        log[1].body,
        Some(json!({ "repositories": ["app", "lib"], "permissions": permissions }))
    );
    assert_eq!(
        log[3].body,
        Some(json!({ "repositories": ["tool"], "permissions": permissions }))
    );
    // Every call is made with an app JWT, which Debug never shows.
    for request in &log {
        assert_eq!(request.bearer.split('.').count(), 3);
        assert!(!format!("{request:?}").contains(&request.bearer));
    }

    // Each binding gets its owner's token, with its expiry, for its repo's paths only.
    let start = last_start(&ws);
    let rules = start.credentials.clone().expect("rules");
    assert_eq!(rules.len(), 6);
    let acme = fake_token(11, 1);
    let other = fake_token(22, 2);
    let expires = parse_utc(EXPIRES_AT).unwrap();
    for rule in &rules {
        let repo_of = |p: &str| {
            let p = p.strip_prefix("/repos").unwrap_or(p);
            let mut s = p.split('/').skip(1);
            let o = s.next().unwrap().to_ascii_lowercase();
            let r = s.next().unwrap().trim_end_matches(".git").to_owned();
            format!("{o}/{r}")
        };
        let repos: Vec<String> = rule.paths.iter().map(|p| repo_of(p)).collect();
        assert!(repos.iter().all(|r| *r == repos[0]), "{rule:?}");
        let want = if repos[0].starts_with("acme/") {
            &acme
        } else {
            &other
        };
        assert_eq!(rule.value.as_ref(), Some(want), "{}", rule.id);
        assert_eq!(rule.secret, None);
        assert_eq!(rule.expires_ms, Some(expires));
        assert!(!format!("{rule:?}").contains(want));
    }
    // Covered: the chosen repos' git and API paths. Not covered: anything else of either owner.
    let covered = |host: &str, path: &str| {
        rules
            .iter()
            .any(|r| r.host == host && r.paths.iter().any(|p| covers(p, path)))
    };
    for path in [
        "/acme/app.git/info/refs",
        "/Acme/lib.git/git-receive-pack",
        "/other/tool.git/git-upload-pack",
    ] {
        assert!(covered("github.com", path), "{path}");
    }
    for path in ["/repos/acme/app/pulls", "/repos/other/tool/issues/3"] {
        assert!(covered("api.github.com", path), "{path}");
    }
    for (host, path) in [
        ("github.com", "/acme/secret.git/info/refs"),
        ("github.com", "/other/app.git/info/refs"),
        ("api.github.com", "/repos/acme/secret/pulls"),
        ("api.github.com", "/orgs/acme/repos"),
        ("api.github.com", "/user"),
    ] {
        assert!(!covered(host, path), "{host}{path}");
    }

    // A refresh grant for the outbound handler, tied to the runner credential's expiry.
    let grant = start.credential_refresh.clone().expect("a refresh grant");
    assert_eq!(grant.org_id, "org_acme");
    assert_eq!(grant.workspace_id, "ws_1");
    let answer = created.to_json();
    assert_eq!(
        Some(grant.expires_ms),
        answer["runner"]["credential_expires_ms"].as_u64()
    );
    assert!(!format!("{grant:?}").contains(&grant.grant));
    let wire = serde_json::to_value(&start).unwrap();
    assert_eq!(wire["credentialRefresh"]["workspaceId"], "ws_1");
    assert_eq!(wire["credentials"][0]["expiresMs"], json!(expires));

    // No token (or grant) in the start answer, the audit log, D1 or the start's Debug.
    let answer = answer.to_string();
    let d1 = all_of_d1(&db);
    let shown = format!("{start:?}");
    for secret in [&acme, &other, &grant.grant] {
        assert!(!answer.contains(secret.as_str()), "start answer");
        assert!(!d1.contains(secret.as_str()), "D1 (audit log included)");
        assert!(!shown.contains(secret.as_str()), "Debug");
    }
    assert!(!d1.contains("ghs_"));
    // The bindings say where the token comes from, never a value.
    let listed = block_on(hub::credentials::list(&db, &owner(), "ws_1")).unwrap();
    let sources: Vec<&str> = listed["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["source"].as_str().unwrap())
        .collect();
    assert_eq!(sources, ["github_app"; 6]);
}

#[test]
fn a_wake_mints_fresh_tokens_and_a_new_grant() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let first = last_start(&ws).credential_refresh.unwrap();
    ws.inner.sleep();
    let k = keys();
    block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Sources {
            keys: Some(&k),
            github: Some(&app),
            access: None,
        },
        NOW + 60_000,
        "r",
    ))
    .expect("wake");
    let wake = ws.wakes.borrow().last().cloned().expect("a wake");
    let rules = wake.credentials.expect("rules");
    assert!(
        rules
            .iter()
            .all(|r| r.value == Some(fake_token(11, 3)) || r.value == Some(fake_token(22, 4)))
    );
    let second = wake.credential_refresh.expect("a grant");
    assert_ne!(first.grant, second.grant);
}

#[test]
fn no_app_is_503_before_anything_starts() {
    let unconfigured = Unconfigured(AppKey::parse(None, Some(&pkcs1_pem())).unwrap_err());
    for github in [None, Some(&unconfigured as &dyn AppTokens)] {
        let db = seeded();
        let ws = Recorder::default();
        let error = create_with(&db, &ws, github, three_repos()).expect_err("refused");
        assert_eq!((error.status, error.code), (503, "not_configured"));
        assert!(error.message.contains("GITHUB_APP_ID"), "{}", error.message);
        assert!(ws.starts.borrow().is_empty(), "nothing started");
        let machines = block_on(db.query("SELECT id FROM machines", &[])).unwrap();
        assert!(machines.is_empty(), "no machine credential minted");
        let started = block_on(db.query(
            "SELECT 1 FROM audit_log WHERE action = 'workspace.runner_start'",
            &[],
        ))
        .unwrap();
        assert!(started.is_empty(), "no runner start recorded");
    }
}

#[test]
fn an_owner_without_the_app_installed_is_a_clear_conflict() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11)]));
    let error = create_with(&db, &ws, Some(&app), three_repos()).expect_err("refused");
    assert_eq!((error.status, error.code), (409, "conflict"));
    assert!(error.message.contains("not installed on other/tool"));
    assert!(ws.starts.borrow().is_empty());

    let mut refusing = FakeGithub::with(&[("acme", 11), ("other", 22)]);
    refusing.refuse_tokens = true;
    let app = app_with(refusing);
    let db = seeded();
    let ws = Recorder::default();
    let error = create_with(&db, &ws, Some(&app), three_repos()).expect_err("refused");
    assert_eq!((error.status, error.code), (409, "conflict"));
    assert!(error.message.contains("app, lib"), "{}", error.message);
    assert!(ws.starts.borrow().is_empty());
}

fn app_with(github: FakeGithub) -> GithubApp<RsaSigner, FakeGithub> {
    app(github)
}

// ---- the CI-file switch (M1A-017e) ------------------------------------------------------------

fn token_bodies(app: &GithubApp<RsaSigner, FakeGithub>) -> Vec<Value> {
    app.http
        .log
        .borrow()
        .iter()
        .filter(|r| r.path.ends_with("/access_tokens"))
        .map(|r| r.body.clone().unwrap())
        .collect()
}

fn rule_value(start: &StartRequest, path: &str) -> Option<String> {
    start
        .credentials
        .as_ref()
        .unwrap()
        .iter()
        .find(|r| r.host == "github.com" && r.paths.iter().any(|p| covers(p, path)))
        .and_then(|r| r.value.clone())
}

#[test]
fn a_repo_turned_off_gets_its_own_token_without_the_ci_file_permission() {
    let db = seeded();
    let off = block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &owner(),
        "Acme",
        "LIB",
        &json!({ "ci_files": false }),
        NOW as i64,
        "r",
    ))
    .expect("an owner turns it off");
    assert_eq!(off, json!({ "repo": "acme/lib", "ci_files": false }));
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");

    // acme/app and other/tool keep the switch on; acme/lib is minted apart, without it.
    let bodies = token_bodies(&app);
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    let with = |repos: Value| {
        bodies
            .iter()
            .find(|b| b["repositories"] == repos)
            .unwrap_or_else(|| panic!("no token for {repos}"))
            .clone()
    };
    assert_eq!(with(json!(["app"]))["permissions"]["workflows"], "write");
    assert_eq!(with(json!(["tool"]))["permissions"]["workflows"], "write");
    assert!(
        with(json!(["lib"]))["permissions"]
            .get("workflows")
            .is_none()
    );

    let start = last_start(&ws);
    let app_token = rule_value(&start, "/acme/app.git/git-receive-pack").unwrap();
    let lib_token = rule_value(&start, "/Acme/lib.git/git-receive-pack").unwrap();
    assert_ne!(
        app_token, lib_token,
        "repos turned off never share a token with the rest"
    );

    // The settings list it, and an admin's change is audited.
    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    assert_eq!(listed["ci_files_default"], true);
    assert_eq!(listed["ci_files_off"], json!(["acme/lib"]));
    assert_eq!(listed["can_change"], true);
    let audited = block_on(db.query(
        "SELECT target_id FROM audit_log WHERE action = 'repo.ci_files'",
        &[],
    ))
    .unwrap();
    assert_eq!(audited.len(), 1);
}

#[test]
fn only_owners_and_admins_change_the_ci_file_switch() {
    let db = seeded();
    for role in [Role::Viewer, Role::Member] {
        let caller = principal("u_bob", role);
        let error = block_on(hub::github::ci_files::put(
            &db,
            &PushAll,
            &caller,
            "acme",
            "app",
            &json!({ "ci_files": false }),
            NOW as i64,
            "r",
        ))
        .expect_err("refused");
        assert_eq!(error.status, 403);
        let listed = block_on(hub::github::ci_files::list(&db, &caller)).unwrap();
        assert_eq!(listed["can_change"], false);
    }
    let admin = principal("u_ann", Role::Admin);
    block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &admin,
        "acme",
        "app",
        &json!({ "ci_files": false }),
        NOW as i64,
        "r",
    ))
    .expect("an admin may");
    for body in [json!({}), json!({ "ci_files": "no" })] {
        let error = block_on(hub::github::ci_files::put(
            &db, &PushAll, &admin, "acme", "app", &body, NOW as i64, "r",
        ))
        .expect_err("refused");
        assert_eq!(error.status, 400, "{body}");
    }
    let error = block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &admin,
        "acme",
        "..",
        &json!({ "ci_files": true }),
        NOW as i64,
        "r",
    ))
    .expect_err("refused");
    assert_eq!(error.status, 400);
    // A Laelaps admin who is not an admin of the repository on GitHub can't.
    let error = block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &admin,
        "acme",
        "notmine",
        &json!({ "ci_files": false }),
        NOW as i64,
        "r",
    ))
    .expect_err("refused");
    assert_eq!(error.status, 403);
    assert!(
        error.message.contains("admin of acme/notmine on GitHub"),
        "{}",
        error.message
    );
}

#[test]
fn an_app_without_the_ci_file_permission_still_starts_and_the_settings_say_so() {
    let db = seeded();
    let ws = Recorder::default();
    let mut github = FakeGithub::with(&[("acme", 11), ("other", 22)]);
    github.no_workflows = true;
    let app = app(github);
    let created = create_with(&db, &ws, Some(&app), three_repos()).expect("still starts");
    assert_eq!(created.status(), 201);

    // Each owner's installation shows it lacks it, so it is asked without it, once.
    let bodies = token_bodies(&app);
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(bodies[0]["permissions"].get("workflows").is_none());
    assert!(bodies[1]["permissions"].get("workflows").is_none());
    assert_eq!(bodies[0]["permissions"]["checks"], "read");
    let start = last_start(&ws);
    assert!(rule_value(&start, "/acme/app.git/info/refs").is_some());
    assert!(rule_value(&start, "/other/tool.git/info/refs").is_some());

    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    let missing: Vec<&str> = listed["app_missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["owner"].as_str().unwrap())
        .collect();
    assert_eq!(missing, ["acme", "other"]);
    assert_eq!(listed["app_missing"][0]["permission"], "workflows");

    // Once the app has it, the next tokens (a wake here) clear the note.
    let granted = app_with(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    ws.inner.sleep();
    let k = keys();
    block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Sources {
            keys: Some(&k),
            github: Some(&granted),
            access: None,
        },
        NOW + 60_000,
        "r",
    ))
    .expect("wake");
    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    assert_eq!(listed["app_missing"], json!([]));
}

// ---- validation -------------------------------------------------------------------------------

#[test]
fn github_app_bindings_are_for_one_owners_github_repos() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let put = |body: Value| {
        block_on(hub::credentials::put(
            &db,
            &owner(),
            "ws_1",
            "extra",
            &body,
            NOW as i64,
            "r",
        ))
    };
    let bad = [
        json!({"host": "api.anthropic.com", "paths": ["/v1/*"], "header": "x-api-key", "source": "github_app"}),
        json!({"host": "api.github.com", "paths": ["/repos/acme/app/*", "/repos/other/tool/*"], "header": "authorization", "source": "github_app"}),
        json!({"host": "api.github.com", "paths": ["/repos/acme/app/*"], "header": "authorization", "source": "github_app:x"}),
    ];
    for body in bad {
        let error = put(body.clone()).expect_err(&body.to_string());
        assert_eq!(error.status, 400, "{body}");
    }
    let (status, _) = put(json!({
        "host": "api.github.com",
        "paths": ["/repos/acme/app/*", "/repos/ACME/lib/*"],
        "header": "authorization",
        "source": "github_app",
    }))
    .expect("one owner's repos");
    assert_eq!(status, 201);
    // `github` names the GitHub App only with repos.
    let error = create_with(
        &seeded(),
        &Recorder::default(),
        Some(&app),
        json!({ "name": "x", "github": "github_app" }),
    )
    .expect_err("no repos");
    assert_eq!(error.status, 400);
}

// ---- refresh ----------------------------------------------------------------------------------

fn refresh(
    db: &Fake,
    app: &dyn AppTokens,
    grant: &RefreshGrant,
    now_ms: u64,
) -> Result<Value, ApiError> {
    block_on(hub::credentials::refresh(
        db,
        Some(app),
        Some(&PushAll),
        &grant.workspace_id,
        grant,
        now_ms,
    ))
}

#[test]
fn a_refresh_grant_gives_fresh_tokens_only_while_it_holds() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let start = last_start(&ws);
    let grant = start.credential_refresh.clone().unwrap();

    // Fresh tokens for exactly the github_app bindings, with their expiry.
    let later = NOW + 55 * 60_000;
    let fresh = refresh(&db, &app, &grant, later).expect("refresh");
    let rules = fresh["credentials"].as_array().unwrap();
    assert_eq!(rules.len(), 6);
    let ids: Vec<&str> = rules.iter().map(|r| r["id"].as_str().unwrap()).collect();
    let started: Vec<String> = start
        .credentials
        .unwrap()
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(ids, started);
    for rule in rules {
        let value = rule["value"].as_str().unwrap();
        assert!(
            value == fake_token(11, 3) || value == fake_token(22, 4),
            "{value}"
        );
        assert!(rule["expiresMs"].as_u64().is_some());
    }
    let log = app.http.log.borrow();
    assert_eq!(
        log[5].body.as_ref().unwrap()["repositories"],
        json!(["app", "lib"])
    );
    drop(log);
    // Nothing about it lands in D1.
    assert!(!all_of_d1(&db).contains("ghs_"));

    // A changed grant, another workspace, another org or a late ask is refused.
    let forbidden = |g: &RefreshGrant, at: u64| {
        let error = refresh(&db, &app, g, at).expect_err("refused");
        assert_eq!((error.status, error.code), (403, "forbidden"));
    };
    let mut tampered = grant.clone();
    tampered.grant = URL_SAFE_NO_PAD.encode([0u8; 32]);
    forbidden(&tampered, later);
    let mut longer = grant.clone();
    longer.expires_ms += 1;
    forbidden(&longer, later);
    let mut elsewhere = grant.clone();
    elsewhere.org_id = "org_other".into();
    forbidden(&elsewhere, later);
    forbidden(&grant, grant.expires_ms);
    let error = block_on(hub::credentials::refresh(
        &db,
        Some(&app),
        None,
        "ws_2",
        &grant,
        later,
    ))
    .expect_err("another workspace");
    assert_eq!(error.status, 403);
    // A grant keyed by another app key does not hold.
    let other_key = Unconfigured(ApiError::internal("x"));
    let error = refresh(&db, &other_key, &grant, later).expect_err("no app");
    assert_eq!(error.status, 503);

    // A stop revokes the sandbox credential: the grant stops holding.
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
    forbidden(&grant, later);
    // A new start makes a new grant; the old one stays refused.
    let k = keys();
    block_on(hub::workspaces::start(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Limits::from_vars(None, None),
        Sources {
            keys: Some(&k),
            github: Some(&app),
            access: None,
        },
        NOW + 60 * 60_000,
        "r",
    ))
    .expect("start again");
    forbidden(&grant, later + 10 * 60_000);
    let renewed = last_start(&ws).credential_refresh.unwrap();
    assert_ne!(renewed.grant, grant.grant);
    refresh(&db, &app, &renewed, later + 10 * 60_000).expect("the new grant holds");
}

// ---- the creator's own GitHub access (M6-001c) --------------------------------------------------

const CREATOR_TOKEN: &str = "ghu_TESTONLY_creator";

/// GitHub as the creator's connected account's user token sees it: repo (lowercase) -> push.
struct UserGithub {
    repos: HashMap<String, bool>,
    reads: RefCell<Vec<String>>,
}

impl UserGithub {
    fn with(repos: &[(&str, bool)]) -> Self {
        Self {
            repos: repos
                .iter()
                .map(|(r, p)| (r.to_ascii_lowercase(), *p))
                .collect(),
            reads: RefCell::new(Vec::new()),
        }
    }
}

impl AccountsHttp for UserGithub {
    fn send(&self, call: Call<'_>) -> impl Future<Output = Result<GithubResponse, String>> {
        let Call::Get { path, token } = call else {
            panic!("only reads here: {call:?}");
        };
        assert_eq!(token, CREATOR_TOKEN);
        self.reads.borrow_mut().push(path.to_owned());
        let repo = path
            .strip_prefix("/repos/")
            .unwrap_or("")
            .to_ascii_lowercase();
        ready(Ok(match self.repos.get(&repo) {
            Some(push) => GithubResponse {
                status: 200,
                // acme's repos are private, every other owner's public (M4-014a).
                body: json!({ "full_name": repo, "private": repo.starts_with("acme/"), "permissions": { "push": push, "pull": true } }),
            },
            None => GithubResponse {
                status: 404,
                body: json!({ "message": "Not Found" }),
            },
        }))
    }
}

/// The creator (`u_ann`) connects one GitHub account, its token sealed as a link stores it.
fn connect_creator(db: &Fake, k: &Keyring) {
    let grant = Grant {
        access: CREATOR_TOKEN.to_owned(),
        access_expires_ms: None,
        refresh: None,
        refresh_expires_ms: None,
    };
    let sealed = accounts::seal_grant(Some(k), "u_ann", 5150, &grant);
    block_on(accounts::upsert(
        db,
        "u_ann",
        Some("org_acme"),
        5150,
        "ann-gh",
        &sealed,
        NOW as i64,
    ))
    .expect("connect");
}

#[test]
fn a_repo_the_creators_own_accounts_cannot_push_to_is_refused_before_anything_is_written() {
    let k = keys();
    let user_github = UserGithub::with(&[
        ("acme/app", true),
        ("acme/lib", true),
        ("other/tool", false),
    ]);
    let gh_app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    for (connected, github) in [(true, &user_github), (false, &user_github)] {
        let db = seeded();
        if connected {
            connect_creator(&db, &k);
        }
        let ws = Recorder::default();
        let access = Linked {
            db: &db,
            keys: Some(&k),
            client: None,
            http: github,
        };
        let error = create_checked(&db, &ws, Some(&gh_app), Some(&access), three_repos())
            .expect_err("refused");
        assert_eq!((error.status, error.code), (403, "forbidden"));
        let named = if connected { "other/tool" } else { "acme/app" };
        assert!(error.message.contains(named), "{}", error.message);
        assert!(error.message.contains("connect a GitHub account"));
        assert!(ws.starts.borrow().is_empty(), "nothing started");
        let rows = block_on(db.query("SELECT id FROM workspaces", &[])).unwrap();
        assert!(rows.is_empty(), "no workspace row");
        let bindings = block_on(db.query("SELECT id FROM workspace_credentials", &[])).unwrap();
        assert!(bindings.is_empty(), "no binding");
    }
    // Pull only is not enough; a repo no account reaches neither.
    let db = seeded();
    connect_creator(&db, &k);
    let ws = Recorder::default();
    let reads = UserGithub::with(&[("acme/app", true)]);
    let access = Linked {
        db: &db,
        keys: Some(&k),
        client: None,
        http: &reads,
    };
    let body = json!({ "name": "x", "repos": [{ "repo": "acme/app" }, { "repo": "acme/lib" }], "github": "github_app" });
    let error = create_checked(&db, &ws, Some(&gh_app), Some(&access), body).expect_err("refused");
    assert!(error.message.contains("acme/lib"));
    assert_eq!(
        *reads.reads.borrow(),
        vec!["/repos/acme/app", "/repos/acme/lib"]
    );
}

#[test]
fn repos_the_creators_own_account_can_push_to_are_allowed() {
    let k = keys();
    let db = seeded();
    connect_creator(&db, &k);
    let ws = Recorder::default();
    let user_github =
        UserGithub::with(&[("acme/app", true), ("acme/lib", true), ("other/tool", true)]);
    let access = Linked {
        db: &db,
        keys: Some(&k),
        client: None,
        http: &user_github,
    };
    let gh_app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_checked(&db, &ws, Some(&gh_app), Some(&access), three_repos()).expect("created");
    assert_eq!(ws.starts.borrow().len(), 1);
    assert_eq!(user_github.reads.borrow().len(), 3, "one check per repo");
    // other/tool is public: tasks here ask (M4-014a).
    let rows = block_on(db.query("SELECT public_repos FROM workspaces", &[])).unwrap();
    assert_eq!(rows[0]["public_repos"], json!(1));
    // The creator's token is nowhere in D1 but sealed, nor in the start request.
    assert!(!all_of_d1(&db).contains(CREATOR_TOKEN));
    assert!(!format!("{:?}", last_start(&ws)).contains(CREATOR_TOKEN));
}

#[test]
fn github_app_access_without_the_check_is_503() {
    let db = seeded();
    let ws = Recorder::default();
    let gh_app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    let error = create_checked(&db, &ws, Some(&gh_app), None, three_repos()).expect_err("refused");
    assert_eq!((error.status, error.code), (503, "not_configured"));
    assert!(ws.starts.borrow().is_empty());
}

#[test]
fn a_workspace_whose_repos_are_all_private_is_marked_so() {
    let k = keys();
    let db = seeded();
    connect_creator(&db, &k);
    let ws = Recorder::default();
    let user_github = UserGithub::with(&[("acme/app", true), ("acme/lib", true)]);
    let access = Linked {
        db: &db,
        keys: Some(&k),
        client: None,
        http: &user_github,
    };
    let gh_app = app(FakeGithub::with(&[("acme", 11)]));
    let body = json!({ "name": "x", "repos": [{ "repo": "acme/app" }, { "repo": "acme/lib" }], "github": "github_app" });
    create_checked(&db, &ws, Some(&gh_app), Some(&access), body).expect("created");
    assert_eq!(
        user_github.reads.borrow().len(),
        2,
        "still one check per repo"
    );
    let rows = block_on(db.query("SELECT public_repos FROM workspaces", &[])).unwrap();
    assert_eq!(rows[0]["public_repos"], json!(0));
    assert_eq!(
        hub::workspaces::no_questions::mode_for(false),
        "bypassPermissions"
    );
    // Every connected repo gets no questions (ON_PUBLIC_REPOS), public ones too.
    assert_eq!(
        hub::workspaces::no_questions::mode_for(true),
        "bypassPermissions"
    );
}

// ---- follow the repos' own rules after creation -----------------------------------------------

#[test]
fn an_owner_removed_from_a_repo_loses_the_workspace_at_the_next_wake_and_refresh() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let grant = last_start(&ws).credential_refresh.clone().expect("grant");

    // While GitHub can't answer, the work goes on.
    block_on(hub::credentials::refresh(
        &db,
        Some(&app),
        Some(&Unreachable),
        "ws_1",
        &grant,
        NOW + 1_000,
    ))
    .expect("an outage does not stop the work");

    // Removed from acme/lib on GitHub: no fresh tokens, and no wake.
    let error = block_on(hub::credentials::refresh(
        &db,
        Some(&app),
        Some(&LostLib),
        "ws_1",
        &grant,
        NOW + 2_000,
    ))
    .expect_err("refused");
    assert_eq!((error.status, error.code), (403, "forbidden"));
    assert!(
        error.message.to_ascii_lowercase().contains("acme/lib"),
        "{}",
        error.message
    );

    ws.inner.sleep();
    let k = keys();
    let error = block_on(wake_runner_with(
        &db,
        &Machines::default(),
        &ws,
        &owner(),
        "ws_1",
        Sources {
            keys: Some(&k),
            github: Some(&app),
            access: Some(&LostLib),
        },
        NOW + 60_000,
        "r",
    ))
    .expect_err("no wake");
    assert_eq!(error.status, 403);
    assert!(ws.wakes.borrow().is_empty(), "nothing woke");
}

#[test]
fn only_the_person_whose_cloud_workspace_or_computer_it_is_steers_its_tasks() {
    let db = seeded();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let machine = hub::workspace_do::credential::sandbox_machine_id("org_acme", "ws_1");
    block_on(db.execute(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES ('th_cloud', 'org_acme', ?)",
        &[machine.as_str().into()],
    ))
    .unwrap();
    block_on(db.execute(
        "INSERT INTO machines (id, org_id, name, kind, credential_hash, approved_by_user_id) \
         VALUES ('mch_laptop', 'org_acme', 'laptop', 'local', ?, 'u_ann')",
        &["0".repeat(64).into()],
    ))
    .unwrap();
    block_on(db.execute(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES \
         ('th_laptop', 'org_acme', 'mch_laptop'), ('th_gone', 'org_acme', 'mch_gone')",
        &[],
    ))
    .unwrap();
    let steer = |who: &Principal, thread: &str, action: &str| {
        block_on(hub::workspaces::login::guard_steer(
            &db, who, thread, action,
        ))
    };
    // Another member of the org (an admin too) can't steer it: it works with Ann's GitHub access.
    for other in [
        principal("u_bob", Role::Member),
        principal("u_cy", Role::Admin),
    ] {
        for action in hub::workspaces::login::STEERING {
            let error = steer(&other, "th_cloud", action).expect_err(action);
            assert_eq!((error.status, error.code), (403, "forbidden"), "{action}");
        }
        // Reading, exporting and an admin's delete are not steering.
        for action in ["thread.export", "thread.delete"] {
            steer(&other, "th_cloud", action).expect(action);
        }
        // Nor a task on Ann's own computer: it works with her files and sign-ins.
        for action in hub::workspaces::login::STEERING {
            let error = steer(&other, "th_laptop", action).expect_err(action);
            assert_eq!((error.status, error.code), (403, "forbidden"), "{action}");
        }
        steer(&other, "th_laptop", "thread.export").expect("reading stays open");
        // A machine that is gone keeps the checks it had.
        steer(&other, "th_gone", "thread.prompt").expect("no machine there");
    }
    for action in hub::workspaces::login::STEERING {
        steer(&owner(), "th_cloud", action).expect("the owner steers");
        steer(&owner(), "th_laptop", action).expect("and on her computer");
    }
    // Whose a task is decides who hears of it.
    for (thread, person) in [
        ("th_cloud", Some("u_ann")),
        ("th_laptop", Some("u_ann")),
        ("th_gone", None),
    ] {
        let found = block_on(hub::workspaces::login::person_of(&db, "org_acme", thread));
        assert_eq!(found.unwrap().as_deref(), person, "{thread}");
    }
}

// ---- a yes to one CI change where the switch is off (M1A-017f) --------------------------------

fn push_token(db: &Fake, app: &dyn AppTokens, grant: &RefreshGrant, repo: &str, at: u64) -> Value {
    block_on(hub::credentials::push_token(
        db,
        Some(app),
        &grant.workspace_id,
        grant,
        repo,
        at,
    ))
    .expect("push token")
}

#[test]
fn a_yes_to_one_ci_change_gives_one_push_a_token_that_may_change_ci_files() {
    let db = seeded();
    block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &owner(),
        "acme",
        "lib",
        &json!({ "ci_files": false }),
        NOW as i64,
        "r",
    ))
    .unwrap();
    let ws = Recorder::default();
    let app = app(FakeGithub::with(&[("acme", 11), ("other", 22)]));
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let grant = last_start(&ws).credential_refresh.clone().expect("grant");

    // Before any yes: no token, and where the switch is on none is needed either.
    assert_eq!(
        push_token(&db, &app, &grant, "acme/lib", NOW + 1)["value"],
        Value::Null
    );
    assert_eq!(
        push_token(&db, &app, &grant, "acme/app", NOW + 1)["value"],
        Value::Null
    );

    // Only the workspace's owner says yes, and only for one of its repos.
    let bob = principal("u_bob", Role::Member);
    let error = block_on(hub::github::ci_files::allow(
        &db,
        &bob,
        "ws_1",
        &json!({ "repo": "acme/lib" }),
        NOW as i64,
        "r",
    ))
    .expect_err("not the owner");
    assert_eq!(error.status, 403);
    let error = block_on(hub::github::ci_files::allow(
        &db,
        &owner(),
        "ws_1",
        &json!({ "repo": "acme/secret" }),
        NOW as i64,
        "r",
    ))
    .expect_err("not its repo");
    assert_eq!(error.status, 404);
    let on = block_on(hub::github::ci_files::allow(
        &db,
        &owner(),
        "ws_1",
        &json!({ "repo": "acme/app" }),
        NOW as i64,
        "r",
    ))
    .unwrap();
    assert_eq!(on["needed"], false, "the switch is on there");
    let yes = block_on(hub::github::ci_files::allow(
        &db,
        &owner(),
        "ws_1",
        &json!({ "repo": "Acme/Lib" }),
        NOW as i64,
        "r",
    ))
    .unwrap();
    assert_eq!(yes["needed"], true);

    // The next push to acme/lib gets a token asked with workflows, for acme/lib alone.
    let before = token_bodies(&app).len();
    let answer = push_token(&db, &app, &grant, "acme/lib", NOW + 2);
    assert!(
        answer["value"]
            .as_str()
            .is_some_and(|v| v.starts_with("ghs_"))
    );
    let bodies = token_bodies(&app);
    assert_eq!(bodies.len(), before + 1);
    let asked = bodies.last().unwrap();
    assert_eq!(asked["repositories"], json!(["lib"]));
    assert_eq!(asked["permissions"]["workflows"], "write");
    // Never kept: the token is in no table.
    assert!(!all_of_d1(&db).contains(answer["value"].as_str().unwrap()));
    // Other repos get nothing from it, and it ends after the hour.
    assert_eq!(
        push_token(&db, &app, &grant, "other/tool", NOW + 3)["value"],
        Value::Null
    );
    let later = NOW + 61 * 60 * 1000;
    assert_eq!(
        push_token(&db, &app, &grant, "acme/lib", later)["value"],
        Value::Null
    );
    let audited = block_on(db.query(
        "SELECT 1 FROM audit_log WHERE action = 'repo.ci_files_allow'",
        &[],
    ))
    .unwrap();
    assert_eq!(audited.len(), 1);
}

#[test]
fn a_yes_without_the_apps_permission_gives_no_token_and_the_settings_say_why() {
    let db = seeded();
    block_on(hub::github::ci_files::put(
        &db,
        &PushAll,
        &owner(),
        "acme",
        "lib",
        &json!({ "ci_files": false }),
        NOW as i64,
        "r",
    ))
    .unwrap();
    let ws = Recorder::default();
    let mut github = FakeGithub::with(&[("acme", 11), ("other", 22)]);
    github.no_workflows = true;
    let app = app(github);
    create_with(&db, &ws, Some(&app), three_repos()).expect("create");
    let grant = last_start(&ws).credential_refresh.clone().expect("grant");
    block_on(hub::github::ci_files::allow(
        &db,
        &owner(),
        "ws_1",
        &json!({ "repo": "acme/lib" }),
        NOW as i64,
        "r",
    ))
    .unwrap();
    let answer = push_token(&db, &app, &grant, "acme/lib", NOW + 1);
    assert_eq!(answer["value"], Value::Null);
    assert_eq!(answer["missing"], "workflows");
}

// ---- M1A-017g: reading CI results ---------------------------------------------------------------

#[test]
fn an_app_with_workflows_but_no_ci_read_still_gets_workflows() {
    let db = seeded();
    let ws = Recorder::default();
    let mut github = FakeGithub::with(&[("acme", 11), ("other", 22)]);
    github.no_ci_read = true;
    let app = app(github);
    create_with(&db, &ws, Some(&app), three_repos()).expect("starts");
    let bodies = token_bodies(&app);
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    for body in &bodies {
        assert_eq!(body["permissions"]["workflows"], "write");
        for name in hub::github::app::CI_READ_PERMISSIONS {
            assert!(body["permissions"].get(name).is_none(), "{body}");
        }
    }
    // Nothing is noted missing: the app has workflows.
    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    assert_eq!(listed["app_missing"], json!([]));
}

#[test]
fn when_github_hides_the_installations_permissions_one_refusal_takes_only_its_own() {
    // No CI reads: refused with them, then given workflows without them.
    let db = seeded();
    let ws = Recorder::default();
    let mut github = FakeGithub::with(&[("acme", 11), ("other", 22)]);
    github.hide_permissions = true;
    github.no_ci_read = true;
    let first = app(github);
    create_with(&db, &ws, Some(&first), three_repos()).expect("starts");
    let bodies = token_bodies(&first);
    assert_eq!(bodies.len(), 4, "{bodies:?}");
    assert_eq!(bodies[0]["permissions"]["checks"], "read");
    assert_eq!(bodies[1]["permissions"]["workflows"], "write");
    assert!(bodies[1]["permissions"].get("checks").is_none());
    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    assert_eq!(listed["app_missing"], json!([]));

    // No workflows: refused twice, then given the CI reads without it.
    let db = seeded();
    let ws = Recorder::default();
    let mut github = FakeGithub::with(&[("acme", 11)]);
    github.hide_permissions = true;
    github.no_workflows = true;
    let app = app(github);
    let repos = json!({
        "name": "fix login",
        "repos": [{ "repo": "acme/app" }],
        "github": "github_app",
    });
    create_with(&db, &ws, Some(&app), repos).expect("starts");
    let bodies = token_bodies(&app);
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert!(bodies[2]["permissions"].get("workflows").is_none());
    assert_eq!(bodies[2]["permissions"]["checks"], "read");
    assert_eq!(bodies[2]["permissions"]["actions"], "read");
    assert_eq!(bodies[2]["permissions"]["statuses"], "read");
    let listed = block_on(hub::github::ci_files::list(&db, &owner())).unwrap();
    assert_eq!(listed["app_missing"][0]["permission"], "workflows");
}
