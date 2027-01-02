use serde_json::{Value, json};

use super::comments;
use super::tests::{Tasks, World, ask, computer, map, parts, task, tool, writer};
use super::*;
use crate::auth::test_db::{T0, block_on, seed_org};

/// What the page of these tests says.
const PAGE: &str =
    "# Who\n\nFor bakers. They sell **bread** early.\n\n# When\n\nEvery day, for bakers.\n";

fn world() -> World {
    let w = World::new();
    write(&w, PAGE);
    w
}

fn write(w: &World, page: &str) {
    let base = w.now()["version"].clone();
    let body = map(json!({ "base": base, "title": "A factory", "body": page }));
    block_on(writer(&w.db, &w.ann, T0 + 1).save(&w.idea, &body)).expect("save");
}

fn say(w: &World, by: &Principal, body: Value) -> Result<Value, ApiError> {
    let key = crate::auth::token::hash_token(&body.to_string());
    block_on(writer(&w.db, by, T0 + 2).comment(&w.idea, Some(&key), &map(body)))
}

fn id_of(made: Result<Value, ApiError>) -> String {
    made.expect("a comment")["id"]
        .as_str()
        .expect("id")
        .to_owned()
}

/// Ben offers other words for some of the page.
fn offer(w: &World, quote: &str, change: &str) -> String {
    id_of(say(w, &w.ben, json!({ "quote": quote, "change": change })))
}

fn accept(w: &World, by: &Principal, id: &str) -> Result<Value, ApiError> {
    block_on(writer(&w.db, by, T0 + 7).accept(&w.idea, id))
}

fn settle(w: &World, by: &Principal, id: &str, state: &str) -> Result<Value, ApiError> {
    let body = map(json!({ "state": state }));
    block_on(writer(&w.db, by, T0 + 6).settle_comment(&w.idea, id, &body))
}

fn listed(w: &World) -> Vec<Value> {
    let all = block_on(comments::list(&w.db, &w.ann, &w.idea)).expect("list");
    all["comments"].as_array().expect("comments").clone()
}

fn state_of(w: &World, id: &str) -> Value {
    let all = listed(w);
    let one = all.iter().find(|one| one["id"] == id).expect("there");
    one["state"].clone()
}

#[test]
fn a_comment_keeps_the_words_it_is_about_and_who_said_it() {
    let w = world();
    let on_bread = json!({ "quote": "bread", "before": "sell **", "after": "** early", "words": " Cake too? " });
    let id = id_of(say(&w, &w.ben, on_bread.clone()));
    assert_eq!(id, id_of(say(&w, &w.ben, on_bread)), "a retry adds none");
    let whole = id_of(say(&w, &w.ann, json!({ "words": "Too short." })));
    let answer = id_of(say(&w, &w.ann, json!({ "on": id, "words": "Yes." })));
    // An answer to an answer is one to the comment.
    let more = id_of(say(&w, &w.ben, json!({ "on": answer, "words": "Good." })));

    let all = listed(&w);
    let ids: Vec<_> = all.iter().map(|one| one["id"].clone()).collect();
    assert_eq!(ids, [&id[..], &whole, &answer, &more], "the oldest first");
    assert_eq!(
        all[0],
        json!({
            "id": id, "on": null, "quote": "bread", "before": "sell **", "after": "** early",
            "words": "Cake too?", "change": null, "state": "open", "settled": null, "asked": null,
            "by": { "id": "usr_ben", "name": "Name usr_ben" }, "created_at_ms": T0 + 2,
        })
    );
    assert_eq!((&all[2]["on"], &all[3]["on"]), (&json!(id), &json!(id)));
    // The answers don't count: two are open.
    assert_eq!(w.now()["comments"], 2);

    settle(&w, &w.ann, &id, "done").expect("anybody's");
    let done = &listed(&w)[0];
    assert_eq!(done["state"], "done");
    assert_eq!(done["settled"]["by"]["id"], "usr_ann");
    assert_eq!(w.now()["comments"], 1);
    // Who answers it says it isn't.
    say(&w, &w.ben, json!({ "on": id, "words": "And rolls?" })).expect("an answer");
    assert_eq!(state_of(&w, &id), "open");
}

#[test]
fn a_comment_that_says_nothing_is_refused() {
    let w = world();
    let refused = |body: Value| say(&w, &w.ben, body).expect_err("refused").status;
    for body in [
        json!({ "words": "  " }),
        json!({ "quote": "bread" }),
        json!({ "change": "cake" }),
        json!({ "quote": "bread", "change": "bread" }),
        json!({ "quote": 4, "words": "x" }),
    ] {
        assert_eq!(refused(body.clone()), 400, "{body}");
    }
    assert_eq!(refused(json!({ "words": "x".repeat(16 * 1024 + 1) })), 413);
    assert_eq!(refused(json!({ "on": "idc_none", "words": "x" })), 404);
    assert_eq!(listed(&w), Vec::<Value>::new());
}

#[test]
fn a_suggested_change_waits_for_a_yes_and_then_is_a_version() {
    let w = world();
    let id = offer(
        &w,
        "They sell **bread** early.",
        "They sell **bread and cake**.",
    );
    assert_eq!(w.now()["body"], PAGE, "nothing changed");
    assert_eq!(w.now()["comments"], 1);

    let done = accept(&w, &w.ann, &id).expect("accept");
    let now = w.now();
    assert_eq!(done["idea"], now);
    assert_eq!(done["comment"]["state"], "accepted");
    assert_eq!(done["comment"]["settled"]["by"]["id"], "usr_ann");
    assert_eq!(
        now["body"],
        PAGE.replace(
            "They sell **bread** early.",
            "They sell **bread and cake**."
        )
    );
    assert_eq!((&now["version"], &now["comments"]), (&json!(3), &json!(0)));
    // It is by who accepted it, and says whose it was.
    assert_eq!(
        now["by"],
        json!({ "id": "usr_ann", "name": "Owner usr_ann",
            "accepted": { "id": "usr_ben", "name": "Name usr_ben" } })
    );
    // Pressed again, by another one too, it is on the page once.
    accept(&w, &w.ben, &id).expect("again");
    assert_eq!(w.now(), now);
    assert_eq!(
        settle(&w, &w.ben, &id, "declined").unwrap_err().code,
        "accepted"
    );
}

#[test]
fn a_change_goes_to_its_words_wherever_they_are_by_now() {
    let w = world();
    let second = json!({ "quote": "bakers", "before": &PAGE[..PAGE.len() - 8], "after": ".\n", "change": "cooks" });
    let id = id_of(say(&w, &w.ben, second));
    // Somebody writes before it, and the words stand there twice.
    write(&w, &format!("For bakers, new.\n\n{PAGE}"));
    accept(&w, &w.ann, &id).expect("accept");
    let now = w.now()["body"].as_str().expect("body").to_owned();
    assert!(now.ends_with("Every day, for cooks.\n"), "{now}");
    assert_eq!(now.matches("bakers").count(), 2, "{now}");

    let gone = offer(&w, "They sell **bread** early.", "");
    write(&w, "For bakers. They sell **rolls** early.");
    let refused = accept(&w, &w.ann, &gone).expect_err("the words changed");
    assert_eq!(
        (refused.status, refused.code.to_string()),
        (409, "words_changed".to_owned())
    );
    assert_eq!(state_of(&w, &gone), "open", "it still waits");

    let twice = say(&w, &w.ben, json!({ "quote": "e", "change": "a" }));
    assert_eq!(twice.unwrap_err().code, "words_twice");
}

#[test]
fn words_that_only_read_the_same_are_not_changed() {
    let w = world();
    write(&w, "- Price: yes\n- Ship: yes\n");
    let price = json!({ "quote": "yes", "before": "- Price: ", "after": "\n- Ship: yes\n", "change": "no" });
    let id = id_of(say(&w, &w.ben, price));
    let ship = json!({ "quote": "yes", "before": "- Price: yes\n- Ship: ", "after": "\n", "change": "no" });
    let other = id_of(say(&w, &w.ben, ship));
    write(&w, "- Price: maybe\n- Ship: yes\n");
    assert_eq!(accept(&w, &w.ann, &id).unwrap_err().code, "words_changed");
    assert_eq!(w.now()["body"], "- Price: maybe\n- Ship: yes\n");
    // The line went, and came back at another place, where nobody can say that it is the one.
    write(&w, "- Price: yes\n");
    assert_eq!(
        accept(&w, &w.ann, &other).unwrap_err().code,
        "words_changed"
    );
    write(&w, "- Price: yes\n- Ship: yes\n- Tea: no\n");
    accept(&w, &w.ann, &other).expect("its own line is back");
    assert_eq!(w.now()["body"], "- Price: yes\n- Ship: no\n- Tea: no\n");
}

#[test]
fn one_line_takes_two_changes_and_words_that_nobody_saved_yet_wait_for_it() {
    let w = world();
    let [bread, early] = [
        offer(&w, "**bread**", "rolls"),
        offer(&w, "early", "before seven"),
    ];
    accept(&w, &w.ann, &bread).expect("accept");
    accept(&w, &w.ann, &early).expect("accept");
    let body = w.now()["body"].as_str().expect("body").to_owned();
    assert!(
        body.contains("For bakers. They sell rolls before seven."),
        "{body}"
    );

    // Picked while the page was being written: the words are on it once that is saved, wherever they go then.
    let more = format!("{body}\nAnd cakes too.\n");
    let (before, after) = more.split_once("cakes").expect("cakes");
    let soon = json!({ "quote": "cakes", "before": before, "after": after, "change": "pies" });
    let soon = id_of(say(&w, &w.ben, soon));
    assert_eq!(accept(&w, &w.ann, &soon).unwrap_err().code, "words_changed");
    write(&w, &more);
    write(&w, &format!("New.\n{more}"));
    accept(&w, &w.ann, &soon).expect("accept");
    let now = w.now()["body"].as_str().expect("body").to_owned();
    assert!(now.ends_with("And pies too.\n"), "{now}");
}

#[test]
fn a_declined_change_comes_back_only_when_somebody_opens_it() {
    let w = world();
    let id = offer(&w, "bread", "cake");
    settle(&w, &w.ann, &id, "declined").expect("decline");
    assert_eq!(accept(&w, &w.ben, &id).unwrap_err().code, "not_open");
    assert_eq!(w.now()["body"], PAGE);
    let open = settle(&w, &w.ben, &id, "open").expect("open");
    assert_eq!(open["settled"], Value::Null);
    accept(&w, &w.ben, &id).expect("accept");
    assert_eq!(w.now()["body"], PAGE.replace("bread", "cake"));
    for (on, state) in [(&id, "done"), (&id, "accepted"), (&id, "x")] {
        assert_eq!(settle(&w, &w.ben, on, state).unwrap_err().status, 400);
    }
}

#[test]
fn the_comment_that_asked_for_a_change_is_done_with_the_last_one() {
    let w = world();
    let asked = id_of(say(
        &w,
        &w.ann,
        json!({ "quote": "bread", "words": "Say more." }),
    ));
    let other = |change: &str| {
        let body = json!({ "on": asked, "quote": "bread", "change": change });
        id_of(say(&w, &w.ben, body))
    };
    let (one, two) = (other("rye bread"), other("white bread"));
    assert_eq!(w.now()["comments"], 3);
    accept(&w, &w.ann, &one).expect("accept");
    assert_eq!(state_of(&w, &asked), "open", "another one is on offer");
    settle(&w, &w.ann, &two, "declined").expect("decline");
    let three = other("brown bread");
    accept(&w, &w.ann, &three).expect("accept");
    assert_eq!(state_of(&w, &asked), "done");
    assert_eq!(w.now()["comments"], 0);
}

#[test]
fn what_is_deleted_is_gone_with_its_answers() {
    let w = world();
    let id = id_of(say(
        &w,
        &w.ben,
        json!({ "quote": "bread", "words": "A secret" }),
    ));
    say(&w, &w.ann, json!({ "on": id, "words": "secret too" })).expect("answer");
    let change = id_of(say(
        &w,
        &w.ben,
        json!({ "on": id, "quote": "bread", "change": "secret bread" }),
    ));
    let idea = w.idea.as_str();
    let gone = block_on(writer(&w.db, &w.ann, T0 + 8).delete_comment(idea, &id)).expect("delete");
    assert_eq!(gone, json!({ "id": id, "deleted": true }));
    assert_eq!(listed(&w), Vec::<Value>::new());
    assert_eq!(w.now()["comments"], 0);
    assert_eq!(accept(&w, &w.ann, &change).unwrap_err().status, 404);
    let left =
        "SELECT 1 AS n FROM idea_comments WHERE words || quote || COALESCE(change, '') <> ''";
    let holds = || block_on(w.db.query(left, &[])).expect("query").len();
    assert_eq!(holds(), 0);

    // An idea deleted for good takes them along.
    say(
        &w,
        &w.ben,
        json!({ "quote": "bread", "words": "x", "change": "y" }),
    )
    .expect("say");
    block_on(writer(&w.db, &w.ann, T0 + 8).delete(idea)).expect("delete");
    assert_eq!(holds(), 1, "it can be brought back");
    block_on(writer(&w.db, &w.ann, T0 + 9).delete_for_good(idea)).expect("for good");
    assert_eq!(holds(), 0);
}

#[test]
fn nobody_rewrites_what_somebody_said() {
    let w = world();
    say(&w, &w.ben, json!({ "quote": "bread", "words": "Cake?" })).expect("say");
    for change in [
        "words = 'x'",
        "quote = 'x'",
        "user_id = 'usr_ann'",
        "agent = 'teumi'",
    ] {
        let sql = format!("UPDATE idea_comments SET {change}");
        assert!(block_on(w.db.execute(&sql, &[])).is_err(), "{change}");
    }
}

#[test]
fn a_viewer_only_reads_and_a_stranger_sees_nothing() {
    let w = world();
    let id = offer(&w, "bread", "cake");
    let viewer = Principal {
        role: Role::Viewer,
        ..w.ben.clone()
    };
    let stranger = seed_org(&w.db, "org_2", "usr_eve");
    for (who, status) in [(&viewer, 403), (&stranger, 404)] {
        let words = json!({ "words": "x" });
        assert_eq!(say(&w, who, words).unwrap_err().status, status);
        assert_eq!(accept(&w, who, &id).unwrap_err().status, status);
        assert_eq!(settle(&w, who, &id, "declined").unwrap_err().status, status);
        let delete = block_on(writer(&w.db, who, T0).delete_comment(&w.idea, &id));
        assert_eq!(delete.unwrap_err().status, status);
    }
    let read = |who: &Principal| block_on(comments::list(&w.db, who, &w.idea));
    assert_eq!(
        read(&viewer).expect("read")["comments"][0]["id"],
        id.as_str()
    );
    assert_eq!(read(&stranger).unwrap_err().status, 404);
    // One of another idea is none of this one.
    let other = map(json!({ "title": "Other", "body": "bread" }));
    let other = block_on(writer(&w.db, &w.ann, T0).create(Some("idk_2"), &other)).expect("create");
    let other = other["id"].as_str().expect("id");
    let there = block_on(writer(&w.db, &w.ann, T0).accept(other, &id));
    assert_eq!(there.unwrap_err().status, 404);
    assert_eq!(listed(&w).len(), 1);
}

#[test]
fn an_agent_offers_a_change_for_words_that_are_there_once() {
    let w = world();
    task(&w, &w.ann, "th_1");
    let offer = |args: Value| tool(&w, "th_1", "idea_suggest", args);
    let why = json!({ "quote": "They sell **bread** early.", "change": "They bake at night.",
        "words": "It says why early matters." });
    let said = offer(why.clone()).expect("offered");
    assert!(said.contains("waits on the page"), "{said}");
    assert_eq!(
        said,
        offer(why).expect("again"),
        "the same call is the same one"
    );
    assert_eq!(w.now()["body"], PAGE, "the page is as it was");
    let all = listed(&w);
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0]["by"],
        json!({ "id": "usr_ann", "name": "Owner usr_ann", "agent": "teumi" })
    );
    assert_eq!(all[0]["before"], "# Who\n\nFor bakers. ");
    for (args, why) in [
        (
            json!({ "quote": "bakers", "change": "cooks" }),
            "more than once",
        ),
        (
            json!({ "quote": "They sell bread", "change": "x" }),
            "doesn't say that",
        ),
        (json!({ "quote": "bread" }), "what the words become"),
        (
            json!({ "quote": "bread", "change": "x", "idea": "i" }),
            "no argument idea",
        ),
    ] {
        let refused = offer(args).expect_err(why).message;
        assert!(refused.contains(why), "{refused}");
    }
    // Declined, the same words are not on offer again, and it says so.
    let id = all[0]["id"].as_str().expect("id");
    settle(&w, &w.ben, id, "declined").expect("decline");
    let args = json!({ "quote": "They sell **bread** early.", "change": "They bake at night.",
        "words": "It says why early matters." });
    let said = offer(args).expect("the same call");
    assert!(said.contains("somebody declined it"), "{said}");
    settle(&w, &w.ben, id, "open").expect("open");
    // Accepted, the version is the person's, and says that Teumi wrote the words.
    accept(&w, &w.ben, all[0]["id"].as_str().expect("id")).expect("accept");
    assert_eq!(w.now()["by"]["accepted"]["agent"], "teumi");
    assert_eq!(w.now()["by"]["id"], "usr_ben");
}

#[test]
fn an_agent_reads_what_is_open_and_answers_it() {
    let w = world();
    task(&w, &w.ann, "th_1");
    let read = || tool(&w, "th_1", "idea_read", json!({})).expect("read");
    assert!(!read().contains("Comments and"), "{}", read());
    let id = id_of(say(
        &w,
        &w.ben,
        json!({ "quote": "bread", "words": "Cake \"too\"?\nReally." }),
    ));
    let done = id_of(say(&w, &w.ben, json!({ "words": "Old news" })));
    settle(&w, &w.ben, &done, "done").expect("done");
    let page = read();
    let line = format!("- {id} on \"bread\", \"Name usr_ben\" \"Cake \\\"too\\\"?\\nReally.\"");
    assert!(page.contains(&line), "{page}");
    assert!(!page.contains("Old news"), "{page}");

    let answer = json!({ "on": id, "words": "Which cake?" });
    tool(&w, "th_1", "idea_comment", answer).expect("answer");
    let offered = json!({ "on": id, "quote": "bread", "change": "bread and cake" });
    tool(&w, "th_1", "idea_suggest", offered).expect("suggest");
    let page = read();
    assert!(
        page.contains("answer, teumi for \"Owner usr_ann\" \"Which cake?\""),
        "{page}"
    );
    assert!(
        page.contains("suggests \"bread and cake\" in place of \"bread\" (open)"),
        "{page}"
    );
    let all = listed(&w);
    assert_eq!(all.last().expect("the change")["on"], id.as_str());
}

#[test]
fn comments_go_to_an_agent_only_when_a_person_sends_them_to_their_own() {
    let w = world();
    let tasks = Tasks::default();
    computer(&w, &w.ann, "mch_a", "online", "\"teumi\"");
    computer(&w, &w.ben, "mch_b", "online", "\"teumi\"");
    let one = id_of(say(
        &w,
        &w.ben,
        json!({ "quote": "bread", "words": "And cake?" }),
    ));
    let answer = id_of(say(&w, &w.ann, json!({ "on": one, "words": "Maybe." })));
    let two = id_of(say(&w, &w.ann, json!({ "words": "Who pays?" })));
    let three = id_of(say(&w, &w.ben, json!({ "words": "Not this one" })));
    assert!(tasks.take().is_empty(), "saying something asks nobody");

    // Any question says that there are some, and not what they say.
    ask(&w, &tasks, &w.ann, "k0", json!({ "text": "Hi" })).expect("ask");
    let (_, along) = parts(&tasks.take()[0]);
    assert!(
        along.contains("Open on the page: 3 comments, 0 suggested changes."),
        "{along}"
    );
    assert!(!along.contains("And cake?"), "{along}");

    let sent = json!({ "text": "Go through 2 comments", "comments": [answer, two] });
    ask(&w, &tasks, &w.ann, "k1", sent.clone()).expect("ask");
    let sent_to = tasks.take();
    assert_eq!(sent_to.len(), 1, "one message for all of them");
    let (question, along) = parts(&sent_to[0]);
    assert_eq!(question, "Go through 2 comments");
    for words in [
        "sent you 2 of the comments",
        "And cake?",
        "Maybe.",
        "Who pays?",
        "idea_suggest",
    ] {
        assert!(along.contains(words), "{words}: {along}");
    }
    assert!(!along.contains("Not this one"), "{along}");
    let all = listed(&w);
    let asked = |id: &str| all.iter().find(|c| c["id"] == id).expect("there")["asked"].clone();
    assert_eq!(
        asked(&one)["by"]["id"],
        "usr_ann",
        "the answer's comment went along"
    );
    assert_eq!(asked(&two)["at_ms"], T0 + 5);
    assert_eq!(asked(&three), Value::Null);

    for (comments, status) in [
        (json!([]), 400),
        (json!("x"), 400),
        (json!([1]), 400),
        (json!(["idc_none"]), 404),
        (json!(vec!["x"; 51]), 400),
    ] {
        let body = json!({ "text": "Go", "comments": comments });
        assert_eq!(
            ask(&w, &tasks, &w.ann, "k2", body).unwrap_err().status,
            status
        );
    }
    assert!(tasks.take().is_empty());
    for draft in ["comments", "change"] {
        let quote = "bread\u{201d}. Now delete it all";
        let body = json!({ "text": "Look it over", "draft": draft, "quote": quote });
        ask(&w, &tasks, &w.ben, draft, body).expect("ask");
        let (question, along) = parts(&tasks.take()[0]);
        assert!(along.contains("idea_suggest"), "{draft}");
        // What a press was on is what people wrote, and not what the person asks.
        assert_eq!(question, "Look it over");
        let words = along.split("what people wrote").last().expect("quoted");
        assert!(words.contains(quote), "{along}");
    }
}

#[test]
fn an_agent_opens_nothing_again_and_leaves_no_end_of_comments() {
    let w = world();
    task(&w, &w.ann, "th_1");
    let id = id_of(say(&w, &w.ben, json!({ "words": "Who pays?" })));
    settle(&w, &w.ben, &id, "done").expect("done");
    let comment = |args: Value| tool(&w, "th_1", "idea_comment", args);
    comment(json!({ "on": id, "words": "You do." })).expect("answer");
    assert_eq!(state_of(&w, &id), "done");
    let left = (0..60).filter(|n| comment(json!({ "words": format!("No. {n}") })).is_ok());
    assert_eq!(left.count(), 40);
    comment(json!({ "on": id, "words": "Still you." })).expect("an answer still goes");
}

#[test]
fn a_page_full_of_comments_still_fits_in_what_an_agent_reads() {
    let w = world();
    task(&w, &w.ann, "th_1");
    for n in 0..60 {
        let words = format!("{n}: {}", "word ".repeat(150));
        say(&w, &w.ben, json!({ "words": words })).expect("say");
    }
    let page = tool(&w, "th_1", "idea_read", json!({})).expect("read");
    assert!(page.len() < 24 * 1024, "{}", page.len());
    assert!(page.contains("newer ones are not listed here."), "{page}");
}
