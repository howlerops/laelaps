//! M2-003i: Sign in with GitHub through the Laelaps GitHub App, beside email sign-in. Over the
//! real D1 schema (an in-memory SQLite with every migration) and a fake GitHub: the start (PKCE,
//! state, the allowlisted return, the per-IP limit, the purge), the callback's code trade with
//! the app's client id and secret, who may sign in (a linked member by GitHub's numeric id, a
//! young member by login, the owner on first use by GitHub's verified primary email matching
//! `SIGNIN_EMAIL`), refusals that create and change nothing, expired and reused states and codes,
//! the settings link, `503 not_configured`, and the options the app reads.
//!
//! Every id, login, address and token here is an obviously fake test value.

use std::cell::RefCell;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::github::{
    self, CODE_TTL_MS, GithubConfig, LINK_BY_LOGIN_MAX_AGE_MS, STATE_TTL_MS, SigninHttp,
    TokenExchange, s256_challenge,
};
use hub::auth::service::issue_member_session;
use hub::auth::{Principal, authenticate};
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::devices::limits::GITHUB_PER_IP_PER_MINUTE;
use hub::github::app::GithubResponse;
use hub::threads::ApiError;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000_000;
const ORIGIN: &str = "https://hub.example.test";
const CLIENT_ID: &str = "Iv1.testonlyfakeid";
const CLIENT_SECRET: &str = "testonly-fake-client-secret";
const OWNER_EMAIL: &str = "owner@example.test";
const GITHUB_CODE: &str = "gh-code-testonly";
const ACCESS_TOKEN: &str = "ghu_TESTONLYFAKEACCESS";
/// The app's PKCE verifier (RFC 7636 appendix B's example value).
const APP_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const APP_STATE: &str = "app-state-0001";
const IP: &str = "203.0.113.7";

// ---- the harness: SQLite with every migration, as tests/github_app.rs -------------------------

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

    fn count(&self, sql: &str) -> i64 {
        self.run_query(sql, &[]).expect("count")[0]["n"]
            .as_i64()
            .expect("count is an integer")
    }

    fn one(&self, sql: &str) -> Row {
        self.run_query(sql, &[])
            .expect("query")
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no row for {sql}"))
    }

    /// Every table's rows, for "nothing changed" checks.
    fn snapshot(&self) -> String {
        [
            "users",
            "orgs",
            "members",
            "devices",
            "sessions",
            "auth_bootstrap",
            "oauth_codes",
        ]
        .iter()
        .map(|table| {
            format!(
                "{table}: {:?}",
                self.run_query(&format!("SELECT * FROM {table} ORDER BY rowid"), &[])
                    .expect("snapshot")
            )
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

// ---- a fake GitHub ----------------------------------------------------------------------------

/// GitHub's OAuth trade and the two user reads, for one account.
struct FakeGithub {
    id: i64,
    login: &'static str,
    /// The `/user/emails` answer.
    emails: Value,
    /// The network fails on the trade.
    down: bool,
    trades: RefCell<Vec<TokenExchange>>,
    reads: RefCell<Vec<String>>,
}

impl FakeGithub {
    fn account(id: i64, login: &'static str) -> Self {
        Self {
            id,
            login,
            emails: json!([{ "email": "someone-else@example.test", "primary": true, "verified": true }]),
            down: false,
            trades: RefCell::new(Vec::new()),
            reads: RefCell::new(Vec::new()),
        }
    }

    fn with_primary(mut self, email: &str, verified: bool) -> Self {
        self.emails = json!([
            { "email": "other@example.test", "primary": false, "verified": true },
            { "email": email, "primary": true, "verified": verified },
        ]);
        self
    }
}

impl SigninHttp for FakeGithub {
    fn exchange(
        &self,
        request: &TokenExchange,
    ) -> impl Future<Output = Result<GithubResponse, String>> {
        self.trades.borrow_mut().push(request.clone());
        let answer = if self.down {
            Err("connection reset".to_owned())
        } else if request.client_id != CLIENT_ID || request.client_secret != CLIENT_SECRET {
            Ok(GithubResponse {
                status: 200,
                body: json!({ "error": "incorrect_client_credentials" }),
            })
        } else if request.code != GITHUB_CODE {
            Ok(GithubResponse {
                status: 200,
                body: json!({ "error": "bad_verification_code" }),
            })
        } else {
            Ok(GithubResponse {
                status: 200,
                body: json!({ "access_token": ACCESS_TOKEN, "token_type": "bearer", "scope": "" }),
            })
        };
        ready(answer)
    }

    fn get(
        &self,
        path: &str,
        access_token: &str,
    ) -> impl Future<Output = Result<GithubResponse, String>> {
        self.reads.borrow_mut().push(path.to_owned());
        assert_eq!(access_token, ACCESS_TOKEN, "the user token GitHub granted");
        let answer = match path {
            "/user" => GithubResponse {
                status: 200,
                body: json!({ "id": self.id, "login": self.login, "name": "Test Person" }),
            },
            "/user/emails" => GithubResponse {
                status: 200,
                body: self.emails.clone(),
            },
            _ => GithubResponse {
                status: 404,
                body: Value::Null,
            },
        };
        ready(Ok(answer))
    }
}

// ---- helpers ----------------------------------------------------------------------------------

fn config(signin_email: Option<&str>) -> GithubConfig {
    GithubConfig::new(Some(CLIENT_ID), Some(CLIENT_SECRET), ORIGIN, signin_email)
        .expect("configured")
}

fn callback_url() -> String {
    format!("{ORIGIN}/auth/github/callback")
}

fn start_query(redirect_uri: &str) -> Vec<(String, String)> {
    vec![
        ("redirect_uri".into(), redirect_uri.into()),
        ("code_challenge".into(), s256_challenge(APP_VERIFIER)),
        ("code_challenge_method".into(), "S256".into()),
        ("state".into(), APP_STATE.into()),
    ]
}

/// The query of a URL (after `?`), decoded.
fn query_of(url: &str) -> Vec<(String, String)> {
    github::parse_query(url.split_once('?').map(|(_, q)| q).unwrap_or(""))
}

fn get<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// A sign-in start: the GitHub URL.
fn start(db: &Fake, config: &GithubConfig, now: i64) -> String {
    block_on(github::authorize(
        db,
        config,
        &start_query(&callback_url()),
        Some(IP),
        now,
    ))
    .expect("start")
}

/// GitHub's redirect back to the hub for the start at `github_url`.
fn come_back(
    db: &Fake,
    config: &GithubConfig,
    gh: &FakeGithub,
    github_url: &str,
    now: i64,
) -> Result<String, ApiError> {
    let state = get(&query_of(github_url), "state")
        .expect("state")
        .to_owned();
    let query = vec![
        ("code".to_owned(), GITHUB_CODE.to_owned()),
        ("state".to_owned(), state),
    ];
    block_on(github::callback(db, config, gh, &query, now))
}

/// The app's return (`<origin>/#/auth/github?...`), as pairs.
fn app_return(location: &str) -> Vec<(String, String)> {
    let rest = location
        .strip_prefix(&format!("{ORIGIN}/#/auth/github?"))
        .unwrap_or_else(|| panic!("not the app's return: {location}"));
    github::parse_query(rest)
}

/// Start, GitHub, callback: the app's return.
fn sign_in_return(db: &Fake, config: &GithubConfig, gh: &FakeGithub) -> Vec<(String, String)> {
    let url = start(db, config, NOW);
    app_return(&come_back(db, config, gh, &url, NOW + 1_000).expect("callback"))
}

fn redeem(
    db: &Fake,
    code: &str,
    verifier: &str,
    caller: Option<&Principal>,
    now: i64,
) -> Result<(u16, Value), ApiError> {
    block_on(github::redeem(
        db,
        &json!({ "code": code, "code_verifier": verifier, "redirect_uri": callback_url() }),
        caller,
        now,
        "req_test",
    ))
}

fn seed_org(db: &Fake) {
    db.sql("INSERT INTO orgs (id, slug, name) VALUES ('org_t', 'test-org', 'Test org');");
}

/// A member, made `age_ms` before [`NOW`].
fn seed_member(
    db: &Fake,
    id: &str,
    role: &str,
    github_id: Option<i64>,
    login: Option<&str>,
    email: Option<&str>,
    age_ms: i64,
) {
    let created_secs = (NOW - age_ms) / 1000;
    let lit = |v: Option<&str>| v.map_or("NULL".to_owned(), |v| format!("'{v}'"));
    db.sql(&format!(
        "INSERT INTO users (id, github_id, github_login, email, display_name, created_at) VALUES \
         ('{id}', {}, {}, {}, '{id}', strftime('%Y-%m-%dT%H:%M:%fZ', {created_secs}, 'unixepoch')); \
         INSERT INTO members (org_id, user_id, role) VALUES ('org_t', '{id}', '{role}');",
        github_id.map_or("NULL".to_owned(), |i| i.to_string()),
        lit(login),
        lit(email),
    ));
}

fn session_of(db: &Fake, body: &Value) -> Principal {
    let token = body["token"].as_str().expect("a session token");
    block_on(authenticate(db, Some(&format!("Bearer {token}")), false)).expect("the session works")
}

fn audit_actions(db: &Fake) -> Vec<(String, Value)> {
    db.run_query(
        "SELECT action, detail_json FROM audit_log ORDER BY seq",
        &[],
    )
    .expect("audit")
    .iter()
    .map(|row| {
        (
            row["action"].as_str().unwrap().to_owned(),
            serde_json::from_str(row["detail_json"].as_str().unwrap()).unwrap(),
        )
    })
    .collect()
}

// ---- configuration and options ------------------------------------------------------------------

#[test]
fn missing_client_id_or_secret_is_503_not_configured() {
    for (id, secret) in [
        (None, Some(CLIENT_SECRET)),
        (Some(CLIENT_ID), None),
        (Some(" "), Some(CLIENT_SECRET)),
        (None, None),
    ] {
        let error = GithubConfig::new(id, secret, ORIGIN, Some(OWNER_EMAIL)).unwrap_err();
        assert_eq!((error.status, error.code), (503, "not_configured"));
        assert!(error.message.contains("GITHUB_APP_CLIENT_ID"));
    }
}

#[test]
fn config_and_trade_debug_hide_the_secret() {
    let config = config(Some(OWNER_EMAIL));
    let shown = format!("{config:?}");
    assert!(!shown.contains(CLIENT_SECRET) && !shown.contains(OWNER_EMAIL));
    let trade = TokenExchange {
        client_id: CLIENT_ID.into(),
        client_secret: CLIENT_SECRET.into(),
        code: GITHUB_CODE.into(),
        redirect_uri: callback_url(),
        code_verifier: APP_VERIFIER.into(),
    };
    let shown = format!("{trade:?}");
    assert!(!shown.contains(CLIENT_SECRET) && !shown.contains(GITHUB_CODE));
    assert!(!shown.contains(APP_VERIFIER));
    // The form GitHub takes carries all five, encoded.
    let form = trade.form();
    assert!(form.contains(&format!("client_secret={CLIENT_SECRET}")));
    assert!(
        form.contains("redirect_uri=https%3A%2F%2Fhub.example.test%2Fauth%2Fgithub%2Fcallback")
    );
}

#[test]
fn options_say_which_sign_ins_are_on_and_why_github_is_off() {
    assert_eq!(
        github::options(Some(OWNER_EMAIL), Ok(())),
        json!({ "email": true, "github": true })
    );
    assert_eq!(
        github::options(None, Err((github::GithubOff::NotConfigured, None))),
        json!({ "email": false, "github": false, "github_off": "not_configured" })
    );
    assert_eq!(
        github::options(
            Some(OWNER_EMAIL),
            Err((
                github::GithubOff::OtherAddress,
                Some("https://hub.example.test")
            ))
        ),
        json!({
            "email": true,
            "github": false,
            "github_off": "other_address",
            "github_url": "https://hub.example.test",
        })
    );
    assert_eq!(
        github::options(None, Err((github::GithubOff::SecretBlank, None)))["github_off"],
        json!("secret_blank")
    );
    assert_eq!(github::options(Some("  "), Ok(()))["email"], json!(false));
}

// ---- the Mac and phone apps --------------------------------------------------------------------

#[test]
fn a_sign_in_from_the_app_returns_to_the_app_and_is_worth_nothing_without_its_verifier() {
    let db = Fake::new();
    seed_org(&db);
    let config = config(Some(OWNER_EMAIL));
    seed_member(&db, "usr_a", "owner", Some(7), Some("ada"), None, 0);
    let gh = FakeGithub::account(7, "ada");
    let app = github::APP_CALLBACK;
    let url = block_on(github::authorize(
        &db,
        &config,
        &start_query(app),
        Some(IP),
        NOW,
    ))
    .expect("start");
    // GitHub itself still returns to the hub: the app's address is the hub's to know.
    assert_eq!(
        get(&query_of(&url), "redirect_uri"),
        Some(callback_url().as_str())
    );
    let back = come_back(&db, &config, &gh, &url, NOW + 1_000).expect("callback");
    let params = github::parse_query(
        back.strip_prefix(&format!("{app}?"))
            .unwrap_or_else(|| panic!("not the app: {back}")),
    );
    assert_eq!(get(&params, "state"), Some(APP_STATE));
    let code = get(&params, "code").expect("a code").to_owned();
    let trade = |verifier: &str, redirect_uri: &str| {
        block_on(github::redeem(
            &db,
            &json!({ "code": code, "code_verifier": verifier, "redirect_uri": redirect_uri }),
            None,
            NOW + 2_000,
            "req_test",
        ))
    };
    let (status, body) = trade(APP_VERIFIER, app).expect("a session");
    assert_eq!(status, 201);
    session_of(&db, &body);

    // Another app that took the address gets a code it cannot use.
    let url = block_on(github::authorize(
        &db,
        &config,
        &start_query(app),
        Some(IP),
        NOW,
    ))
    .expect("start");
    let back = come_back(&db, &config, &gh, &url, NOW + 1_000).expect("callback");
    let stolen = get(&query_of(&back), "code").expect("a code").to_owned();
    for (verifier, redirect_uri) in [(&"x".repeat(43)[..], app), (APP_VERIFIER, &callback_url())] {
        let error = block_on(github::redeem(
            &db,
            &json!({ "code": stolen, "code_verifier": verifier, "redirect_uri": redirect_uri }),
            None,
            NOW + 2_000,
            "req_test",
        ))
        .unwrap_err();
        assert_eq!(error.code, "invalid_grant");
    }
}

#[test]
fn only_the_apps_whole_address_is_allowed() {
    let db = Fake::new();
    for uri in [
        "dev.howlerops.laelaps://auth/github/x",
        "dev.howlerops.laelaps://auth/github?x=1",
        "dev.howlerops.laelaps.evil://auth/github",
        "https://evil.example/auth/github/callback",
    ] {
        let refused = block_on(github::authorize(
            &db,
            &config(None),
            &start_query(uri),
            Some(IP),
            NOW,
        ));
        assert_eq!(refused.unwrap_err().status, 400, "{uri}");
    }
}

// ---- the start --------------------------------------------------------------------------------

#[test]
fn start_sends_github_the_app_client_id_callback_state_and_s256_challenge() {
    let db = Fake::new();
    let config = config(Some(OWNER_EMAIL));
    let url = start(&db, &config, NOW);
    assert!(
        url.starts_with("https://github.com/login/oauth/authorize?"),
        "{url}"
    );
    let query = query_of(&url);
    assert_eq!(get(&query, "client_id"), Some(CLIENT_ID));
    assert_eq!(get(&query, "redirect_uri"), Some(callback_url().as_str()));
    assert_eq!(get(&query, "code_challenge_method"), Some("S256"));
    assert_eq!(get(&query, "allow_signup"), Some("false"));
    let state = get(&query, "state").unwrap();
    assert!(state.starts_with("ost_") && state.len() == 68, "{state}");
    // The hub's own challenge, not the app's.
    let challenge = get(&query, "code_challenge").unwrap();
    assert_eq!(challenge.len(), 43);
    assert_ne!(challenge, s256_challenge(APP_VERIFIER));

    // Only the state's hash is stored, with the app's half of the request.
    let row = db.one("SELECT * FROM oauth_requests");
    assert_ne!(row["state_hash"], json!(state));
    assert_eq!(row["state_hash"].as_str().unwrap().len(), 64);
    assert_eq!(row["app_redirect_uri"], json!(callback_url()));
    assert_eq!(row["app_challenge"], json!(s256_challenge(APP_VERIFIER)));
    assert_eq!(row["app_state"], json!(APP_STATE));
    assert_eq!(row["link_user_id"], Value::Null);
    assert_eq!(row["expires_at_ms"], json!(NOW + STATE_TTL_MS));
    assert_eq!(
        s256_challenge(row["github_verifier"].as_str().unwrap()),
        challenge
    );
}

#[test]
fn start_refuses_a_bad_request_and_stores_nothing() {
    let db = Fake::new();
    let config = config(Some(OWNER_EMAIL));
    let mut cases = vec![
        start_query("https://evil.example.test/auth/github/callback"),
        start_query("http://127.0.0.1:8080/callback"),
        start_query(&format!("{ORIGIN}/auth/github/callback/x")),
    ];
    let mut plain = start_query(&callback_url());
    plain[2].1 = "plain".into();
    cases.push(plain);
    let mut short = start_query(&callback_url());
    short[1].1 = "abc".into();
    cases.push(short);
    let mut no_state = start_query(&callback_url());
    no_state.remove(3);
    cases.push(no_state);
    let mut odd_state = start_query(&callback_url());
    odd_state[3].1 = "has spaces in it".into();
    cases.push(odd_state);
    for query in cases {
        let error = block_on(github::authorize(&db, &config, &query, Some(IP), NOW)).unwrap_err();
        assert_eq!(
            (error.status, error.code),
            (400, "invalid_request"),
            "{query:?}"
        );
    }
    assert_eq!(db.count("SELECT count(*) AS n FROM oauth_requests"), 0);
}

#[test]
fn starts_are_limited_per_ip_and_purge_expired_rows() {
    let db = Fake::new();
    let config = config(Some(OWNER_EMAIL));
    for _ in 0..GITHUB_PER_IP_PER_MINUTE {
        start(&db, &config, NOW);
    }
    let error = block_on(github::authorize(
        &db,
        &config,
        &start_query(&callback_url()),
        Some(IP),
        NOW + 1_000,
    ))
    .unwrap_err();
    assert_eq!((error.status, error.code), (429, "rate_limited"));
    assert!(hub::devices::limits::retry_after(&error).is_some_and(|s| s > 0));
    // Another address is not held back; the same one is again a minute later.
    block_on(github::authorize(
        &db,
        &config,
        &start_query(&callback_url()),
        Some("198.51.100.9"),
        NOW + 1_000,
    ))
    .expect("another IP");
    assert_eq!(db.count("SELECT count(*) AS n FROM oauth_requests"), 11);
    // A start after the states expired purges them (and expired codes).
    start(&db, &config, NOW + STATE_TTL_MS + 60_001);
    assert_eq!(db.count("SELECT count(*) AS n FROM oauth_requests"), 1);
}

// ---- who may sign in --------------------------------------------------------------------------

#[test]
fn a_linked_member_signs_in_and_the_code_is_traded_with_the_app_credentials() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "admin",
        Some(1001),
        Some("octo-cat"),
        None,
        400 * 86_400_000,
    );
    let config = config(Some(OWNER_EMAIL));
    let gh = FakeGithub::account(1001, "octo-cat");

    let url = start(&db, &config, NOW);
    let hub_challenge = get(&query_of(&url), "code_challenge").unwrap().to_owned();
    let back = app_return(&come_back(&db, &config, &gh, &url, NOW + 1_000).unwrap());
    assert_eq!(get(&back, "state"), Some(APP_STATE));
    assert_eq!(get(&back, "error"), None);
    let code = get(&back, "code").unwrap().to_owned();
    assert!(code.starts_with("oac_"));

    // GitHub got the app's client id and secret, the hub's callback and the hub's verifier.
    let trades = gh.trades.borrow();
    assert_eq!(trades.len(), 1);
    assert_eq!(trades[0].client_id, CLIENT_ID);
    assert_eq!(trades[0].client_secret, CLIENT_SECRET);
    assert_eq!(trades[0].code, GITHUB_CODE);
    assert_eq!(trades[0].redirect_uri, callback_url());
    assert_eq!(s256_challenge(&trades[0].code_verifier), hub_challenge);
    // A linked member needs no email read.
    assert_eq!(*gh.reads.borrow(), vec!["/user".to_owned()]);
    // Only the code's hash is stored.
    assert_eq!(
        db.count(&format!(
            "SELECT count(*) AS n FROM oauth_codes WHERE code_hash = '{code}'"
        )),
        0
    );

    let (status, body) = redeem(&db, &code, APP_VERIFIER, None, NOW + 2_000).expect("redeem");
    assert_eq!(status, 201);
    assert_eq!(body["role"], json!("admin"));
    assert_eq!(body["user"]["id"], json!("usr_a"));
    assert_eq!(body["org"]["id"], json!("org_t"));
    let session = session_of(&db, &body);
    assert_eq!(
        (
            session.user_id.as_str(),
            session.org_id.as_str(),
            session.role
        ),
        ("usr_a", "org_t", Role::Admin)
    );
    let audit = audit_actions(&db);
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].0, "auth.github.signin");
    assert_eq!(audit[0].1["github_login"], json!("octo-cat"));
    assert_eq!(audit[0].1["by"], json!("github_id"));
    // Nothing secret in the audit row.
    let raw = db.one("SELECT detail_json FROM audit_log")["detail_json"].to_string();
    assert!(!raw.contains(&code) && !raw.contains(ACCESS_TOKEN) && !raw.contains(CLIENT_SECRET));
}

#[test]
fn a_renamed_account_keeps_its_member_by_numeric_id() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "member",
        Some(1001),
        Some("octo-cat"),
        None,
        400 * 86_400_000,
    );
    // Someone else took the old name meanwhile... in the hub, a stale holder of the new name.
    seed_member(
        &db,
        "usr_b",
        "member",
        None,
        Some("octo-renamed"),
        None,
        400 * 86_400_000,
    );
    let config = config(None);
    let back = sign_in_return(&db, &config, &FakeGithub::account(1001, "octo-renamed"));
    let (_, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .expect("redeem");
    assert_eq!(body["user"]["id"], json!("usr_a"));
    let a = db.one("SELECT github_login FROM users WHERE id = 'usr_a'");
    assert_eq!(a["github_login"], json!("octo-renamed"));
    let b = db.one("SELECT github_login FROM users WHERE id = 'usr_b'");
    assert_eq!(
        b["github_login"],
        Value::Null,
        "the login moved with its account"
    );
}

#[test]
fn a_renamed_login_with_another_numeric_id_is_refused() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "owner",
        Some(1001),
        Some("octo-cat"),
        Some(OWNER_EMAIL),
        0,
    );
    let config = config(Some(OWNER_EMAIL));
    let before = db.snapshot();
    // Someone registered the login "octo-cat" on another account (id 9999).
    let back = sign_in_return(&db, &config, &FakeGithub::account(9999, "octo-cat"));
    assert_eq!(get(&back, "error"), Some("access_denied"));
    assert_eq!(get(&back, "state"), Some(APP_STATE));
    assert_eq!(get(&back, "code"), None);
    assert_eq!(db.snapshot(), before, "nothing created or changed");

    // Even with the owner's address verified on it, an owner already linked to another account
    // is not taken over.
    let other = FakeGithub::account(9999, "octo-cat").with_primary(OWNER_EMAIL, true);
    let back = sign_in_return(&db, &config, &other);
    assert_eq!(get(&back, "error"), Some("access_denied"));
    assert_eq!(db.snapshot(), before);
}

#[test]
fn a_young_member_with_only_a_login_is_linked_once_an_old_one_is_not() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_young",
        "member",
        None,
        Some("new-dev"),
        None,
        86_400_000,
    );
    seed_member(
        &db,
        "usr_old",
        "member",
        None,
        Some("old-dev"),
        None,
        LINK_BY_LOGIN_MAX_AGE_MS + 86_400_000,
    );
    let config = config(None);

    let back = sign_in_return(&db, &config, &FakeGithub::account(5005, "New-Dev"));
    let (_, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .expect("redeem");
    assert_eq!(body["user"]["id"], json!("usr_young"));
    assert_eq!(
        db.one("SELECT github_id FROM users WHERE id = 'usr_young'")["github_id"],
        json!(5005)
    );
    let audit = audit_actions(&db);
    assert_eq!(audit[1].0, "auth.github.link");
    assert_eq!(audit[1].1["by"], json!("login"));

    let before = db.snapshot();
    let back = sign_in_return(&db, &config, &FakeGithub::account(6006, "old-dev"));
    assert_eq!(get(&back, "error"), Some("access_denied"));
    assert_eq!(db.snapshot(), before);
}

#[test]
fn the_owner_signs_in_first_by_github_verified_primary_email_and_the_login_is_linked() {
    let db = Fake::new();
    seed_org(&db);
    // The owner signed in by email before: an email, no GitHub.
    seed_member(
        &db,
        "usr_owner",
        "owner",
        None,
        None,
        Some(OWNER_EMAIL),
        30 * 86_400_000,
    );
    let config = config(Some("  Owner@Example.TEST "));
    let gh = FakeGithub::account(2002, "owner-gh").with_primary("OWNER@example.test", true);

    let back = sign_in_return(&db, &config, &gh);
    assert_eq!(
        *gh.reads.borrow(),
        vec!["/user".to_owned(), "/user/emails".to_owned()]
    );
    let user = db.one("SELECT github_id, github_login FROM users WHERE id = 'usr_owner'");
    assert_eq!(user["github_id"], json!(2002));
    assert_eq!(user["github_login"], json!("owner-gh"));
    let (status, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .expect("redeem");
    assert_eq!((status, &body["role"]), (201, &json!("owner")));
    assert_eq!(session_of(&db, &body).user_id, "usr_owner");
    let audit = audit_actions(&db);
    assert_eq!(
        audit.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(),
        vec!["auth.github.signin", "auth.github.link"]
    );
    assert_eq!(audit[1].1["by"], json!("email"));
    assert_eq!(db.count("SELECT count(*) AS n FROM users"), 1);

    // From now on the account is found by its numeric id, with no email read.
    let gh = FakeGithub::account(2002, "owner-gh");
    let back = sign_in_return(&db, &config, &gh);
    assert!(get(&back, "code").is_some());
    assert_eq!(*gh.reads.borrow(), vec!["/user".to_owned()]);
}

#[test]
fn on_an_empty_hub_the_owner_email_makes_the_org_through_the_bootstrap_claim() {
    let db = Fake::new();
    let config = config(Some(OWNER_EMAIL));
    let gh = FakeGithub::account(2002, "owner-gh").with_primary(OWNER_EMAIL, true);
    let back = sign_in_return(&db, &config, &gh);
    let (status, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .expect("redeem");
    assert_eq!((status, &body["role"]), (201, &json!("owner")));
    assert_eq!(db.count("SELECT count(*) AS n FROM auth_bootstrap"), 1);
    assert_eq!(db.count("SELECT count(*) AS n FROM orgs"), 1);
    let user = db.one("SELECT email, github_id, github_login FROM users");
    assert_eq!(user["email"], json!(OWNER_EMAIL));
    assert_eq!(user["github_id"], json!(2002));
    assert_eq!(audit_actions(&db)[1].1["by"], json!("email_created"));
}

#[test]
fn an_unverified_or_other_email_or_no_signin_email_is_refused_with_nothing_created() {
    let cases: Vec<(Option<&str>, FakeGithub)> = vec![
        // The address is right but GitHub has not verified it.
        (
            Some(OWNER_EMAIL),
            FakeGithub::account(3003, "stranger").with_primary(OWNER_EMAIL, false),
        ),
        // Another address.
        (
            Some(OWNER_EMAIL),
            FakeGithub::account(3003, "stranger").with_primary("x@example.test", true),
        ),
        // The owner's address verified, but not the primary one.
        (Some(OWNER_EMAIL), {
            let mut gh = FakeGithub::account(3003, "stranger");
            gh.emails = json!([
                { "email": "x@example.test", "primary": true, "verified": true },
                { "email": OWNER_EMAIL, "primary": false, "verified": true },
            ]);
            gh
        }),
        // GitHub would not show the emails (the permission is off).
        (Some(OWNER_EMAIL), {
            let mut gh = FakeGithub::account(3003, "stranger");
            gh.emails = json!({ "message": "Resource not accessible by integration" });
            gh
        }),
        // The hub has no SIGNIN_EMAIL.
        (
            None,
            FakeGithub::account(3003, "stranger").with_primary(OWNER_EMAIL, true),
        ),
    ];
    for (signin_email, gh) in cases {
        // Both an empty hub and one with an owner: nothing is made or changed.
        for seeded in [false, true] {
            let db = Fake::new();
            if seeded {
                seed_org(&db);
                seed_member(&db, "usr_owner", "owner", None, None, Some(OWNER_EMAIL), 0);
            }
            let before = db.snapshot();
            let back = sign_in_return(&db, &config(signin_email), &gh);
            assert_eq!(
                get(&back, "error"),
                Some("access_denied"),
                "{signin_email:?}"
            );
            assert_eq!(get(&back, "code"), None);
            assert_eq!(db.snapshot(), before);
            assert_eq!(db.count("SELECT count(*) AS n FROM audit_log"), 0);
        }
    }
}

#[test]
fn a_member_with_no_org_left_is_refused() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "member",
        Some(1001),
        Some("octo-cat"),
        None,
        0,
    );
    db.sql("DELETE FROM members WHERE user_id = 'usr_a';");
    let back = sign_in_return(&db, &config(None), &FakeGithub::account(1001, "octo-cat"));
    assert_eq!(get(&back, "error"), Some("access_denied"));
}

// ---- the callback's failures ------------------------------------------------------------------

#[test]
fn an_expired_or_used_or_unknown_state_is_a_plain_400() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "member",
        Some(1001),
        Some("octo-cat"),
        None,
        0,
    );
    let config = config(None);
    let gh = FakeGithub::account(1001, "octo-cat");

    let url = start(&db, &config, NOW);
    let error = come_back(&db, &config, &gh, &url, NOW + STATE_TTL_MS + 1).unwrap_err();
    assert_eq!((error.status, error.code), (400, "invalid_request"));
    assert!(
        gh.trades.borrow().is_empty(),
        "no code trade for an expired state"
    );

    let url = start(&db, &config, NOW);
    come_back(&db, &config, &gh, &url, NOW + 1_000).expect("first use");
    let error = come_back(&db, &config, &gh, &url, NOW + 2_000).unwrap_err();
    assert_eq!(error.status, 400, "a state is single use");

    for state in ["", "ost_unknown", "nope"] {
        let query = vec![
            ("code".to_owned(), GITHUB_CODE.to_owned()),
            ("state".to_owned(), state.to_owned()),
        ];
        let error = block_on(github::callback(&db, &config, &gh, &query, NOW)).unwrap_err();
        assert_eq!(error.status, 400);
    }
}

#[test]
fn a_decline_at_github_or_github_failing_goes_back_to_the_app_as_an_error() {
    let db = Fake::new();
    let config = config(Some(OWNER_EMAIL));

    let url = start(&db, &config, NOW);
    let state = get(&query_of(&url), "state").unwrap().to_owned();
    let query = vec![
        ("error".to_owned(), "access_denied".to_owned()),
        ("state".to_owned(), state),
    ];
    let gh = FakeGithub::account(1, "x");
    let back = app_return(&block_on(github::callback(&db, &config, &gh, &query, NOW)).unwrap());
    assert_eq!(get(&back, "error"), Some("access_denied"));
    assert_eq!(get(&back, "state"), Some(APP_STATE));

    let mut down = FakeGithub::account(1, "x");
    down.down = true;
    let back = sign_in_return(&db, &config, &down);
    assert_eq!(get(&back, "error"), Some("server_error"));

    // A wrong client secret: GitHub grants no token.
    let wrong = GithubConfig::new(Some(CLIENT_ID), Some("wrong-secret"), ORIGIN, None).unwrap();
    let back = sign_in_return(&db, &wrong, &FakeGithub::account(1, "x"));
    assert_eq!(get(&back, "error"), Some("server_error"));
    assert_eq!(db.count("SELECT count(*) AS n FROM users"), 0);
}

// ---- the code ---------------------------------------------------------------------------------

#[test]
fn a_code_needs_the_app_verifier_is_single_use_and_expires() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_a",
        "member",
        Some(1001),
        Some("octo-cat"),
        None,
        0,
    );
    let config = config(None);
    let gh = FakeGithub::account(1001, "octo-cat");

    // A wrong verifier fails and burns the code.
    let back = sign_in_return(&db, &config, &gh);
    let code = get(&back, "code").unwrap().to_owned();
    let wrong = "x".repeat(43);
    let error = redeem(&db, &code, &wrong, None, NOW + 2_000).unwrap_err();
    assert_eq!((error.status, error.code), (400, "invalid_grant"));
    let error = redeem(&db, &code, APP_VERIFIER, None, NOW + 2_000).unwrap_err();
    assert_eq!(error.code, "invalid_grant", "burned");

    // Used once only.
    let back = sign_in_return(&db, &config, &gh);
    let code = get(&back, "code").unwrap().to_owned();
    redeem(&db, &code, APP_VERIFIER, None, NOW + 2_000).expect("first");
    let error = redeem(&db, &code, APP_VERIFIER, None, NOW + 3_000).unwrap_err();
    assert_eq!(error.code, "invalid_grant");

    // Expired.
    let back = sign_in_return(&db, &config, &gh);
    let code = get(&back, "code").unwrap().to_owned();
    let error = redeem(
        &db,
        &code,
        APP_VERIFIER,
        None,
        NOW + 1_000 + CODE_TTL_MS + 1,
    )
    .unwrap_err();
    assert_eq!(error.code, "invalid_grant");

    // A malformed verifier or a missing field.
    let error = redeem(&db, "oac_x", "short", None, NOW).unwrap_err();
    assert_eq!(error.code, "invalid_grant");
    let error = block_on(github::redeem(
        &db,
        &json!({ "code": "oac_x" }),
        None,
        NOW,
        "r",
    ))
    .unwrap_err();
    assert_eq!(error.code, "invalid_request");
}

// ---- linking from settings ----------------------------------------------------------------------

fn member_session(db: &Fake, user_id: &str) -> Principal {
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
    session_of(db, &session.to_json())
}

fn link_start(db: &Fake, config: &GithubConfig, caller: &Principal) -> String {
    let body = json!({
        "redirect_uri": callback_url(),
        "code_challenge": s256_challenge(APP_VERIFIER),
        "code_challenge_method": "S256",
        "state": APP_STATE,
    });
    let answer =
        block_on(github::link_start(db, config, caller, &body, Some(IP), NOW)).expect("link start");
    answer["url"].as_str().expect("url").to_owned()
}

#[test]
fn a_member_links_github_from_settings_only_with_their_own_session() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(&db, "usr_m", "member", None, None, None, 0);
    seed_member(&db, "usr_x", "member", None, None, None, 0);
    let config = config(None);
    let me = member_session(&db, "usr_m");
    let someone = member_session(&db, "usr_x");
    let gh = FakeGithub::account(7007, "member-gh");

    let url = link_start(&db, &config, &me);
    let back = app_return(&come_back(&db, &config, &gh, &url, NOW + 1_000).unwrap());
    assert_eq!(get(&back, "intent"), Some("link"));
    let code = get(&back, "code").unwrap().to_owned();
    // The callback links nothing by itself.
    assert_eq!(
        db.one("SELECT github_id FROM users WHERE id = 'usr_m'")["github_id"],
        Value::Null
    );
    // Without the starter's session (or with someone else's) the code is refused and burned.
    let error = redeem(&db, &code, APP_VERIFIER, Some(&someone), NOW + 2_000).unwrap_err();
    assert_eq!(error.code, "invalid_grant");
    assert_eq!(
        db.one("SELECT github_id FROM users WHERE id = 'usr_x'")["github_id"],
        Value::Null
    );

    let url = link_start(&db, &config, &me);
    let back = app_return(&come_back(&db, &config, &gh, &url, NOW + 1_000).unwrap());
    let code = get(&back, "code").unwrap().to_owned();
    let (status, body) = redeem(&db, &code, APP_VERIFIER, Some(&me), NOW + 2_000).expect("link");
    assert_eq!(status, 200);
    assert_eq!(body, json!({ "linked": true, "github_login": "member-gh" }));
    let user = db.one("SELECT github_id, github_login FROM users WHERE id = 'usr_m'");
    assert_eq!(
        (user["github_id"].clone(), user["github_login"].clone()),
        (json!(7007), json!("member-gh"))
    );
    assert!(
        audit_actions(&db)
            .iter()
            .any(|(a, d)| a == "auth.github.link" && d["by"] == json!("settings"))
    );

    // Now that member signs in with GitHub.
    let back = sign_in_return(&db, &config, &gh);
    let (_, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .expect("sign in");
    assert_eq!(body["user"]["id"], json!("usr_m"));

    // The same GitHub account cannot be linked to another member.
    let url = link_start(&db, &config, &someone);
    let back = app_return(&come_back(&db, &config, &gh, &url, NOW + 1_000).unwrap());
    assert_eq!(get(&back, "error"), Some("already_linked"));
}

#[test]
fn a_link_start_needs_the_allowed_return_and_counts_against_the_limit() {
    let db = Fake::new();
    seed_org(&db);
    seed_member(&db, "usr_m", "member", None, None, None, 0);
    let config = config(None);
    let me = member_session(&db, "usr_m");
    let error = block_on(github::link_start(
        &db,
        &config,
        &me,
        &json!({ "redirect_uri": "https://evil.example.test/x", "code_challenge": s256_challenge(APP_VERIFIER), "code_challenge_method": "S256", "state": APP_STATE }),
        Some(IP),
        NOW,
    ))
    .unwrap_err();
    assert_eq!(error.status, 400);
    for _ in 0..GITHUB_PER_IP_PER_MINUTE {
        link_start(&db, &config, &me);
    }
    let body = json!({
        "redirect_uri": callback_url(),
        "code_challenge": s256_challenge(APP_VERIFIER),
        "code_challenge_method": "S256",
        "state": APP_STATE,
    });
    let error = block_on(github::link_start(&db, &config, &me, &body, Some(IP), NOW)).unwrap_err();
    assert_eq!(error.status, 429);
}

// ---- invites (AUTH-010) -----------------------------------------------------------------------

const DAY: i64 = 24 * 60 * 60 * 1000;

/// An open invite to `org_t` by the admin `usr_ada`, made `age_ms` before [`NOW`].
fn seed_invite(db: &Fake, id: &str, login: &str, github_id: Option<i64>, role: &str, age_ms: i64) {
    let made = NOW - age_ms;
    let github_id = github_id.map_or("NULL".to_owned(), |i| i.to_string());
    db.sql(&format!(
        "INSERT INTO org_invites (id, org_id, github_login, github_id, role, invited_by_user_id, \
         created_at_ms, expires_at_ms) VALUES ('{id}', 'org_t', '{login}', {github_id}, '{role}', \
         'usr_ada', {made}, {});",
        made + 14 * DAY,
    ));
}

fn org_with_ada() -> Fake {
    let db = Fake::new();
    seed_org(&db);
    seed_member(
        &db,
        "usr_ada",
        "admin",
        Some(1),
        Some("ada"),
        None,
        30 * DAY,
    );
    db
}

#[test]
fn an_invited_github_account_joins_by_signing_in_and_signs_in_again_as_the_same_person() {
    let db = org_with_ada();
    // The login was renamed since the invite: the numeric id decides.
    seed_invite(&db, "inv_1", "old-name", Some(2002), "admin", 10 * DAY);
    let gh = FakeGithub::account(2002, "New-Name");
    let back = sign_in_return(&db, &config(None), &gh);
    let (status, body) = redeem(
        &db,
        get(&back, "code").expect("a code"),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .unwrap();
    assert_eq!(status, 201);
    assert_eq!(body["role"], "admin");
    assert_eq!(body["org"]["id"], "org_t");
    assert_eq!(body["user"]["display_name"], "Test Person");
    let who = session_of(&db, &body);
    let row = db.one("SELECT accepted_at_ms, accepted_user_id FROM org_invites");
    assert_eq!(row["accepted_user_id"], json!(who.user_id));
    assert_eq!(row["accepted_at_ms"], json!(NOW + 1_000));
    let actions = audit_actions(&db);
    let joined = actions.iter().find(|(action, _)| action == "member.join");
    assert_eq!(
        joined.expect("audited").1,
        json!({ "github_login": "New-Name", "role": "admin", "invited_by": "usr_ada" })
    );

    // Again: the same person, no second one.
    let back = sign_in_return(&db, &config(None), &gh);
    let (_, again) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .unwrap();
    assert_eq!(again["user"]["id"], json!(who.user_id));
    assert_eq!(db.count("SELECT count(*) AS n FROM users"), 2);
}

#[test]
fn an_invite_lets_in_only_the_account_it_names_while_it_is_open() {
    let refused = |db: &Fake, gh: &FakeGithub, why: &str| {
        let before = db.snapshot();
        let back = sign_in_return(db, &config(None), gh);
        assert_eq!(get(&back, "error"), Some("access_denied"), "{why}");
        assert_eq!(db.snapshot(), before, "{why}");
    };
    // The login was taken over by another account.
    let db = org_with_ada();
    seed_invite(&db, "inv_1", "keith", Some(2002), "member", 0);
    refused(&db, &FakeGithub::account(3003, "keith"), "another id");
    // Without an id the login decides, for a week.
    let db = org_with_ada();
    seed_invite(&db, "inv_1", "keith", None, "member", 8 * DAY);
    refused(&db, &FakeGithub::account(2002, "keith"), "an old login");
    let db = org_with_ada();
    seed_invite(&db, "inv_1", "keith", None, "member", 6 * DAY);
    let back = sign_in_return(&db, &config(None), &FakeGithub::account(2002, "Keith"));
    assert!(get(&back, "code").is_some(), "a young login");
    // Expired, taken back, or by somebody who is no admin here any more.
    for (sql, why) in [
        ("UPDATE org_invites SET expires_at_ms = 1", "expired"),
        ("UPDATE org_invites SET revoked_at_ms = 1", "taken back"),
        ("UPDATE members SET role = 'member'", "a demoted inviter"),
        ("DELETE FROM members", "an inviter who left"),
    ] {
        let db = org_with_ada();
        seed_invite(&db, "inv_1", "keith", Some(2002), "member", 0);
        db.sql(sql);
        refused(&db, &FakeGithub::account(2002, "keith"), why);
    }
}

#[test]
fn somebody_removed_earlier_comes_back_as_the_same_person_and_a_member_keeps_their_role() {
    let db = org_with_ada();
    seed_member(
        &db,
        "usr_k",
        "member",
        Some(2002),
        Some("keith"),
        None,
        30 * DAY,
    );
    db.sql("DELETE FROM members WHERE user_id = 'usr_k';");
    seed_invite(&db, "inv_1", "keith", Some(2002), "admin", 0);
    let gh = FakeGithub::account(2002, "keith");
    let back = sign_in_return(&db, &config(None), &gh);
    let (_, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .unwrap();
    assert_eq!(
        (&body["user"]["id"], &body["role"]),
        (&json!("usr_k"), &json!("admin"))
    );

    // An invite that was made meanwhile changes nothing for a member.
    db.sql("UPDATE members SET role = 'viewer' WHERE user_id = 'usr_k';");
    seed_invite(&db, "inv_2", "keith", Some(2002), "owner", 0);
    let back = sign_in_return(&db, &config(None), &gh);
    let (_, body) = redeem(
        &db,
        get(&back, "code").unwrap(),
        APP_VERIFIER,
        None,
        NOW + 2_000,
    )
    .unwrap();
    assert_eq!(body["role"], "viewer");
}
