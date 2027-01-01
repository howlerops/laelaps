//! APP-001: a press on Build is a numbered brief, and one task builds it.

use serde_json::{Value, json};

use super::tests::{World, map, writer};
use super::{Saved, builds};
use crate::auth::Principal;
use crate::auth::test_db::{T0, block_on, seed_org};
use crate::threads::ApiError;

const PAGE: &str = "<!doctype html><html><body>bars</body></html>";

fn press(w: &World, by: &Principal, body: Value) -> Result<Value, ApiError> {
    block_on(writer(&w.db, by, T0 + 5).build(&w.idea, &map(body)))
}

fn draw(w: &World, title: &str) -> String {
    let args = map(json!({ "title": title, "html": PAGE }));
    block_on(writer(&w.db, &w.ann, T0).save_sketch(&w.idea, "teumi", &args))
        .expect("sketch")
        .0
}

fn start(w: &World, by: &Principal, number: i64, workspace: &str) {
    let at = (w.idea.as_str(), number);
    block_on(builds::waiting(&w.db, by, at.0, at.1)).expect("waiting");
    block_on(builds::started(
        &w.db,
        by,
        at,
        workspace,
        &["howlerops/bars"],
    ))
    .expect("started");
}

fn listed(w: &World) -> Vec<Value> {
    let all = block_on(builds::list(&w.db, &w.ben, &w.idea)).expect("list");
    all["builds"].as_array().expect("builds").clone()
}

#[test]
fn a_brief_is_the_page_and_the_newest_sketch() {
    let w = World::new();
    draw(&w, "The old one");
    let sketch = draw(&w, "Bars that move");
    let build = press(&w, &w.ann, json!({})).expect("build");
    assert_eq!(build["number"], 1);
    assert_eq!(build["sketch"], json!({ "id": sketch, "number": 1 }));
    assert_eq!(
        build["prompt"],
        "Build \"A factory\" from brief 1.\n\nRead all of brief-1.md first, then look at sketch-1.html."
    );
    let files = build["files"].as_array().expect("files");
    assert_eq!(files.len(), 2);
    let brief = files[0]["text"].as_str().expect("brief");
    assert!(brief.starts_with("# A factory\n\n_Brief 1: version 1 of the idea's page. The sketch"));
    let (words, how) = brief.split_once("\n---\n").expect("two parts");
    assert!(words.contains("It makes apps.") && how.contains("How to build from this brief"));
    // The first build with a server lost minutes to crates that didn't fit the computer's tools.
    assert!(how.contains("`worker` and `wasm-bindgen` pinned with ="));
    assert_eq!(files[1]["text"], PAGE);
    // Without a sketch when they say so, and with the one they name.
    let bare = press(&w, &w.ann, json!({ "sketch": null })).expect("build");
    assert_eq!(
        (&bare["number"], &bare["sketch"]),
        (&json!(2), &Value::Null)
    );
    assert_eq!(bare["files"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        press(&w, &w.ann, json!({ "sketch": "ids_no" }))
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn a_start_that_failed_leaves_no_number_behind() {
    let w = World::new();
    for _ in 0..3 {
        assert_eq!(press(&w, &w.ann, json!({})).expect("build")["number"], 1);
    }
    // What nobody started is nobody's to see.
    assert!(listed(&w).is_empty());
    // Another person's press is their own brief, and nobody starts a task for somebody else's.
    assert_eq!(press(&w, &w.ben, json!({})).expect("build")["number"], 2);
    let other = block_on(builds::waiting(&w.db, &w.ben, &w.idea, 1));
    assert_eq!(other.unwrap_err().status, 404);

    start(&w, &w.ann, 1, "ws_1");
    // Once it has its task, the next press is the next build, of the same words.
    assert_eq!(press(&w, &w.ann, json!({})).expect("build")["number"], 3);
    let again = block_on(builds::waiting(&w.db, &w.ann, &w.idea, 1));
    assert_eq!(again.unwrap_err().status, 404);
}

#[test]
fn a_build_keeps_its_brief_and_shows_its_pull_requests() {
    let w = World::new();
    press(&w, &w.ann, json!({})).expect("build");
    start(&w, &w.ann, 1, "ws_1");
    let page = map(json!({ "base": 1, "title": "A bigger factory", "body": "More." }));
    let saved = block_on(writer(&w.db, &w.ben, T0 + 9).save(&w.idea, &page)).expect("save");
    assert!(matches!(saved, Saved::Kept(_)));
    let thread = crate::workspaces::launch::launch_ids(&w.ann.org_id, "ws_1").thread_id;
    let link = |thread: &str, number: i64| {
        w.db.exec(&format!(
            "INSERT INTO task_links (org_id, thread_id, kind, url, repo, number) VALUES \
             ('org_1', '{thread}', 'pull_request', 'https://github.com/howlerops/bars/pull/{number}', \
             'howlerops/bars', {number})"
        ));
    };
    link(&thread, 1);
    link("th_other", 2);
    let all = listed(&w);
    assert_eq!(all.len(), 1);
    let build = &all[0];
    // The words it was built from, not what the page says now.
    assert_eq!(
        (&build["title"], &build["version"]),
        (&json!("A factory"), &json!(1))
    );
    assert_eq!(build["thread_id"], json!(thread));
    assert_eq!(build["repos"], json!(["howlerops/bars"]));
    let pull = json!({ "repo": "howlerops/bars", "number": 1, "url": "https://github.com/howlerops/bars/pull/1" });
    assert_eq!(build["pulls"], json!([pull]));
    // Its task never changes.
    let moved = "UPDATE idea_builds SET thread_id = 'th_2', workspace_id = 'ws_2'";
    assert!(block_on(crate::db::Db::execute(&w.db, moved, &[])).is_err());
}

#[test]
fn only_a_page_with_words_is_built_and_only_by_who_may_write() {
    let w = World::new();
    let page = map(json!({ "base": 1, "title": "A factory", "body": "  \n" }));
    block_on(writer(&w.db, &w.ann, T0).save(&w.idea, &page)).expect("save");
    let empty = press(&w, &w.ann, json!({})).unwrap_err();
    assert_eq!((empty.status, empty.code), (409, "nothing_to_build"));
    let reader = Principal {
        role: crate::db::Role::Viewer,
        ..w.ben.clone()
    };
    assert_eq!(press(&w, &reader, json!({})).unwrap_err().status, 403);
    let stranger = seed_org(&w.db, "org_2", "usr_eve");
    assert_eq!(press(&w, &stranger, json!({})).unwrap_err().status, 404);
    assert_eq!(
        block_on(builds::list(&w.db, &stranger, &w.idea))
            .unwrap_err()
            .status,
        404
    );
}

#[test]
fn what_a_workspace_names_is_a_brief_or_nothing() {
    assert_eq!(builds::named(None).expect("none"), None);
    assert_eq!(builds::named(Some(&Value::Null)).expect("none"), None);
    let good = json!({ "idea": "idea_1", "number": 2 });
    assert_eq!(
        builds::named(Some(&good)).expect("one"),
        Some(("idea_1".into(), 2))
    );
    for bad in [
        json!("idea_1"),
        json!({ "idea": "idea_1" }),
        json!({ "number": 1 }),
    ] {
        assert_eq!(builds::named(Some(&bad)).unwrap_err().status, 400);
    }
}
