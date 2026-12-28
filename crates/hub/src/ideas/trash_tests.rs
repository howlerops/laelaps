use serde_json::{Value, json};

use super::tests::{World, writer};
use super::*;
use crate::auth::test_db::{T0, block_on, seed_org};

const DAY: i64 = 24 * 60 * 60 * 1000;

fn words(title: &str, body: &str) -> Map<String, Value> {
    let words = json!({ "title": title, "body": body });
    words.as_object().expect("an object").clone()
}

fn deleted(w: &World) -> Vec<Value> {
    let all = block_on(trash::list(&w.db, &w.ann)).expect("deleted");
    all["ideas"].as_array().expect("ideas").clone()
}

fn status<T: std::fmt::Debug>(result: Result<T, ApiError>) -> u16 {
    result.expect_err("refused").status
}

#[test]
fn a_deleted_idea_comes_back_as_it_was() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0 + 1);
    let talk = block_on(ann.add_talk(&w.idea, Some("k"), &words("Monday", "Some words.")));
    let talk = talk.expect("talk")["id"].as_str().expect("id").to_owned();
    let versions = |w: &World| block_on(versions(&w.db, &w.ann, &w.idea, None));
    let (before, wordings) = (w.now(), versions(&w).expect("versions"));

    let ben = writer(&w.db, &w.ben, T0 + 2);
    let gone = json!({ "id": w.idea, "deleted": true });
    assert_eq!(block_on(ben.delete(&w.idea)), Ok(gone.clone()));
    // Again, later: its time does not start over.
    assert_eq!(
        block_on(writer(&w.db, &w.ann, T0 + 9).delete(&w.idea)),
        Ok(gone)
    );
    assert_eq!(status(block_on(get(&w.db, &w.ann, &w.idea))), 404);
    assert_eq!(status(versions(&w)), 404);
    assert_eq!(
        status(block_on(talks::talk(&w.db, &w.ann, &w.idea, &talk))),
        404
    );
    assert_eq!(status(block_on(ann.save(&w.idea, &words("A", "b")))), 404);
    let listed = block_on(list(&w.db, &w.ann, None)).expect("list");
    assert_eq!(listed["ideas"], json!([]));

    let there = deleted(&w);
    assert_eq!(there.len(), 1);
    assert_eq!(there[0]["id"], w.idea.as_str());
    assert_eq!(there[0]["title"], before["title"]);
    assert_eq!(there[0]["deleted"]["by"]["id"], "usr_ben");
    assert_eq!(there[0]["deleted"]["at_ms"], T0 + 2);
    assert_eq!(there[0]["deleted"]["gone_at_ms"], T0 + 2 + 30 * DAY);

    // Anybody of the org brings it back, whoever deleted it.
    assert_eq!(block_on(ann.restore(&w.idea)), Ok(before.clone()));
    assert_eq!(versions(&w), Ok(wordings));
    let said = block_on(talks::talk(&w.db, &w.ann, &w.idea, &talk)).expect("talk");
    assert_eq!(said["body"], "Some words.");
    assert!(deleted(&w).is_empty());
    assert_eq!(
        block_on(ann.restore(&w.idea)),
        Ok(before),
        "once more changes nothing"
    );
    let audited = |action: &str| {
        let sql = format!("SELECT COUNT(*) AS n FROM audit_log WHERE action = '{action}'");
        w.db.count(&sql)
    };
    assert_eq!((audited("idea.delete"), audited("idea.restore")), (1, 1));
}

#[test]
fn after_its_time_a_deleted_idea_is_gone_for_good() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0);
    let other = block_on(ann.create(Some("k2"), &words("Another", "Other words.")));
    let other = other.expect("create")["id"]
        .as_str()
        .expect("id")
        .to_owned();
    block_on(ann.delete(&w.idea)).expect("delete");
    let sweep = |now_ms| block_on(trash::sweep(&w.db, now_ms)).expect("sweep");
    sweep(T0 + 30 * DAY - 1);
    assert_eq!(deleted(&w).len(), 1);
    sweep(T0 + 30 * DAY);
    assert!(deleted(&w).is_empty());
    assert_eq!(status(block_on(ann.restore(&w.idea))), 404);
    let left = "SELECT COUNT(*) AS n FROM idea_versions WHERE body <> ''";
    assert_eq!(w.db.count(left), 1, "only the other idea has words");
    assert!(block_on(get(&w.db, &w.ann, &other)).is_ok());
}

#[test]
fn an_idea_can_go_for_good_without_the_wait() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0);
    // Ben brought it back while Ann was asked whether she is sure: nothing goes.
    let there = block_on(ann.delete_for_good(&w.idea)).expect_err("it is there");
    assert_eq!((there.status, there.code), (409, "not_deleted"));
    assert!(block_on(get(&w.db, &w.ann, &w.idea)).is_ok());
    block_on(ann.delete(&w.idea)).expect("delete");
    block_on(ann.delete_for_good(&w.idea)).expect("for good");
    assert!(deleted(&w).is_empty());
    assert_eq!(status(block_on(ann.restore(&w.idea))), 404);
    let left = "SELECT COUNT(*) AS n FROM idea_versions WHERE title <> '' OR body <> ''";
    assert_eq!(w.db.count(left), 0);
    // Not even by hand.
    let back = "UPDATE ideas SET deleted_by = NULL, deleted_at_ms = NULL, purged_at_ms = NULL";
    assert!(block_on(w.db.execute(back, &[])).is_err());
}

#[test]
fn only_a_member_of_the_org_deletes_and_brings_back() {
    let w = World::new();
    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let reads = Principal {
        role: Role::Viewer,
        ..w.ann.clone()
    };
    for (who, want) in [(&eve, 404), (&reads, 403)] {
        let them = writer(&w.db, who, T0);
        assert_eq!(status(block_on(them.delete(&w.idea))), want);
        assert_eq!(status(block_on(them.delete_for_good(&w.idea))), want);
        assert_eq!(status(block_on(them.restore(&w.idea))), want);
    }
    block_on(writer(&w.db, &w.ann, T0).delete(&w.idea)).expect("delete");
    assert_eq!(
        status(block_on(writer(&w.db, &eve, T0).restore(&w.idea))),
        404
    );
    let hers = block_on(trash::list(&w.db, &eve)).expect("list");
    assert_eq!(hers["ideas"], json!([]));
    let read = block_on(trash::list(&w.db, &reads)).expect("a viewer sees them");
    assert_eq!(read["ideas"].as_array().map(Vec::len), Some(1));
}
