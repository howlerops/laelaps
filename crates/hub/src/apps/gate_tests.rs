//! APP-010: who may open live apps, decided here and kept in step at Cloudflare.

use serde_json::{Value, json};

use super::live;
use super::live_tests::World;
use super::people;
use crate::auth::test_db::{T0, block_on};
use crate::db::{Db, Role};
use crate::threads::ApiError;

const LATER: i64 = 2 * 60 * 60 * 1000;

impl World {
    fn run(&self, sql: &str) {
        block_on(self.db.execute(sql, &[])).expect("sql");
    }

    fn ask(&self, sql: &str) -> Value {
        let rows = block_on(self.db.query(sql, &[])).expect("sql");
        let all: Vec<&Value> = rows.iter().filter_map(|row| row.values().next()).collect();
        json!(all)
    }

    /// Cloudflare as it was set up by hand: a guard of all apps, whose list has Ann, and a key that may change it.
    fn guarded() -> Self {
        let w = Self::new();
        w.closed();
        w.run("UPDATE users SET email = 'Ann@Example.com' WHERE id = 'usr_ann'");
        {
            let mut cloud = w.cloud();
            cloud.list = json!({
                "id": "pol_list", "reusable": true, "app_count": 1, "decision": "allow",
                "name": "People who may open our apps", "session_duration": "24h",
                "include": [{ "email": { "email": "ann@example.com" } }], "exclude": [], "require": [],
            });
            cloud.rules = Some(vec![json!({
                "id": "app_all", "type": "self_hosted", "destinations": [{ "type": "all_workers" }],
                "policies": [{ "id": "pol_list", "reusable": true, "decision": "allow" }],
            })]);
        }
        w.sync(T0);
        w
    }

    fn bo(&self, email: &str) {
        self.run("INSERT OR IGNORE INTO users (id, display_name) VALUES ('usr_bo', 'Bo')");
        self.run(&format!(
            "INSERT INTO members (org_id, user_id, role, apps_email) VALUES ('org_1', 'usr_bo', 'admin', '{email}')"
        ));
    }

    fn sync(&self, now: i64) {
        block_on(people::sync(&*self.db, &self.account, now)).expect("sync");
    }

    fn people(&self, now: i64) -> Value {
        let account = Some(&self.account);
        block_on(people::state(&*self.db, account, &self.ann, (false, now))).expect("people")
    }

    /// The addresses Cloudflare lets in.
    fn let_in(&self) -> Vec<String> {
        let list = self.cloud().list["include"].clone();
        let all = list.as_array().expect("list").iter();
        all.map(|one| one["email"]["email"].as_str().expect("email").to_owned())
            .collect()
    }

    fn door(&self, app: &Value, everyone: bool, now: i64) -> Result<Value, ApiError> {
        let id = app["id"].as_str().expect("id");
        let what = (id, everyone, app["version"].as_i64());
        block_on(live::door(&*self.db, &self.account, &self.ann, what, now))
    }

    fn wipe(&self, app: &Value, yes: bool, now: i64) -> Result<Value, ApiError> {
        let id = app["id"].as_str().expect("id");
        block_on(live::wipe(
            &*self.db,
            &self.account,
            &self.ann,
            (id, yes),
            now,
        ))
    }
}

#[test]
fn the_list_at_cloudflare_follows_the_members() {
    let w = World::guarded();
    let good = json!({ "set_up": true, "managed": true, "in_step": true, "words": null });
    assert_eq!(w.people(T0), good);
    // It was right already, so nothing was written and nobody signed out.
    assert!(
        !w.cloud()
            .calls
            .iter()
            .any(|line| line.starts_with("PUT access"))
    );
    // Somebody joins, and somebody who has no address here does too.
    w.bo("bo@example.com");
    w.run("INSERT INTO users (id, display_name) VALUES ('usr_cy', 'Cy')");
    w.run("INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_cy', 'member')");
    w.sync(T0 + 1);
    assert_eq!(w.let_in(), ["ann@example.com", "bo@example.com"]);
    assert_eq!(w.cloud().ended, 0);
    // The rest of the policy is as it was.
    let list = w.cloud().list.clone();
    assert_eq!(
        (&list["name"], &list["session_duration"], &list["decision"]),
        (
            &json!("People who may open our apps"),
            &json!("24h"),
            &json!("allow")
        )
    );
    // Nothing changed: Cloudflare isn't asked each time, but it is now and then.
    let calls = w.cloud().calls.len();
    w.sync(T0 + 2);
    assert_eq!(w.cloud().calls.len(), calls);
    w.cloud().list["include"] = json!([{ "everyone": {} }]);
    w.sync(T0 + LATER);
    assert_eq!(w.let_in(), ["ann@example.com", "bo@example.com"]);
    // Somebody goes: off the list, and the sign-in they have is ended.
    w.run("DELETE FROM members WHERE user_id = 'usr_bo'");
    w.sync(T0 + LATER + 1);
    assert_eq!(
        (w.let_in(), w.cloud().ended),
        (vec!["ann@example.com".to_owned()], 1)
    );
}

#[test]
fn what_did_not_get_to_cloudflare_is_tried_until_it_did() {
    let w = World::guarded();
    w.bo("bo@example.com");
    w.sync(T0 + 1);
    w.run("DELETE FROM members WHERE user_id = 'usr_bo'");
    // The list got there, and ending the sign-ins did not.
    w.cloud().fault = Some(("POST access/apps/app_all/revoke_tokens", Some(500)));
    let now = w.people(T0 + 2);
    assert_eq!(
        (&now["managed"], &now["in_step"]),
        (&json!(true), &json!(false))
    );
    assert!(
        now["words"]
            .as_str()
            .expect("words")
            .contains("didn't answer")
    );
    assert_eq!(w.cloud().ended, 0);
    assert_eq!(w.people(T0 + 3)["in_step"], true);
    assert_eq!(w.cloud().ended, 1);
    // An answer that got lost is no harm either.
    w.bo("bo@example.com");
    w.cloud().fault = Some(("PUT access/policies/pol_list", None));
    assert_eq!(w.people(T0 + 4)["in_step"], false);
    assert_eq!(w.people(T0 + 5)["in_step"], true);
    // Somebody goes while the list is on its way: it is taken anew.
    w.run("UPDATE members SET apps_email = 'bo2@example.com' WHERE user_id = 'usr_bo'");
    w.cloud().meanwhile = Some((
        "PUT access/policies/pol_list",
        "DELETE FROM members WHERE user_id = 'usr_bo'",
    ));
    w.sync(T0 + 6);
    assert_eq!(w.let_in(), ["ann@example.com"]);
}

#[test]
fn nothing_is_written_over_that_is_not_plainly_ours() {
    let w = World::guarded();
    w.bo("bo@example.com");
    // Nobody has an address: an empty list is never sent.
    w.run("UPDATE users SET email = NULL");
    w.run("UPDATE members SET apps_email = NULL");
    w.sync(T0 + 1);
    assert_eq!(w.let_in(), ["ann@example.com"]);
    w.run("UPDATE users SET email = 'ann@example.com' WHERE id = 'usr_ann'");
    w.run("UPDATE members SET apps_email = 'bo@example.com' WHERE user_id = 'usr_bo'");
    for policies in [
        json!([]),
        json!([{ "id": "pol_list", "reusable": true }, { "id": "pol_2", "reusable": true }]),
    ] {
        w.cloud().rules.as_mut().expect("rules")[0]["policies"] = policies;
        assert!(w.people(T0 + 2)["words"].is_string());
        assert_eq!(w.let_in(), ["ann@example.com"]);
    }
    // Without the permission it says so, is no fault, and is found out once it is there.
    w.cloud().rules = None;
    let now = w.people(T0 + 3);
    assert_eq!(
        now,
        json!({ "set_up": true, "managed": false, "in_step": false, "words": null })
    );
}

#[test]
fn an_app_of_files_alone_is_for_the_list_or_for_everybody() {
    let w = World::guarded();
    // For the list: one person's yes is enough, nothing becomes public.
    let one = w.show("ann/bars:dist", "Bars", "one");
    let live = w.ship_closed(&one, None, T0).expect("ship");
    assert_eq!(live["closed"], true);
    w.later();
    let live = w.look(&one, T0);
    assert_eq!(
        (&live["state"], &live["closed"], &live["server"]),
        (&json!("live"), &json!(true), &json!(false))
    );
    // Opened, and shut again, with the files as they were.
    let live = w.door(&live, true, T0 + 1).expect("open");
    assert_eq!(
        (&live["state"], &live["closed"], &live["version"]),
        (&json!("live"), &json!(false), &json!(1))
    );
    let rule = w.cloud().rules.clone().expect("rules")[1].clone();
    assert_eq!(
        rule["destinations"],
        json!([{ "type": "worker", "worker_id": "tag-bars" }])
    );
    assert_eq!(w.cloud().scripts["bars"].versions.len(), 1);
    // The same once more changes nothing.
    w.door(&live, true, T0 + 2).expect("open still");
    let live = w.door(&live, false, T0 + 3).expect("shut");
    assert_eq!(live["closed"], true);
    assert_eq!(w.cloud().rules.as_ref().expect("rules").len(), 1);
    // An update says it anew.
    let two = w.show("ann/bars:dist", "Bars", "two");
    let live = w.ship(&two, Some(1), T0 + 4).expect("update");
    assert_eq!(
        (&live["version"], &live["closed"]),
        (&json!(2), &json!(false))
    );
    // Undo changes the files and leaves who gets in.
    let live = w.undo(&live, 1, T0 + 5).expect("undo");
    assert_eq!(
        (&live["version"], &live["closed"]),
        (&json!(1), &json!(false))
    );
    let refused = w.ship(&one, Some(1), T0 + 6).unwrap_err();
    assert_eq!(refused.code, "already_live");
}

#[test]
fn opening_an_app_to_everybody_takes_two() {
    let mut w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.bo("bo@example.com");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    let live = w.door(&live, true, T0 + 1).expect("ask");
    assert_eq!(
        (&live["closed"], &live["asked"]["by"]["id"]),
        (&json!(true), &json!("usr_ann"))
    );
    // Her own second press is no second person, and neither is an update that opens it.
    assert_eq!(w.door(&live, true, T0 + 2).expect("ask")["closed"], true);
    assert_eq!(w.ship(&one, Some(1), T0 + 2).expect("ask")["closed"], true);
    w.ann.user_id = "usr_bo".to_owned();
    let live = w.ship(&one, Some(1), T0 + 3).expect("yes");
    assert_eq!(
        (&live["state"], &live["closed"], &live["asked"]),
        (&json!("live"), &json!(false), &Value::Null)
    );
    // Shutting it takes one.
    assert_eq!(w.door(&live, false, T0 + 4).expect("shut")["closed"], true);
    w.ann.role = Role::Viewer;
    assert_eq!(w.door(&live, false, T0 + 5).unwrap_err().status, 403);
}

#[test]
fn an_app_that_keeps_things_shuts_by_itself_and_is_never_opened() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["closed"], false);
    // The rule that let everybody in goes first, so nobody has to take it away by hand.
    let two = w.serve("<p>two", "two");
    let live = w.ship_closed(&two, Some(1), T0 + 1).expect("server");
    assert_eq!(
        (&live["closed"], &live["kept"]),
        (&json!(true), &json!(true))
    );
    let calls = w.cloud().calls.clone();
    let at = |words: &str| calls.iter().rposition(|line| line == words).expect("call");
    assert!(at("DELETE access/apps/app_1") < at("POST scripts/bars/deployments"));
    assert_eq!(w.door(&live, true, T0 + 2).unwrap_err().code, "keeps");
}

#[test]
fn a_door_that_did_not_turn_is_said_and_never_guessed() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    // It went live, and Cloudflare didn't open it to everybody.
    w.cloud().fault = Some(("POST access/apps", Some(400)));
    let live = w.ship(&one, None, T0).expect("ship");
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("only for the people")
    );
    w.later();
    let live = w.look(&one, T0);
    assert_eq!(
        (&live["state"], &live["closed"]),
        (&json!("live"), &json!(true))
    );
    // Done, and the answer got lost.
    w.cloud().fault = Some(("POST access/apps", None));
    let live = w.door(&live, true, T0 + 1).expect("open");
    assert_eq!(
        (&live["closed"], &live["failed"]),
        (&json!(false), &Value::Null)
    );
    // It can't be shut: it is said to be open still.
    w.cloud().fault = Some(("DELETE access/apps", Some(400)));
    let same = w.door(&live, false, T0 + 2).expect("said");
    assert_eq!(same["closed"], false);
    assert!(same["failed"].is_string());
    w.cloud().fault = Some(("DELETE access/apps", Some(500)));
    // Nobody answered: the look right after it tries again.
    let live = w.door(&live, false, T0 + 3).expect("shut");
    assert_eq!(
        (&live["closed"], &live["failed"]),
        (&json!(true), &Value::Null)
    );
    // A rule somebody made by hand for this app alone stays, and is named as the reason.
    w.cloud().rules.as_mut().expect("rules").push(json!({
        "id": "app_hand", "destinations": [{ "type": "worker", "worker_id": "tag-bars" }],
        "policies": [{ "decision": "allow", "include": [{ "email": { "email": "x@example.com" } }] }],
    }));
    let live = w.look(&one, T0 + 5);
    let live = w.door(&live, true, T0 + 6).expect("said");
    assert!(live["failed"].as_str().expect("why").contains("by hand"));
}

#[test]
fn what_an_app_saved_goes_only_off_the_internet_and_with_two() {
    let mut w = World::guarded();
    let one = w.serve("<p>one", "one");
    let live = w.ship_closed(&one, None, T0).expect("ship");
    assert_eq!(w.wipe(&live, true, T0 + 1).unwrap_err().code, "still_live");
    w.bo("bo@example.com");
    let live = w.off(&live, T0 + 2).expect("off");
    let asked = w.wipe(&live, true, T0 + 3).expect("ask");
    assert_eq!(asked["wipe"]["by"]["id"], "usr_ann");
    w.wipe(&live, true, T0 + 4).expect("no second person");
    assert!(w.cloud().scripts.contains_key("laelaps-server-bars"));
    assert_eq!(
        w.wipe(&live, false, T0 + 5).expect("back")["wipe"],
        Value::Null
    );
    w.wipe(&live, true, T0 + 6).expect("ask");
    w.ann.user_id = "usr_bo".to_owned();
    let live = w.wipe(&live, true, T0 + 7).expect("yes");
    assert_eq!(
        (&live["kept"], &live["undo"], &live["wipe"], &live["server"]),
        (&json!(false), &Value::Null, &Value::Null, &json!(true))
    );
    assert!(!w.cloud().scripts.contains_key("laelaps-server-bars"));
    assert_eq!(
        w.wipe(&live, true, T0 + 8).unwrap_err().code,
        "nothing_kept"
    );
    assert_eq!(
        w.ask("SELECT COUNT(*) AS n FROM audit_log WHERE action = 'app.live_wipe'"),
        json!([1])
    );
    // It can go live again, with a server that is made anew.
    let two = w.serve("<p>two", "two");
    let live = w.ship_closed(&two, None, T0 + 9).expect("again");
    assert_eq!((&live["version"], &live["kept"]), (&json!(2), &json!(true)));
}
