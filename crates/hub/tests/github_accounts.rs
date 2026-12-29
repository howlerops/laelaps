//! M6-001c: the GitHub accounts a person connects, and what their own GitHub access reaches. Over
//! the real D1 schema (an in-memory SQLite with every migration) and a fake GitHub: a link stores
//! the GitHub App's user tokens sealed with the master key and a second account adds a row (with
//! GitHub's account picker asked for); no master key links with no token; a GitHub sign-in adds
//! its account and finds a member by any connected account; the repo list across two accounts, a
//! user and an org installation, deduped, with manage URLs and pages; branches; a refresh near
//! expiry and a refused one; a delete that revokes and removes; and no token in any answer, audit
//! row or code row. The check at workspace creation is in tests/github_app.rs.
//!
//! Every id, login and token here is an obviously fake test value.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::github::{self, GithubConfig, SigninHttp, TokenExchange, s256_challenge};
use hub::auth::service::issue_member_session;
use hub::auth::{Principal, authenticate};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::github::accounts::{
    self, AccountsHttp, Call, Linked, OauthClient, REFRESH_MARGIN_MS, Which, open_token,
};
use hub::github::app::GithubResponse;
use hub::secrets::envelope::{Keyring, MasterKey};
use hub::threads::ApiError;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000_000;
const ORIGIN: &str = "https://hub.example.test";
const CLIENT_ID: &str = "Iv1.testonlyfakeid";
const CLIENT_SECRET: &str = "testonly-fake-client-secret";
const GITHUB_CODE: &str = "gh-code-testonly";
const APP_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const APP_STATE: &str = "app-state-0001";
const IP: &str = "203.0.113.7";
/// GitHub's lifetimes for a GitHub App's user tokens.
const ACCESS_SECS: i64 = 8 * 60 * 60;
const REFRESH_SECS: i64 = 15_897_600;
const PERSONAL: i64 = 101;
const WORK: i64 = 202;

// ---- the harness: SQLite with every migration, as tests/github_signin.rs ----------------------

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

    fn sql(&self, sql: &str) {
        self.conn.borrow().execute_batch(sql).expect("seed sql");
    }

    fn rows(&self, sql: &str) -> Vec<Row> {
        self.run_query(sql, &[]).expect("query")
    }

    /// Every text value in every table, one row per line.
    fn everything(&self) -> String {
        let mut out = String::new();
        for table in self.rows("SELECT name FROM sqlite_master WHERE type = 'table'") {
            let name = table["name"].as_str().unwrap().to_owned();
            for row in self.rows(&format!("SELECT * FROM \"{name}\"")) {
                out.push_str(&serde_json::to_string(&row).unwrap());
                out.push('\n');
            }
        }
        out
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

// ---- a fake GitHub ----------------------------------------------------------------------------

/// One installation of the app: `(id, owner, owner type, repos: (name, push))`.
type Install = (u64, &'static str, &'static str, Vec<(String, bool)>);

/// One GitHub account: its id, login and the installations (and repos in them) it reaches.
struct GhAccount {
    id: i64,
    login: &'static str,
    installs: Vec<Install>,
}

/// GitHub's OAuth trade, the user reads and the user-token API, for a few accounts.
struct FakeGithub {
    accounts: Vec<GhAccount>,
    /// The account the browser is signed in to at GitHub (the next trade's).
    current: Cell<usize>,
    /// Live access tokens and refresh tokens, each to its account.
    access: RefCell<HashMap<String, usize>>,
    refresh: RefCell<HashMap<String, usize>>,
    serial: Cell<u32>,
    /// Refuse refresh tokens (`{error: bad_refresh_token}`).
    refuse_refresh: Cell<bool>,
    /// Every call: `GET path`, `refresh`, `revoke <token>`.
    calls: RefCell<Vec<String>>,
}

impl FakeGithub {
    fn new(accounts: Vec<GhAccount>) -> Self {
        Self {
            accounts,
            current: Cell::new(0),
            access: RefCell::new(HashMap::new()),
            refresh: RefCell::new(HashMap::new()),
            serial: Cell::new(0),
            refuse_refresh: Cell::new(false),
            calls: RefCell::new(Vec::new()),
        }
    }

    /// The grant GitHub gives `account` (new tokens each time).
    fn grant(&self, account: usize) -> Value {
        self.serial.set(self.serial.get() + 1);
        let n = self.serial.get();
        let login = self.accounts[account].login;
        let access = format!("ghu_TESTONLY_{login}_{n}");
        let refresh = format!("ghr_TESTONLY_{login}_{n}");
        self.access.borrow_mut().insert(access.clone(), account);
        self.refresh.borrow_mut().insert(refresh.clone(), account);
        json!({
            "access_token": access,
            "expires_in": ACCESS_SECS,
            "refresh_token": refresh,
            "refresh_token_expires_in": REFRESH_SECS,
            "token_type": "bearer",
            "scope": "",
        })
    }

    fn token_of(&self, login: &str) -> Vec<String> {
        let index = self.accounts.iter().position(|a| a.login == login).unwrap();
        self.access
            .borrow()
            .iter()
            .filter(|(_, a)| **a == index)
            .map(|(t, _)| t.clone())
            .collect()
    }

    /// Every token GitHub has given out, for "nowhere" checks.
    fn all_tokens(&self) -> Vec<String> {
        self.access
            .borrow()
            .keys()
            .chain(self.refresh.borrow().keys())
            .cloned()
            .collect()
    }

    fn page<T: Clone>(list: &[T], query: &str) -> (Vec<T>, usize) {
        let get = |key: &str| {
            query
                .split('&')
                .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
                .and_then(|v| v.parse::<usize>().ok())
        };
        let per = get("per_page").unwrap_or(30);
        let page = get("page").unwrap_or(1);
        let start = (page - 1) * per;
        (
            list.iter().skip(start).take(per).cloned().collect(),
            list.len(),
        )
    }

    fn api(&self, account: usize, path: &str) -> GithubResponse {
        let ok = |body: Value| GithubResponse { status: 200, body };
        let missing = GithubResponse {
            status: 404,
            body: json!({ "message": "Not Found" }),
        };
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let me = &self.accounts[account];
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match parts.as_slice() {
            ["user"] => ok(json!({ "id": me.id, "login": me.login })),
            ["user", "emails"] => ok(json!([])),
            ["user", "installations"] => {
                let all: Vec<Value> = me
                    .installs
                    .iter()
                    .map(|(id, owner, kind, _)| {
                        json!({
                            "id": id,
                            "account": { "login": owner, "type": kind },
                            "repository_selection": "selected",
                        })
                    })
                    .collect();
                let (page, total) = Self::page(&all, query);
                ok(json!({ "total_count": total, "installations": page }))
            }
            ["user", "installations", id, "repositories"] => {
                let Some((_, owner, _, repos)) =
                    me.installs.iter().find(|i| i.0.to_string() == *id)
                else {
                    return missing;
                };
                let all: Vec<Value> = repos
                    .iter()
                    .map(|(name, push)| {
                        json!({
                            "full_name": format!("{owner}/{name}"),
                            "name": name,
                            "owner": { "login": owner },
                            "private": true,
                            "default_branch": "main",
                            "permissions": { "admin": false, "push": push, "pull": true },
                        })
                    })
                    .collect();
                let (page, total) = Self::page(&all, query);
                ok(json!({ "total_count": total, "repositories": page }))
            }
            ["repos", owner, name, rest @ ..] => {
                let found = me.installs.iter().find_map(|(_, o, _, repos)| {
                    o.eq_ignore_ascii_case(owner)
                        .then(|| repos.iter().find(|(n, _)| n == name))
                        .flatten()
                });
                let Some((_, push)) = found else {
                    return missing;
                };
                match rest {
                    [] => ok(json!({
                        "full_name": format!("{owner}/{name}"),
                        "default_branch": "main",
                        "permissions": { "push": push, "pull": true },
                    })),
                    ["branches"] => {
                        let mut all = vec![json!({ "name": "main" })];
                        all.extend((1..=105).map(|n| json!({ "name": format!("feature-{n}") })));
                        let (page, _) = Self::page(&all, query);
                        ok(Value::Array(page))
                    }
                    _ => missing,
                }
            }
            _ => missing,
        }
    }
}

impl SigninHttp for FakeGithub {
    fn exchange(
        &self,
        request: &TokenExchange,
    ) -> impl Future<Output = Result<GithubResponse, String>> {
        assert_eq!(request.code, GITHUB_CODE);
        ready(Ok(GithubResponse {
            status: 200,
            body: self.grant(self.current.get()),
        }))
    }

    fn get(
        &self,
        path: &str,
        access_token: &str,
    ) -> impl Future<Output = Result<GithubResponse, String>> {
        let account = *self
            .access
            .borrow()
            .get(access_token)
            .expect("a live token");
        ready(Ok(self.api(account, path)))
    }
}

impl AccountsHttp for FakeGithub {
    fn send(&self, call: Call<'_>) -> impl Future<Output = Result<GithubResponse, String>> {
        let answer = match call {
            Call::Get { path, token } => {
                self.calls.borrow_mut().push(format!("GET {path}"));
                match self.access.borrow().get(token).copied() {
                    Some(account) => self.api(account, path),
                    None => GithubResponse {
                        status: 401,
                        body: json!({ "message": "Bad credentials" }),
                    },
                }
            }
            Call::Change { .. } => panic!("nothing here changes a repo"),
            Call::Refresh {
                client,
                refresh_token,
            } => {
                self.calls.borrow_mut().push("refresh".to_owned());
                assert_eq!(
                    (client.id.as_str(), client.secret()),
                    (CLIENT_ID, CLIENT_SECRET)
                );
                let form = call.refresh_form();
                assert!(form.contains("grant_type=refresh_token"));
                assert!(form.contains(&format!("client_secret={CLIENT_SECRET}")));
                let account = self.refresh.borrow_mut().remove(refresh_token);
                match account {
                    Some(account) if !self.refuse_refresh.get() => {
                        // GitHub rotates the pair: the old access token stops working.
                        self.access.borrow_mut().retain(|_, a| *a != account);
                        GithubResponse {
                            status: 200,
                            body: self.grant(account),
                        }
                    }
                    _ => GithubResponse {
                        status: 200,
                        body: json!({ "error": "bad_refresh_token" }),
                    },
                }
            }
            Call::Revoke {
                client,
                access_token,
            } => {
                assert_eq!(client.id, CLIENT_ID);
                assert!(client.basic_auth().starts_with("Basic "));
                self.calls
                    .borrow_mut()
                    .push(format!("revoke {access_token}"));
                self.access.borrow_mut().remove(access_token);
                GithubResponse {
                    status: 204,
                    body: Value::Null,
                }
            }
        };
        ready(Ok(answer))
    }
}

/// Ann's two GitHub accounts: a personal one with its own user installation and the acme org, and
/// a work one with acme (where it can push to more) and the widgets org (more than a page).
fn ann_github() -> FakeGithub {
    let widgets: Vec<(String, bool)> = (1..=120).map(|n| (format!("site-{n:03}"), true)).collect();
    FakeGithub::new(vec![
        GhAccount {
            id: PERSONAL,
            login: "ann-personal",
            installs: vec![
                (1, "ann-personal", "User", vec![("dots".into(), true)]),
                (2, "acme", "Organization", vec![("app".into(), false)]),
            ],
        },
        GhAccount {
            id: WORK,
            login: "ann-work",
            installs: vec![
                (
                    2,
                    "acme",
                    "Organization",
                    vec![("app".into(), true), ("lib".into(), true)],
                ),
                (3, "widgets", "Organization", widgets),
            ],
        },
    ])
}

// ---- helpers ----------------------------------------------------------------------------------

fn keys() -> Keyring {
    Keyring {
        current: MasterKey::from_bytes([7; 32]),
        previous: None,
    }
}

fn config(keys: Option<Keyring>) -> GithubConfig {
    GithubConfig::new(Some(CLIENT_ID), Some(CLIENT_SECRET), ORIGIN, None)
        .expect("configured")
        .with_keys(keys)
}

fn client() -> OauthClient {
    OauthClient::new(Some(CLIENT_ID), Some(CLIENT_SECRET)).expect("client")
}

fn callback_url() -> String {
    format!("{ORIGIN}/auth/github/callback")
}

fn query_of(url: &str) -> Vec<(String, String)> {
    github::parse_query(url.split_once('?').map(|(_, q)| q).unwrap_or(""))
}

fn get<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn seed(db: &Fake) {
    db.sql(
        "INSERT INTO orgs (id, slug, name) VALUES ('org_t', 'test-org', 'Test org'); \
         INSERT INTO users (id, display_name) VALUES ('usr_ann', 'Ann'), ('usr_bob', 'Bob'); \
         INSERT INTO members (org_id, user_id, role) VALUES ('org_t', 'usr_ann', 'owner'), \
         ('org_t', 'usr_bob', 'member');",
    );
}

fn session(db: &Fake, user_id: &str) -> Principal {
    let session = block_on(issue_member_session(
        db,
        user_id,
        "org_t",
        Role::Owner,
        "test",
        3600,
    ))
    .expect("issue")
    .expect("member");
    let token = session.to_json()["token"].as_str().unwrap().to_owned();
    block_on(authenticate(db, Some(&format!("Bearer {token}")), false)).expect("session")
}

/// The link start's GitHub URL.
fn link_url(db: &Fake, config: &GithubConfig, caller: &Principal, select: bool) -> String {
    let mut body = json!({
        "redirect_uri": callback_url(),
        "code_challenge": s256_challenge(APP_VERIFIER),
        "code_challenge_method": "S256",
        "state": APP_STATE,
    });
    if select {
        body["select_account"] = json!(true);
    }
    block_on(github::link_start(db, config, caller, &body, Some(IP), NOW)).expect("link start")
        ["url"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// GitHub's return to the hub for the start at `url`, signed in at GitHub as account `account`:
/// the hub code the app gets.
fn come_back(
    db: &Fake,
    config: &GithubConfig,
    gh: &FakeGithub,
    url: &str,
    account: usize,
) -> String {
    gh.current.set(account);
    let state = get(&query_of(url), "state").unwrap().to_owned();
    let query = vec![
        ("code".to_owned(), GITHUB_CODE.to_owned()),
        ("state".to_owned(), state),
    ];
    let location = block_on(github::callback(db, config, gh, &query, NOW + 1_000)).expect("back");
    let rest = location
        .strip_prefix(&format!("{ORIGIN}/#/auth/github?"))
        .expect("the app's return");
    let params = github::parse_query(rest);
    get(&params, "code")
        .unwrap_or_else(|| panic!("no code: {location}"))
        .to_owned()
}

fn redeem(db: &Fake, code: &str, caller: Option<&Principal>) -> Result<(u16, Value), ApiError> {
    block_on(github::redeem(
        db,
        &json!({ "code": code, "code_verifier": APP_VERIFIER, "redirect_uri": callback_url() }),
        caller,
        NOW + 2_000,
        "req_test",
    ))
}

/// Links GitHub account `account` to `caller`.
fn link(
    db: &Fake,
    config: &GithubConfig,
    gh: &FakeGithub,
    caller: &Principal,
    account: usize,
    select: bool,
) -> Value {
    let url = link_url(db, config, caller, select);
    let code = come_back(db, config, gh, &url, account);
    let (status, body) = redeem(db, &code, Some(caller)).expect("link");
    assert_eq!(status, 200);
    body
}

fn linked<'a>(
    db: &'a Fake,
    keys: Option<&'a Keyring>,
    client: &'a OauthClient,
    gh: &'a FakeGithub,
) -> Linked<'a, Fake, FakeGithub> {
    Linked {
        db,
        keys,
        client: Some(client),
        http: gh,
    }
}

fn assert_no_token(gh: &FakeGithub, text: &str, what: &str) {
    for token in gh.all_tokens() {
        assert!(!text.contains(&token), "{what} holds a token");
    }
    assert!(!text.contains("ghu_") && !text.contains("ghr_"), "{what}");
}

const INSTALL: &str = "https://github.com/apps/laelaps/installations/select_target";

// ---- linking ----------------------------------------------------------------------------------

#[test]
fn a_link_stores_sealed_tokens_and_a_second_account_adds_a_row() {
    let db = Fake::new();
    seed(&db);
    let k = keys();
    let config = config(Some(k.clone()));
    let gh = ann_github();
    let ann = session(&db, "usr_ann");

    // The first link asks for no account picker; the second does.
    let url = link_url(&db, &config, &ann, false);
    assert!(get(&query_of(&url), "prompt").is_none());
    let url = link_url(&db, &config, &ann, true);
    assert_eq!(get(&query_of(&url), "prompt"), Some("select_account"));

    let body = link(&db, &config, &gh, &ann, 0, false);
    assert_eq!(
        body,
        json!({ "linked": true, "github_login": "ann-personal" })
    );
    let rows = db.rows("SELECT * FROM github_accounts ORDER BY created_at_ms, id");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["user_id"], json!("usr_ann"));
    assert_eq!(row["github_id"], json!(PERSONAL));
    assert_eq!(row["login"], json!("ann-personal"));
    assert_eq!(
        row["access_expires_ms"],
        json!(NOW + 1_000 + ACCESS_SECS * 1000)
    );
    assert_eq!(
        row["refresh_expires_ms"],
        json!(NOW + 1_000 + REFRESH_SECS * 1000)
    );
    // Sealed for this person and account only.
    let sealed = row["access_sealed"].as_str().unwrap();
    let opened = open_token(&k, "usr_ann", PERSONAL, Which::Access, sealed).expect("opens");
    assert_eq!(gh.token_of("ann-personal"), vec![opened]);
    assert!(open_token(&k, "usr_bob", PERSONAL, Which::Access, sealed).is_none());
    assert!(open_token(&k, "usr_ann", PERSONAL, Which::Refresh, sealed).is_none());
    // It is also the account Ann signs in with now.
    let user = &db.rows("SELECT github_id FROM users WHERE id = 'usr_ann'")[0];
    assert_eq!(user["github_id"], json!(PERSONAL));

    // A second account, through GitHub's account picker: a second row; the sign-in account stays.
    let body = link(&db, &config, &gh, &ann, 1, true);
    assert_eq!(body["github_login"], json!("ann-work"));
    let rows = db.rows("SELECT github_id, login FROM github_accounts ORDER BY created_at_ms, id");
    assert_eq!(rows.len(), 2);
    let user = &db.rows("SELECT github_id FROM users WHERE id = 'usr_ann'")[0];
    assert_eq!(user["github_id"], json!(PERSONAL));

    // The same account again renews its row; Bob cannot take it.
    link(&db, &config, &gh, &ann, 1, true);
    assert_eq!(db.rows("SELECT id FROM github_accounts").len(), 2);
    let bob = session(&db, "usr_bob");
    let url = link_url(&db, &config, &bob, true);
    gh.current.set(1);
    let state = get(&query_of(&url), "state").unwrap().to_owned();
    let back = block_on(github::callback(
        &db,
        &config,
        &gh,
        &[("code".into(), GITHUB_CODE.into()), ("state".into(), state)],
        NOW + 1_000,
    ))
    .unwrap();
    assert!(back.contains("error=already_linked"), "{back}");

    // The list: both, connected.
    let list = block_on(accounts::list_accounts(
        &db,
        Some(&k),
        &ann,
        Some(INSTALL),
        NOW,
    ))
    .unwrap();
    let logins: Vec<(&str, bool)> = list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["login"].as_str().unwrap(),
                a["connected"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(logins, vec![("ann-personal", true), ("ann-work", true)]);
    assert_eq!(list["install_url"], json!(INSTALL));
    // Bob has none.
    let list = block_on(accounts::list_accounts(&db, Some(&k), &bob, None, NOW)).unwrap();
    assert_eq!(list["accounts"], json!([]));

    // No token anywhere in D1 (codes lost theirs at the trade), the answers or the audit log.
    assert_no_token(&gh, &db.everything(), "D1");
    assert!(
        db.rows("SELECT * FROM oauth_codes WHERE access_sealed IS NOT NULL OR refresh_sealed IS NOT NULL")
            .is_empty()
    );
    assert_no_token(&gh, &list.to_string(), "the list");
}

#[test]
fn a_failed_trade_still_drops_the_sealed_tokens_from_the_code() {
    let db = Fake::new();
    seed(&db);
    let config = config(Some(keys()));
    let gh = ann_github();
    let ann = session(&db, "usr_ann");
    let bob = session(&db, "usr_bob");
    let url = link_url(&db, &config, &ann, false);
    let code = come_back(&db, &config, &gh, &url, 0);
    assert_eq!(
        db.rows("SELECT id FROM oauth_codes WHERE access_sealed IS NOT NULL")
            .len(),
        1
    );
    // Bob's session cannot finish Ann's link; the code is burned and its tokens gone.
    assert!(redeem(&db, &code, Some(&bob)).is_err());
    assert!(
        db.rows("SELECT id FROM oauth_codes WHERE access_sealed IS NOT NULL")
            .is_empty()
    );
    assert!(db.rows("SELECT id FROM github_accounts").is_empty());
}

#[test]
fn without_a_master_key_the_account_is_linked_with_no_token() {
    let db = Fake::new();
    seed(&db);
    let config = config(None);
    let gh = ann_github();
    let ann = session(&db, "usr_ann");
    link(&db, &config, &gh, &ann, 0, false);
    let row = &db.rows("SELECT * FROM github_accounts")[0];
    assert_eq!(row["access_sealed"], Value::Null);
    assert_eq!(row["refresh_sealed"], Value::Null);
    let list = block_on(accounts::list_accounts(&db, None, &ann, None, NOW)).unwrap();
    assert_eq!(list["accounts"][0]["connected"], json!(false));
    assert_eq!(list["master_key"], json!(false));
    // A key set later does not make it connected: it needs a reconnect.
    let k = keys();
    let list = block_on(accounts::list_accounts(&db, Some(&k), &ann, None, NOW)).unwrap();
    assert_eq!(list["accounts"][0]["connected"], json!(false));
    // Reconnecting with the key stores the tokens.
    let config = self::config(Some(k.clone()));
    link(&db, &config, &gh, &ann, 0, false);
    let list = block_on(accounts::list_accounts(&db, Some(&k), &ann, None, NOW)).unwrap();
    assert_eq!(list["accounts"][0]["connected"], json!(true));
    // A rotated key that no longer opens them: reconnect.
    let other = Keyring {
        current: MasterKey::from_bytes([9; 32]),
        previous: None,
    };
    let list = block_on(accounts::list_accounts(&db, Some(&other), &ann, None, NOW)).unwrap();
    assert_eq!(list["accounts"][0]["connected"], json!(false));
}

#[test]
fn a_github_sign_in_adds_its_account_and_finds_the_member_by_any_connected_account() {
    let db = Fake::new();
    seed(&db);
    let k = keys();
    let config = config(Some(k.clone()));
    let gh = ann_github();
    let ann = session(&db, "usr_ann");
    link(&db, &config, &gh, &ann, 0, false);
    link(&db, &config, &gh, &ann, 1, true);
    // Signing in with the work account (only in github_accounts) signs Ann in.
    db.sql("DELETE FROM github_accounts WHERE github_id = 101");
    let start = block_on(github::authorize(
        &db,
        &config,
        &[
            ("redirect_uri".into(), callback_url()),
            ("code_challenge".into(), s256_challenge(APP_VERIFIER)),
            ("code_challenge_method".into(), "S256".into()),
            ("state".into(), APP_STATE.into()),
        ],
        Some(IP),
        NOW,
    ))
    .expect("start");
    let code = come_back(&db, &config, &gh, &start, 1);
    let (status, body) = redeem(&db, &code, None).expect("sign in");
    assert_eq!(status, 201);
    assert_eq!(body["user"]["id"], json!("usr_ann"));
    // Signing in with the personal account (users.github_id) adds it back, with fresh tokens.
    let start = block_on(github::authorize(
        &db,
        &config,
        &[
            ("redirect_uri".into(), callback_url()),
            ("code_challenge".into(), s256_challenge(APP_VERIFIER)),
            ("code_challenge_method".into(), "S256".into()),
            ("state".into(), APP_STATE.into()),
        ],
        Some(IP),
        NOW,
    ))
    .expect("start");
    let code = come_back(&db, &config, &gh, &start, 0);
    let (_, body) = redeem(&db, &code, None).expect("sign in");
    assert_eq!(body["user"]["id"], json!("usr_ann"));
    let rows = db.rows("SELECT github_id, access_sealed FROM github_accounts ORDER BY github_id");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["access_sealed"].is_string()));
    assert_no_token(&gh, &db.everything(), "D1");
    assert_no_token(&gh, &body.to_string(), "the session answer");
}

// ---- what the accounts reach ------------------------------------------------------------------

/// Ann with both accounts linked.
fn ann_linked(db: &Fake, k: &Keyring, gh: &FakeGithub) -> Principal {
    seed(db);
    let config = config(Some(k.clone()));
    let ann = session(db, "usr_ann");
    link(db, &config, gh, &ann, 0, false);
    link(db, &config, gh, &ann, 1, true);
    ann
}

#[test]
fn repos_from_two_accounts_and_both_kinds_of_installation_are_listed_once() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    let ann = ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    let answer = block_on(accounts::list_repos(&l, &ann, Some(INSTALL), NOW)).expect("repos");

    let repos = answer["repos"].as_array().unwrap();
    // 1 personal + acme/app + acme/lib + 120 widgets.
    assert_eq!(repos.len(), 123);
    assert_eq!(answer["truncated"], json!(false));
    let find = |name: &str| repos.iter().find(|r| r["repo"] == json!(name)).unwrap();
    assert_eq!(
        find("ann-personal/dots"),
        &json!({
            "repo": "ann-personal/dots", "owner": "ann-personal", "name": "dots",
            "account_login": "ann-personal", "installation_id": 1, "private": true,
            "default_branch": "main", "push": true,
        })
    );
    // acme/app: both reach it; the work account can push, so it is the one named.
    assert_eq!(
        repos
            .iter()
            .filter(|r| r["repo"] == json!("acme/app"))
            .count(),
        1
    );
    assert_eq!(find("acme/app")["account_login"], json!("ann-work"));
    assert_eq!(find("acme/app")["push"], json!(true));
    assert_eq!(find("acme/lib")["account_login"], json!("ann-work"));
    assert_eq!(find("widgets/site-120")["owner"], json!("widgets"));
    // Sorted by owner/name.
    let names: Vec<&str> = repos.iter().map(|r| r["repo"].as_str().unwrap()).collect();
    let mut sorted = names.clone();
    sorted.sort_by_key(|n| n.to_ascii_lowercase());
    assert_eq!(names, sorted);

    let installations = answer["installations"].as_array().unwrap();
    assert_eq!(installations.len(), 3, "acme once");
    assert_eq!(
        installations[0],
        json!({
            "id": 1, "account_login": "ann-personal", "owner": "ann-personal",
            "owner_type": "User", "repository_selection": "selected", "can_create": false,
            "manage_url": "https://github.com/settings/installations/1",
        })
    );
    assert_eq!(
        installations[1]["manage_url"],
        json!("https://github.com/organizations/acme/settings/installations/2")
    );
    assert_eq!(
        installations[2]["manage_url"],
        json!("https://github.com/organizations/widgets/settings/installations/3")
    );
    assert_eq!(answer["install_url"], json!(INSTALL));
    let accounts: Vec<bool> = answer["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["connected"].as_bool().unwrap())
        .collect();
    assert_eq!(accounts, vec![true, true]);
    // The widgets list took two pages.
    let calls = gh.calls.borrow();
    assert!(calls.contains(&"GET /user/installations/3/repositories?per_page=100&page=2".into()));
    assert!(!calls.iter().any(|c| c.contains("page=3")));
    drop(calls);
    assert_no_token(&gh, &answer.to_string(), "the repo list");

    // Bob, with no account, sees nothing of Ann's.
    let bob = session(&db, "usr_bob");
    let answer = block_on(accounts::list_repos(&l, &bob, None, NOW)).unwrap();
    assert_eq!(
        (answer["repos"].clone(), answer["accounts"].clone()),
        (json!([]), json!([]))
    );
}

#[test]
fn branches_come_from_an_account_that_reaches_the_repo() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    let ann = ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    let answer = block_on(accounts::branches(&l, &ann, "acme/lib", NOW)).expect("branches");
    assert_eq!(answer["account_login"], json!("ann-work"));
    assert_eq!(answer["default_branch"], json!("main"));
    let names = answer["branches"].as_array().unwrap();
    assert_eq!(names.len(), 106, "two pages");
    assert_eq!(names[0], json!("main"));
    assert_eq!(answer["truncated"], json!(false));
    let error = block_on(accounts::branches(&l, &ann, "acme/secret", NOW)).unwrap_err();
    assert_eq!(error.status, 404);
    let error = block_on(accounts::branches(&l, &ann, "not a repo", NOW)).unwrap_err();
    assert_eq!(error.status, 400);
    let bob = session(&db, "usr_bob");
    let error = block_on(accounts::branches(&l, &bob, "acme/lib", NOW)).unwrap_err();
    assert_eq!(error.status, 404);
}

#[test]
fn a_token_near_its_expiry_is_refreshed_and_a_refused_refresh_means_reconnect() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    let ann = ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    let expires = NOW + 1_000 + ACCESS_SECS * 1000;
    let before =
        db.rows("SELECT access_sealed, refresh_sealed FROM github_accounts WHERE github_id = 101");

    // Well before the expiry: no refresh.
    let at = expires - REFRESH_MARGIN_MS - 60_000;
    assert!(block_on(accounts::can_push(&l, "usr_ann", "ann-personal/dots", at)).unwrap());
    assert!(!gh.calls.borrow().contains(&"refresh".to_owned()));

    // Within five minutes of it: refreshed first, the rotated pair stored.
    let at = expires - 4 * 60_000;
    let old = gh.token_of("ann-personal");
    let work = gh.token_of("ann-work");
    assert!(block_on(accounts::can_push(&l, "usr_ann", "ann-personal/dots", at)).unwrap());
    assert_eq!(
        gh.calls.borrow().iter().filter(|c| *c == "refresh").count(),
        1
    );
    let new = gh.token_of("ann-personal");
    assert_ne!(old, new);
    assert_eq!(gh.token_of("ann-work"), work, "only the account used");
    let row = &db.rows(
        "SELECT access_sealed, refresh_sealed, access_expires_ms FROM github_accounts \
         WHERE github_id = 101",
    )[0];
    assert_ne!(row["access_sealed"], before[0]["access_sealed"]);
    assert_ne!(row["refresh_sealed"], before[0]["refresh_sealed"]);
    assert_eq!(row["access_expires_ms"], json!(at + ACCESS_SECS * 1000));
    assert_eq!(
        open_token(
            &k,
            "usr_ann",
            PERSONAL,
            Which::Access,
            row["access_sealed"].as_str().unwrap()
        ),
        new.first().cloned()
    );
    assert_no_token(&gh, &db.everything(), "D1 after a refresh");

    // Past the work account's expiry with its refresh token refused: reconnect.
    gh.refuse_refresh.set(true);
    let later = expires + 60_000;
    let answer = block_on(accounts::list_repos(&l, &ann, None, later)).unwrap();
    let work = &answer["accounts"][1];
    assert_eq!(work["login"], json!("ann-work"));
    assert_eq!(work["connected"], json!(false));
    assert_eq!(answer["accounts"][0]["connected"], json!(true));
    let row = &db
        .rows("SELECT access_sealed, refresh_sealed FROM github_accounts WHERE github_id = 202")[0];
    assert_eq!(
        (row["access_sealed"].clone(), row["refresh_sealed"].clone()),
        (Value::Null, Value::Null)
    );
    // The personal account still works (refreshed above): its repos are still listed.
    let repos = answer["repos"].as_array().unwrap();
    let has = |name: &str| repos.iter().any(|r| r["repo"] == json!(name));
    assert!(has("ann-personal/dots") && has("acme/app"));
    assert!(!has("acme/lib"));
    assert_eq!(
        repos
            .iter()
            .find(|r| r["repo"] == json!("acme/app"))
            .unwrap()["push"],
        json!(false)
    );
}

#[test]
fn a_revoked_token_at_github_means_reconnect() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    let ann = ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    // The person revoked the app's authorization on GitHub: every call is a 401.
    gh.access.borrow_mut().clear();
    let answer = block_on(accounts::list_repos(&l, &ann, None, NOW)).unwrap();
    assert_eq!(answer["repos"], json!([]));
    assert!(
        answer["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["connected"] == json!(false))
    );
    let list = block_on(accounts::list_accounts(&db, Some(&k), &ann, None, NOW)).unwrap();
    assert!(
        list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["connected"] == json!(false))
    );
}

#[test]
fn a_delete_revokes_the_token_and_removes_only_the_persons_own_row() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    let ann = ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    let ids: Vec<String> = db
        .rows("SELECT id FROM github_accounts ORDER BY github_id")
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    let bob = session(&db, "usr_bob");
    let error = block_on(accounts::delete_account(&l, &bob, &ids[1], "r")).unwrap_err();
    assert_eq!(error.status, 404);
    assert_eq!(db.rows("SELECT id FROM github_accounts").len(), 2);

    let token = gh.token_of("ann-work").pop().unwrap();
    let answer = block_on(accounts::delete_account(&l, &ann, &ids[1], "r")).expect("delete");
    assert_eq!(answer, json!({ "removed": true, "id": ids[1] }));
    assert!(gh.calls.borrow().contains(&format!("revoke {token}")));
    assert!(gh.token_of("ann-work").is_empty(), "revoked at GitHub");
    let left = db.rows("SELECT login FROM github_accounts");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["login"], json!("ann-personal"));
    let audit =
        db.rows("SELECT action, detail_json FROM audit_log WHERE action = 'github.account.remove'");
    assert_eq!(audit.len(), 1);
    assert_no_token(&gh, &db.everything(), "D1 after a delete");
    // Again: gone.
    let error = block_on(accounts::delete_account(&l, &ann, &ids[1], "r")).unwrap_err();
    assert_eq!(error.status, 404);
    // Without a usable token the row still goes; nothing to revoke.
    db.sql("UPDATE github_accounts SET access_sealed = NULL");
    let calls = gh.calls.borrow().len();
    block_on(accounts::delete_account(&l, &ann, &ids[0], "r")).expect("delete");
    assert_eq!(gh.calls.borrow().len(), calls);
    assert!(db.rows("SELECT id FROM github_accounts").is_empty());
}

#[test]
fn can_push_needs_one_of_the_persons_own_accounts_with_push() {
    let db = Fake::new();
    let k = keys();
    let gh = ann_github();
    ann_linked(&db, &k, &gh);
    let client = client();
    let l = linked(&db, Some(&k), &client, &gh);
    let push = |user: &str, repo: &str| block_on(accounts::can_push(&l, user, repo, NOW)).unwrap();
    assert!(push("usr_ann", "acme/app"), "the work account pushes");
    assert!(push("usr_ann", "ann-personal/dots"));
    assert!(!push("usr_ann", "acme/secret"), "no account reaches it");
    assert!(!push("usr_ann", "nope"));
    assert!(!push("usr_bob", "acme/app"), "Bob has no account");
    // Only the personal account (pull on acme/app) left: no push.
    db.sql("DELETE FROM github_accounts WHERE github_id = 202");
    assert!(!push("usr_ann", "acme/app"));
}

#[test]
fn addresses_and_debug_output_hold_nothing_secret() {
    assert_eq!(accounts::install_url("laelaps").as_deref(), Some(INSTALL));
    assert_eq!(accounts::install_url("Not A Slug"), None);
    assert_eq!(accounts::manage_url("bad owner", "User", 1), None);
    let client = client();
    assert!(!format!("{client:?}").contains(CLIENT_SECRET));
    let call = Call::Refresh {
        client: &client,
        refresh_token: "ghr_TESTONLY_x",
    };
    let shown = format!("{call:?}");
    assert!(!shown.contains(CLIENT_SECRET) && !shown.contains("ghr_TESTONLY_x"));
    let config = config(Some(keys()));
    assert!(!format!("{config:?}").contains(CLIENT_SECRET));
    // GitHub's token answer, with and without expiring tokens.
    let grant = github::parse_grant(
        &GithubResponse {
            status: 200,
            body: json!({
                "access_token": "ghu_TESTONLY_a", "expires_in": 28800,
                "refresh_token": "ghr_TESTONLY_a", "refresh_token_expires_in": 15897600,
            }),
        },
        NOW,
    )
    .unwrap();
    assert_eq!(grant.access_expires_ms, Some(NOW + 28_800_000));
    assert_eq!(grant.refresh_expires_ms, Some(NOW + 15_897_600_000));
    assert!(!format!("{grant:?}").contains("TESTONLY"));
    let plain = github::parse_grant(
        &GithubResponse {
            status: 200,
            body: json!({ "access_token": "ghu_TESTONLY_b" }),
        },
        NOW,
    )
    .unwrap();
    assert_eq!((plain.access_expires_ms, plain.refresh), (None, None));
    assert!(
        github::parse_grant(
            &GithubResponse {
                status: 200,
                body: json!({ "error": "bad_verification_code" }),
            },
            NOW,
        )
        .is_err()
    );
}
