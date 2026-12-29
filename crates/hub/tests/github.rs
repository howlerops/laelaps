//! M6-001: the pull requests a cloud workspace's runner opens become links of their task and
//! notify once each. Over the real D1 schema (an in-memory SQLite with every migration): a
//! `Custom{pr_opened}` event appended to a thread of a workspace's sandbox machine is recorded in
//! `task_links` and gives one `pr_opened` notification job per pull request; a repeat records
//! and sends nothing; a link that is not `https://github.com/<owner>/<repo>/pull/<n>` for a repo
//! of the workspace is refused; `GET /v1/threads/{id}/links` lists the links to the thread's org
//! only.

use std::cell::RefCell;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hub::auth::Principal;
use hub::db::{Db, DbError, MIGRATIONS, Param, Role, Row};
use hub::github::{list, pr_opened, pull_url_ok, record};
use hub::notify::job::{Kind, Notification};
use hub::notify::service::collapse_batch;
use hub::workspace_do::credential::sandbox_machine_id;
use hub::workspaces::repos::{parse_repos, plan};
use protocol::turn_event::{Custom, Envelope, RunFinished, RunOutcome};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};

// ---- the harness: SQLite with every migration, as tests/workspace_repo.rs ----------------------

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

    fn sql(&self, sql: &str, params: &[&str]) {
        self.conn
            .borrow()
            .execute(sql, params_from_iter(params.iter()))
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    fn count_links(&self) -> i64 {
        self.conn
            .borrow()
            .query_row("SELECT count(*) FROM task_links", [], |row| row.get(0))
            .unwrap()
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

// ---- fixtures --------------------------------------------------------------------------------

const ORG: &str = "org_1";
const WORKSPACE: &str = "ws_1";
const THREAD: &str = "th_1";

/// An org with a cloud workspace made from acme/api and acme/web, and a thread on its sandbox
/// machine.
fn db() -> Fake {
    let db = Fake::new();
    db.sql(
        "INSERT INTO orgs (id, slug, name) VALUES (?, ?, ?)",
        &[ORG, "acme", "Acme"],
    );
    db.sql(
        "INSERT INTO orgs (id, slug, name) VALUES (?, ?, ?)",
        &["org_2", "other", "Other"],
    );
    let choices = parse_repos(Some(&json!([{"repo": "acme/api"}, {"repo": "acme/web"}])))
        .expect("repos parse");
    let planned =
        serde_json::to_string(&plan(&choices, "fix login", WORKSPACE, None).unwrap()).unwrap();
    db.sql(
        "INSERT INTO workspaces (id, org_id, name, kind, repos) VALUES (?, ?, ?, 'cloud', ?)",
        &[WORKSPACE, ORG, "fix login", &planned],
    );
    // Another workspace of the org, with another repo: its repo is not this thread's.
    let other = serde_json::to_string(
        &plan(
            &parse_repos(Some(&json!([{"repo": "acme/secret"}]))).unwrap(),
            "other",
            "ws_2",
            None,
        )
        .unwrap(),
    )
    .unwrap();
    db.sql(
        "INSERT INTO workspaces (id, org_id, name, kind, repos) VALUES (?, ?, ?, 'cloud', ?)",
        &["ws_2", ORG, "other", &other],
    );
    db.sql(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES (?, ?, ?)",
        &[THREAD, ORG, &sandbox_machine_id(ORG, WORKSPACE)],
    );
    db
}

fn pr_event(thread: &str, repo: &str, number: u64, url: &str) -> Envelope {
    let value = json!({
        "task_id": "tk_1", "repo": repo, "number": number, "url": url, "draft": true,
    });
    Envelope::new(
        thread,
        None,
        None,
        "2026-12-19T12:00:00.000Z",
        Custom {
            name: Custom::PR_OPENED.to_owned(),
            value: value.as_object().cloned().unwrap(),
        },
    )
}

fn pr(repo: &str, number: u64) -> Envelope {
    pr_event(
        THREAD,
        repo,
        number,
        &format!("https://github.com/{repo}/pull/{number}"),
    )
}

fn principal(org: &str, role: Role) -> Principal {
    Principal {
        user_id: "usr_1".to_owned(),
        device_id: "dev_1".to_owned(),
        org_id: org.to_owned(),
        role,
        display_name: "Ada".to_owned(),
        session_id: None,
    }
}

// ---- tests -----------------------------------------------------------------------------------

#[test]
fn each_pull_request_is_recorded_once_and_queues_one_pr_opened_notification() {
    let db = db();
    let finished = Envelope::new(
        THREAD,
        Some("tk_1".to_owned()),
        Some("run_1".to_owned()),
        "2026-12-19T11:59:59.000Z",
        RunFinished {
            outcome: RunOutcome::Success { stop_reason: None },
        },
    );
    let appended = [finished, pr("acme/api", 41), pr("acme/web", 7)];
    let jobs = block_on(record(&db, THREAD, &appended)).expect("record");

    assert_eq!(jobs.len(), 2, "one job per pull request");
    for (job, url) in jobs.iter().zip([
        "https://github.com/acme/api/pull/41",
        "https://github.com/acme/web/pull/7",
    ]) {
        assert_eq!(job.kind, Kind::PrOpened);
        assert_eq!(job.thread_id, THREAD);
        assert_eq!(job.task_id.as_deref(), Some("tk_1"));
        assert_eq!(job.link.as_deref(), Some(url));
    }
    assert_eq!(db.count_links(), 2);

    // Two pull requests of one task are two notifications: neither collapses nor replaces the
    // other at the push service, and the payload carries ids and a generic title only.
    assert_eq!(collapse_batch(&jobs), [true, true]);
    let first = Notification::new(jobs[0].clone());
    let second = Notification::new(jobs[1].clone());
    assert_ne!(first.topic(), second.topic());
    assert!(first.topic().len() <= 32);
    assert_eq!(
        first.payload(),
        json!({
            "kind": "pr_opened", "title": "Pull request opened",
            "thread_id": THREAD, "task_id": "tk_1",
        })
    );

    let links = block_on(list(&db, &principal(ORG, Role::Viewer), THREAD)).expect("list");
    assert_eq!(links["links"].as_array().unwrap().len(), 2);
    let link = &links["links"][0];
    assert_eq!(link["kind"], "pull_request");
    assert_eq!(link["url"], "https://github.com/acme/api/pull/41");
    assert_eq!(link["repo"], "acme/api");
    assert_eq!(link["number"], 41);
    assert_eq!(link["task_id"], "tk_1");
    assert!(link["created_at"].is_string());
}

#[test]
fn a_repeated_event_does_not_duplicate_the_link_or_the_notification() {
    let db = db();
    let first = block_on(record(&db, THREAD, &[pr("acme/api", 41)])).unwrap();
    assert_eq!(first.len(), 1);
    let again = block_on(record(&db, THREAD, &[pr("acme/api", 41)])).unwrap();
    assert!(again.is_empty(), "no second notification");
    let twice = block_on(record(&db, THREAD, &[pr("acme/web", 7), pr("acme/web", 7)])).unwrap();
    assert_eq!(
        twice.len(),
        1,
        "a batch with the same link twice notifies once"
    );
    assert_eq!(db.count_links(), 2);
}

#[test]
fn only_pull_request_links_of_the_workspaces_repos_are_stored() {
    let db = db();
    let refused = [
        // Not a repo of this thread's workspace (another workspace's, or nobody's).
        pr("acme/secret", 1),
        pr("evil/api", 1),
        // Not the pull request link of the repo and number it names.
        pr_event(THREAD, "acme/api", 2, "https://github.com/acme/web/pull/2"),
        pr_event(THREAD, "acme/api", 3, "https://github.com/acme/api/pull/4"),
        pr_event(
            THREAD,
            "acme/api",
            5,
            "https://evil.example/acme/api/pull/5",
        ),
        pr_event(THREAD, "acme/api", 6, "http://github.com/acme/api/pull/6"),
        pr_event(
            THREAD,
            "acme/api",
            7,
            "https://github.com/acme/api/issues/7",
        ),
        pr_event(
            THREAD,
            "acme/api",
            8,
            "https://github.com/acme/api/pull/8?x=1",
        ),
        pr_event(
            THREAD,
            "acme/api",
            9,
            "javascript:alert(1)//github.com/acme/api/pull/9",
        ),
        pr_event(THREAD, "acme/api", 0, "https://github.com/acme/api/pull/0"),
        pr_event(
            THREAD,
            "acme/../api",
            1,
            "https://github.com/acme/../api/pull/1",
        ),
        // For another thread than the one it was appended to.
        pr_event(
            "th_2",
            "acme/api",
            10,
            "https://github.com/acme/api/pull/10",
        ),
    ];
    let jobs = block_on(record(&db, THREAD, &refused)).unwrap();
    assert!(jobs.is_empty(), "{jobs:?}");
    assert_eq!(db.count_links(), 0, "nothing refused is stored");

    // GitHub's own spelling of the repo may differ in case from the plan's.
    let jobs = block_on(record(
        &db,
        THREAD,
        &[pr_event(
            THREAD,
            "Acme/API",
            11,
            "https://github.com/Acme/API/pull/11",
        )],
    ))
    .unwrap();
    assert_eq!(jobs.len(), 1);
}

#[test]
fn a_thread_on_another_machine_records_nothing() {
    let db = db();
    // A local machine's thread, and a thread of the other workspace's sandbox, in the same org.
    db.sql(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES (?, ?, ?)",
        &["th_local", ORG, "mch_laptop"],
    );
    db.sql(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES (?, ?, ?)",
        &["th_ws2", ORG, &sandbox_machine_id(ORG, "ws_2")],
    );
    let url = "https://github.com/acme/api/pull/41";
    for thread in ["th_local", "th_ws2", "th_unknown"] {
        let jobs = block_on(record(
            &db,
            thread,
            &[pr_event(thread, "acme/api", 41, url)],
        ))
        .unwrap();
        assert!(jobs.is_empty(), "{thread}");
    }
    // The other workspace's own repo is fine on its own thread.
    let jobs = block_on(record(
        &db,
        "th_ws2",
        &[pr_event(
            "th_ws2",
            "acme/secret",
            3,
            "https://github.com/acme/secret/pull/3",
        )],
    ))
    .unwrap();
    assert_eq!(jobs.len(), 1);
}

#[test]
fn events_that_are_not_pr_opened_cost_no_query_and_record_nothing() {
    let db = db();
    let other = Envelope::new(
        THREAD,
        None,
        None,
        "2026-12-19T12:00:00.000Z",
        Custom {
            name: "something_else".to_owned(),
            value: Default::default(),
        },
    );
    assert!(pr_opened(&other).is_none());
    let incomplete = Envelope::new(
        THREAD,
        None,
        None,
        "2026-12-19T12:00:00.000Z",
        Custom {
            name: Custom::PR_OPENED.to_owned(),
            value: json!({"repo": "acme/api"}).as_object().cloned().unwrap(),
        },
    );
    assert!(pr_opened(&incomplete).is_none());
    assert!(
        block_on(record(&db, THREAD, &[other, incomplete]))
            .unwrap()
            .is_empty()
    );
    assert_eq!(db.count_links(), 0);
}

#[test]
fn a_bad_task_id_is_not_stored() {
    let db = db();
    let mut event = pr("acme/api", 41);
    if let protocol::turn_event::Event::Custom(custom) = &mut event.event {
        custom
            .value
            .insert("task_id".to_owned(), json!("tk 1; DROP"));
    }
    let jobs = block_on(record(&db, THREAD, &[event])).unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].task_id, None);
    let links = block_on(list(&db, &principal(ORG, Role::Viewer), THREAD)).unwrap();
    assert_eq!(links["links"][0]["task_id"], Value::Null);
}

#[test]
fn links_are_listed_to_the_threads_org_only() {
    let db = db();
    block_on(record(&db, THREAD, &[pr("acme/api", 41)])).unwrap();
    let other = block_on(list(&db, &principal("org_2", Role::Owner), THREAD)).unwrap_err();
    assert_eq!(other.status, 404);
    let missing = block_on(list(&db, &principal(ORG, Role::Owner), "th_nope")).unwrap_err();
    assert_eq!(missing.status, 404);
    let none = block_on(list(&db, &principal(ORG, Role::Viewer), THREAD)).unwrap();
    assert_eq!(none["links"].as_array().unwrap().len(), 1);
}

#[test]
fn pull_url_ok_accepts_only_the_exact_github_pull_link() {
    assert!(pull_url_ok(
        "acme/api",
        41,
        "https://github.com/acme/api/pull/41"
    ));
    assert!(!pull_url_ok(
        "acme/api",
        41,
        "https://github.com/acme/api/pull/41/"
    ));
    assert!(!pull_url_ok(
        "acme/api",
        41,
        "https://github.com/acme/api/pull/410"
    ));
    assert!(!pull_url_ok("acme", 41, "https://github.com/acme/pull/41"));
    assert!(!pull_url_ok(
        "acme/api/x",
        41,
        "https://github.com/acme/api/x/pull/41"
    ));
    assert!(!pull_url_ok(
        "-acme/api",
        41,
        "https://github.com/-acme/api/pull/41"
    ));
}
