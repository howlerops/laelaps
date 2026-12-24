use serde_json::{Map, Value, json};

use super::note::{Kept, attach, compose};
use super::suggest::{LastMessage, Suggestion, parse, record};
use super::*;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::workspace_do::credential::sandbox_machine_id;

const REPO: &str = "howlerops/laelaps";

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

struct World {
    db: Fake,
    owner: Principal,
}

impl World {
    /// An org with a cloud workspace on `repos` and the thread `th_1` on its sandbox machine.
    fn new(repos: &[&str]) -> Self {
        let db = Fake::new();
        let owner = seed_org(&db, "org_1", "usr_1");
        let plan: Vec<Value> = repos
            .iter()
            .map(|r| json!({ "repo": r, "dir": "d", "work_branch": "sm/x" }))
            .collect();
        db.exec(&format!(
            "INSERT INTO workspaces (id, org_id, name, kind, repos) \
             VALUES ('ws_1', 'org_1', 'one', 'cloud', '{}');
             INSERT INTO thread_hosts (thread_id, org_id, machine_id) \
             VALUES ('th_1', 'org_1', '{machine}');",
            json!(plan),
            machine = sandbox_machine_id("org_1", "ws_1"),
        ));
        Self { db, owner }
    }

    fn change<'a>(&'a self, caller: &'a Principal, now_ms: i64) -> Change<'a, Fake> {
        Change {
            db: &self.db,
            caller,
            request_id: "req_1",
            now_ms,
        }
    }

    fn keep_new(&self, title: &str, now_ms: i64) -> Value {
        block_on(self.change(&self.owner, now_ms).create(&map(
            json!({ "project": REPO, "kind": "decision", "title": title }),
        )))
        .expect("create")
    }

    fn attach(&self, thread_id: &str, now_ms: i64) -> Value {
        let mut body = json!({ "agent": "teumi", "context": "a client's own" });
        block_on(attach(
            &self.db,
            "org_1",
            thread_id,
            &sandbox_machine_id("org_1", "ws_1"),
            &mut body,
            true,
            now_ms,
        ))
        .expect("attach");
        body
    }

    fn suggest(&self, text: &str, now_ms: i64) -> usize {
        block_on(record(
            &self.db,
            "th_1",
            &LastMessage {
                task_id: "tk_1".into(),
                message_id: "msg_9".into(),
                agent: Some("teumi".into()),
                text: text.into(),
            },
            now_ms,
        ))
        .expect("record")
    }

    fn list(&self, now_ms: i64) -> Vec<Value> {
        block_on(list(&self.db, &self.owner, None, now_ms)).expect("list")["entries"]
            .as_array()
            .expect("entries")
            .clone()
    }
}

fn block(items: Value) -> String {
    format!("All done.\n\n```laelaps-context\n{items}\n```\n")
}

#[test]
fn it_is_off_without_the_var() {
    assert!(!enabled(None, false));
    assert!(!enabled(Some("0"), false));
    assert!(enabled(Some(" 1 "), false));
    assert!(enabled(None, true));
}

#[test]
fn a_person_keeps_edits_replaces_and_retires() {
    let w = World::new(&[REPO]);
    let first = block_on(w.change(&w.owner, T0).create(&map(json!({
        "project": "HowlerOps/Laelaps", "kind": "decision",
        "title": "  Teumi is\nthe default ", "body": " Others stay. ",
    }))))
    .expect("create");
    assert_eq!(first["project"], REPO);
    assert_eq!(first["title"], "Teumi is the default");
    assert_eq!(first["body"], "Others stay.");
    assert_eq!(first["state"], "kept");
    assert_eq!(first["by"], json!({ "id": "usr_1", "name": "Owner usr_1" }));

    let id = first["id"].as_str().unwrap();
    let edited = block_on(
        w.change(&w.owner, T0 + 1)
            .edit(id, &map(json!({ "title": "Teumi first", "version": 1 }))),
    )
    .expect("edit");
    assert_eq!(edited["title"], "Teumi first");
    assert_eq!(edited["body"], "Others stay.");
    assert_eq!(edited["version"], 2);
    let stale = block_on(
        w.change(&w.owner, T0 + 2)
            .edit(id, &map(json!({ "title": "x", "version": 1 }))),
    )
    .expect_err("stale");
    assert_eq!(stale.status, 409);

    let second = block_on(w.change(&w.owner, T0 + 3).create(&map(json!({
        "project": REPO, "kind": "decision", "title": "Codex first", "replaces": id,
    }))))
    .expect("replace");
    let old = w.list(T0 + 4).into_iter().find(|e| e["id"] == id).unwrap();
    assert_eq!(old["state"], "replaced");
    assert_eq!(old["replaced_by"], second["id"]);
    // What is over does not change again, nor is it replaced twice.
    for result in [
        block_on(
            w.change(&w.owner, T0 + 5)
                .edit(id, &map(json!({ "title": "x" }))),
        ),
        block_on(w.change(&w.owner, T0 + 5).put_away(id, false)),
        block_on(w.change(&w.owner, T0 + 5).create(&map(json!({
            "project": REPO, "kind": "decision", "title": "again", "replaces": id,
        })))),
    ] {
        assert_eq!(result.expect_err("over").status, 409);
    }

    let id = second["id"].as_str().unwrap();
    block_on(w.change(&w.owner, T0 + 6).put_away(id, false)).expect("retire");
    assert!(w.list(T0 + 7).iter().all(|e| e["state"] != "kept"));
    assert_eq!(
        w.db.count("SELECT COUNT(*) AS n FROM audit_log WHERE action LIKE 'context.%'"),
        4
    );
}

#[test]
fn bad_words_and_projects_are_refused() {
    let w = World::new(&[REPO]);
    let create = |body: Value| {
        block_on(w.change(&w.owner, T0).create(&map(body)))
            .expect_err("refused")
            .status
    };
    let long = "x".repeat(TITLE_MAX_CHARS + 1);
    assert_eq!(create(json!({ "project": REPO, "title": "" })), 400);
    assert_eq!(create(json!({ "project": REPO, "title": long })), 400);
    assert_eq!(
        create(json!({ "project": REPO, "title": "a", "kind": "rule" })),
        400
    );
    assert_eq!(create(json!({ "project": "laelaps", "title": "a" })), 400);
    assert_eq!(create(json!({ "title": "a" })), 400);
    assert_eq!(create(json!({ "project": REPO, "title": 3 })), 400);
    let key = format!("use {}{}", "ghp_", "a1b2c3d4e5f6a7b8c9d0");
    assert_eq!(
        create(json!({ "project": REPO, "title": "t", "body": key })),
        400
    );
    assert!(w.list(T0).is_empty());
}

#[test]
fn a_viewer_reads_and_another_org_sees_nothing() {
    let w = World::new(&[REPO]);
    let id = w.keep_new("One", T0)["id"].as_str().unwrap().to_owned();
    let viewer = Principal {
        role: Role::Viewer,
        ..w.owner.clone()
    };
    assert_eq!(
        block_on(w.change(&viewer, T0).put_away(&id, false))
            .expect_err("viewer")
            .status,
        403
    );
    assert!(block_on(list(&w.db, &viewer, Some(REPO), T0)).is_ok());

    let other = seed_org(&w.db, "org_2", "usr_2");
    let theirs = block_on(list(&w.db, &other, None, T0)).unwrap();
    assert_eq!(theirs["entries"], json!([]));
    let missing = [
        block_on(
            w.change(&other, T0)
                .edit(&id, &map(json!({ "title": "x" }))),
        ),
        block_on(of_thread(&w.db, &other, "th_1", T0)),
        block_on(
            w.change(&other, T0)
                .create(&map(json!({ "thread_id": "th_1", "title": "x" }))),
        ),
    ];
    for result in missing {
        assert_eq!(result.expect_err("another org").status, 404);
    }
}

#[test]
fn a_new_task_gets_the_kept_entries_and_a_retry_the_same_note() {
    let w = World::new(&["HowlerOps/laelaps"]);
    w.keep_new("Teumi is the default", T0);
    let body = w.attach("th_1", T0 + 1);
    let note = body["context"].as_str().expect("a note");
    assert!(note.starts_with("Agreed so far on howlerops/laelaps, as of 2027-01-15."));
    assert!(note.contains("1. Teumi is the default (Owner usr_1, 2027-01-15)"));
    assert!(!note.contains("a client's own"));

    w.keep_new("Later", T0 + 2);
    assert_eq!(w.attach("th_1", T0 + 3)["context"], body["context"]);
    assert!(
        w.attach("th_2", T0 + 3)["context"]
            .as_str()
            .unwrap()
            .contains("Later")
    );

    let of = block_on(of_thread(&w.db, &w.owner, "th_1", T0 + 3)).unwrap();
    assert_eq!(of["note"], body["context"]);
    assert_eq!(of["projects"], json!([REPO]));
}

#[test]
fn a_note_is_only_for_cloud_workspaces_with_repos_while_it_is_on() {
    let w = World::new(&[REPO]);
    let sandbox = sandbox_machine_id("org_1", "ws_1");
    for (machine, on) in [
        (sandbox.as_str(), false),
        ("mch_mac", true),
        ("mch_ws_x", true),
    ] {
        let mut body = json!({ "context": "mine" });
        block_on(attach(&w.db, "org_1", "th_3", machine, &mut body, on, T0)).unwrap();
        assert_eq!(body, json!({}), "{machine} {on}");
    }
}

#[test]
fn ideas_retired_and_suggested_entries_stay_out_of_the_note() {
    let w = World::new(&[REPO]);
    let gone = w.keep_new("Gone", T0);
    block_on(
        w.change(&w.owner, T0)
            .put_away(gone["id"].as_str().unwrap(), false),
    )
    .unwrap();
    block_on(w.change(&w.owner, T0).create(&map(json!({
        "project": REPO, "kind": "idea", "title": "Someday",
    }))))
    .unwrap();
    w.attach("th_1", T0);
    w.suggest(
        &block(json!([{ "kind": "decision", "title": "Maybe" }])),
        T0,
    );
    let note = w.attach("th_2", T0 + 1)["context"]
        .as_str()
        .unwrap()
        .to_owned();
    for title in ["Gone", "Someday", "Maybe"] {
        assert!(!note.contains(title), "{title}");
    }
    assert!(note.contains("Nothing is agreed yet"));
}

#[test]
fn a_long_list_is_cut_to_titles_and_then_counted() {
    let entries: Vec<Kept> = (0..150)
        .map(|n| Kept {
            id: format!("ctx_{n}"),
            project: REPO.into(),
            kind: "decision".into(),
            title: format!("Entry {n} {}", "t".repeat(150)),
            body: "b".repeat(2_000),
            by: None,
            at_ms: T0,
        })
        .collect();
    let (note, ids) = compose(&[REPO.into()], &entries, T0);
    assert!(note.chars().count() < note::ENTRIES_MAX_CHARS + 1_500);
    assert_eq!(ids[0], "ctx_0");
    assert!(note.contains(&"b".repeat(2_000)));
    let left = entries.len() - ids.len();
    assert!(left > 0 && note.contains(&format!("{left} older entries are left out.")));
}

#[test]
fn a_block_is_read_from_the_end_of_a_message() {
    assert_eq!(parse("no block"), []);
    assert_eq!(parse("```laelaps-context\nnot json\n```"), []);
    let two = format!(
        "{}\nand then\n{}",
        block(json!([{ "kind": "idea", "title": "Old" }])),
        block(json!([
            { "kind": "decision", "title": "A", "body": "why", "replaces": 2 },
            { "title": "no kind" },
            { "kind": "plan", "title": "B" },
            { "kind": "plan", "title": "C" },
            { "kind": "plan", "title": "D" },
        ]))
    );
    let found = parse(&two);
    assert_eq!(
        found[0],
        Suggestion {
            kind: "decision".into(),
            title: "A".into(),
            body: "why".into(),
            replaces: Some(2),
            project: None,
        }
    );
    let titles: Vec<&str> = found.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["A", "B", "C"]);
    // One object, and a message cut before the closing fence.
    let one = "```laelaps-context\n{\"kind\":\"idea\",\"title\":\"X\"}";
    assert_eq!(parse(one).len(), 1);
}

#[test]
fn a_suggestion_waits_for_a_person_and_can_replace_what_the_note_numbered() {
    let w = World::new(&[REPO]);
    let old = w.keep_new("Codex first", T0);
    w.attach("th_1", T0 + 1);
    let text = block(json!([
        { "kind": "decision", "title": "Teumi first", "body": "Faster.", "replaces": 1 },
        { "kind": "idea", "title": "Elsewhere", "project": "someone/else" },
        { "kind": "idea", "title": format!("{}{}", "ghp_", "a1b2c3d4e5f6a7b8c9d0") },
    ]));
    assert_eq!(w.suggest(&text, T0 + 2), 1);
    // The same message again, or a later one with the same title, adds nothing.
    assert_eq!(w.suggest(&text, T0 + 3), 0);

    let of = block_on(of_thread(&w.db, &w.owner, "th_1", T0 + 4)).unwrap();
    let entry = &of["entries"][0];
    assert_eq!(entry["state"], "suggested");
    assert_eq!(entry["by"], Value::Null);
    assert_eq!(entry["agent"], "teumi");
    assert_eq!(entry["message_id"], "msg_9");
    assert_eq!(entry["replaces"], old["id"]);

    let id = entry["id"].as_str().unwrap();
    let kept = block_on(
        w.change(&w.owner, T0 + 5)
            .keep(id, &map(json!({ "title": "Teumi is first" }))),
    )
    .expect("keep");
    assert_eq!(kept["state"], "kept");
    assert_eq!(kept["title"], "Teumi is first");
    assert_eq!(kept["by"]["id"], "usr_1");
    let replaced: Vec<Value> = w
        .list(T0 + 6)
        .into_iter()
        .filter(|e| e["state"] == "replaced")
        .collect();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0]["id"], old["id"]);
    assert_eq!(replaced[0]["replaced_by"], entry["id"]);
    // Pressing Keep twice is one keep.
    let again = block_on(w.change(&w.owner, T0 + 7).keep(id, &Map::new())).unwrap();
    assert_eq!(again["version"], kept["version"]);
}

#[test]
fn a_dismissed_or_old_suggestion_is_gone_and_a_dismissed_one_does_not_come_back() {
    let w = World::new(&[REPO]);
    w.attach("th_1", T0);
    let text = block(json!([{ "kind": "idea", "title": "Again?" }]));
    assert_eq!(w.suggest(&text, T0), 1);
    let id = w.list(T0)[0]["id"].as_str().unwrap().to_owned();
    assert!(w.list(T0 + SUGGESTION_TTL_MS).is_empty());
    block_on(w.change(&w.owner, T0 + 1).put_away(&id, true)).expect("dismiss");
    assert!(w.list(T0 + 2).is_empty());
    assert_eq!(w.suggest(&text, T0 + 3), 0);
}

#[test]
fn a_thread_with_no_note_suggests_nothing() {
    let w = World::new(&[REPO]);
    assert_eq!(
        w.suggest(&block(json!([{ "kind": "idea", "title": "X" }])), T0),
        0
    );
}

#[test]
fn a_message_is_kept_on_its_threads_first_repo() {
    let w = World::new(&["Howlerops/teumi", REPO]);
    let entry = block_on(w.change(&w.owner, T0).create(&map(json!({
        "thread_id": "th_1", "message_id": "msg_2", "title": "Kept from a message",
    }))))
    .expect("create");
    assert_eq!(entry["project"], "howlerops/teumi");
    assert_eq!(entry["kind"], "decision");
    assert_eq!(entry["message_id"], "msg_2");
}

#[test]
fn a_search_finds_kept_entries_of_the_threads_repos_only() {
    let w = World::new(&[REPO]);
    w.keep_new("Teumi is the default", T0);
    let kept = |project: &str, kind: &str, title: &str, body: &str, at: i64| {
        block_on(w.change(&w.owner, at).create(&map(json!({
            "project": project, "kind": kind, "title": title, "body": body,
        }))))
        .expect("create")
    };
    kept(
        REPO,
        "idea",
        "Save points",
        "Go back to a 100% good TEUMI run",
        T0 + 1,
    );
    kept("someone/else", "decision", "Teumi elsewhere", "", T0 + 2);
    let retired = kept(REPO, "decision", "Teumi retired", "", T0 + 3);
    block_on(
        w.change(&w.owner, T0 + 4)
            .put_away(retired["id"].as_str().unwrap(), false),
    )
    .unwrap();
    let titles = |thread: &str, query: &str| -> Vec<String> {
        let found = block_on(note::search(&w.db, "org_1", thread, query)).expect("search");
        let entries = found["entries"].as_array().unwrap().clone();
        entries
            .iter()
            .map(|e| e["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        titles("th_1", "teumi"),
        ["Save points", "Teumi is the default"]
    );
    assert_eq!(titles("th_1", "Teumi 100%"), ["Save points"]);
    assert_eq!(titles("th_1", "").len(), 2);
    assert!(titles("th_1", "teumi nothing").is_empty());
    assert!(titles("th_other", "teumi").is_empty());
}
