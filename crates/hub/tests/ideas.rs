//! Live tests of ideas (IDEA-001, client-api.md §5.21) through the hub, the A2A Worker and D1: two
//! saves sent at the same moment from one version, and people outside the org. Run with
//! `bash scripts/hub-test.sh ideas`; with `HUB_DEV_FIXTURES=0` it checks that ideas are off.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Barrier, Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{Reply, http, http_as, init_thread, prompt, serial, unique};
use hmac::{Hmac, Mac};
use protocol::turn_event::format_timestamp;
use serde_json::{Value, json};
use sha2::Sha256;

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
fn a_detour_brings_words_back_while_others_save() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let id = idea();
    let detours = format!("/v1/ideas/{id}/detours");
    let words = json!({ "title": "Prices", "body": "Ten a month?" });
    let key = unique("idk", "detour");
    let made = http("POST", &detours, true, Some(&key), Some(&words));
    assert_eq!(made.status, 201, "{}", made.body);
    let detour = made.json()["id"].as_str().expect("id").to_owned();
    let listed = get("/v1/ideas").to_string();
    assert!(!listed.contains(&detour) && listed.contains(&id));
    let back = |path: &str, body: Value| {
        let path = format!("/v1/ideas/{detour}/detour{path}");
        http("POST", &path, true, None, Some(&body))
    };
    // Several parts at the same moment: each one that is answered with 200 is on the page.
    let replies: Vec<Reply> = std::thread::scope(|scope| {
        let sent: Vec<_> = (0..3)
            .map(|n| scope.spawn(move || back("/back", json!({ "words": format!("Part {n}.") }))))
            .collect();
        sent.into_iter()
            .map(|reply| reply.join().expect("back"))
            .collect()
    });
    let page = get(&format!("/v1/ideas/{id}"));
    let page = page["body"].as_str().expect("body");
    assert!(page.starts_with("It makes apps.\n\n"), "{page}");
    assert!(replies.iter().any(|reply| reply.status == 200));
    for (n, reply) in replies.iter().enumerate() {
        assert!([200, 409].contains(&reply.status), "{}", reply.body);
        let there = page.matches(&format!("Part {n}.\n")).count();
        assert_eq!(there, usize::from(reply.status == 200), "{page}");
    }
    let swapped = back("", json!({ "state": "main" }));
    assert_eq!(swapped.status, 200, "{}", swapped.body);
    assert_eq!(swapped.json()["detours"][0]["id"], id.as_str());
    assert_eq!(get(&detours)["of"]["id"], detour.as_str());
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
    let files = format!("{path}/files");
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
        ("GET", &files, None),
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

/// Runs `sql` on the hub's local D1 database and answers what wrangler prints.
fn d1(sql: &str) -> String {
    // The running hub holds the same SQLite file: a write of its own can make this one find it
    // locked (SQLITE_BUSY, Dec 29 on main). Wait and try again, a few times.
    let mut tries = 0;
    loop {
        let out = std::process::Command::new("wrangler")
            .args(["d1", "execute", "DB", "--local", "--json", "--persist-to"])
            .arg(std::env::var("HUB_PERSIST").expect("run it with scripts/hub-test.sh"))
            .args(["--command", sql])
            .current_dir(std::env::var("HUB_DIR").expect("run it with scripts/hub-test.sh"))
            .output()
            .expect("run wrangler");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let all = format!("{text}{}", String::from_utf8_lossy(&out.stderr));
        tries += 1;
        if !out.status.success() && all.contains("SQLITE_BUSY") && tries < 8 {
            std::thread::sleep(std::time::Duration::from_millis(250 * tries));
            continue;
        }
        assert!(out.status.success(), "{all}");
        return text;
    }
}

/// Whether `words` are in any version, talk or audit row.
fn d1_holds(words: &str) -> bool {
    d1(
        "SELECT title, body FROM idea_versions; SELECT title, body FROM idea_talks; \
        SELECT words, quote, change FROM idea_comments; SELECT detail_json FROM audit_log",
    )
    .contains(words)
}

/// A thread with a task running now, and the token its agent has.
fn running_task(name: &str) -> (String, String) {
    let thread = unique("th", name);
    init_thread(&thread, &unique("mch", name));
    let started = prompt(&thread, "tk_1", &unique("idk", name));
    assert_eq!(started.status, 202, "prompt: {}", started.body);
    let event = json!({
        "v": 1, "seq": 0, "thread_id": thread, "task_id": "tk_1", "run_id": "run_1",
        "ts": format_timestamp(common::now_ms()),
        "event": { "type": "RunStarted", "reason": "prompt" },
    });
    let path = format!("/v1/dev/threads/{thread}/events");
    let sent = http("POST", &path, true, None, Some(&event));
    assert_eq!(sent.status, 200, "{}", sent.body);
    let ask = json!({ "thread_id": thread, "task_id": "tk_1" });
    let token = http("POST", "/v1/dev/fleet/tokens", true, None, Some(&ask));
    assert_eq!(token.status, 201, "{}", token.body);
    let token = token.json()["token"].as_str().expect("token").to_owned();
    (thread, token)
}

/// One MCP request to the fleet server, the way an agent's harness sends it.
fn mcp(token: &str, method: &str, params: Value) -> Value {
    let ask = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let reply = http_as("POST", "/mcp/fleet", Some(token), None, Some(&ask));
    assert_eq!(reply.status, 200, "{method}: {}", reply.body);
    reply.json()
}

/// What a tool says, and whether it is an error.
fn tool(token: &str, name: &str, args: Value) -> (String, bool) {
    let answer = mcp(
        token,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    );
    let result = &answer["result"];
    let words = result["content"][0]["text"].as_str().unwrap_or_default();
    (words.to_owned(), result["isError"] == true)
}

fn tool_names(token: &str) -> Vec<String> {
    let list = mcp(token, "tools/list", json!({}));
    let list = list["result"]["tools"].as_array().expect("tools").clone();
    list.iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn an_agent_reads_the_idea_its_task_is_about_and_no_other() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let _guard = serial();
    let (mine, other) = (idea(), idea());
    let add = |id: &str, words: &str| {
        let words = json!({ "title": "Call", "body": words });
        let path = format!("/v1/ideas/{id}/talks");
        let made = http("POST", &path, true, Some(&unique("idk", "t")), Some(&words));
        made.json()["id"].as_str().expect("id").to_owned()
    };
    let (said, elsewhere) = (add(&mine, "Once a day. No more."), add(&other, "Not this."));

    let (thread, token) = running_task("idea");
    let before = tool_names(&token);
    assert!(
        !before.iter().any(|name| name.starts_with("idea_")),
        "{before:?}"
    );
    let none = mcp(
        &token,
        "tools/call",
        json!({ "name": "idea_read", "arguments": {} }),
    );
    assert_eq!(none["error"]["code"], -32602, "{none}");

    d1(&format!(
        "INSERT INTO idea_threads (thread_id, idea_id, user_id, created_at_ms) \
         VALUES ('{thread}', '{mine}', 'usr_dev', 1)"
    ));
    let names = tool_names(&token);
    // The fleet's own tools come first, whatever the ideas add.
    assert_eq!(names[..before.len()], before[..]);
    let more = &names[before.len()..];
    assert!(
        more.iter().all(|name| name.starts_with("idea_")),
        "{more:?}"
    );
    assert!(more.contains(&"idea_read".to_owned()), "{more:?}");
    let (page, error) = tool(&token, "idea_read", json!({}));
    assert!(
        !error && page.contains("It makes apps.") && page.contains(&said),
        "{page}"
    );
    let (words, error) = tool(&token, "idea_read_talk", json!({ "talk": said }));
    assert!(!error && words.contains("2\tNo more."), "{words}");
    let (refused, error) = tool(&token, "idea_read_talk", json!({ "talk": elsewhere }));
    assert!(error && !refused.contains("Not this."), "{refused}");
    let (refused, error) = tool(&token, "idea_read", json!({ "id": other }));
    assert!(error, "{refused}");

    // The path between the two Workers is not one a person or an agent can reach.
    let ask = json!({ "org_id": "org_dev", "thread_id": thread });
    let direct = http("POST", "/internal/ideas/tools", true, None, Some(&ask));
    assert_eq!(direct.status, 404, "{}", direct.body);
}

#[test]
fn a_suggested_change_is_on_the_page_once_whoever_presses() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let _guard = serial();
    let (mine, other) = (idea(), idea());
    let comments = format!("/v1/ideas/{mine}/comments");
    let say = |body: Value| {
        let key = unique("idk", "comment");
        let made = http("POST", &comments, true, Some(&key), Some(&body));
        assert_eq!(made.status, 201, "{}", made.body);
        made.json()["id"].as_str().expect("id").to_owned()
    };
    let secret = unique("slip", "said");
    let about = say(json!({ "quote": "apps", "words": format!("Which? {secret}") }));
    let change = say(json!({ "on": about, "quote": "makes apps", "change": "makes small apps" }));
    assert_eq!(get(&format!("/v1/ideas/{mine}"))["comments"], 2);

    let act = |id: &str, what: &str, body: Option<Value>| {
        let path = format!("{comments}/{id}/{what}");
        http("POST", &path, true, None, body.as_ref())
    };
    // Accepted many times at the same moment.
    let replies: Vec<Reply> = std::thread::scope(|scope| {
        let sent: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| act(&change, "accept", None)))
            .collect();
        sent.into_iter()
            .map(|reply| reply.join().expect("accept"))
            .collect()
    });
    for reply in &replies {
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert_eq!(reply.json()["comment"]["state"], "accepted");
    }
    let page = get(&format!("/v1/ideas/{mine}"));
    assert_eq!(page["body"], "It makes small apps.");
    assert_eq!(
        (&page["version"], &page["comments"]),
        (&json!(2), &json!(0))
    );
    assert_eq!(page["by"]["accepted"]["id"], "usr_dev", "{page}");
    let declined = act(&change, "state", Some(json!({ "state": "declined" })));
    assert_eq!(declined.status, 409, "{}", declined.body);

    // An agent leaves one, which changes nothing by itself.
    let (thread, token) = running_task("suggest");
    d1(&format!(
        "INSERT INTO idea_threads (thread_id, idea_id, user_id, created_at_ms) \
         VALUES ('{thread}', '{mine}', 'usr_dev', 1)"
    ));
    let (words, error) = tool(
        &token,
        "idea_suggest",
        json!({ "quote": "small apps", "change": "small, fast apps", "words": "Shorter builds." }),
    );
    assert!(!error, "{words}");
    let (words, error) = tool(&token, "idea_comment", json!({ "words": "Who pays?" }));
    assert!(!error, "{words}");
    assert_eq!(get(&format!("/v1/ideas/{mine}"))["version"], 2);
    let listed = get(&comments);
    let listed = listed["comments"].as_array().expect("comments");
    assert_eq!(listed.len(), 4, "{listed:?}");
    assert_eq!(listed[2]["by"]["agent"], "claude", "{listed:?}");

    // Another idea has none of them, and what is deleted is gone.
    let elsewhere = format!("/v1/ideas/{other}/comments");
    assert_eq!(get(&elsewhere), json!({ "comments": [] }));
    let path = format!("{elsewhere}/{change}/accept");
    assert_eq!(http("POST", &path, true, None, None).status, 404);
    assert!(d1_holds(&secret));
    let gone = http("DELETE", &format!("{comments}/{about}"), true, None, None);
    assert_eq!(gone.status, 200, "{}", gone.body);
    assert!(!d1_holds(&secret), "the words are gone after");
    assert_eq!(get(&comments)["comments"].as_array().map(Vec::len), Some(2));
}

struct Visit {
    status: u16,
    head: String,
    body: String,
}

/// What the sketch Worker, on its own address, answers whoever has `path` (IDEA-026).
fn visit(path: &str) -> Visit {
    visit_with(path, "")
}

/// The same with a browser's cookies.
fn visit_with(path: &str, cookies: &str) -> Visit {
    let base = std::env::var("SKETCH_TEST_URL").expect("SKETCH_TEST_URL");
    let out = std::process::Command::new("curl")
        .args([
            "-sS",
            "--max-time",
            "20",
            "-D",
            "-",
            "-H",
            &format!("Cookie: {cookies}"),
            &format!("{base}{path}"),
        ])
        .output()
        .expect("curl");
    let text = String::from_utf8(out.stdout)
        .expect("text")
        .replace("\r\n", "\n");
    let (head, body) = text.split_once("\n\n").unwrap_or((&text, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    Visit {
        status: status.unwrap_or_default(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

#[test]
fn a_sketch_opens_from_its_link_alone_and_only_while_it_is_on() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let _guard = serial();
    let id = idea();
    let (thread, token) = running_task("sketch");
    d1(&format!(
        "INSERT INTO idea_threads (thread_id, idea_id, user_id, created_at_ms) \
         VALUES ('{thread}', '{id}', 'usr_dev', 1)"
    ));
    let html = "<!doctype html><body><h1 title=\"x\">Ring & ring</h1></body>";
    let (said, error) = tool(
        &token,
        "idea_save_sketch",
        json!({ "title": "The bell", "html": html }),
    );
    assert!(!error, "{said}");
    let all = get(&format!("/v1/ideas/{id}/sketches"));
    let sketch = &all["sketches"][0];
    assert_eq!(sketch["link"], Value::Null, "{all}");
    let link = format!(
        "/v1/ideas/{id}/sketches/{}/link",
        sketch["id"].as_str().expect("id")
    );
    let on = http("POST", &link, true, None, None);
    assert_eq!(on.status, 200, "{}", on.body);
    let url = on.json()["link"]["url"].as_str().expect("url").to_owned();
    let secret = url.rsplit('/').next().expect("a secret").to_owned();

    let open = visit(&format!("/{secret}"));
    assert_eq!(open.status, 200, "{}", open.body);
    // The page is in its frame, to the letter.
    let framed = open.body.split_once(";base64,").expect("a frame").1;
    let framed = framed.split('"').next().unwrap_or_default();
    let framed = STANDARD.decode(framed).expect("base64");
    let framed = String::from_utf8(framed).expect("text");
    assert!(framed.contains("<h1 title=\"x\">Ring & ring"), "{framed}");
    assert!(!open.body.contains(&secret), "the page is told its link");
    let head = open.head.to_ascii_lowercase();
    for rule in [
        "default-src 'none'",
        "sandbox allow-scripts allow-forms",
        "cache-control: no-store",
    ] {
        assert!(head.contains(rule), "{rule}: {head}");
    }
    assert!(!head.contains("set-cookie"), "{head}");
    // A version's own address, which only the group is shown.
    let first = on.json()["versions"][0]["url"]
        .as_str()
        .expect("url")
        .to_owned();
    let at = first.find(&secret).expect("the link in it");
    assert_eq!(visit(&format!("/{}", &first[at..])).status, 200);
    // What the agent saves next is not on the link until a person puts it there (IDEA-045).
    let (said, error) = tool(
        &token,
        "idea_save_sketch",
        json!({ "title": "The bell", "html": "<!doctype html><body>Gong</body>", "sketch": sketch["id"], "base": 1 }),
    );
    assert!(!error, "{said}");
    assert_eq!(visit(&format!("/{secret}")).body, open.body);
    let put = http("POST", &link, true, None, Some(&json!({ "version": 2 })));
    assert_eq!(put.status, 200, "{}", put.body);
    assert_eq!(put.json()["link"]["version"], 2);
    assert_eq!(put.json()["link"]["url"], url);
    assert_ne!(visit(&format!("/{secret}")).body, open.body);
    // Nothing else is there, and the hub knows nothing of the path.
    for path in [
        format!("/{secret}/1"),
        "/".to_owned(),
        "/v1/ideas".to_owned(),
        "/internal/ideas/tools".to_owned(),
    ] {
        assert_eq!(visit(&path).status, 404, "{path}");
    }
    let inside = format!("/internal/ideas/sketches/{secret}/0/0");
    assert_eq!(http("GET", &inside, true, None, None).status, 404);

    let off = http("DELETE", &link, true, None, None);
    assert_eq!(off.status, 200, "{}", off.body);
    let shut = visit(&format!("/{secret}"));
    assert_eq!(shut.status, 404);
    assert!(!shut.body.contains("Ring"), "{}", shut.body);
    // The links are a person's to turn on.
    assert_eq!(http_as("POST", &link, Some(&token), None, None).status, 401);
}

/// Somebody new in the dev org, signed in: their session's token.
fn signed_in(name: &str) -> String {
    let who = json!({ "role": "member", "display_name": name });
    let issued = http("POST", "/v1/auth/sessions", true, None, Some(&who));
    assert_eq!(issued.status, 201, "{}", issued.body);
    let token = issued.json()["session"]["token"].clone();
    token.as_str().expect("token").to_owned()
}

/// IDEA-043, through the Workers it goes through: the hub makes the address, and the sketch Worker lets
/// one browser in, for as long as its person is signed in.
#[test]
fn a_sketch_opens_for_who_is_signed_in_and_not_for_whoever_has_the_address() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let _guard = serial();
    let id = idea();
    let (thread, agent) = running_task("sketch-open");
    d1(&format!(
        "INSERT INTO idea_threads (thread_id, idea_id, user_id, created_at_ms) \
         VALUES ('{thread}', '{id}', 'usr_dev', 1)"
    ));
    let html = "<!doctype html><body>Ring</body>";
    let (said, error) = tool(
        &agent,
        "idea_save_sketch",
        json!({ "title": "The bell", "html": html }),
    );
    assert!(!error, "{said}");
    let sketch = get(&format!("/v1/ideas/{id}/sketches"))["sketches"][0]["id"].clone();
    let sketch = sketch.as_str().expect("id").to_owned();
    let at = format!("/v1/ideas/{id}/sketches/{sketch}/open");
    let press = |token: &str| {
        let body = json!({});
        let url = http_as("POST", &at, Some(token), None, Some(&body));
        assert_eq!(url.status, 200, "{}", url.body);
        let url = url.json()["url"].as_str().expect("url").to_owned();
        url[url.find("/open/").expect("a ticket")..].to_owned()
    };
    // The cookie a browser gets, and where it is sent on.
    let enter = |path: &str| {
        let gone_on = visit(path);
        assert_eq!(gone_on.status, 303, "{}", gone_on.head);
        let header = |name: &str| {
            let line = gone_on.head.lines().find_map(|line| {
                let (is, value) = line.split_once(": ")?;
                is.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            });
            line.unwrap_or_else(|| panic!("no {name}: {}", gone_on.head))
        };
        (header("location"), header("set-cookie"))
    };
    let (ann, ben) = (signed_in("Ann"), signed_in("Ben"));
    let address = press(&ann);
    let (page, cookie) = enter(&address);
    assert_eq!(page, format!("/p/{sketch}"));
    assert!(cookie.contains("HttpOnly") && cookie.contains(&format!("Path={page}")));
    let of_ann = cookie.split(';').next().expect("a cookie").to_owned();
    let open = visit_with(&page, &of_ann);
    assert_eq!(open.status, 200, "{}", open.body);
    assert!(open.body.contains("Not public. "));
    assert!(
        open.head
            .to_ascii_lowercase()
            .contains("sandbox allow-scripts")
    );
    let secret = of_ann.split_once('=').expect("a value").1;
    assert!(!open.body.contains(secret), "the page is told its cookie");
    assert_eq!(visit_with(&format!("{page}/1"), &of_ann).status, 200);
    assert_eq!(visit_with(&format!("{page}/2"), &of_ann).status, 404);

    // Sent on to a second person, neither address opens: not once more, and not without the cookie.
    for shut in [visit(&address), visit(&page), visit_with(&page, "a=b")] {
        assert_eq!(shut.status, 404);
        assert!(
            shut.body.contains("Open this from Laelaps"),
            "{}",
            shut.body
        );
        assert!(!shut.head.to_ascii_lowercase().contains("set-cookie"));
    }
    // Ben gets in with a press of their own, and stays in when Ann signs out.
    let (_, cookie) = enter(&press(&ben));
    let of_ben = cookie.split(';').next().expect("a cookie").to_owned();
    let waiting = press(&ann);
    let out = http_as(
        "DELETE",
        "/v1/auth/sessions/current",
        Some(&ann),
        None,
        None,
    );
    assert!(out.status < 300, "{} {}", out.status, out.body);
    assert_eq!(visit_with(&page, &of_ann).status, 404);
    assert_eq!(visit(&waiting).status, 404);
    assert_eq!(visit_with(&page, &of_ben).status, 200);
    // No press without a session, none of an agent's, and no link was turned on by any of it.
    for token in [None, Some(ann.as_str()), Some(agent.as_str())] {
        let none = http_as("POST", &at, token, None, Some(&json!({})));
        assert_eq!(none.status, 401, "{}", none.body);
    }
    let all = get(&format!("/v1/ideas/{id}/sketches"));
    assert_eq!(all["sketches"][0]["link"], Value::Null, "{all}");
    // The hub knows nothing of what the sketch Worker asks.
    let inside = "/internal/ideas/sketch-enter/0123456789abcdef0123456789abcdef";
    assert_eq!(http("POST", inside, true, None, None).status, 404);
    // Deleted, it is gone for everybody.
    let gone = http("DELETE", at.trim_end_matches("/open"), true, None, None);
    assert_eq!(gone.status, 200, "{}", gone.body);
    assert_eq!(visit_with(&page, &of_ben).status, 404);
}

/// IDEA-035: what stops a question before anything is made, in the hub's own database. No cloud
/// computer is started here; `ideas::cloud` runs the rest against a stand-in for one.
#[test]
fn a_question_in_the_cloud_needs_a_sign_in_of_ones_own() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let path = format!("/v1/ideas/{}/ask", idea());
    for (more, code) in [
        (json!({}), "no_sign_in"),
        (json!({ "login_from": "ws_someone_elses" }), "not_found"),
    ] {
        let mut asked = json!({ "text": "Who is it for?", "machine_id": "cloud" });
        for (name, value) in more.as_object().expect("an object") {
            asked[name] = value.clone();
        }
        let key = unique("idk", "cloud");
        let said = http("POST", &path, true, Some(&key), Some(&asked));
        assert_eq!(said.json()["error"], code, "{}", said.body);
    }
    let state = get(&path);
    assert_eq!(state["cloud"], Value::Null, "{state}");
    assert_eq!(state["computer"], Value::Null, "{state}");
    assert_eq!(state["thread_id"], Value::Null, "{state}");
}

#[test]
fn a_brief_holds_the_page_it_was_made_of_and_takes_one_task() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let id = idea();
    let path = format!("/v1/ideas/{id}/builds");
    let build = || http("POST", &path, true, None, None);
    let first = build();
    assert_eq!(first.status, 201, "build: {}", first.body);
    let first = first.json();
    assert_eq!(first["number"], 1);
    assert_eq!(first["files"][0]["name"], "brief-1.md");
    let words = first["files"][0]["text"].as_str().expect("the brief");
    assert!(words.contains("It makes apps."), "{words}");
    assert_eq!(build().json()["number"], 1, "no task has it yet");
    assert_eq!(save(&id, 1, "It makes more apps.").status, 200);
    assert_eq!(build().json()["number"], 2, "other words, another brief");
    assert_eq!(get(&path)["builds"], json!([]), "none has started");

    // A workspace names a brief that is there, or is not made.
    let named = json!({ "name": "none", "egress": [], "build": { "idea": id, "number": 9 } });
    let refused = http("POST", "/v1/workspaces", true, None, Some(&named));
    assert_eq!(refused.status, 404, "{}", refused.body);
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
    let ships = unique("it", "ships apps");
    let next = save(&id, 1, &ships);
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

    // Deleted, and brought back as it was.
    let whole = get(&path);
    assert_eq!(delete(&path).status, 200);
    assert_eq!(http("GET", &path, true, None, None).status, 404);
    let there = get("/v1/ideas?deleted=1");
    let there = there["ideas"].as_array().expect("ideas");
    assert!(there.iter().any(|idea| idea["id"] == id), "{there:?}");
    let back = http("POST", &format!("{path}/restore"), true, None, None);
    assert_eq!((back.status, back.json()), (200, whole));

    let for_good = format!("{path}?for_good=1");
    assert_eq!(delete(&for_good).status, 409, "not while it is there");
    assert_eq!(delete(&path).status, 200);
    let gone = delete(&for_good);
    assert_eq!(gone.status, 200, "{}", gone.body);
    assert_eq!(
        http("POST", &format!("{path}/restore"), true, None, None).status,
        404
    );
    assert!(!d1_holds(&ships), "every wording is gone");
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

/// One request with the bytes and headers a browser sends; answers the status, the head and the body.
fn raw(method: &str, target: &str, headers: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
    let host = common::authority();
    let mut stream = common::connect();
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{headers}\
         Content-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).expect("send the head");
    // The hub may refuse, and close, before all of a large body is sent.
    let _ = stream.write_all(body);
    let mut all = Vec::new();
    let _ = stream.read_to_end(&mut all);
    let end = common::find(&all, b"\r\n\r\n").expect("a head");
    let head = String::from_utf8_lossy(&all[..end]).to_lowercase();
    let rest = &all[end + 4..];
    let bytes = if head.contains("transfer-encoding: chunked") {
        common::dechunk(rest)
    } else {
        rest.to_vec()
    };
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok());
    (status.expect("a status"), head, bytes)
}

#[test]
fn a_file_of_20_mb_plays_from_the_middle_and_goes_with_its_idea() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    const MB: usize = 1024 * 1024;
    let id = idea();
    let files = format!("/v1/ideas/{id}/files");
    let bytes: Vec<u8> = (0..20 * MB).map(|n| (n % 251) as u8).collect();
    let headers = |key: &str| {
        format!(
            "Authorization: Bearer dev\r\nIdempotency-Key: {key}\r\nContent-Type: audio/mp4\r\n"
        )
    };
    let key = unique("idk", "file");
    let target = format!("{files}?name=Walk%20home%20%C3%A9.m4a");
    let (status, _, made) = raw("POST", &target, &headers(&key), &bytes);
    let made: Value = serde_json::from_slice(&made).expect("json");
    assert_eq!(status, 201, "{made}");
    assert_eq!(made["name"], "Walk home é.m4a");
    assert_eq!(made["size"], 20 * MB);
    let over = vec![7; 20 * MB + 1];
    let (status, ..) = raw("POST", &target, &headers(&unique("idk", "over")), &over);
    assert_eq!(status, 413);

    let listed = get(&files);
    assert_eq!(listed["files"], json!([made]), "{listed}");
    let link = common::target_of(made["url"].as_str().expect("url"));
    let (status, head, whole) = raw("GET", &link, "", b"");
    assert_eq!(status, 200, "{head}");
    assert!(whole == bytes, "every byte is the same");
    assert!(head.contains("content-type: audio/mp4"), "{head}");
    assert!(head.contains("accept-ranges: bytes"), "{head}");
    let tag = made["id"].as_str().expect("id");
    let tag = format!("If-None-Match: \"{tag}\"\r\n");
    assert_eq!(raw("GET", &link, &tag, b"").0, 304, "the browser has it");
    let (status, head, part) = raw("GET", &link, "Range: bytes=10485760-10485859\r\n", b"");
    assert_eq!(status, 206, "{head}");
    assert!(
        head.contains("content-range: bytes 10485760-10485859/20971520"),
        "{head}"
    );
    assert_eq!(part, bytes[10 * MB..10 * MB + 100]);
    let (status, head, _) = raw("GET", &link, "Range: bytes=20971520-\r\n", b"");
    assert_eq!(status, 416, "{head}");
    assert!(head.contains("content-range: bytes */20971520"), "{head}");

    // Nobody makes a link of their own, with or without the hub's own header.
    let forged = link.replace("sig=", "sig=0");
    let own = "x-sm-file-key: 0000000000000000000000000000000000000000000000000000000000000000\r\n";
    for headers in ["", own] {
        assert_eq!(raw("GET", &forged, headers, b"").0, 403);
    }
    assert_eq!(raw("GET", &link, own, b"").0, 200, "the header is dropped");
    let bare = raw("GET", &files, "", b"");
    assert_eq!(bare.0, 401, "the list takes a session");

    let page = unique("idk", "svg");
    let headers = headers(&page).replace("audio/mp4", "image/svg+xml");
    let (_, _, svg) = raw("POST", &format!("{files}?name=a.svg"), &headers, b"<svg/>");
    let svg: Value = serde_json::from_slice(&svg).expect("json");
    let svg = common::target_of(svg["url"].as_str().expect("url"));
    let (_, head, _) = raw("GET", &svg, "", b"");
    assert!(head.contains("content-disposition: attachment"), "{head}");
    assert!(head.contains("content-security-policy: sandbox"), "{head}");

    // Its file, or the whole idea: gone from sight, and back as it was.
    let file = made["id"].as_str().expect("id");
    let one = format!("{files}/{file}");
    for at in [&one, &format!("/v1/ideas/{id}")] {
        let gone = http("DELETE", at, true, None, None);
        assert_eq!(gone.status, 200, "{}", gone.body);
        assert_eq!(raw("GET", &link, "", b"").0, 404);
        if at == &one {
            assert_eq!(get(&files)["deleted"][0]["id"], file);
        }
        let back = http("POST", &format!("{at}/restore"), true, None, None);
        assert_eq!(back.status, 200, "{}", back.body);
        assert_eq!(raw("GET", &link, "Range: bytes=0-9\r\n", b"").0, 206);
    }
    for query in ["", "?for_good=1"] {
        let gone = http(
            "DELETE",
            &format!("/v1/ideas/{id}{query}"),
            true,
            None,
            None,
        );
        assert_eq!(gone.status, 200, "{}", gone.body);
    }
    assert_eq!(raw("GET", &link, "", b"").0, 404);
    let held = "SELECT id FROM idea_files WHERE bytes_gone_at_ms IS NOT NULL";
    assert!(!d1(held).contains(file), "the bytes are there before");
    let ran = http("GET", "/__scheduled?cron=17+*+*+*+*", false, None, None);
    assert_eq!(ran.status, 200, "{}", ran.body);
    let swept = (0..40).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        d1(held).contains(file)
    });
    assert!(swept, "the hourly sweep removes the bytes");
}

#[test]
fn a_file_of_200_mb_goes_on_after_the_connection_was_cut() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    const PART: usize = 4 * 1024 * 1024;
    const SIZE: usize = 50 * PART - 12_345;
    let bytes: Vec<u8> = (0..SIZE).map(|n| (n * 31 / 7 + n / 251) as u8).collect();
    let id = idea();
    let uploads = format!("/v1/ideas/{id}/uploads");
    let key = unique("idk", "film");
    let about = json!({ "name": "Walk.mov", "mime_type": "video/quicktime", "size": SIZE });
    let begin = || {
        let begun = http("POST", &uploads, true, Some(&key), Some(&about));
        assert_eq!(begun.status, 201, "{}", begun.body);
        begun.json()
    };
    let begun = begin();
    assert_eq!(
        (&begun["at"], &begun["part_size"]),
        (&json!(0), &json!(PART))
    );
    let one = format!("{uploads}/{}", begun["id"].as_str().expect("id"));
    let session = "Authorization: Bearer dev\r\n";
    // As an app sends: the answer says what comes next.
    let send = |mut at: usize, end: usize| {
        while at < end {
            let part = &bytes[at..(at + PART).min(SIZE)];
            let (status, _, said) = raw("PUT", &format!("{one}?at={at}"), session, part);
            let said: Value = serde_json::from_slice(&said).expect("json");
            assert_eq!(status, 200, "{said}");
            let next = usize::try_from(said["at"].as_u64().expect("at")).expect("at");
            assert!(next > at, "{said}");
            at = next;
        }
        assert_eq!(at, end);
    };
    let half = 25 * PART;
    send(0, half);

    // The line drops in the middle of a part.
    let mut stream = common::connect();
    let head = format!(
        "PUT {one}?at={half} HTTP/1.1\r\nHost: {}\r\n{session}Content-Length: {PART}\r\n\r\n",
        common::authority()
    );
    stream.write_all(head.as_bytes()).expect("head");
    stream
        .write_all(&bytes[half..half + PART / 2])
        .expect("half a part");
    drop(stream);
    let early = http("POST", &format!("{one}/finish"), true, None, None);
    assert_eq!(
        (early.status, &early.json()["error"]),
        (409, &json!("unfinished"))
    );
    let files = format!("/v1/ideas/{id}/files");
    // What did arrive may count, also a moment later, and `at` says how much of it does.
    let there = |at: &Value| {
        let at = usize::try_from(at.as_u64().expect("at")).expect("at");
        assert!((half..=half + PART / 2).contains(&at), "{at}");
        at
    };
    there(&get(&files)["arriving"][0]["at"]);
    there(&begin()["at"]);
    let twice = raw("PUT", &format!("{one}?at=0"), session, &bytes[..PART]);
    let twice: Value = serde_json::from_slice(&twice.2).expect("json");
    // What came already changes nothing.
    let now = there(&twice["at"]);
    send(now, SIZE);

    let made = http("POST", &format!("{one}/finish"), true, None, None);
    assert_eq!(made.status, 200, "{}", made.body);
    let made = made.json();
    assert_eq!(made["size"], SIZE);
    let listed = get(&files);
    assert_eq!(
        (&listed["files"], &listed["arriving"]),
        (&json!([made]), &json!([]))
    );
    let link = common::target_of(made["url"].as_str().expect("url"));
    let (status, head, whole) = raw("GET", &link, "", b"");
    assert_eq!(status, 200, "{head}");
    assert_eq!(whole.len(), SIZE);
    assert!(whole == bytes, "every byte is the same");
    // As a player asks: from a place in the middle to the end, across parts.
    let from = 30 * PART - 100;
    let (status, head, part) = raw("GET", &link, &format!("Range: bytes={from}-\r\n"), b"");
    assert_eq!(status, 206, "{head}");
    let range = format!("content-range: bytes {from}-{}/{SIZE}", SIZE - 1);
    assert!(head.contains(&range), "{head}");
    assert_eq!(part.len(), SIZE - from, "all of it from there on");
    assert!(part == bytes[from..], "the same from there on");

    // Taken away on its way: nothing of it stays.
    let other = http(
        "POST",
        &uploads,
        true,
        Some(&unique("idk", "no")),
        Some(&about),
    );
    let other = format!("{uploads}/{}", other.json()["id"].as_str().expect("id"));
    assert_eq!(
        raw("PUT", &format!("{other}?at=0"), session, &bytes[..PART]).0,
        200
    );
    assert_eq!(http("DELETE", &other, true, None, None).status, 200);
    assert_eq!(
        raw("PUT", &format!("{other}?at={PART}"), session, b"x").0,
        404
    );
    assert_eq!(raw("PUT", &format!("{one}?at=0"), "", b"x").0, 401);
}

/// What the reader (services/talks) signs a message with.
fn signed(purpose: &str, seconds: u64, body: &str) -> String {
    let key = std::env::var("TALKS_TEST_KEY").expect("TALKS_TEST_KEY");
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key.as_bytes()).expect("a key");
    mac.update(format!("{purpose}\n{seconds}\n{body}").as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Takes one job in the reader's place, and answers it as the reader does.
fn take_job(listener: &TcpListener) -> Value {
    let (mut stream, _) = listener.accept().expect("the hub asks");
    let mut all = Vec::new();
    let (head, body) = loop {
        let mut some = [0; 4096];
        let n = stream.read(&mut some).expect("read");
        assert!(n > 0, "the job breaks off");
        all.extend_from_slice(&some[..n]);
        let Some(end) = common::find(&all, b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&all[..end]).to_lowercase();
        let length = head
            .split_once("content-length: ")
            .and_then(|(_, rest)| rest.split_whitespace().next()?.parse::<usize>().ok())
            .expect("a length");
        if all.len() >= end + 4 + length {
            let body = String::from_utf8(all[end + 4..end + 4 + length].to_vec());
            break (head, body.expect("text"));
        }
    };
    let header = |name: &str| {
        let line = head.lines().find_map(|line| line.strip_prefix(name));
        line.expect("a header").trim().to_owned()
    };
    assert!(head.starts_with("post /v1/jobs "), "{head}");
    let time = header("x-talks-time:").parse().expect("seconds");
    assert_eq!(
        header("x-talks-signature:"),
        signed("talks-job-v1", time, &body)
    );
    let answer = "{\"state\":\"waiting\"}";
    let length = answer.len();
    write!(
        stream,
        "HTTP/1.1 202 Accepted\r\ncontent-type: application/json\r\ncontent-length: {length}\r\n\
         connection: close\r\n\r\n{answer}"
    )
    .expect("answer");
    serde_json::from_str(&body).expect("a job")
}

#[test]
fn a_recording_is_read_part_by_part_and_becomes_a_talk() {
    let _hub = in_turn();
    if !dev_fixtures() {
        return;
    }
    let port = std::env::var("TALKS_TEST_PORT").expect("TALKS_TEST_PORT");
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("listen");
    let id = idea();
    let files = format!("/v1/ideas/{id}/files");
    let headers = format!(
        "Authorization: Bearer dev\r\nIdempotency-Key: {}\r\nContent-Type: audio/mp4\r\n",
        unique("idk", "talk")
    );
    let bytes: Vec<u8> = (0..300_000).map(|n| (n % 251) as u8).collect();
    let (_, _, made) = raw("POST", &format!("{files}?name=Walk.m4a"), &headers, &bytes);
    let made: Value = serde_json::from_slice(&made).expect("json");
    let file = made["id"].as_str().expect("id").to_owned();
    assert_eq!(get(&files)["reader"], true);

    let read = format!("{files}/{file}/read");
    let job = std::thread::scope(|all| {
        let job = all.spawn(|| take_job(&listener));
        let asked = http("POST", &read, true, None, None);
        assert_eq!(asked.status, 202, "{}", asked.body);
        assert_eq!(asked.json()["reading"]["state"], "reading");
        job.join().expect("a job")
    });
    assert_eq!(job["from_ms"], 0);
    // The reader sends no session: its link opens the recording, and no other address does.
    let recording = common::target_of(job["recording"].as_str().expect("a link"));
    let (status, _, heard) = raw("GET", &recording, "", b"");
    assert_eq!((status, heard == bytes), (200, true));
    let forged = recording.replace("sig=", "sig=0");
    assert_eq!(raw("GET", &forged, "", b"").0, 403);

    let to = common::target_of(job["report_to"].as_str().expect("an address"));
    let say = |body: Value, purpose: &str| {
        let body = body.to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("now")
            .as_secs();
        let signature = signed(purpose, now, &body);
        let headers = format!(
            "x-talks-time: {now}\r\nx-talks-signature: {signature}\r\n\
             Content-Type: application/json\r\n"
        );
        raw("POST", &to, &headers, body.as_bytes()).0
    };
    let word = "Kaleidoscope";
    let part = json!({
        "kind": "part", "job": job["id"], "total_ms": 200_000, "start_ms": 0, "end_ms": 120_000,
        "segments": [{ "start_ms": 500, "end_ms": 2000, "text": format!("{word} é first.") }],
    });
    assert_eq!(say(part.clone(), "talks-job-v1"), 401, "not a report");
    assert_eq!(raw("POST", &to, "", part.to_string().as_bytes()).0, 401);
    let now = &get(&files)["files"][0]["reading"];
    assert_eq!(now["done_ms"], 0, "{now}");
    for _ in 0..2 {
        assert_eq!(say(part.clone(), "talks-report-v1"), 200);
        let now = &get(&files)["files"][0]["reading"];
        assert_eq!(
            (&now["done_ms"], &now["total_ms"]),
            (&json!(120_000), &json!(200_000))
        );
    }
    let done = |end_ms: i64| json!({ "kind": "done", "job": job["id"], "end_ms": end_ms, "total_ms": null });
    assert_eq!(
        say(done(200_000), "talks-report-v1"),
        409,
        "a part is missing"
    );
    assert_eq!(say(done(120_000), "talks-report-v1"), 200);
    let now = get(&files)["files"][0]["reading"].clone();
    assert_eq!(now["state"], "done");
    let talk = format!(
        "/v1/ideas/{id}/talks/{}",
        now["talk_id"].as_str().expect("a talk")
    );
    let whole = get(&talk);
    assert_eq!(
        (&whole["title"], &whole["body"]),
        (&json!("Walk"), &json!(format!("{word} é first.")))
    );
    assert_eq!(raw("GET", &recording, "", b"").0, 410, "it has been read");
    assert!(!d1("SELECT words FROM idea_reading_parts").contains(word));

    // It can be heard where it was said, and a person keeps it as a thought: two bytes for the é.
    let end = word.len() + 10;
    assert_eq!(whole["sentences"], json!([[0, end, 500, 2000]]));
    let thoughts = format!("/v1/ideas/{id}/thoughts");
    let pick = json!({ "talk": now["talk_id"], "from": 1, "to": 1 });
    let kept = http("POST", &thoughts, true, None, Some(&pick));
    assert_eq!(kept.status, 201, "{}", kept.body);
    let kept = kept.json();
    assert_eq!(
        (&kept["words"], &kept["said"]),
        (&whole["body"], &json!([500, 2000]))
    );
    assert_eq!(get(&thoughts)["thoughts"], json!([kept]));

    // Deleting the talk leaves no word of it, and its text can be asked for again.
    assert_eq!(http("DELETE", &talk, true, None, None).status, 200);
    assert_eq!(get(&files)["files"][0]["reading"], Value::Null);
}

#[test]
fn ideas_are_off_until_the_var_is_set() {
    let _hub = in_turn();
    let reply = http("GET", "/v1/ideas", true, None, None);
    let on = if dev_fixtures() { 200 } else { 404 };
    assert_eq!(reply.status, on, "{}", reply.body);
}
