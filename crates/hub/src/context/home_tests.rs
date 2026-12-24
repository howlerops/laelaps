//! The sync against a fake knowledge-ops that keeps entries as its interface says (§5.20): one
//! counter of revisions, a save with our own id that is safe to repeat, `base_rev` on a change.

use std::cell::{Cell, RefCell};
use std::future::Future;

use serde_json::{Map, Value, json};

use super::home::{Call, HomeHttp, Sync, connect, disconnect, due, resolve, stale, status};
use super::*;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::secrets::envelope::{Keyring, MasterKey};

const REPO: &str = "howlerops/laelaps";
const MINUTE: i64 = 60_000;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

fn token(c: char) -> String {
    format!("ko_mcp_{}", c.to_string().repeat(43))
}

fn keys(byte: u8) -> Keyring {
    Keyring {
        current: MasterKey::from_bytes([byte; 32]),
        previous: None,
    }
}

/// A fake knowledge-ops workspace.
struct Home {
    slug: RefCell<String>,
    entries: RefCell<Vec<Value>>,
    rev: Cell<i64>,
    asleep: Cell<bool>,
    /// Loses this many answers after doing what was asked.
    lose: Cell<usize>,
    refused: RefCell<Vec<String>>,
    calls: RefCell<Vec<String>>,
}

impl Home {
    fn new() -> Self {
        Self {
            slug: RefCell::new("real".into()),
            entries: RefCell::default(),
            rev: Cell::new(0),
            asleep: Cell::new(false),
            lose: Cell::new(0),
            refused: RefCell::default(),
            calls: RefCell::default(),
        }
    }

    fn next(&self) -> i64 {
        self.rev.set(self.rev.get() + 1);
        self.rev.get()
    }

    fn put(&self, entry: Value) {
        let mut all = self.entries.borrow_mut();
        all.retain(|e| e["id"] != entry["id"]);
        all.push(entry);
    }

    fn get(&self, id: &str) -> Option<Value> {
        self.entries
            .borrow()
            .iter()
            .find(|e| e["id"] == id)
            .cloned()
    }

    /// A person's own change in knowledge-ops.
    fn edit(&self, id: &str, changes: Value) {
        let mut entry = self.get(id).expect("an entry");
        for (key, value) in changes.as_object().unwrap() {
            entry[key] = value.clone();
        }
        entry["rev"] = json!(self.next());
        self.put(entry);
    }

    fn add(&self, id: &str, title: &str, project: &str) {
        self.put(json!({
            "id": id, "rev": self.next(), "state": "active", "kind": "decision",
            "project": project, "title": title, "text": format!("Why {title}"),
            "author": { "id": "p2", "name": "Sam" },
            "created_at": "2026-12-20T10:00:00Z", "updated_at": "2026-12-21T10:00:00Z",
        }));
    }

    fn answer(&self, call: &Call) -> (u16, Value) {
        let body = call.body.clone().unwrap_or(Value::Null);
        if let Some(query) = call.path.strip_prefix("/v1/entries/changes?since=") {
            let since: i64 = query.split('&').next().unwrap().parse().unwrap();
            if since > self.rev.get() {
                return (409, json!({ "error": "ahead", "code": "cursor_ahead" }));
            }
            // Two to a page.
            let mut all: Vec<Value> = self.entries.borrow().clone();
            all.retain(|e| e["rev"].as_i64().unwrap() > since);
            all.sort_by_key(|e| e["rev"].as_i64());
            let more = all.len() > 2;
            all.truncate(2);
            let next = all.last().map_or(since, |e| e["rev"].as_i64().unwrap());
            return (
                200,
                json!({
                    "workspace": { "slug": *self.slug.borrow(), "name": "Real" },
                    "me": { "id": "p1", "name": "Jo" },
                    "entries": all, "next": next, "more": more,
                }),
            );
        }
        if call.method == "POST" && call.path == "/v1/entries" {
            let id = body["id"].as_str().expect("our own id").to_owned();
            assert_eq!(id.len(), 36, "{id}");
            if let Some(had) = self.get(&id) {
                return (200, had);
            }
            if let Some(old) = body["replaces"].as_str() {
                let old = self.get(old).expect("the replaced entry");
                if old["state"] != "active" {
                    return (
                        409,
                        json!({ "code": "entry_not_active", "current": old, "error": "over" }),
                    );
                }
                self.edit(
                    old["id"].as_str().unwrap(),
                    json!({ "state": "replaced", "replaced_by": id }),
                );
            }
            if body["title"] == "Too much" {
                return (
                    400,
                    json!({ "code": "bad_request", "error": "over a limit" }),
                );
            }
            let mut entry = body;
            entry["state"] = json!("active");
            entry["rev"] = json!(self.next());
            self.put(entry.clone());
            return (201, entry);
        }
        let rest = call.path.strip_prefix("/v1/entries/").expect("an entry");
        let id = rest.trim_end_matches("/retire");
        let entry = self.get(id).expect("an entry");
        let retire = rest.ends_with("/retire");
        if retire && entry["state"] == "retired" {
            return (200, entry);
        }
        if entry["state"] != "active" {
            return (
                409,
                json!({ "code": "entry_not_active", "current": entry, "error": "over" }),
            );
        }
        if body["base_rev"] != entry["rev"] {
            return (
                409,
                json!({ "code": "rev_conflict", "current": entry, "error": "changed" }),
            );
        }
        if retire {
            self.edit(id, json!({ "state": "retired" }));
        } else {
            let mut changes = body;
            changes.as_object_mut().unwrap().remove("base_rev");
            self.edit(id, changes);
        }
        (200, self.get(id).unwrap())
    }
}

impl HomeHttp for Home {
    fn send(&self, token: &str, call: &Call) -> impl Future<Output = Result<(u16, Value), String>> {
        self.calls
            .borrow_mut()
            .push(format!("{} {}", call.method, call.path));
        std::future::ready(if self.asleep.get() {
            Err("no answer in time".to_owned())
        } else if self.refused.borrow().iter().any(|t| t == token) {
            Ok((401, json!({ "code": "unauthorized", "error": "expired" })))
        } else {
            let answer = self.answer(call);
            if self.lose.get() > 0 && call.method != "GET" {
                self.lose.set(self.lose.get() - 1);
                Err("lost".to_owned())
            } else {
                Ok(answer)
            }
        })
    }
}

struct World {
    db: Fake,
    owner: Principal,
    home: Home,
    now: Cell<i64>,
}

impl World {
    /// An org whose owner has connected.
    fn new() -> Self {
        let db = Fake::new();
        let owner = seed_org(&db, "org_1", "usr_1");
        let w = Self {
            db,
            owner,
            home: Home::new(),
            now: Cell::new(T0),
        };
        w.connect('a');
        w
    }

    fn change(&self) -> Change<'_, Fake> {
        self.now.set(self.now.get() + 1);
        Change {
            db: &self.db,
            caller: &self.owner,
            request_id: "req_1",
            now_ms: self.now.get(),
        }
    }

    fn connect(&self, c: char) {
        block_on(connect(
            &self.change(),
            Some(&keys(7)),
            &map(json!({ "token": token(c) })),
        ))
        .expect("connect");
    }

    fn sync(&self) -> bool {
        block_on(
            Sync {
                db: &self.db,
                http: &self.home,
                keys: &keys(7),
                org_id: "org_1",
                public_url: Some("https://hub.example/"),
                now_ms: self.now.get(),
            }
            .run(),
        )
        .expect("sync")
    }

    fn create(&self, body: Value) -> String {
        let mut body = map(body);
        body.insert("project".into(), json!(REPO));
        let entry = block_on(self.change().create(&body)).expect("create");
        entry["id"].as_str().unwrap().to_owned()
    }

    fn entries(&self) -> Vec<Value> {
        block_on(list(&self.db, &self.owner, None, self.now.get())).unwrap()["entries"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn entry(&self, id: &str) -> Value {
        block_on(find(&self.db, &self.owner, id)).expect("entry")
    }

    fn status(&self) -> Value {
        block_on(status(&self.db, &self.owner, true)).expect("status")
    }

    fn remote(&self, id: &str) -> Value {
        let rows = self.db.rows(&format!(
            "SELECT remote_id FROM context_entries WHERE id = '{id}'"
        ));
        self.home
            .get(rows[0]["remote_id"].as_str().expect("sent"))
            .expect("there")
    }

    fn edit(&self, id: &str, body: Value) {
        block_on(self.change().edit(id, &map(body))).expect("edit");
    }
}

#[test]
fn a_token_is_checked_sealed_and_never_shown() {
    let w = World::new();
    for bad in ["", "ko_mcp_short", "sk-something-else"] {
        let body = map(json!({ "token": bad }));
        let error = block_on(connect(&w.change(), Some(&keys(7)), &body)).expect_err(bad);
        assert_eq!(error.status, 400);
    }
    let body = map(json!({ "token": token('a') }));
    let error = block_on(connect(&w.change(), None, &body)).expect_err("no master key");
    assert_eq!(error.status, 503);

    assert_eq!(w.status()["state"], "checking");
    assert!(w.sync());
    let status = w.status();
    assert_eq!(status["state"], "ok");
    assert_eq!(status["person"], "Jo");
    assert_eq!(
        status["workspace"],
        json!({ "slug": "real", "name": "Real" })
    );
    for table in ["context_tokens", "audit_log"] {
        let rows = w.db.rows(&format!("SELECT * FROM {table}"));
        assert!(!json!(rows).to_string().contains(&token('a')), "{table}");
    }
    block_on(disconnect(&w.change())).expect("disconnect");
    assert_eq!(w.status()["state"], "none");
    assert!(!w.sync());
}

#[test]
fn a_kept_entry_goes_there_once_and_its_changes_follow() {
    let w = World::new();
    let id = w.create(json!({ "title": "Teumi first" }));
    assert_eq!(w.entry(&id)["home"], "waiting");
    // The answer to the save is lost: the repeat is the same entry.
    w.home.lose.set(1);
    w.sync();
    assert_eq!(w.entry(&id)["home"], "waiting");
    assert_eq!(w.status()["retrying"], true);
    w.sync();
    assert_eq!(w.entry(&id)["home"], "saved");
    assert_eq!(w.home.entries.borrow().len(), 1);
    let there = w.remote(&id);
    assert_eq!(there["title"], "Teumi first");
    // With no body of its own, its title is its text there, and still none here.
    assert_eq!(there["text"], "Teumi first");
    assert_eq!(there["date"], "2027-01-15");
    assert_eq!(w.entry(&id)["body"], "");

    w.edit(&id, json!({ "body": "Faster." }));
    w.sync();
    assert_eq!(w.remote(&id)["text"], "Faster.");

    let new = w.create(json!({ "title": "Codex first", "replaces": id }));
    w.sync();
    assert_eq!(w.remote(&id)["state"], "replaced");
    assert_eq!(w.remote(&new)["replaces"], w.remote(&id)["id"]);
    assert_eq!(w.entry(&id)["home"], "saved");

    block_on(w.change().put_away(&new, false)).expect("retire");
    w.sync();
    assert_eq!(w.remote(&new)["state"], "retired");
    assert_eq!(w.status()["waiting"], 0);
    let calls = w.home.calls.borrow().len();
    w.sync();
    // Nothing waits: one read, no more.
    assert_eq!(w.home.calls.borrow().len(), calls + 1);
}

#[test]
fn an_entry_that_was_over_before_it_was_sent_stays_here() {
    let w = World::new();
    let old = w.create(json!({ "title": "Old" }));
    let new = w.create(json!({ "title": "New", "replaces": old }));
    w.sync();
    assert_eq!(w.home.entries.borrow().len(), 1);
    assert_eq!(w.remote(&new)["replaces"], Value::Null);
    assert_eq!(w.status()["waiting"], 0);
}

#[test]
fn what_is_kept_or_changed_there_reaches_this_copy() {
    let w = World::new();
    for n in 0..5 {
        w.home
            .add(&format!("r{n}"), &format!("There {n}"), "HowlerOps/laelaps");
    }
    w.home.add("r9", "Not a repo", "Household");
    w.sync();
    let entries = w.entries();
    assert_eq!(entries.len(), 5);
    let one = entries.iter().find(|e| e["title"] == "There 1").unwrap();
    assert_eq!(one["by"], json!({ "id": null, "name": "Sam" }));
    assert_eq!(one["project"], REPO);
    assert_eq!(one["home"], "saved");
    let id = one["id"].as_str().unwrap();

    w.home
        .edit("r1", json!({ "title": "Better", "text": "Because" }));
    w.home.edit("r2", json!({ "state": "retired" }));
    w.home
        .put(json!({ "id": "r3", "rev": w.home.next(), "state": "erased" }));
    w.sync();
    assert_eq!(w.entry(id)["title"], "Better");
    let kept = w.entries().iter().filter(|e| e["state"] == "kept").count();
    assert_eq!((w.entries().len(), kept), (4, 3));

    // Changed here, it goes back as the person who changed it and keeps its author.
    w.edit(id, json!({ "title": "Best" }));
    w.sync();
    assert_eq!(w.home.get("r1").unwrap()["title"], "Best");
    assert_eq!(w.entry(id)["by"]["name"], "Sam");
}

#[test]
fn an_erased_entry_leaves_the_stored_notes_too() {
    let w = World::new();
    let id = w.create(json!({ "title": "Private after all" }));
    w.sync();
    w.db.exec(&format!(
        "INSERT INTO context_notes (thread_id, org_id, projects, note, entry_ids, created_at_ms) \
         VALUES ('th_1', 'org_1', '[]', 'n', '[\"{id}\"]', 1), ('th_2', 'org_1', '[]', 'n', '[]', 1)"
    ));
    let remote = w.remote(&id)["id"].clone();
    w.home
        .put(json!({ "id": remote, "rev": w.home.next(), "state": "erased" }));
    w.sync();
    assert!(w.entries().is_empty());
    assert_eq!(w.db.count("SELECT COUNT(*) AS n FROM context_notes"), 1);
}

#[test]
fn an_entry_changed_on_both_sides_waits_for_a_person_to_pick() {
    for (pick, title) in [("mine", "Here"), ("theirs", "There")] {
        let w = World::new();
        let id = w.create(json!({ "title": "Start" }));
        w.sync();
        let remote = w.remote(&id)["id"].as_str().unwrap().to_owned();
        w.edit(&id, json!({ "title": "Here" }));
        w.home.edit(&remote, json!({ "title": "There" }));
        w.sync();
        let entry = w.entry(&id);
        assert_eq!(entry["home"], "both_changed");
        assert_eq!(
            (&entry["title"], &entry["theirs"]["title"]),
            (&json!("Here"), &json!("There"))
        );
        assert_eq!(w.home.get(&remote).unwrap()["title"], "There");
        w.sync();
        assert_eq!(w.entry(&id)["home"], "both_changed");

        let bad = block_on(resolve(&w.change(), &id, &Map::new())).expect_err("no pick");
        assert_eq!(bad.status, 400);
        block_on(resolve(&w.change(), &id, &map(json!({ "use": pick })))).expect("resolve");
        w.sync();
        assert_eq!(w.entry(&id)["title"], title, "{pick}");
        assert_eq!(w.home.get(&remote).unwrap()["title"], title, "{pick}");
        assert_eq!(w.entry(&id)["home"], "saved");
    }
}

#[test]
fn ours_comes_back_as_a_new_entry_when_theirs_was_retired() {
    let w = World::new();
    let id = w.create(json!({ "title": "Start" }));
    w.sync();
    let remote = w.remote(&id)["id"].as_str().unwrap().to_owned();
    w.edit(&id, json!({ "title": "Here" }));
    w.home.edit(&remote, json!({ "state": "retired" }));
    w.sync();
    assert_eq!(w.entry(&id)["home"], "both_changed");
    block_on(resolve(&w.change(), &id, &map(json!({ "use": "mine" })))).expect("mine");
    w.sync();
    assert_eq!(w.entry(&id)["home"], "saved");
    assert_eq!(w.remote(&id)["title"], "Here");
    assert_ne!(w.remote(&id)["id"], json!(remote));
}

#[test]
fn it_waits_longer_each_time_nothing_answers_and_a_sleeping_home_is_left_alone() {
    let w = World::new();
    let orgs = |at: i64| block_on(due(&w.db, at)).expect("due");
    assert!(orgs(T0 + MINUTE).is_empty(), "nothing waits");
    w.create(json!({ "title": "One" }));
    assert_eq!(orgs(T0 + MINUTE), ["org_1"]);
    w.home.asleep.set(true);
    let mut waits = Vec::new();
    for _ in 0..9 {
        w.sync();
        let row = &w.db.rows("SELECT next_try_ms FROM context_homes")[0];
        let next = row["next_try_ms"].as_i64().unwrap();
        assert!(orgs(next - 1).is_empty());
        assert_eq!(orgs(next), ["org_1"]);
        waits.push((next - w.now.get()) / MINUTE);
        w.now.set(next);
    }
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 320, 360, 360]);
    w.home.asleep.set(false);
    w.sync();
    assert_eq!(w.status()["retrying"], false);
    assert!(orgs(w.now.get() + MINUTE).is_empty());

    let read = |at: i64| block_on(stale(&w.db, "org_1", at)).unwrap();
    assert!(!read(w.now.get() + 9 * MINUTE));
    assert!(read(w.now.get() + 11 * MINUTE));
}

#[test]
fn a_refused_token_stops_until_a_new_one_and_nothing_is_lost() {
    let w = World::new();
    w.sync();
    w.home.refused.borrow_mut().push(token('a'));
    let id = w.create(json!({ "title": "Kept meanwhile" }));
    w.sync();
    assert_eq!(w.status()["state"], "refused");
    assert_eq!(w.status()["waiting"], 1);
    assert!(
        block_on(due(&w.db, w.now.get() + MINUTE))
            .unwrap()
            .is_empty()
    );
    w.connect('b');
    w.sync();
    assert_eq!(w.status()["state"], "ok");
    assert_eq!(w.entry(&id)["home"], "saved");
}

#[test]
fn an_entry_it_does_not_take_says_why_and_is_sent_again_once_changed() {
    let w = World::new();
    let id = w.create(json!({ "title": "Too much" }));
    let other = w.create(json!({ "title": "Fine" }));
    w.sync();
    assert_eq!(w.entry(&id)["home"], "refused");
    assert_eq!(w.entry(&id)["home_error"], "over a limit");
    assert_eq!(w.entry(&other)["home"], "saved");
    w.edit(&id, json!({ "title": "Less" }));
    w.sync();
    assert_eq!(w.entry(&id)["home"], "saved");
}

#[test]
fn a_second_person_must_use_the_same_workspace_and_a_lone_one_can_move() {
    let w = World::new();
    let id = w.create(json!({ "title": "One" }));
    w.sync();
    w.db.exec(
        "INSERT INTO users (id, display_name) VALUES ('usr_2', 'Two');
         INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_2', 'member');",
    );
    let two = Principal {
        user_id: "usr_2".into(),
        role: Role::Member,
        ..w.owner.clone()
    };
    let change = Change {
        caller: &two,
        ..w.change()
    };
    let body = map(json!({ "token": token('c') }));
    block_on(connect(&change, Some(&keys(7)), &body)).expect("connect");
    *w.home.slug.borrow_mut() = "elsewhere".into();
    w.sync();
    let theirs = block_on(status(&w.db, &two, true)).unwrap();
    assert_eq!(theirs["state"], "elsewhere");
    assert_eq!(w.status()["workspace"]["slug"], "real");

    // Alone, a new token of another workspace takes the entries there.
    block_on(disconnect(&Change {
        caller: &two,
        ..w.change()
    }))
    .unwrap();
    w.home.entries.borrow_mut().clear();
    w.connect('d');
    w.sync();
    assert_eq!(w.status()["workspace"]["slug"], "elsewhere");
    assert_eq!(w.remote(&id)["title"], "One");
}

#[test]
fn a_read_that_is_ahead_starts_over() {
    let w = World::new();
    w.home.add("r1", "There", REPO);
    w.sync();
    w.db.exec("UPDATE context_homes SET cursor = 99");
    w.home.edit("r1", json!({ "title": "Changed" }));
    w.sync();
    assert_eq!(w.entries()[0]["title"], "Changed");
}

#[test]
fn what_happened_here_after_a_lost_answer_still_reaches_it() {
    // Changed since: the repeat of the save answers the first words, and the new ones follow.
    let w = World::new();
    let id = w.create(json!({ "title": "First" }));
    w.home.lose.set(1);
    w.sync();
    w.edit(&id, json!({ "title": "Second" }));
    w.sync();
    assert_eq!(w.remote(&id)["title"], "Second");
    assert_eq!(w.entry(&id)["home"], "saved");
    assert_eq!(w.home.entries.borrow().len(), 1);

    // Retired since: it does not come back.
    let id = w.create(json!({ "title": "Wrong" }));
    w.home.lose.set(1);
    w.sync();
    block_on(w.change().put_away(&id, false)).expect("retire");
    w.sync();
    assert_eq!(w.entry(&id)["state"], "retired");
    assert_eq!(w.remote(&id)["state"], "retired");

    // Replaced since: one is kept, on both sides.
    let old = w.create(json!({ "title": "Old" }));
    w.home.lose.set(1);
    w.sync();
    let new = w.create(json!({ "title": "New", "replaces": old }));
    w.sync();
    w.sync();
    assert_eq!(w.entry(&old)["state"], "replaced");
    assert_eq!(w.entry(&new)["state"], "kept");
    assert_eq!(w.remote(&old)["state"], "replaced");
    assert_eq!(w.remote(&new)["state"], "active");
    assert_eq!(w.status()["waiting"], 0);
}

#[test]
fn a_difference_that_settles_itself_leaves_nothing_to_pick() {
    let w = World::new();
    let id = w.create(json!({ "title": "Start" }));
    w.sync();
    let remote = w.remote(&id)["id"].as_str().unwrap().to_owned();
    w.edit(&id, json!({ "title": "Here" }));
    w.home.edit(&remote, json!({ "title": "There" }));
    w.sync();
    assert_eq!(w.entry(&id)["home"], "both_changed");
    w.home
        .edit(&remote, json!({ "title": "Here", "text": "Here" }));
    w.sync();
    assert_eq!(w.entry(&id)["home"], "saved");
    assert_eq!(w.entry(&id)["title"], "Here");
}

#[test]
fn a_token_that_ran_out_still_holds_the_workspace_and_a_move_back_makes_no_copies() {
    let w = World::new();
    w.create(json!({ "title": "One" }));
    w.home.add("r1", "There", REPO);
    w.sync();
    w.home.refused.borrow_mut().push(token('a'));
    w.create(json!({ "title": "Two" }));
    w.sync();
    assert_eq!(w.status()["state"], "refused");
    w.db.exec(
        "INSERT INTO users (id, display_name) VALUES ('usr_2', 'Two');
         INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_2', 'member');",
    );
    let two = Principal {
        user_id: "usr_2".into(),
        role: Role::Member,
        ..w.owner.clone()
    };
    let change = Change {
        caller: &two,
        ..w.change()
    };
    let body = map(json!({ "token": token('c') }));
    block_on(connect(&change, Some(&keys(7)), &body)).expect("connect");
    *w.home.slug.borrow_mut() = "personal".into();
    w.sync();
    let theirs = block_on(status(&w.db, &two, true)).unwrap();
    assert_eq!(theirs["state"], "elsewhere");
    assert_eq!(w.status()["workspace"]["slug"], "real");

    // Someone who left the org neither holds the workspace nor sends anything.
    w.db.exec("DELETE FROM members WHERE user_id = 'usr_2'");
    // Away and back: every entry is there once, on both sides.
    let real = w.home.entries.borrow().clone();
    w.home.entries.borrow_mut().clear();
    w.connect('d');
    w.sync();
    assert_eq!(w.status()["workspace"]["slug"], "personal");
    assert_eq!(w.home.entries.borrow().len(), 3);
    assert_eq!(w.status()["waiting"], 0);
    *w.home.entries.borrow_mut() = real;
    *w.home.slug.borrow_mut() = "real".into();
    w.connect('e');
    w.sync();
    assert_eq!(w.entries().len(), 3);
    assert_eq!(w.home.entries.borrow().len(), 3);
}

#[test]
fn a_person_s_changes_while_it_sleeps_do_not_make_the_next_try_later() {
    let w = World::new();
    w.home.asleep.set(true);
    w.create(json!({ "title": "One" }));
    w.sync();
    let next = || w.db.rows("SELECT next_try_ms, failures FROM context_homes")[0].clone();
    let first = next();
    for title in ["Two", "Three", "Four"] {
        w.create(json!({ "title": title }));
        w.sync();
    }
    assert_eq!(next(), first);
}
