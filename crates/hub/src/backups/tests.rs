//! Native tests of backups and restore over the real migrations, an in-memory bucket and real
//! `ThreadCore`s (the HTTP surface is `tests/backups.rs`).

use std::cell::RefCell;
use std::collections::HashMap;

use protocol::tunnel::{Actor, ActorKind};
use serde_json::{Value, json};

use super::{Ctx, PAGE_THREADS, Threads, gate, handle, manifest_key, thread_key};
use crate::attachments::store::MemoryBlobs;
use crate::auth::Principal;
use crate::auth::github_tests::{Fake, T0, block_on, seed_org};
use crate::auth::service::issue_session;
use crate::db::Db;
use crate::threads::api::{self, ApiRequest};
use crate::threads::{ApiError, MemoryStore, ThreadCore};

/// The Thread DOs, as `ThreadCore`s answering the same routes the Worker calls.
#[derive(Default)]
struct Dos(RefCell<HashMap<String, ThreadCore<MemoryStore>>>);

fn actor() -> Actor {
    Actor {
        kind: ActorKind::User,
        id: "usr_owner".to_owned(),
        name: None,
        device_id: None,
    }
}

impl Dos {
    fn call(
        &self,
        thread_id: &str,
        method: &str,
        path: &str,
        key: Option<&str>,
        body: Value,
    ) -> (u16, Value) {
        let mut cores = self.0.borrow_mut();
        let core = cores
            .entry(thread_id.to_owned())
            .or_insert_with(|| ThreadCore::new_in_memory(thread_id));
        let request = ApiRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            query: Vec::new(),
            actor: Some(actor()),
            idempotency_key: key.map(str::to_owned),
            body,
            dev_fixtures: false,
        };
        let answer = api::handle(core, &request, 1_800_000_000_000);
        (answer.status, answer.body)
    }

    fn create(&self, thread_id: &str, title: &str) {
        let body = json!({
            "machine_id": "mch_1",
            "agent": "claude",
            "workspace": { "path": "/tmp/work" },
            "permission_mode": "default",
            "title": title,
            "prompt": { "task_id": "tk_1", "parts": [{ "type": "text", "text": title }] },
        });
        let (status, answer) = self.call(
            thread_id,
            "POST",
            &format!("/internal/threads/{thread_id}/create"),
            Some("idk_create"),
            body,
        );
        assert_eq!(status, 201, "create {thread_id}: {answer}");
    }

    fn export_text(&self, thread_id: &str) -> Option<String> {
        match self.call(
            thread_id,
            "GET",
            &format!("/v1/threads/{thread_id}/export"),
            None,
            Value::Null,
        ) {
            (200, Value::String(text)) => Some(text),
            _ => None,
        }
    }

    fn delete(&self, thread_id: &str) {
        let (status, _) = self.call(
            thread_id,
            "DELETE",
            &format!("/v1/threads/{thread_id}"),
            Some("idk_del"),
            Value::Null,
        );
        assert_eq!(status, 204);
    }
}

impl Threads for Dos {
    async fn info(&self, thread_id: &str) -> Result<Option<Value>, ApiError> {
        Ok(
            match self.call(
                thread_id,
                "GET",
                &format!("/v1/threads/{thread_id}"),
                None,
                Value::Null,
            ) {
                (200, info) => Some(info),
                _ => None,
            },
        )
    }

    async fn export(&self, thread_id: &str) -> Result<Option<String>, ApiError> {
        Ok(self.export_text(thread_id))
    }

    async fn floor(&self, thread_id: &str) -> Result<Option<Value>, ApiError> {
        Ok(
            match self.call(
                thread_id,
                "GET",
                &format!("/internal/threads/{thread_id}/floor"),
                None,
                Value::Null,
            ) {
                (200, floor) => Some(floor),
                _ => None,
            },
        )
    }

    async fn import(&self, thread_id: &str, body: &Value) -> Result<(u16, Value), ApiError> {
        Ok(self.call(
            thread_id,
            "POST",
            &format!("/internal/threads/{thread_id}/import"),
            None,
            body.clone(),
        ))
    }
}

fn session(db: &Fake, owner: &Principal, role: &str) -> String {
    let body = json!({ "role": role, "display_name": role });
    let issued = block_on(issue_session(db, owner, &body, "req_s")).expect("issue");
    format!(
        "Bearer {}",
        issued["session"]["token"].as_str().expect("token")
    )
}

fn host(db: &Fake, thread_id: &str, org_id: &str) {
    block_on(db.execute(
        "INSERT INTO thread_hosts (thread_id, org_id, machine_id) VALUES (?, ?, 'mch_1')",
        &[thread_id.into(), org_id.into()],
    ))
    .expect("host row");
}

struct World {
    db: Fake,
    blobs: MemoryBlobs,
    dos: Dos,
    owner: String,
}

impl World {
    fn new() -> Self {
        let db = Fake::new();
        let owner = seed_org(&db, "org_a", "usr_owner");
        let owner = session(&db, &owner, "owner");
        Self {
            db,
            blobs: MemoryBlobs::new(),
            dos: Dos::default(),
            owner,
        }
    }

    fn call(
        &self,
        bearer: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> Result<(u16, Value), ApiError> {
        block_on(async {
            let (caller, policy) = gate(&self.db, Some(bearer), false, method, path).await?;
            let ctx = Ctx {
                db: &self.db,
                blobs: &self.blobs,
                threads: &self.dos,
                now_ms: T0,
                request_id: "req_b",
            };
            handle(&ctx, &caller, &policy, method, path, &body).await
        })
    }

    fn audit(&self) -> Vec<String> {
        block_on(self.db.query(
            "SELECT action FROM audit_log WHERE action LIKE 'backup.%' ORDER BY seq",
            &[],
        ))
        .expect("audit")
        .iter()
        .map(|row| row["action"].as_str().unwrap_or_default().to_owned())
        .collect()
    }
}

#[test]
fn an_owner_backs_up_every_thread_and_restores_a_deleted_one_exactly() {
    let world = World::new();
    for (id, title) in [("th_a", "First"), ("th_b", "Second")] {
        world.dos.create(id, title);
        host(&world.db, id, "org_a");
    }
    // Another org's thread is not in this org's backup.
    world.dos.create("th_other", "Theirs");
    host(&world.db, "th_other", "org_b_missing");
    let before = world.dos.export_text("th_a").expect("export");

    let (status, created) = world
        .call(&world.owner, "POST", "/v1/backups", Value::Null)
        .expect("201");
    assert_eq!(status, 201, "{created}");
    let backup = &created["backup"];
    let id = backup["id"].as_str().expect("id").to_owned();
    assert!(id.starts_with("bak_"));
    assert_eq!(backup["status"], "complete");
    assert_eq!(backup["thread_count"], 2);
    assert_eq!(created["page"]["exported"], 2);
    let stored = block_on(crate::attachments::store::Blobs::get(
        &world.blobs,
        &thread_key("org_a", &id, "th_a"),
    ))
    .expect("get")
    .expect("object");
    assert_eq!(String::from_utf8(stored.bytes).expect("utf8"), before);
    assert!(world.blobs.keys().contains(&manifest_key("org_a", &id)));
    assert!(
        !world
            .blobs
            .keys()
            .iter()
            .any(|key| key.contains("th_other"))
    );

    let (_, listed) = world
        .call(&world.owner, "GET", "/v1/backups", Value::Null)
        .expect("list");
    assert_eq!(listed["backups"][0]["id"], json!(id));

    // Delete one thread, then restore the whole backup: it comes back line for line, and the
    // live one is skipped, not overwritten.
    world.dos.delete("th_a");
    assert_eq!(world.dos.export_text("th_a"), None);
    let (status, page) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/restore"),
            json!({}),
        )
        .expect("restore");
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["restored"], json!(["th_a"]));
    assert_eq!(
        page["skipped"],
        json!([{ "thread_id": "th_b", "reason": "exists" }])
    );
    assert_eq!(page["next_after"], Value::Null);
    assert_eq!(world.dos.export_text("th_a"), Some(before));

    // One thread by id; an id the backup does not hold is 404.
    let (_, one) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/restore"),
            json!({ "thread_id": "th_b" }),
        )
        .expect("one");
    assert_eq!(one["skipped"][0]["reason"], "exists");
    let missing = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/restore"),
            json!({ "thread_id": "th_zz" }),
        )
        .expect_err("404");
    assert_eq!(missing.status, 404);
    assert_eq!(
        world.audit(),
        ["backup.create", "backup.restore", "backup.restore"]
    );
}

#[test]
fn only_owners_back_up_and_a_large_org_takes_pages() {
    let world = World::new();
    let owner_principal = block_on(crate::auth::authenticate(
        &world.db,
        Some(&world.owner),
        false,
    ))
    .expect("owner");
    for role in ["admin", "member", "viewer"] {
        let bearer = session(&world.db, &owner_principal, role);
        let error = world
            .call(&bearer, "POST", "/v1/backups", Value::Null)
            .expect_err("403");
        assert_eq!(error.status, 403, "{role}");
        let error = world
            .call(&bearer, "GET", "/v1/backups", Value::Null)
            .expect_err("403");
        assert_eq!(error.status, 403, "{role}");
    }

    let count = PAGE_THREADS + 3;
    for n in 0..count {
        let id = format!("th_{n:03}");
        world.dos.create(&id, "page");
        host(&world.db, &id, "org_a");
    }
    // A host row with no thread behind it (never created) is skipped, not an error.
    host(&world.db, "th_zzz", "org_a");
    let (_, first) = world
        .call(&world.owner, "POST", "/v1/backups", Value::Null)
        .expect("first");
    let id = first["backup"]["id"].as_str().expect("id").to_owned();
    assert_eq!(first["backup"]["status"], "running");
    assert_eq!(first["page"]["exported"], PAGE_THREADS);
    let (status, second) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/continue"),
            Value::Null,
        )
        .expect("second");
    assert_eq!(status, 200);
    assert_eq!(second["backup"]["status"], "complete");
    assert_eq!(second["page"]["exported"], 3);
    assert_eq!(second["page"]["skipped"], 1);
    assert_eq!(second["backup"]["thread_count"], count);
    // A complete backup writes nothing more.
    let (_, third) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/continue"),
            Value::Null,
        )
        .expect("third");
    assert_eq!(third["page"]["exported"], 0);

    // Restore pages too: everything exists, so all are skipped, a page at a time.
    let (_, page) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/restore"),
            json!({}),
        )
        .expect("restore");
    assert_eq!(page["skipped"].as_array().map(Vec::len), Some(PAGE_THREADS));
    let next = page["next_after"].as_str().expect("next").to_owned();
    let (_, rest) = world
        .call(
            &world.owner,
            "POST",
            &format!("/v1/backups/{id}/restore"),
            json!({ "after": next }),
        )
        .expect("rest");
    assert_eq!(rest["skipped"].as_array().map(Vec::len), Some(3));
    assert_eq!(rest["next_after"], Value::Null);
}
