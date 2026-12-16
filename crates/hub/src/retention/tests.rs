//! Native tests of the retention routes and the sweep over the real migrations (the HTTP
//! surface and the Thread DO are `tests/retention.rs`).

use std::cell::RefCell;

use serde_json::{Value, json};

use super::{Pruner, SWEEP_PAGE, gate, handle, sweep_page};
use crate::auth::Principal;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};
use crate::auth::service::issue_session;
use crate::db::{Db, Param};
use crate::threads::{ApiError, DAY_MS};

fn session(db: &Fake, owner: &Principal, role: &str) -> String {
    let body = json!({ "role": role, "display_name": role });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

fn call(db: &Fake, bearer: &str, method: &str, body: Value) -> Result<(u16, Value), ApiError> {
    block_on(async {
        let (caller, _) = gate(db, Some(bearer), false, method, "/v1/retention").await?;
        handle(db, &caller, method, &body, "req_x").await
    })
}

#[test]
fn viewers_read_admins_set_and_the_change_is_audited() {
    let db = Fake::new();
    let owner = seed_org(&db, "org_a", "usr_owner");
    let admin = session(&db, &owner, "admin");
    let member = session(&db, &owner, "member");

    let (status, periods) = call(&db, &member, "GET", Value::Null).expect("get");
    assert_eq!(status, 200);
    assert_eq!(
        periods,
        json!({ "event_retention_days": 90, "terminal_retention_days": 30 })
    );

    let error = call(&db, &member, "PUT", json!({ "event_retention_days": 7 })).expect_err("403");
    assert_eq!(error.status, 403);

    for bad in [
        json!({}),
        json!({ "event_retention_days": 0 }),
        json!({ "event_retention_days": 3651 }),
        json!({ "terminal_retention_days": "30" }),
        json!({ "keep_forever": true }),
        json!([1]),
    ] {
        let error = call(&db, &admin, "PUT", bad.clone()).expect_err("400");
        assert_eq!(error.status, 400, "{bad}");
    }

    let (status, after) =
        call(&db, &admin, "PUT", json!({ "event_retention_days": 14 })).expect("set");
    assert_eq!(status, 200);
    assert_eq!(
        after,
        json!({ "event_retention_days": 14, "terminal_retention_days": 30 })
    );
    let audit = block_on(db.query(
        "SELECT detail_json FROM audit_log WHERE action = 'org.retention.set'",
        &[],
    ))
    .expect("audit");
    assert_eq!(audit.len(), 1);
    let detail: Value =
        serde_json::from_str(audit[0]["detail_json"].as_str().expect("detail")).expect("json");
    assert_eq!(detail["before"]["event_retention_days"], 90);
    assert_eq!(detail["after"]["event_retention_days"], 14);
}

/// Records each call and answers from a script by thread id.
#[derive(Default)]
struct Script(RefCell<Vec<(String, u64, u64)>>);

impl Pruner for Script {
    async fn prune(
        &self,
        thread_id: &str,
        events_ttl_ms: u64,
        terminal_ttl_ms: u64,
    ) -> Result<(u16, Value), ApiError> {
        self.0
            .borrow_mut()
            .push((thread_id.to_owned(), events_ttl_ms, terminal_ttl_ms));
        match thread_id {
            id if id.ends_with("gone") => Ok((404, json!({}))),
            id if id.ends_with("broken") => Err(ApiError::internal("down")),
            id if id.ends_with("busy") => Ok((503, json!({}))),
            _ => Ok((200, json!({ "pruned_events": 3, "cleared_terminal": 1 }))),
        }
    }
}

fn host(db: &Fake, thread_id: &str, org_id: &str) {
    block_on(db.execute(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES (?, ?, 'mch_1')",
        &[thread_id.into(), org_id.into()],
    ))
    .expect("host");
}

fn cursor(db: &Fake) -> String {
    let rows = block_on(db.query(
        "SELECT after_thread_id FROM retention_sweep WHERE id = 1",
        &[],
    ))
    .expect("cursor");
    rows[0]["after_thread_id"]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn the_sweep_uses_each_orgs_periods_pages_through_hosts_and_wraps() {
    let db = Fake::new();
    seed_org(&db, "org_a", "usr_a");
    seed_org(&db, "org_b", "usr_b");
    block_on(db.execute(
        "UPDATE orgs SET event_retention_days = ?, terminal_retention_days = ? WHERE id = 'org_b'",
        &[Param::Int(7), Param::Int(2)],
    ))
    .expect("override");
    host(&db, "thr_a1", "org_a");
    host(&db, "thr_b1", "org_b");
    host(&db, "thr_c_gone", "org_a");

    let pruner = Script::default();
    let report = block_on(sweep_page(&db, &pruner, T0)).expect("sweep");
    assert_eq!(report.threads, 3);
    assert_eq!(report.pruned_events, 6);
    assert_eq!(report.cleared_terminal, 2);
    assert_eq!(report.failed, 0);
    assert!(report.wrapped);
    assert_eq!(cursor(&db), "");
    let calls = pruner.0.borrow().clone();
    assert_eq!(
        calls,
        vec![
            ("thr_a1".to_owned(), 90 * DAY_MS, 30 * DAY_MS),
            ("thr_b1".to_owned(), 7 * DAY_MS, 2 * DAY_MS),
            ("thr_c_gone".to_owned(), 90 * DAY_MS, 30 * DAY_MS),
        ]
    );
}

#[test]
fn a_full_page_leaves_the_cursor_and_failures_are_counted_not_fatal() {
    let db = Fake::new();
    seed_org(&db, "org_a", "usr_a");
    for i in 0..SWEEP_PAGE + 2 {
        let suffix = match i {
            3 => "_broken",
            4 => "_busy",
            _ => "",
        };
        host(&db, &format!("thr_{i:03}{suffix}"), "org_a");
    }
    let pruner = Script::default();
    let first = block_on(sweep_page(&db, &pruner, T0)).expect("first page");
    assert_eq!(first.threads, SWEEP_PAGE);
    assert_eq!(first.failed, 2);
    assert!(!first.wrapped);
    assert_eq!(cursor(&db), format!("thr_{:03}", SWEEP_PAGE - 1));

    let second = block_on(sweep_page(&db, &pruner, T0)).expect("second page");
    assert_eq!(second.threads, 2);
    assert!(second.wrapped);
    assert_eq!(cursor(&db), "");

    // The next lap starts over at the first thread.
    let before = pruner.0.borrow().len();
    block_on(sweep_page(&db, &pruner, T0)).expect("lap two");
    assert_eq!(pruner.0.borrow()[before].0, "thr_000");
}
