//! Asking about an idea in the cloud (IDEA-035): the real schema and the fake Workspace DOs.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::poll_fn;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use serde_json::{Value, json};

use super::cloud::{Starter, mine};
use super::tests::{Tasks, World, computer, links, map, parts, writer};
use super::{ApiError, Principal, ask};
use crate::auth::test_db::{T0, block_on};
use crate::db::Db;
use crate::workspace_do::credential::{Rotation, SandboxMachines, workspace_object};
use crate::workspace_do::{LoginKinds, StopRequest, WorkspaceControl, fake::FakeWorkspace};
use crate::workspaces::{self, Limits};

/// The Machine DOs: the credentials they were given and lost.
#[derive(Default)]
struct Machines {
    fail: Cell<bool>,
    /// The next one takes a while: others get their turn meanwhile.
    slow: Cell<bool>,
}

impl SandboxMachines for Machines {
    async fn rotate(&self, _: &Rotation<'_>) -> Result<(), ApiError> {
        if self.slow.take() {
            let mut waited = false;
            poll_fn(|_| match std::mem::replace(&mut waited, true) {
                true => Poll::Ready(()),
                false => Poll::Pending,
            })
            .await;
        }
        match self.fail.get() {
            true => Err(ApiError::new(503, "unavailable", "try again")),
            false => Ok(()),
        }
    }

    async fn revoke(&self, _: &str) -> Result<(), ApiError> {
        Ok(())
    }
}

/// Ann and Ben, who may both start cloud work, and the workspaces of their org.
struct Sky {
    w: World,
    ben: Principal,
    tasks: Tasks,
    machines: Machines,
    objects: RefCell<BTreeMap<String, FakeWorkspace>>,
    limits: Cell<Limits>,
    clock: Cell<i64>,
}

const CLAUDE: LoginKinds = LoginKinds {
    claude: true,
    chatgpt: false,
    checked_at: None,
};

impl Sky {
    fn new() -> Self {
        let w = World::new();
        w.db.exec(
            "UPDATE members SET role = 'admin' WHERE user_id = 'usr_ben';
             INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
             VALUES ('org_1', 'v1', 'sha256:aaaa', 'sbom/x.json', 1);",
        );
        let ben = Principal {
            role: crate::db::Role::Admin,
            ..w.ben.clone()
        };
        let sky = Self {
            w,
            ben,
            tasks: Tasks::default(),
            machines: Machines::default(),
            objects: RefCell::default(),
            limits: Cell::new(Limits::default()),
            clock: Cell::new(T0),
        };
        sky.home(&sky.w.ann, "ws_home");
        sky
    }

    fn object(&self, name: String) -> FakeWorkspace {
        self.objects.borrow_mut().entry(name).or_default().clone()
    }

    fn workspace(&self, id: &str) -> FakeWorkspace {
        self.object(workspace_object(&self.w.ann.org_id, id))
    }

    /// A workspace of `owner`'s that is signed in to Claude.
    fn home(&self, owner: &Principal, id: &str) {
        self.w.db.exec(&format!(
            "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id, run_state) \
             VALUES ('{id}', '{}', 'home of {id}', 'cloud', '{}', 'running');",
            owner.org_id, owner.user_id,
        ));
        self.workspace(id).sign_in(CLAUDE);
    }

    fn ask(&self, by: &Principal, key: &str, body: Value) -> Result<Value, ApiError> {
        block_on(self.asking(by, key, body, self.later()))
    }

    /// A second after the last time somebody asked.
    fn later(&self) -> i64 {
        self.clock.set(self.clock.get() + 1000);
        self.clock.get()
    }

    /// Asks at `now`, in milliseconds.
    async fn asking(
        &self,
        by: &Principal,
        key: &str,
        body: Value,
        now: i64,
    ) -> Result<Value, ApiError> {
        let clouds = Starter {
            db: &self.w.db,
            machines: &self.machines,
            open: |name| self.object(name),
            caller: by,
            limits: self.limits.get(),
            host: "hub.test",
            now_ms: now as u64,
            request_id: "req_1",
        };
        writer(&self.w.db, by, now)
            .ask(
                &self.tasks,
                &clouds,
                links,
                &self.w.idea,
                Some(key),
                &map(body),
            )
            .await
    }

    fn stop(&self, id: &str, archive: bool) {
        let object = self.workspace(id);
        let ann = &self.w.ann;
        let stopped = workspaces::stop(
            &self.w.db,
            &self.machines,
            &object,
            ann,
            id,
            archive,
            "req_1",
        );
        block_on(stopped).expect("stop");
    }

    /// The machine of `id` lost its credential, as after a wake that failed.
    fn lose(&self, id: &str) {
        self.w.db.exec(&format!(
            "UPDATE machines SET revoked_at = 'now' WHERE id = '{id}';"
        ));
    }

    /// The workspaces for ideas that somebody could still pay for.
    fn active(&self) -> usize {
        self.sql("SELECT id FROM workspaces WHERE name LIKE 'Ideas%' AND status = 'active'")
            .len()
    }

    fn cloud(&self, by: &Principal) -> super::cloud::Cloud {
        block_on(mine(&self.w.db, by)).expect("mine").expect("one")
    }

    fn state(&self, by: &Principal) -> Value {
        block_on(ask::state(&self.w.db, by, &self.w.idea)).expect("state")
    }

    fn sql(&self, sql: &str) -> Vec<crate::db::Row> {
        block_on(self.w.db.query(sql, &[])).expect("query")
    }
}

fn first() -> Value {
    json!({ "text": "Hi", "machine_id": "cloud", "login_from": "ws_home" })
}

#[test]
fn a_first_question_in_the_cloud_makes_one_workspace_with_no_repository() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    assert_eq!(sky.state(ann)["cloud"], Value::Null);
    let one = sky.ask(ann, "idk_1", first()).expect("ask");
    assert_eq!(one["computer"]["cloud"], true);
    assert_eq!(one["computer"]["presence"], "online");

    let cloud = sky.cloud(ann);
    let made = sky.workspace(&cloud.workspace_id);
    assert_eq!(made.starts(), 1);
    assert_eq!(
        made.login_from(),
        Some(workspace_object(&ann.org_id, "ws_home"))
    );
    // Teumi's models and this hub, where the files of a question are: nothing else, GitHub least.
    let egress = made.egress().expect("egress");
    assert!(egress.iter().any(|host| host == "hub.test"));
    assert!(egress.iter().any(|host| host == "api.anthropic.com"));
    assert!(egress.iter().all(|host| !host.contains("github")));
    let row = &sky.sql("SELECT * FROM workspaces WHERE name = 'Ideas'")[0];
    assert_eq!(row["id"], json!(cloud.workspace_id));
    assert_eq!(
        (&row["repos"], &row["copies_setup"]),
        (&Value::Null, &json!(0))
    );

    let sent = sky.tasks.take();
    assert_eq!(sent.len(), 1);
    let (kind, thread, body) = &sent[0];
    assert_eq!((*kind, json!(thread)), ("create", one["thread_id"].clone()));
    assert_eq!(body["machine_id"], json!(cloud.machine_id));
    assert_eq!(body["workspace"]["path"], "/workspace");
    assert_eq!(body["permission_mode"], "bypassPermissions");
    assert!(parts(&sent[0]).1.contains("It makes apps."));

    // The next question follows it there without being told to, asleep or not: what is sent to its
    // machine wakes it.
    made.sleep();
    let two = sky
        .ask(ann, "idk_2", json!({ "text": "Why?" }))
        .expect("ask");
    assert_eq!(two["thread_id"], one["thread_id"]);
    let sent = sky.tasks.take();
    assert_eq!((sent[0].0, &sent[0].1), ("prompt", thread));
    assert_eq!(made.starts(), 1);
    let state = sky.state(ann);
    assert_eq!(state["cloud"], json!(cloud.machine_id));
    assert_eq!(state["computer"]["id"], json!(cloud.machine_id));
    // It is no computer of theirs, for a list of those.
    assert_eq!(state["computers"], json!([]));

    // Another conversation is in the same workspace, which needs no sign-in named any more.
    let again = json!({ "text": "Hi", "machine_id": "cloud", "fresh": true });
    let three = sky.ask(ann, "idk_3", again).expect("ask");
    assert_ne!(three["thread_id"], one["thread_id"]);
    assert_eq!(sky.cloud(ann), cloud);
}

#[test]
fn a_computer_of_ones_own_and_the_cloud_are_two_conversations() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    computer(&sky.w, ann, "mch_1", "online", "\"teumi\"");
    let hi = json!({ "text": "Hi" });
    let there = sky.ask(ann, "idk_1", hi.clone()).expect("ask");
    assert_eq!(there["computer"]["cloud"], false);
    assert!(sky.tasks.take()[0].2.get("permission_mode").is_none());
    let cloud = sky.ask(ann, "idk_2", first()).expect("ask");
    assert_ne!(there["thread_id"], cloud["thread_id"]);
    let back = json!({ "text": "Hi", "machine_id": "mch_1" });
    let back = sky.ask(ann, "idk_3", back).expect("ask");
    assert_eq!(back["computer"]["id"], "mch_1");
    let next = sky.ask(ann, "idk_4", hi).expect("ask");
    assert_eq!(next["thread_id"], back["thread_id"]);
}

#[test]
fn each_person_has_their_own_and_nobody_uses_anothers_sign_in() {
    let sky = Sky::new();
    let hers = sky.ask(&sky.ben, "idk_1", first()).expect_err("hers");
    assert_eq!(hers.status, 403);
    let none = json!({ "text": "Hi", "machine_id": "cloud" });
    let none = sky.ask(&sky.ben, "idk_1", none).expect_err("none");
    assert_eq!((none.status, none.code), (409, "no_sign_in"));
    // Someone who may not start cloud work, and a workspace where nobody signed in.
    let member = sky.ask(&sky.w.ben, "idk_1", first()).expect_err("member");
    assert_eq!(member.status, 403);
    sky.home(&sky.ben, "ws_ben");
    sky.workspace("ws_ben").sign_in(LoginKinds::default());
    let his = json!({ "text": "Hi", "machine_id": "cloud", "login_from": "ws_ben" });
    let empty = sky.ask(&sky.ben, "idk_1", his.clone()).expect_err("empty");
    assert_eq!(empty.code, "invalid_state");
    assert!(
        sky.sql("SELECT * FROM idea_clouds WHERE workspace_id IS NOT NULL")
            .is_empty()
    );
    assert!(sky.tasks.take().is_empty());

    sky.workspace("ws_ben").sign_in(CLAUDE);
    sky.ask(&sky.w.ann, "idk_1", first()).expect("ann");
    sky.ask(&sky.ben, "idk_1", his).expect("ben");
    let (ann, ben) = (sky.cloud(&sky.w.ann), sky.cloud(&sky.ben));
    assert_ne!(ann.workspace_id, ben.workspace_id);
    let names = sky.sql("SELECT name FROM workspaces WHERE name LIKE 'Ideas%' ORDER BY name");
    assert_eq!(names[1]["name"], "Ideas 2");
    // Naming the other's machine reaches nothing.
    let hers = json!({ "text": "Hi", "machine_id": ann.machine_id });
    let error = sky.ask(&sky.ben, "idk_2", hers).expect_err("hers");
    assert_eq!(error.code, "no_computer");
}

#[test]
fn one_that_was_archived_stopped_or_failed_to_start_does_not_stay_in_the_way() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    // The start fails: the same question again starts the same workspace.
    sky.machines.fail.set(true);
    let down = sky.ask(ann, "idk_1", first()).expect_err("down");
    assert_eq!(down.status, 503);
    assert!(!sky.cloud(ann).running);
    let made = sky.cloud(ann).workspace_id;
    sky.machines.fail.set(false);
    let one = sky.ask(ann, "idk_1", first()).expect("again");
    assert_eq!(sky.cloud(ann).workspace_id, made);

    // Archived under Task copies: its conversation is over, and another one is made.
    sky.stop(&made, true);
    assert_eq!(sky.state(ann)["cloud"], Value::Null);
    assert_eq!(sky.state(ann)["computer"], Value::Null);
    let two = sky.ask(ann, "idk_2", first()).expect("another");
    assert_ne!(two["thread_id"], one["thread_id"]);
    let second = sky.cloud(ann).workspace_id;
    assert_ne!(second, made);

    // Stopped: the next question starts it. Its agent knows nothing of the conversation any more, so
    // that is another one.
    sky.stop(&second, false);
    assert_eq!(sky.state(ann)["computer"]["cloud"], true);
    let next = sky
        .ask(ann, "idk_2b", json!({ "text": "Why?" }))
        .expect("started");
    assert_ne!(next["thread_id"], two["thread_id"]);
    assert_eq!(next["computer"]["cloud"], true);
    assert_eq!(sky.workspace(&second).starts(), 2);
    let on = sky
        .ask(ann, "idk_2c", json!({ "text": "And?" }))
        .expect("goes on");
    assert_eq!(on["thread_id"], next["thread_id"]);

    // Stopped, and the workspace it got its sign-in from is gone: a new sign-in takes a new one.
    sky.stop(&second, false);
    sky.stop("ws_home", true);
    let hi = json!({ "text": "Hi", "machine_id": "cloud" });
    let gone = sky.ask(ann, "idk_3", hi).expect_err("gone");
    assert_eq!(gone.code, "invalid_state");
    let waiting = sky.sql("SELECT id FROM workspaces WHERE run_state = 'queued'");
    assert!(waiting.is_empty(), "nobody else waits behind it");
    sky.home(ann, "ws_home2");
    let other = json!({ "text": "Hi", "machine_id": "cloud", "login_from": "ws_home2" });
    sky.ask(ann, "idk_3", other).expect("another");
    let third = sky.cloud(ann).workspace_id;
    assert_ne!(third, second);
    assert_eq!(sky.active(), 1, "the one before it is not left running");
}

#[test]
fn two_questions_at_once_make_or_start_one_workspace() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    let both = |one: &'static str, two: &'static str| {
        let mut one = pin!(sky.asking(ann, one, first(), sky.later()));
        let started = one.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert!(started.is_pending());
        let two = sky.ask(ann, two, first());
        (block_on(one), two)
    };
    sky.workspace("ws_home").be_slow();
    let (one, two) = both("idk_1", "idk_2");
    one.expect("the first");
    let busy = two.expect_err("the second");
    assert_eq!((busy.status, busy.code), (409, "cloud_starting"));
    let cloud = sky.cloud(ann);
    assert_eq!(sky.active(), 1);
    sky.ask(ann, "idk_2", first()).expect("in its turn");
    assert_eq!(sky.cloud(ann), cloud);

    // One that was stopped: neither archives what the other started, and nothing is sent there while
    // that start can still fail.
    sky.stop(&cloud.workspace_id, false);
    sky.machines.slow.set(true);
    let (one, two) = both("idk_3", "idk_4");
    one.expect("the first");
    assert_eq!(two.expect_err("the second").code, "cloud_starting");
    assert_eq!(sky.cloud(ann).workspace_id, cloud.workspace_id);
    assert_eq!(sky.workspace(&cloud.workspace_id).starts(), 2);

    // A request that was cut off while it had the turn does not keep it for good.
    sky.stop(&cloud.workspace_id, false);
    let until = sky.later() + 60_000;
    let turn = format!("UPDATE idea_clouds SET busy_until_ms = {until};");
    sky.w.db.exec(&turn);
    let busy = sky.ask(ann, "idk_5", first()).expect_err("busy");
    assert_eq!(busy.code, "cloud_starting");
    block_on(sky.asking(ann, "idk_5", first(), until)).expect("later");

    // Cut off after its machine was written down and before anything ran: it is started over.
    let object = sky.workspace(&cloud.workspace_id);
    block_on(object.stop(StopRequest {})).expect("stop");
    let starts = object.starts();
    sky.w.db.exec(&turn);
    let early = block_on(sky.asking(ann, "idk_6", first(), until - 1)).expect_err("early");
    assert_eq!(early.code, "cloud_starting");
    block_on(sky.asking(ann, "idk_6", first(), until + 1)).expect("started over");
    assert_eq!(object.starts(), starts + 1);
    assert_eq!(
        (sky.cloud(ann).workspace_id, sky.active()),
        (cloud.workspace_id, 1)
    );

    // The try after a cut-off start fails too: the one after that still looks whether it runs.
    block_on(object.stop(StopRequest {})).expect("stop");
    sky.w.db.exec(&turn);
    let replaces = sky.cloud(ann).machine_id;
    let bad = json!({ "text": "Hi", "machine_id": "cloud", "replaces": replaces });
    block_on(sky.asking(ann, "idk_8", bad, until + 1)).expect_err("nothing to copy");
    block_on(sky.asking(ann, "idk_9", first(), until + 2)).expect("started over");
    assert_eq!(object.starts(), starts + 2);

    // Cut off after it had started: nothing is lost, and the turn is free again.
    sky.w.db.exec(&turn);
    block_on(sky.asking(ann, "idk_7", first(), until + 3)).expect("there");
    assert_eq!(object.starts(), starts + 2);
    let turns = sky.sql("SELECT busy_until_ms FROM idea_clouds");
    assert_eq!(turns[0]["busy_until_ms"], 0);
}

#[test]
fn one_whose_sign_in_cannot_be_copied_says_so_and_takes_another() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    sky.ask(ann, "idk_1", first()).expect("ask");
    let cloud = sky.cloud(ann);
    sky.stop(&cloud.workspace_id, false);
    sky.workspace(&cloud.workspace_id).find_no_login(true);
    let nowhere = json!({ "text": "Hi", "machine_id": "cloud" });
    let out = sky.ask(ann, "idk_2", nowhere).expect_err("signed out");
    assert_eq!((out.status, out.code), (409, "invalid_state"));
    // Signed in again where it was: it starts.
    sky.workspace(&cloud.workspace_id).find_no_login(false);
    sky.ask(ann, "idk_2", first()).expect("signed in again");
    assert_eq!(sky.cloud(ann).workspace_id, cloud.workspace_id);
    // Signed in somewhere else: a new one copies that.
    sky.stop(&cloud.workspace_id, false);
    sky.workspace(&cloud.workspace_id).find_no_login(true);
    sky.home(ann, "ws_home2");
    let other = json!({ "text": "Hi", "machine_id": "cloud", "login_from": "ws_home2" });
    sky.ask(ann, "idk_3", other).expect("another");
    let next = sky.cloud(ann);
    assert_ne!(next.workspace_id, cloud.workspace_id);
    assert_eq!(sky.active(), 1);
    // The same place, which cannot lend its sign-in right now: a new one would fare no better, so none
    // is made however often somebody asks.
    sky.stop(&next.workspace_id, false);
    let object = sky.workspace(&next.workspace_id);
    object.find_no_login(true);
    let same = json!({ "text": "Hi", "machine_id": "cloud", "login_from": "ws_home2" });
    for key in ["idk_4", "idk_5"] {
        let out = sky.ask(ann, key, same.clone()).expect_err("not now");
        assert_eq!(out.code, "invalid_state");
        assert_eq!(sky.cloud(ann).workspace_id, next.workspace_id);
    }
    // Other kinds of sign-in there than the workspace was made with: a new one copies those, instead of
    // the same refusal for good.
    sky.workspace("ws_home2").sign_in(LoginKinds {
        claude: false,
        chatgpt: true,
        ..CLAUDE
    });
    sky.ask(ann, "idk_6", same.clone()).expect("a new one");
    let last = sky.cloud(ann);
    assert_ne!(last.workspace_id, next.workspace_id);
    assert_eq!(sky.active(), 1);
    // Written down as stopped, and it runs: the answer to its start was lost.
    let stopped = "UPDATE workspaces SET run_state = 'stopped' WHERE id = ";
    let stopped = format!("{stopped}'{}';", last.workspace_id);
    sky.w.db.exec(&stopped);
    sky.ask(ann, "idk_7", same).expect("a new one again");
    assert_ne!(sky.cloud(ann).workspace_id, last.workspace_id);
    assert_eq!(sky.active(), 1);
}

#[test]
fn a_conversation_from_before_it_was_started_over_says_so_and_the_next_stays_in_the_cloud() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    computer(&sky.w, ann, "mch_1", "online", "\"teumi\"");
    let old = sky.ask(ann, "idk_1", first()).expect("ask");
    assert_eq!(sky.state(ann)["over"], false);
    let since = sky.later();
    sky.w
        .db
        .exec(&format!("UPDATE idea_clouds SET since_ms = {since};"));
    let state = sky.state(ann);
    assert_eq!(
        (&state["over"], &state["computer"]["cloud"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(state["thread_id"], old["thread_id"]);
    let new = sky
        .ask(ann, "idk_2", json!({ "text": "Why?" }))
        .expect("a new one");
    assert_ne!(new["thread_id"], old["thread_id"]);
    assert_eq!(new["computer"]["cloud"], true);
    assert_eq!(sky.state(ann)["over"], false);
}

#[test]
fn the_conversations_before_this_one_stay_with_the_idea_for_whoever_had_them() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    let mut threads = Vec::new();
    for key in ["idk_1", "idk_2", "idk_3"] {
        let mut question = first();
        question["fresh"] = json!(true);
        let asked = sky.ask(ann, key, question).expect("ask");
        let thread = asked["thread_id"].as_str().expect("a thread").to_owned();
        sky.w.db.exec(&format!(
            "INSERT INTO tasks (id, org_id, thread_id, title, status) \
             VALUES ('{thread}', '{}', '{thread}', 'about {key}', 'failed');",
            ann.org_id
        ));
        threads.push(thread);
        sky.later();
    }
    let earlier = |who: &Principal| -> Vec<String> {
        let state = sky.state(who);
        let all = state["earlier"].as_array().expect("earlier");
        all.iter()
            .map(|one| one["title"].as_str().expect("title").to_owned())
            .collect()
    };
    assert_eq!(sky.state(ann)["thread_id"], threads[2]);
    assert_eq!(earlier(ann), ["about idk_2", "about idk_1"]);
    assert_eq!(earlier(&sky.w.ben), Vec::<String>::new());
    sky.w.db.exec(&format!(
        "UPDATE tasks SET deleted_at = '2026-12-29T10:00:00.000Z' WHERE thread_id = '{}';",
        threads[1]
    ));
    assert_eq!(earlier(ann), ["about idk_1"]);
}

#[test]
fn a_question_from_before_the_start_is_not_over_at_once() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    sky.ask(ann, "idk_1", first()).expect("ask");
    let since = sky.cloud(ann).since_ms;
    let fresh = json!({ "text": "Hi", "machine_id": "cloud", "fresh": true });
    let asked = block_on(sky.asking(ann, "idk_2", fresh, since - 50)).expect("ask");
    let state = sky.state(ann);
    assert_eq!(state["over"], false);
    assert_eq!(state["thread_id"], asked["thread_id"]);
}

#[test]
fn one_whose_wake_failed_or_that_lost_its_machine_is_brought_back() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    let one = sky.ask(ann, "idk_1", first()).expect("ask");
    let cloud = sky.cloud(ann);
    let made = sky.workspace(&cloud.workspace_id);
    let why = json!({ "text": "Why?" });
    made.sleep();
    sky.lose(&cloud.machine_id);
    assert_eq!(sky.state(ann)["computer"]["cloud"], true);
    // It still fails: the person hears that, and may try again.
    sky.machines.fail.set(true);
    let down = sky.ask(ann, "idk_2", why.clone()).expect_err("down");
    assert_eq!(down.status, 503);
    sky.machines.fail.set(false);
    sky.lose(&cloud.machine_id);
    let two = sky.ask(ann, "idk_2", why.clone()).expect("woken");
    assert!(!made.asleep());
    assert_eq!(two["thread_id"], one["thread_id"]);
    // Awake, with its machine revoked by hand: started over.
    sky.lose(&cloud.machine_id);
    let three = sky.ask(ann, "idk_3", why).expect("started over");
    assert_ne!(three["thread_id"], one["thread_id"]);
    assert_eq!(sky.cloud(ann).workspace_id, cloud.workspace_id);
    assert_eq!(sky.active(), 1);
}

#[test]
fn one_that_runs_and_never_connects_starts_over_when_somebody_asks_for_that() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    let one = sky.ask(ann, "idk_1", first()).expect("ask");
    let cloud = sky.cloud(ann);
    let made = sky.workspace(&cloud.workspace_id);
    let over = json!({ "text": "Why?", "restart": true });
    // It was started a moment ago, so it is on its way.
    sky.ask(ann, "idk_2", over.clone()).expect("on its way");
    assert_eq!(made.starts(), 1);
    // The page is told since when it is not connected.
    assert_eq!(sky.state(ann)["computer"]["away_since"], "");
    sky.w.db.exec(&format!(
        "UPDATE machines SET presence = 'online', presence_since = 'then' WHERE id = '{}';",
        cloud.machine_id
    ));
    assert_eq!(sky.state(ann)["computer"].get("away_since"), None);
    // Connected, it stays as it is, whatever the page thought.
    sky.clock.set(sky.clock.get() + 120_000);
    sky.ask(ann, "idk_3", over.clone()).expect("there");
    assert_eq!(made.starts(), 1);
    sky.w.db.exec(&format!(
        "UPDATE machines SET presence = 'offline' WHERE id = '{}';",
        cloud.machine_id
    ));
    assert_eq!(sky.state(ann)["computer"]["away_since"], "then");
    // Something else just woke it, so it is on its way, and is left to come up.
    made.say_started(sky.clock.get() as u64 - 5_000);
    let same = sky.ask(ann, "idk_35", over.clone()).expect("on its way");
    assert_eq!((&same["thread_id"], made.starts()), (&one["thread_id"], 1));
    made.say_started(sky.clock.get() as u64 - 120_000);
    let two = sky.ask(ann, "idk_4", over.clone()).expect("started over");
    assert_eq!(made.starts(), 2);
    assert_ne!(two["thread_id"], one["thread_id"]);
    assert_eq!(sky.active(), 1);
    // One that sleeps is only woken, and goes on with the same conversation.
    sky.clock.set(sky.clock.get() + 120_000);
    made.sleep();
    let three = sky.ask(ann, "idk_5", over).expect("woken");
    assert!(!made.asleep());
    assert_eq!(three["thread_id"], two["thread_id"]);
}

#[test]
fn a_new_one_takes_the_place_of_one_whose_sign_in_ended() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    sky.ask(ann, "idk_1", first()).expect("ask");
    let old = sky.cloud(ann);
    let mut again = first();
    again["fresh"] = json!(true);
    again["replaces"] = json!(old.machine_id);
    // Without a sign-in to go on with, the old one stays.
    let mut none = again.clone();
    none["login_from"] = Value::Null;
    let none = sky.ask(ann, "idk_2", none).expect_err("none");
    assert_eq!((none.code, sky.cloud(ann)), ("no_sign_in", old.clone()));
    sky.ask(ann, "idk_2", again.clone()).expect("a new one");
    let new = sky.cloud(ann);
    assert_ne!(new, old);
    assert_eq!(sky.active(), 1);
    // Itself is no place to take a sign-in from: it would go first.
    let itself = json!({ "text": "Hi", "machine_id": "cloud", "fresh": true, "replaces": new.machine_id,
        "login_from": new.workspace_id });
    let itself = sky.ask(ann, "idk_3", itself).expect_err("itself");
    assert_eq!((itself.code, sky.cloud(ann)), ("no_sign_in", new.clone()));
    // The same question again, after a lost answer, replaces nothing more.
    sky.ask(ann, "idk_2", again).expect("again");
    assert_eq!(sky.cloud(ann), new);
}

#[test]
fn no_room_and_no_right_to_start_it_ask_nothing() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    sky.limits.set(Limits::from_vars(Some("1"), Some("1")));
    let full = sky.ask(ann, "idk_1", first()).expect_err("full");
    assert_eq!((full.status, full.code), (429, "cloud_full"));
    assert!(sky.tasks.take().is_empty());
    // It is not left in the line, before others.
    let waiting = sky.sql("SELECT id FROM workspaces WHERE run_state = 'queued'");
    assert!(waiting.is_empty());
    sky.limits.set(Limits::default());
    sky.ask(ann, "idk_1", first()).expect("room");
    assert_eq!(sky.active(), 1);
    // An admin no longer: it would not wake for them.
    let member = Principal {
        role: crate::db::Role::Member,
        ..ann.clone()
    };
    sky.tasks.take();
    let error = sky
        .ask(&member, "idk_2", json!({ "text": "Why?" }))
        .expect_err("a member");
    assert_eq!(error.status, 403);
    assert!(sky.tasks.take().is_empty());
}

#[test]
fn the_test_model_needs_no_sign_in() {
    let sky = Sky::new();
    let body = json!({ "text": "Hi", "machine_id": "cloud", "test_model": true });
    sky.ask(&sky.ben, "idk_1", body).expect("ask");
    let made = sky.workspace(&sky.cloud(&sky.ben).workspace_id);
    assert_eq!(made.login_from(), None);
}

#[test]
fn a_cloud_computer_that_is_too_old_says_so_once_it_has_connected() {
    let sky = Sky::new();
    let ann = &sky.w.ann;
    sky.ask(ann, "idk_1", first())
        .expect("before it has connected");
    let says = |features: &str| {
        sky.w.db.exec(&format!(
            "UPDATE machines SET capabilities = '{{\"harnesses\":[\"teumi\"],\"spawn\":[\"same_dir\"],\
             \"features\":[{features}]}}' WHERE id = '{}';",
            sky.cloud(ann).machine_id
        ));
    };
    let fresh = json!({ "text": "Hi", "machine_id": "cloud", "fresh": true });
    says("\"teumi:0.1.18\"");
    let old = sky.ask(ann, "idk_2", fresh.clone()).expect_err("old");
    assert_eq!(old.code, "old_agent");
    assert!(old.message.contains("your cloud computer"));
    says("\"teumi:0.1.20\"");
    sky.ask(ann, "idk_3", fresh).expect("new enough");
}
