//! APP-010: who may open live apps, decided here and kept in step at Cloudflare.

use serde_json::{Value, json};

use super::live;
use super::live_tests::World;
use super::people;
use crate::auth::Principal;
use crate::auth::policy::member_policy;
use crate::auth::test_db::{T0, block_on};
use crate::db::{Db, Role};
use crate::members;
use crate::threads::ApiError;

const LATER: i64 = 2 * 60 * 60 * 1000;
/// Longer than a call can take, and than a release that was cut off is waited for.
const MINUTES: i64 = 6 * 60 * 1000;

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
        // Once more than for him: everybody who got in by hand is out again too.
        (vec!["ann@example.com".to_owned()], 2)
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
    w.people(T0 + 3);
    assert_eq!(w.cloud().ended, 1);
    // It is said once no call of before can be on its way.
    assert_eq!(w.people(T0 + 3 + LATER)["in_step"], true);
    // An answer that got lost is no harm either.
    w.bo("bo@example.com");
    w.cloud().fault = Some(("PUT access/policies/pol_list", None));
    assert_eq!(w.people(T0 + LATER + 4)["in_step"], false);
    assert_eq!(w.people(T0 + LATER + MINUTES)["in_step"], true);
    // Somebody goes while the list is on its way: it is taken anew.
    w.run("UPDATE members SET apps_email = 'bo2@example.com' WHERE user_id = 'usr_bo'");
    w.cloud().meanwhile = Some((
        "PUT access/policies/pol_list",
        "DELETE FROM members WHERE user_id = 'usr_bo'",
    ));
    w.sync(T0 + LATER + MINUTES + 1);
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
    w.run("UPDATE apps_gate SET managed = 0, asked_at_ms = 0");
    w.cloud().list["include"] = json!([{ "email": { "email": "ann@example.com" } }]);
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
    w.people(T0 + 3);
    let unset = json!({ "set_up": true, "managed": false, "in_step": false, "words": null });
    assert_eq!(w.people(T0 + 4), unset);
}

#[test]
fn a_permission_that_was_taken_away_is_said() {
    let w = World::guarded();
    w.bo("bo@example.com");
    w.sync(T0 + 1);
    // Somebody goes, and Cloudflare refuses: he can still get in there, so nobody may think it is done.
    w.run("DELETE FROM members WHERE user_id = 'usr_bo'");
    let rules = w.cloud().rules.take();
    let now = w.people(T0 + 2);
    assert_eq!(
        (&now["managed"], &now["in_step"]),
        (&json!(true), &json!(false))
    );
    assert!(now["words"].is_string());
    w.cloud().rules = rules;
    assert_eq!(w.people(T0 + 3)["in_step"], true);
    assert_eq!(w.let_in(), ["ann@example.com"]);
    // To have Cloudflare asked anew takes an admin.
    let anew = |role| {
        let mut who = w.ann.clone();
        who.role = role;
        block_on(people::state(
            &*w.db,
            Some(&w.account),
            &who,
            (true, T0 + 4),
        ))
    };
    assert_eq!(anew(Role::Admin).expect("admin")["in_step"], true);
    assert_eq!(anew(Role::Member).unwrap_err().status, 403);
}

#[test]
fn what_a_try_that_was_cut_off_wrote_is_set_right_at_once() {
    let w = World::guarded();
    // It wrote the list, and nobody noted what.
    w.run("UPDATE apps_gate SET dirty = 1");
    w.cloud().list["include"] = json!([{ "email": { "email": "gone@example.com" } }]);
    assert_eq!(w.people(T0 + 1)["in_step"], true);
    assert_eq!(w.let_in(), ["ann@example.com"]);
    // Another one began to write meanwhile, so what is there isn't known yet.
    w.bo("bo@example.com");
    w.cloud().meanwhile = Some((
        "PUT access/policies/pol_list",
        "UPDATE apps_gate SET dirty = dirty + 1",
    ));
    assert_eq!(w.people(T0 + 2)["in_step"], false);
    // Its call can still be on its way.
    assert_eq!(w.people(T0 + 3)["in_step"], false);
    assert_eq!(w.people(T0 + MINUTES)["in_step"], true);
    // Somebody was taken off while the sign-ins of others were ended: they are ended once more.
    w.run("DELETE FROM members WHERE user_id = 'usr_bo'");
    w.cloud().meanwhile = Some((
        "POST access/apps/app_all/revoke_tokens",
        "UPDATE apps_gate SET revoke = revoke + 1",
    ));
    let ended = w.cloud().ended;
    assert_eq!(w.people(T0 + MINUTES + 1)["in_step"], false);
    assert_eq!(w.people(T0 + MINUTES + 2)["in_step"], true);
    assert_eq!(w.cloud().ended, ended + 2);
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

#[test]
fn a_yes_of_two_is_used_up_by_what_it_was_to() {
    let mut w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.bo("bo@example.com");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    w.door(&live, true, T0 + 1).expect("ask");
    w.ann.user_id = "usr_bo".to_owned();
    assert_eq!(w.door(&live, true, T0 + 2).expect("yes")["closed"], false);
    w.door(&live, false, T0 + 3).expect("shut");
    // What she agreed to was the time before.
    let live = w.door(&live, true, T0 + 4).expect("ask");
    assert_eq!(
        (&live["closed"], &live["asked"]["by"]["id"]),
        (&json!(true), &json!("usr_bo"))
    );
}

#[test]
fn an_update_opens_nothing_that_was_shut_meanwhile() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["closed"], false);
    // Somebody took the rule away at Cloudflare.
    w.cloud().rules.as_mut().expect("rules").truncate(1);
    let two = w.show("ann/bars:dist", "Bars", "two");
    let live = w.ship(&two, Some(1), T0 + 1).expect("update");
    assert_eq!(
        (&live["version"], &live["closed"]),
        (&json!(2), &json!(true))
    );
    assert_eq!(w.cloud().rules.as_ref().expect("rules").len(), 1);
}

#[test]
fn a_rule_for_its_address_or_with_more_in_it_was_made_by_hand() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    let all = json!([{ "decision": "bypass", "include": [{ "everyone": {} }] }]);
    let of_it = json!([{ "type": "worker", "worker_id": "tag-bars" }]);
    for rule in [
        json!({ "name": "x", "destinations": [{ "type": "public", "uri": "bars.our-apps.workers.dev" }], "policies": all }),
        json!({ "name": "x", "destinations": [{ "type": "public", "uri": "*.workers.dev/help" }], "policies": all }),
        json!({ "name": "x", "self_hosted_domains": ["bars.our-apps.workers.dev"], "policies": all }),
        json!({ "name": "x", "domain": "BARS.our-apps.workers.dev/", "policies": all }),
        json!({ "name": "x", "destinations": of_it, "policies": all }),
        json!({ "name": "Bars, open to everyone", "destinations": [of_it[0], { "type": "worker", "worker_id": "tag-b" }], "policies": all }),
        json!({ "name": "Bars, open to everyone", "destinations": of_it, "policies": [
            { "decision": "bypass", "include": [{ "everyone": {} }], "require": [{ "ip": { "ip": "10.0.0.0/8" } }] }] }),
    ] {
        assert_eq!(w.look(&one, T0 + 1)["closed"], true);
        w.cloud().rules.as_mut().expect("rules").push(rule.clone());
        let said = w.door(&live, true, T0 + 1).expect("said");
        let why = said["failed"].as_str().expect("why");
        assert!(why.contains("by hand"), "{rule}: {why}");
        let last = w.cloud().rules.as_mut().expect("rules").pop();
        assert_eq!(last, Some(rule));
    }
    // One of another address is no matter.
    let other = json!({ "id": "app_b", "domain": "foobars.our-apps.workers.dev", "policies": all });
    w.cloud().rules.as_mut().expect("rules").push(other);
    let live = w.look(&one, T0 + 2);
    assert_eq!(w.door(&live, true, T0 + 3).expect("open")["closed"], false);
    // And one made by the steps we give is ours to take away.
    w.cloud().rules.as_mut().expect("rules")[2]["name"] = "My bars, open to everyone".into();
    let live = w.look(&one, T0 + 4);
    assert_eq!(w.door(&live, false, T0 + 5).expect("shut")["closed"], true);
}

#[test]
fn an_app_is_said_to_be_shut_once_it_was_seen() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    // Cloudflare's machines take a moment: strangers still get the page.
    w.cloud().everyone.push("bars".to_owned());
    let live = w.door(&live, false, T0 + 1).expect("shut");
    assert_eq!(
        (&live["state"], &live["closed"], &live["closing"]),
        (&json!("checking"), &json!(false), &json!(true))
    );
    // It can be pressed once more meanwhile.
    let live = w.door(&live, false, T0 + 2).expect("again");
    assert_eq!(live["closing"], true);
    w.cloud().everyone.clear();
    let live = w.look(&one, T0 + 3);
    assert_eq!(
        (&live["state"], &live["closed"], &live["closing"]),
        (&json!("live"), &json!(true), &json!(false))
    );
}

#[test]
fn a_change_that_failed_on_the_way_says_who_gets_in_now() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    w.look(&one, T0);
    // The rule was gone already when the new version was refused.
    let two = w.serve("<p>two", "two");
    w.cloud().fault = Some(("POST scripts/bars/deployments", Some(400)));
    let live = w.ship_closed(&two, Some(1), T0 + 1).expect("said");
    assert!(live["failed"].is_string());
    assert_eq!(
        (&live["version"], &live["closed"]),
        (&json!(1), &json!(true))
    );
}

#[test]
fn one_that_opens_late_shuts_again_what_was_shut_since() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    // While the call is on its way it counts as cut off, and somebody put a version there for the list alone.
    w.cloud().meanwhile = Some((
        "POST access/apps",
        "INSERT INTO live_releases (app_id, number, kind, version, state, upload, closed, door, checks, created_at_ms) \
         SELECT id, 3, 'ship', 2, 'live', 'v0', 1, 'shut', '[{\"path\":\"\"}]', 0 FROM live_apps",
    ));
    let live = w.door(&live, true, T0 + 1).expect("late");
    assert_eq!(live["closed"], true);
    assert_eq!(w.cloud().rules.as_ref().expect("rules").len(), 1);
}

#[test]
fn an_ask_to_delete_says_nothing_about_what_is_saved_later() {
    let mut w = World::guarded();
    w.bo("bo@example.com");
    w.ann.user_id = "usr_bo".to_owned();
    let one = w.serve("<p>one", "one");
    w.ship_closed(&one, None, T0).expect("ask");
    w.ann.user_id = "usr_ann".to_owned();
    let live = w.ship_closed(&one, None, T0).expect("ship");
    let live = w.off(&live, T0 + 1).expect("off");
    let live = w.wipe(&live, true, T0 + 2).expect("ask");
    assert_eq!(live["wipe"]["by"]["id"], "usr_ann");
    // It was there again since, and people saved more.
    let live = w.undo(&live, 1, T0 + 3).expect("back");
    assert_eq!(live["wipe"], Value::Null);
    let live = w.off(&live, T0 + 4).expect("off");
    w.ann.user_id = "usr_bo".to_owned();
    let live = w.wipe(&live, true, T0 + 5).expect("ask");
    assert_eq!(live["wipe"]["by"]["id"], "usr_bo");
    assert!(w.cloud().scripts.contains_key("laelaps-server-bars"));
}

#[test]
fn nothing_else_goes_on_while_what_was_saved_is_deleted() {
    let w = World::guarded();
    let one = w.serve("<p>one", "one");
    let live = w.ship_closed(&one, None, T0).expect("ship");
    let live = w.off(&live, T0 + 1).expect("off");
    // No answer: it may still be on its way.
    w.cloud().fault = Some(("DELETE scripts/laelaps-server-bars", Some(500)));
    let live = w.wipe(&live, true, T0 + 2).expect("sent");
    assert_eq!(
        (&live["state"], &live["wiping"]),
        (&json!("sending"), &json!(true))
    );
    assert_eq!(w.undo(&live, 1, T0 + 3).unwrap_err().code, "busy");
    assert_eq!(w.ship_closed(&one, None, T0 + 4).unwrap_err().code, "busy");
    assert_eq!(w.look(&one, T0 + 5)["wiping"], true);
    assert!(w.cloud().scripts.contains_key("laelaps-server-bars"));
    // A later look finishes it.
    let live = w.look(&one, T0 + MINUTES);
    assert_eq!(
        (
            &live["state"],
            &live["kept"],
            &live["undo"],
            &live["wiping"]
        ),
        (&json!("off"), &json!(false), &Value::Null, &json!(false))
    );
    assert!(!w.cloud().scripts.contains_key("laelaps-server-bars"));
    // One that answers isn't deleted, whatever is known here.
    let two = w.serve("<p>two", "two");
    let live = w.ship_closed(&two, None, T0 + MINUTES + 1).expect("again");
    let live = w.off(&live, T0 + MINUTES + 2).expect("off");
    w.cloud().scripts.get_mut("bars").expect("bars").open = true;
    let live = w.wipe(&live, true, T0 + MINUTES + 3).expect("said");
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("nothing was deleted")
    );
    assert!(w.cloud().scripts.contains_key("laelaps-server-bars"));
}

#[test]
fn an_app_with_many_changes_still_knows_that_it_keeps_things() {
    let w = World::guarded();
    let one = w.serve("<p>one", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    w.run(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 150) \
         INSERT INTO live_releases (app_id, number, kind, version, state, upload, closed, created_at_ms) \
         SELECT live_apps.id, i, 'ship', i, 'live', 'v0', 1, 0 FROM n, live_apps",
    );
    let live = w.look(&one, T0);
    assert_eq!(
        (&live["server"], &live["kept"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(w.door(&live, true, T0 + 1).unwrap_err().code, "keeps");
}

#[test]
fn the_first_time_nobody_who_was_put_there_by_hand_is_dropped() {
    let w = World::guarded();
    let hand = |list: &[&str]| {
        w.run("UPDATE apps_gate SET managed = 0, asked_at_ms = 0, listed = '[]'");
        let all = list
            .iter()
            .map(|one| json!({ "email": { "email": one } }))
            .collect();
        w.cloud().list["include"] = all;
    };
    hand(&["ann@example.com", "kay@example.com"]);
    for now in [T0 + 1, T0 + 2] {
        let now = w.people(now);
        assert_eq!(now["managed"], false);
        assert!(now["words"].as_str().expect("why").contains("no member"));
        assert_eq!(w.let_in(), ["ann@example.com", "kay@example.com"]);
    }
    // Nor is everybody, where nobody here has an address.
    w.run("UPDATE users SET email = NULL");
    w.people(T0 + 3);
    w.people(T0 + 4);
    assert_eq!(
        (w.let_in().len(), w.cloud().ended),
        (2, 0),
        "nobody is locked out"
    );
    // Once they are members it goes on.
    w.run("UPDATE users SET email = 'ann@example.com' WHERE id = 'usr_ann'");
    w.bo("kay@example.com");
    assert_eq!(w.people(T0 + 5)["in_step"], true);
}

#[test]
fn an_address_that_cannot_be_one_keeps_nobody_else_off_the_list() {
    let w = World::guarded();
    w.bo("bo@example.com");
    w.run("INSERT INTO users (id, display_name, email) VALUES ('usr_cy', 'Cy', 'not an address')");
    w.run("INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_cy', 'member')");
    w.run("DELETE FROM members WHERE user_id = 'usr_bo'");
    assert_eq!(w.people(T0 + 1)["in_step"], true);
    assert_eq!(w.let_in(), ["ann@example.com"]);
}

#[test]
fn without_the_permission_any_more_apps_still_get_their_updates() {
    let w = World::guarded();
    let one = w.serve("<p>one", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["state"], "live");
    let rules = w.cloud().rules.take();
    let two = w.serve("<p>two", "two");
    // The first press finds out, and the next goes by what the address does.
    let said = w.ship_closed(&two, Some(1), T0 + 1).expect("said");
    assert!(said["failed"].is_string());
    let live = w.ship_closed(&two, Some(1), T0 + 2).expect("update");
    assert_eq!(
        (&live["version"], &live["failed"]),
        (&json!(2), &Value::Null)
    );
    let refused = w.door(&live, true, T0 + 3).unwrap_err();
    assert!(["keeps", "no_gate"].contains(&refused.code));
    let now = w.people(T0 + 4);
    assert_eq!(
        (now["in_step"] == true, now["words"].is_string()),
        (false, true)
    );
    // It is back.
    w.cloud().rules = rules;
    assert_eq!(w.people(T0 + 5)["in_step"], true);
    assert_eq!(w.door(&live, true, T0 + 6).unwrap_err().code, "keeps");
}

#[test]
fn a_press_that_said_nothing_of_opening_it_does_not() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    w.look(&one, T0);
    let two = w.show("ann/bars:dist", "Bars", "two");
    let yes = live::Yes {
        public: true,
        signed_in: false,
        instead_of: Some(1),
        was_closed: false,
    };
    let what = (two.as_str(), yes);
    let pressed = live::ship(&*w.db, &w.blobs, &w.account, &w.ann, what, T0 + 1);
    assert_eq!(block_on(pressed).unwrap_err().code, "changed");
    assert_eq!(w.look(&one, T0 + 2)["closed"], true);
}

#[test]
fn undo_while_it_closes_leaves_it_closing() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    w.look(&one, T0);
    let two = w.show("ann/bars:dist", "Bars", "two");
    let live = w.ship(&two, Some(1), T0 + 1).expect("update");
    w.cloud().everyone.push("bars".to_owned());
    let live = w.door(&live, false, T0 + 2).expect("shut");
    let live = w.undo(&live, 1, T0 + 3).expect("undo");
    assert_eq!(
        (&live["version"], &live["closing"]),
        (&json!(1), &json!(true))
    );
    w.cloud().everyone.clear();
    let live = w.look(&one, T0 + 4);
    assert_eq!(
        (&live["state"], &live["closed"]),
        (&json!("live"), &json!(true))
    );
}

#[test]
fn nothing_takes_an_owner_off_the_list() {
    let w = World::guarded();
    w.bo("bo@example.com");
    w.sync(T0 + 1);
    // Another address is one more for them, and not one instead.
    w.run("UPDATE members SET apps_email = 'typo@example.com' WHERE user_id = 'usr_ann'");
    w.sync(T0 + 2);
    let all = ["ann@example.com", "bo@example.com", "typo@example.com"];
    assert_eq!(w.let_in(), all);
    // An admin can neither change theirs nor remove them.
    let bo = Principal {
        user_id: "usr_bo".to_owned(),
        role: Role::Admin,
        ..w.ann.clone()
    };
    for (method, path) in [
        ("PUT", "/v1/members/usr_ann/email"),
        ("DELETE", "/v1/members/usr_ann"),
        ("PATCH", "/v1/members/usr_ann"),
    ] {
        let policy = member_policy(method, path).expect("a route");
        let body = json!({ "email": "x@example.com", "role": "viewer" });
        let asked = members::handle(&*w.db, &bo, &policy, method, &body, T0, "");
        assert_eq!(block_on(asked).unwrap_err().status, 403, "{method} {path}");
    }
    // And whatever became of the rows, no list without an owner is sent.
    for sql in [
        "UPDATE members SET role = 'admin' WHERE user_id = 'usr_ann'",
        "UPDATE users SET email = NULL WHERE id = 'usr_ann'",
        "DELETE FROM members WHERE user_id = 'usr_ann'",
    ] {
        w.run(sql);
        w.cloud().calls.clear();
        let now = w.people(T0 + LATER);
        assert!(now["words"].as_str().expect("why").contains("no owner"));
        assert_eq!(w.let_in(), all);
        assert_eq!(w.cloud().ended, 0);
    }
}

#[test]
fn without_the_permission_or_an_answer_nothing_opens_wider() {
    let w = World::guarded();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    let live = w.look(&one, T0);
    assert_eq!(live["closed"], false);
    w.cloud().refused = true;
    // Closing it can't be done, and it is said to be open still.
    let same = w.door(&live, false, T0 + 1).expect("said");
    assert_eq!(same["closed"], false);
    assert!(same["failed"].as_str().expect("why").contains("may not"));
    // A new one stays shut, and says so.
    let other = w.show("ann/dots:dist", "Dots", "dots");
    w.ship(&other, None, T0 + 2).expect("ship");
    w.later();
    assert_eq!(w.look(&other, T0 + 2)["closed"], true);
    w.cloud().refused = false;
    w.people(T0 + 3);
    // Each call of opening it that is refused or gets no answer leaves it shut, or says that it is open.
    let live = w.look(&other, T0 + 3);
    for (n, (line, status)) in [
        ("GET access/apps", Some(403)),
        ("GET access/apps", Some(500)),
        ("GET scripts", Some(500)),
        ("POST access/apps", Some(400)),
        ("POST access/apps", Some(403)),
        ("POST access/apps", Some(500)),
    ]
    .into_iter()
    .enumerate()
    {
        let now = T0 + 10 * (1 + i64::try_from(n).expect("n"));
        w.cloud().fault = Some((line, status));
        let said = w.door(&live, true, now).expect("said");
        w.cloud().fault = None;
        let open = w
            .cloud()
            .rules
            .iter()
            .flatten()
            .any(|rule| rule["destinations"][0]["worker_id"] == "tag-dots");
        assert_eq!(said["closed"], !open, "{line} {status:?}");
        // One that got no answer on the way there may have been done after all.
        if open {
            assert_eq!(line, "GET scripts");
            w.door(&said, false, now + 1).expect("shut");
        } else {
            let why = said["failed"].as_str().expect("why");
            assert!(why.contains("only for the people"), "{line}: {why}");
        }
        w.people(now + 1);
    }
}
