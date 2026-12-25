//! Live tests of ideas (IDEA-001, client-api.md §5.21) through the hub, the A2A Worker and D1: two
//! saves sent at the same moment from one version, and people outside the org. Run with
//! `bash scripts/hub-test.sh ideas`; with `HUB_DEV_FIXTURES=0` it checks that ideas are off.

mod common;

use std::sync::{Barrier, Mutex, MutexGuard, PoisonError};

use common::{Reply, http, http_as, unique};
use serde_json::{Value, json};

/// Holds the hub for one test: some look into its database with wrangler, and SQLite answers whoever
/// writes in that moment with "database is locked".
fn in_turn() -> MutexGuard<'static, ()> {
    static HUB: Mutex<()> = Mutex::new(());
    HUB.lock().unwrap_or_else(PoisonError::into_inner)
}

fn dev_fixtures() -> bool {
    std::env::var("HUB_DEV_FIXTURES").map_or(true, |v| v.trim() != "0")
}

/// A new idea of the dev org's; returns its id.
fn idea() -> String {
    let key = unique("idk", "idea");
    let words = json!({ "title": "A factory", "body": "It makes apps." });
    let made = http("POST", "/v1/ideas", true, Some(&key), Some(&words));
    assert_eq!(made.status, 201, "create: {}", made.body);
    let again = http("POST", "/v1/ideas", true, Some(&key), Some(&words));
    assert_eq!(again.json()["id"], made.json()["id"], "a retry");
    made.json()["id"].as_str().expect("id").to_owned()
}

fn save(id: &str, base: i64, words: &str) -> Reply {
    let body = json!({ "base": base, "title": "A factory", "body": words });
    let path = format!("/v1/ideas/{id}/versions");
    http("POST", &path, true, None, Some(&body))
}

fn get(path: &str) -> Value {
    let reply = http("GET", path, true, None, None);
    assert_eq!(reply.status, 200, "GET {path}: {}", reply.body);
    reply.json()
}

#[test]
fn of_saves_at_the_same_moment_one_wins_and_every_wording_stays() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    const WRITERS: usize = 6;
    const ROUNDS: i64 = 5;
    let id = idea();
    for base in 1..=ROUNDS {
        let start = Barrier::new(WRITERS);
        let replies: Vec<Reply> = std::thread::scope(|scope| {
            let sent: Vec<_> = (0..WRITERS)
                .map(|n| {
                    let (id, start) = (&id, &start);
                    scope.spawn(move || {
                        start.wait();
                        save(id, base, &format!("Round {base}, writer {n}: \"é\"\n"))
                    })
                })
                .collect();
            sent.into_iter()
                .map(|reply| reply.join().expect("save"))
                .collect()
        });
        let won: Vec<usize> = (0..WRITERS).filter(|n| replies[*n].status == 200).collect();
        assert_eq!(won.len(), 1, "round {base}: one save wins");
        for (n, reply) in replies.iter().enumerate() {
            let answer = reply.json();
            let words = format!("Round {base}, writer {n}: \"é\"\n");
            let version = if n == won[0] {
                assert_eq!(answer["version"], base + 1, "{answer}");
                assert_eq!(answer["body"], words, "{answer}");
                &answer["version_id"]
            } else {
                assert_eq!(reply.status, 409, "{answer}");
                assert_eq!(answer["error"], "conflict", "{answer}");
                assert_eq!(answer["idea"]["version"], base + 1, "{answer}");
                &answer["kept"]["id"]
            };
            let version = version.as_str().expect("version id");
            let read = get(&format!("/v1/ideas/{id}/versions/{version}"));
            assert_eq!(read["body"], words, "{read}");
        }
    }
    let all = get(&format!("/v1/ideas/{id}/versions"));
    let count = all["versions"].as_array().map(Vec::len);
    assert_eq!(count, Some(1 + WRITERS * ROUNDS as usize), "{all}");
    let listed = get("/v1/ideas");
    let listed = listed["ideas"].as_array().expect("ideas");
    let ours: Vec<_> = listed.iter().filter(|i| i["id"] == id.as_str()).collect();
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0]["version"], ROUNDS + 1);
}

#[test]
fn only_a_person_of_the_org_opens_an_idea() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let id = idea();
    let path = format!("/v1/ideas/{id}");
    let versions = format!("{path}/versions");
    let talks = format!("{path}/talks");
    let words = json!({ "base": 1, "title": "Mine", "body": "Mine now." });

    // Another org, with an owner of its own.
    let secret = std::env::var("BOOTSTRAP_OWNER_TOKEN").expect("run it with scripts/hub-test.sh");
    let org = json!({ "org_name": "Elsewhere", "user_name": "Eve" });
    let eve = http_as(
        "POST",
        "/v1/auth/bootstrap",
        Some(&secret),
        None,
        Some(&org),
    );
    assert_eq!(eve.status, 201, "bootstrap: {}", eve.body);
    let eve = eve.json()["session"]["token"]
        .as_str()
        .expect("token")
        .to_owned();
    for (method, path, body) in [
        ("GET", &path, None),
        ("GET", &versions, None),
        ("POST", &versions, Some(&words)),
        ("DELETE", &path, None),
        ("GET", &talks, None),
        ("POST", &talks, Some(&words)),
    ] {
        let reply = http_as(method, path, Some(&eve), None, body);
        assert_eq!(reply.status, 404, "{method} {path}: {}", reply.body);
        let nobody = http_as(method, path, None, None, body);
        assert_eq!(nobody.status, 401, "{method} {path}: {}", nobody.body);
    }
    let hers = http_as("GET", "/v1/ideas", Some(&eve), None, None);
    assert_eq!(hers.json()["ideas"], json!([]), "{}", hers.body);
    assert_eq!(get(&path)["body"], "It makes apps.");
}

/// Whether `words` are in any version or audit row of the hub's local D1 database.
fn d1_holds(words: &str) -> bool {
    let out = std::process::Command::new("wrangler")
        .args(["d1", "execute", "DB", "--local", "--json", "--persist-to"])
        .arg(std::env::var("HUB_PERSIST").expect("run it with scripts/hub-test.sh"))
        .args([
            "--command",
            "SELECT title, body FROM idea_versions; SELECT title, body FROM idea_talks; \
             SELECT detail_json FROM audit_log",
        ])
        .current_dir(std::env::var("HUB_DIR").expect("run it with scripts/hub-test.sh"))
        .output()
        .expect("run wrangler");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{text}");
    text.contains(words)
}

#[test]
fn a_person_deletes_a_wording_and_then_the_idea_for_good() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let id = idea();
    let path = format!("/v1/ideas/{id}");
    let secret = unique("slip", "words");
    let oops = save(&id, 1, &format!("Pasted by mistake: {secret}"));
    assert_eq!(oops.status, 200, "{}", oops.body);
    let oops = format!(
        "{path}/versions/{}",
        oops.json()["version_id"].as_str().expect("id")
    );
    assert!(d1_holds(&secret), "the words are there before");

    let delete = |path: &str| http("DELETE", path, true, None, None);
    let left = delete(&oops);
    assert_eq!(left.status, 200, "{}", left.body);
    assert_eq!(
        left.json()["deleted"]["by"]["id"],
        "usr_dev",
        "{}",
        left.body
    );
    assert_eq!(get(&oops)["body"], "");
    assert_eq!(get(&path)["body"], "It makes apps.");
    assert!(!d1_holds(&secret), "the words are gone after");
    let next = save(&id, 1, "It ships apps.");
    assert_eq!(next.json()["version"], 3, "{}", next.body);

    let first = &get(&format!("{path}/versions"))["versions"][2]["id"];
    let first = format!("{path}/versions/{}", first.as_str().expect("id"));
    assert_eq!(delete(&first).status, 200);
    let newest = get(&path)["version_id"].as_str().expect("id").to_owned();
    let last = delete(&format!("{path}/versions/{newest}"));
    assert_eq!(
        (last.status, &last.json()["error"]),
        (409, &json!("last_version"))
    );

    let gone = delete(&path);
    assert_eq!(gone.status, 200, "{}", gone.body);
    for path in [&path, &format!("{path}/versions"), &first] {
        let reply = http("GET", path, true, None, None);
        assert_eq!(reply.status, 404, "{path}: {}", reply.body);
    }
    assert_eq!(save(&id, 3, "Back?").status, 404);
}

#[test]
fn a_talk_stays_word_for_word_until_a_person_deletes_it_for_good() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let id = idea();
    let talks = format!("/v1/ideas/{id}/talks");
    let secret = unique("said", "words");
    let words = json!({ "title": "Call", "body": format!("Ada: \"é\"\n\n  Bo: {secret}\n") });
    let key = unique("idk", "talk");
    let made = http("POST", &talks, true, Some(&key), Some(&words));
    assert_eq!(made.status, 201, "{}", made.body);
    let again = http("POST", &talks, true, Some(&key), Some(&words));
    assert_eq!(again.json()["id"], made.json()["id"], "a retry");
    let talk = format!("{talks}/{}", made.json()["id"].as_str().expect("id"));
    assert_eq!(get(&talk)["body"], words["body"]);
    let listed = get(&talks);
    assert_eq!(
        listed["talks"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    // Adding a talk is no wording of the page.
    assert_eq!(get(&format!("/v1/ideas/{id}"))["version"], 1);
    assert!(d1_holds(&secret), "the words are there before");
    let gone = http("DELETE", &talk, true, None, None);
    assert_eq!(gone.status, 200, "{}", gone.body);
    assert!(!d1_holds(&secret), "the words are gone after");
    assert_eq!(http("GET", &talk, true, None, None).status, 404);
}

#[test]
fn ideas_are_off_until_the_var_is_set() {
    let _hub = in_turn();
    let reply = http("GET", "/v1/ideas", true, None, None);
    let on = if dev_fixtures() { 200 } else { 404 };
    assert_eq!(reply.status, on, "{}", reply.body);
}
