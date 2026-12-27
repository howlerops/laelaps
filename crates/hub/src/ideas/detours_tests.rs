use serde_json::{Value, json};

use super::detours;
use super::tests::{World, writer};
use super::*;
use crate::auth::test_db::{T0, block_on, seed_org};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

fn go_off(w: &World, title: &str, body: &str) -> String {
    let page = map(json!({ "title": title, "body": body }));
    let made = block_on(writer(&w.db, &w.ben, T0 + 1).go_off(&w.idea, Some(title), &page));
    made.expect("a detour")["id"]
        .as_str()
        .expect("id")
        .to_owned()
}

fn settle(w: &World, id: &str, state: &str) -> Result<Value, ApiError> {
    block_on(writer(&w.db, &w.ann, T0 + 5).settle(id, &map(json!({ "state": state }))))
}

fn back(w: &World, id: &str, words: &str) -> Result<Value, ApiError> {
    block_on(writer(&w.db, &w.ann, T0 + 9).bring_back(id, None, &map(json!({ "words": words }))))
}

fn of(w: &World, id: &str) -> Value {
    block_on(detours::list(&w.db, &w.ben, id)).expect("detours")
}

/// The ideas in the list, by title.
fn listed(w: &World) -> Vec<String> {
    let all = block_on(list(&w.db, &w.ann, None)).expect("list");
    let all = all["ideas"].as_array().expect("ideas").clone();
    let mut titles: Vec<String> = all
        .iter()
        .map(|idea| idea["title"].as_str().expect("title").to_owned())
        .collect();
    titles.sort();
    titles
}

#[test]
fn a_detour_is_an_idea_on_the_page_of_the_other_one() {
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    assert_eq!(
        id,
        go_off(&w, "Prices", "Ten a month?"),
        "a retry makes none"
    );
    assert_eq!(listed(&w), ["A factory"], "it is not in the list of ideas");
    let here = of(&w, &w.idea);
    assert_eq!(here["of"], Value::Null);
    assert_eq!(here["detours"].as_array().expect("detours").len(), 1);
    assert_eq!(here["detours"][0]["id"], id.as_str());
    assert_eq!(here["detours"][0]["state"], "open");
    assert_eq!(here["detours"][0]["by"]["id"], "usr_ben");
    let there = of(&w, &id);
    assert_eq!(there["of"]["title"], "A factory");
    assert_eq!(there["detours"], json!([]));
    // An idea of its own is listed again, and the two still know each other.
    settle(&w, &id, "own").expect("own");
    assert_eq!(listed(&w), ["A factory", "Prices"]);
    assert_eq!(of(&w, &w.idea)["detours"][0]["state"], "own");
    assert_eq!(
        of(&w, &w.idea)["detours"][0]["changed"]["by"]["id"],
        "usr_ann"
    );
    settle(&w, &id, "dropped").expect("dropped");
    settle(&w, &id, "open").expect("open again");
    assert_eq!(listed(&w), ["A factory"]);
}

#[test]
fn a_detour_is_never_lost_with_the_idea_it_went_off_from() {
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    block_on(writer(&w.db, &w.ann, T0 + 2).delete(&w.idea)).expect("delete");
    assert_eq!(listed(&w), ["Prices"]);
    assert_eq!(of(&w, &id)["of"], Value::Null);
    assert_eq!(back(&w, &id, "Ten").expect_err("nowhere to").status, 404);
    block_on(writer(&w.db, &w.ann, T0 + 3).restore(&w.idea)).expect("restore");
    assert_eq!(listed(&w), ["A factory"]);
    block_on(writer(&w.db, &w.ann, T0 + 4).delete(&id)).expect("delete");
    assert_eq!(of(&w, &w.idea)["detours"], json!([]));
    let page = map(json!({ "title": "Prices", "body": "Ten a month?" }));
    let again = block_on(writer(&w.db, &w.ben, T0 + 5).go_off(&w.idea, Some("Prices"), &page));
    let again = again.expect_err("deleted");
    assert_eq!(again.status, 404);
    assert!(again.message.contains("that detour was deleted"));
}

#[test]
fn what_is_brought_back_goes_under_the_page_with_a_link() {
    let w = World::new();
    let id = go_off(&w, "Prices [new]", "Ten a month?\n\nOr free.");
    let page = back(&w, &id, "\nTen a month?\n").expect("back");
    let link = format!("[From the detour: Prices new](#{id})");
    let expected = format!("It makes apps.\n\nTen a month?\n\n{link}\n");
    assert_eq!(page["body"], expected.as_str());
    assert_eq!(
        (&page["version"], &page["title"]),
        (&json!(2), &json!("A factory"))
    );
    assert_eq!(page["by"]["id"], "usr_ann");
    assert_eq!(of(&w, &w.idea)["detours"][0]["state"], "back");
    // A retry adds nothing; another part goes under it.
    assert_eq!(back(&w, &id, "Ten a month?").expect("again")["version"], 2);
    let page = back(&w, &id, "Or free.").expect("the rest");
    assert_eq!(
        page["body"],
        format!("{}\n\nOr free.\n\n{link}\n", expected.trim_end())
    );
    // The detour itself says what it said.
    let detour = block_on(get(&w.db, &w.ann, &id)).expect("detour");
    assert_eq!(detour["body"], "Ten a month?\n\nOr free.");
    for nothing in ["", " \n "] {
        assert_eq!(back(&w, &id, nothing).expect_err("nothing").status, 400);
    }
    let much = "x".repeat(BODY_MAX_BYTES);
    assert_eq!(back(&w, &id, &much).expect_err("too much").status, 413);
    assert_eq!(back(&w, &w.idea, "x").expect_err("no detour").status, 404);
}

#[test]
fn a_detour_becomes_the_main_idea_and_the_other_stays_with_it() {
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    let deeper = map(json!({ "title": "Yearly", "body": "" }));
    let deeper = block_on(writer(&w.db, &w.ann, T0 + 2).go_off(&id, Some("k"), &deeper));
    let deeper = deeper.expect("a detour of a detour")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    settle(&w, &id, "main").expect("main");
    assert_eq!(listed(&w), ["Prices"]);
    let titles = |id: &str| -> Vec<Value> {
        let all = of(&w, id)["detours"].as_array().expect("detours").clone();
        all.iter().map(|d| d["title"].clone()).collect()
    };
    assert_eq!(titles(&id), ["Yearly", "A factory"]);
    assert_eq!(of(&w, &w.idea)["of"]["id"], id.as_str());
    // A retry of what started it does not turn it back into a detour: that would hide both.
    assert_eq!(go_off(&w, "Prices", "Ten a month?"), id);
    assert_eq!(listed(&w), ["Prices"]);
    settle(&w, &deeper, "main").expect("main");
    assert_eq!(listed(&w), ["Yearly"]);
}

/// Three in a row, and the last one is the real idea: it takes the place of what it went off from.
#[test]
fn a_detour_of_a_detour_takes_its_place() {
    for (state, all) in [
        ("open", vec!["A factory"]),
        ("own", vec!["A factory", "Yearly"]),
    ] {
        let w = World::new();
        let id = go_off(&w, "Prices", "Ten a month?");
        settle(&w, &id, state).expect("state");
        let yearly = map(json!({ "title": "Yearly", "body": "" }));
        let yearly = block_on(writer(&w.db, &w.ann, T0 + 2).go_off(&id, Some("k"), &yearly));
        let yearly = yearly.expect("detour")["id"]
            .as_str()
            .expect("id")
            .to_owned();
        let after = settle(&w, &yearly, "main").expect("main");
        assert_eq!(after["of"]["id"], w.idea.as_str(), "{state}");
        assert_eq!(after["of"]["state"], state);
        assert_eq!(after["detours"][0]["id"], id.as_str());
        assert_eq!(after["detours"][0]["state"], "open");
        assert_eq!(listed(&w), all);
    }
    // The same where the first idea is deleted: nothing is stuck under what nobody sees.
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    let yearly = map(json!({ "title": "Yearly", "body": "" }));
    let yearly = block_on(writer(&w.db, &w.ann, T0 + 2).go_off(&id, Some("k"), &yearly));
    let yearly = yearly.expect("detour")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    block_on(writer(&w.db, &w.ann, T0 + 3).delete(&w.idea)).expect("delete");
    settle(&w, &yearly, "main").expect("main");
    assert_eq!(listed(&w), ["Yearly"]);
}

#[test]
fn a_late_retry_of_a_start_makes_no_ring() {
    let w = World::new();
    let prices = go_off(&w, "Prices", "");
    settle(&w, &prices, "main").expect("main");
    let yearly = go_off(&w, "Yearly", "");
    settle(&w, &yearly, "main").expect("main");
    // Yearly is of Prices now, and the first idea of Yearly.
    assert_eq!(go_off(&w, "Prices", ""), prices);
    assert_eq!(listed(&w), ["Prices"]);
    assert_eq!(of(&w, &prices)["of"], Value::Null);
}

#[test]
fn words_go_only_to_the_page_that_was_seen() {
    let w = World::new();
    let prices = go_off(&w, "Prices", "");
    let page = map(json!({ "title": "Yearly", "body": "" }));
    let yearly = block_on(writer(&w.db, &w.ben, T0 + 2).go_off(&prices, Some("y"), &page));
    let yearly = yearly.expect("a detour")["id"].clone();
    let yearly = yearly.as_str().expect("id");
    settle(&w, yearly, "main").expect("main");
    let bring = |of: &str| {
        let body = map(json!({ "words": "Two months free.", "of": of }));
        block_on(writer(&w.db, &w.ann, T0 + 9).bring_back(yearly, None, &body))
    };
    let out = bring(&prices).expect_err("it is on another page");
    assert_eq!((out.status, out.code), (409, "conflict"));
    assert_eq!(bring(&w.idea).expect("back")["id"], json!(w.idea));
}

#[test]
fn an_idea_of_its_own_stays_one_when_something_is_taken_from_it() {
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    settle(&w, &id, "own").expect("own");
    back(&w, &id, "Ten a month?").expect("back");
    assert_eq!(listed(&w), ["A factory", "Prices"]);
}

#[test]
fn a_code_block_that_stays_open_does_not_swallow_the_link() {
    let w = World::new();
    let id = go_off(&w, "Prices", "x");
    let link = format!("[From the detour: Prices](#{id})");
    for (words, end) in [
        ("```js\nx", "\n```"),
        ("1. ~~~~\n~~~", "\n~~~~"),
        ("```\nx\n```", ""),
        ("Say ```x``` here", ""),
    ] {
        let page = back(&w, &id, words).expect("back");
        let page = page["body"].as_str().expect("body");
        assert!(
            page.ends_with(&format!("{words}{end}\n\n{link}\n")),
            "{page}"
        );
    }
}

#[test]
fn a_detour_shows_the_thought_it_went_off_on_while_that_is_there() {
    let w = World::new();
    let talk = map(json!({ "title": "A call", "body": "It should cost less. Or nothing." }));
    let talk = block_on(writer(&w.db, &w.ann, T0).add_talk(&w.idea, Some("k"), &talk));
    let talk = talk.expect("talk")["id"].as_str().expect("id").to_owned();
    let picked = map(json!({ "talk": talk, "from": 1, "to": 1 }));
    let thought = block_on(writer(&w.db, &w.ann, T0).mark_thought(&w.idea, &picked));
    let thought = thought.expect("thought")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let page = |thought: &str| map(json!({ "title": "Prices", "body": "", "thought": thought }));
    let w_ann = writer(&w.db, &w.ann, T0 + 1);
    let made = block_on(w_ann.go_off(&w.idea, Some("a"), &page(&thought))).expect("detour");
    let id = made["id"].as_str().expect("id");
    assert_eq!(of(&w, id)["of"]["thought"], "It should cost less.");
    let none = block_on(w_ann.go_off(&w.idea, Some("b"), &page("ith_none")));
    assert_eq!(none.expect_err("no such thought").status, 404);
    block_on(w_ann.delete_talk(&w.idea, &talk)).expect("delete");
    assert_eq!(of(&w, id)["of"]["thought"], Value::Null);
    assert_eq!(of(&w, &w.idea)["detours"][0]["id"], id);
}

#[test]
fn only_the_org_goes_off_and_a_viewer_only_reads() {
    let w = World::new();
    let id = go_off(&w, "Prices", "Ten a month?");
    let out = seed_org(&w.db, "org_2", "usr_out");
    assert_eq!(
        block_on(detours::list(&w.db, &out, &id))
            .expect_err("theirs")
            .status,
        404
    );
    let state = map(json!({ "state": "own" }));
    let stranger = writer(&w.db, &out, T0);
    assert_eq!(
        block_on(stranger.settle(&id, &state))
            .expect_err("theirs")
            .status,
        404
    );
    let page = map(json!({ "title": "x", "body": "" }));
    let theirs = block_on(stranger.go_off(&w.idea, Some("k"), &page));
    assert_eq!(theirs.expect_err("theirs").status, 404);
    let viewer = Principal {
        role: Role::Viewer,
        ..w.ben.clone()
    };
    assert!(block_on(detours::list(&w.db, &viewer, &id)).is_ok());
    let looks = writer(&w.db, &viewer, T0);
    assert_eq!(
        block_on(looks.settle(&id, &state))
            .expect_err("a viewer")
            .status,
        403
    );
    let words = map(json!({ "words": "x" }));
    assert_eq!(
        block_on(looks.bring_back(&id, None, &words))
            .expect_err("a viewer")
            .status,
        403
    );
    assert_eq!(
        block_on(looks.go_off(&w.idea, Some("k"), &page))
            .expect_err("a viewer")
            .status,
        403
    );
    assert_eq!(
        settle(&w, &id, "gone").expect_err("no such state").status,
        400
    );
}
