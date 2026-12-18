//! An in-memory SQLite [`Db`] that runs the real migrations, for the native tests of every module
//! ([`Fake`]), and the helpers the tests share: [`block_on`] and [`seed_org`].

use std::cell::RefCell;
use std::future::{Future, ready};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};

use super::Principal;
use crate::db::{Db, DbError, MIGRATIONS, Param, Role, Row};

/// A fixed clock for the tests (epoch milliseconds).
pub(crate) const T0: i64 = 1_800_000_000_000;

pub(crate) struct Fake {
    conn: RefCell<rusqlite::Connection>,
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

fn run_query(
    conn: &rusqlite::Connection,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, DbError> {
    let mut statement = conn.prepare(sql).map_err(backend)?;
    let names: Vec<String> = statement.column_names().map(|n| n.to_string()).collect();
    let mut rows = statement
        .query(params_from_iter(bind(params)))
        .map_err(backend)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(backend)? {
        let mut object = Row::new();
        for (index, name) in names.iter().enumerate() {
            let value: SqlValue = row.get(index).map_err(backend)?;
            object.insert(
                name.clone(),
                match value {
                    SqlValue::Null | SqlValue::Blob(_) => Value::Null,
                    SqlValue::Integer(v) => json!(v),
                    SqlValue::Real(v) => json!(v),
                    SqlValue::Text(t) => Value::String(t),
                },
            );
        }
        out.push(object);
    }
    Ok(out)
}

impl Fake {
    pub(crate) fn new() -> Self {
        let conn = rusqlite::Connection::open_in_memory().expect("open sqlite");
        conn.pragma_update(None, "foreign_keys", true)
            .expect("foreign keys");
        for (name, sql) in MIGRATIONS {
            conn.execute_batch(sql)
                .unwrap_or_else(|error| panic!("migration {name}: {error}"));
        }
        Self {
            conn: RefCell::new(conn),
        }
    }

    pub(crate) fn rows(&self, sql: &str) -> Vec<Row> {
        run_query(&self.conn.borrow(), sql, &[]).expect("query")
    }

    pub(crate) fn exec(&self, sql: &str) {
        self.conn.borrow().execute_batch(sql).expect("exec");
    }

    pub(crate) fn count(&self, sql: &str) -> i64 {
        self.rows(sql)[0]["n"].as_i64().expect("count")
    }
}

impl Db for Fake {
    fn execute(&self, sql: &str, params: &[Param]) -> impl Future<Output = Result<u64, DbError>> {
        let conn = self.conn.borrow();
        ready(
            conn.prepare(sql)
                .and_then(|mut s| s.execute(params_from_iter(bind(params))))
                .map(|n| n as u64)
                .map_err(backend),
        )
    }

    fn query(
        &self,
        sql: &str,
        params: &[Param],
    ) -> impl Future<Output = Result<Vec<Row>, DbError>> {
        ready(run_query(&self.conn.borrow(), sql, params))
    }
}

/// Drives a future that only ever returns `Ready` (the fake's).
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the in-memory fake never returns Pending"),
    }
}

/// An org with an owner (user, device and membership); returns the owner as a principal.
pub(crate) fn seed_org(db: &Fake, org_id: &str, owner_id: &str) -> Principal {
    db.exec(&format!(
        "INSERT INTO orgs (id, slug, name) VALUES ('{org_id}', '{org_id}', 'Org {org_id}');
         INSERT INTO users (id, display_name) VALUES ('{owner_id}', 'Owner {owner_id}');
         INSERT INTO members (org_id, user_id, role) VALUES ('{org_id}', '{owner_id}', 'owner');
         INSERT INTO devices (id, org_id, user_id, name) VALUES ('dev_{owner_id}', '{org_id}', '{owner_id}', 'cli');"
    ));
    Principal {
        user_id: owner_id.to_owned(),
        device_id: format!("dev_{owner_id}"),
        org_id: org_id.to_owned(),
        role: Role::Owner,
        display_name: String::new(),
        session_id: None,
    }
}
