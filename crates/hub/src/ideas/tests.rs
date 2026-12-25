use std::cell::Cell;
use std::future::Future;

use serde_json::{Map, Value, json};

use super::*;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("an object").clone()
}

fn page_of(title: &str, body: &str) -> Map<String, Value> {
    map(json!({ "title": title, "body": body }))
}

fn over(base: i64, title: &str, body: &str) -> Map<String, Value> {
    map(json!({ "base": base, "title": title, "body": body }))
}

/// Another person in the same org as `owner`.
fn join(db: &Fake, owner: &Principal, user_id: &str, role: Role) -> Principal {
    db.exec(&format!(
        "INSERT INTO users (id, display_name) VALUES ('{user_id}', 'Name {user_id}');
         INSERT INTO members (org_id, user_id, role) VALUES ('{org}', '{user_id}', '{role}');
         INSERT INTO devices (id, org_id, user_id, name) VALUES ('dev_{user_id}', '{org}', '{user_id}', 'web');",
        org = owner.org_id,
    ));
    Principal {
        user_id: user_id.to_owned(),
        device_id: format!("dev_{user_id}"),
        role,
        ..owner.clone()
    }
}

fn writer<'a, D: Db>(db: &'a D, caller: &'a Principal, now_ms: i64) -> Writer<'a, D> {
    Writer {
        db,
        caller,
        request_id: "req_1",
        now_ms,
    }
}

/// Two people of one org, and an idea that the first one started.
struct World {
    db: Fake,
    ann: Principal,
    ben: Principal,
    idea: String,
}

impl World {
    fn new() -> Self {
        let db = Fake::new();
        let ann = seed_org(&db, "org_1", "usr_ann");
        let ben = join(&db, &ann, "usr_ben", Role::Member);
        let made = block_on(
            writer(&db, &ann, T0).create(Some("idk_1"), &page_of("A factory", "It makes apps.")),
        )
        .expect("create");
        let idea = made["id"].as_str().expect("id").to_owned();
        Self { db, ann, ben, idea }
    }

    fn save(&self, by: &Principal, now_ms: i64, body: Map<String, Value>) -> Saved {
        block_on(writer(&self.db, by, now_ms).save(&self.idea, &body)).expect("save")
    }

    fn now(&self) -> Value {
        block_on(get(&self.db, &self.ben, &self.idea)).expect("get")
    }

    fn versions(&self) -> Vec<Value> {
        let all = block_on(versions(&self.db, &self.ben, &self.idea, None)).expect("versions");
        all["versions"].as_array().expect("versions").clone()
    }

    /// The words of a version, read the way the page reads them.
    fn words_of(&self, version_id: &Value) -> Value {
        let id = version_id.as_str().expect("version id");
        block_on(version(&self.db, &self.ben, &self.idea, id)).expect("version")["body"].clone()
    }
}

fn kept(saved: Saved) -> Value {
    match saved {
        Saved::Kept(idea) => idea,
        Saved::Refused(answer) => panic!("refused: {answer}"),
    }
}

fn refused(saved: Saved) -> Value {
    match saved {
        Saved::Refused(answer) => answer,
        Saved::Kept(idea) => panic!("not refused: {idea}"),
    }
}

#[test]
fn it_is_off_without_the_var() {
    assert!(!enabled(None, false));
    assert!(!enabled(Some("0"), false));
    assert!(enabled(Some(" 1 "), false));
    assert!(enabled(None, true));
}

#[test]
fn an_idea_keeps_every_version_word_for_word() {
    let w = World::new();
    let first = w.now();
    assert_eq!(first["version"], 1);
    assert_eq!(first["created_by"], "usr_ann");

    // Spaces, blank lines and quotes in the page stay; a title is one line.
    let page = "  It makes apps.\n\n\tAnd \"ships\" them. \n";
    let saved = kept(w.save(&w.ben, T0 + 5, over(1, " A software\nfactory ", page)));
    assert_eq!(saved["title"], "A software factory");
    assert_eq!(saved["body"], page);
    assert_eq!(saved["version"], 2);
    assert_eq!(
        saved["by"],
        json!({ "id": "usr_ben", "name": "Name usr_ben" })
    );
    assert_eq!(saved["created_at_ms"], T0);
    assert_eq!(saved["updated_at_ms"], T0 + 5);
    assert_eq!(w.now(), saved);

    let all = w.versions();
    assert_eq!(all.len(), 2);
    assert_eq!(
        (&all[0]["number"], &all[1]["number"]),
        (&json!(2), &json!(1))
    );
    assert!(all[0].get("body").is_none(), "{}", all[0]);
    assert_eq!(w.words_of(&all[1]["id"]), "It makes apps.");
}

#[test]
fn the_second_save_from_one_version_is_refused_and_both_wordings_stay() {
    let w = World::new();
    kept(w.save(&w.ann, T0 + 1, over(1, "A factory", "Ann's words.")));
    let answer = refused(w.save(&w.ben, T0 + 2, over(1, "A factory", "Ben's words.")));

    assert_eq!(answer["error"], "conflict");
    assert_eq!(answer["idea"]["body"], "Ann's words.");
    assert_eq!(answer["idea"]["version"], 2);
    assert_eq!(answer["kept"]["number"], Value::Null);
    assert_eq!(answer["kept"]["base"], 1);
    assert_eq!(w.now()["body"], "Ann's words.");
    assert_eq!(w.words_of(&answer["kept"]["id"]), "Ben's words.");
    assert_eq!(w.words_of(&answer["idea"]["version_id"]), "Ann's words.");
    assert_eq!(w.versions().len(), 3);

    // Ben reads Ann's version and saves over that one.
    let both = kept(w.save(&w.ben, T0 + 3, over(2, "A factory", "Both.")));
    assert_eq!(both["version"], 3);
}

/// A database where someone else's save lands just before the first new version is written.
struct Overtaken<'a> {
    db: &'a Fake,
    first: Cell<Option<(&'a Principal, &'a str, i64, &'a str)>>,
}

impl Db for Overtaken<'_> {
    fn execute(&self, sql: &str, params: &[Param]) -> impl Future<Output = Result<u64, DbError>> {
        if sql.starts_with("INSERT INTO idea_versions")
            && let Some((by, idea, base, words)) = self.first.take()
        {
            let body = over(base, "A factory", words);
            kept(block_on(writer(self.db, by, T0 + 1).save(idea, &body)).expect("first save"));
        }
        self.db.execute(sql, params)
    }

    fn query(
        &self,
        sql: &str,
        params: &[Param],
    ) -> impl Future<Output = Result<Vec<Row>, DbError>> {
        self.db.query(sql, params)
    }
}

#[test]
fn a_save_that_lands_while_another_is_under_way_wins_and_nothing_is_lost() {
    let w = World::new();
    let db = Overtaken {
        db: &w.db,
        first: Cell::new(Some((&w.ann, w.idea.as_str(), 1, "Ann's words."))),
    };
    let saved =
        block_on(writer(&db, &w.ben, T0 + 1).save(&w.idea, &over(1, "A factory", "Ben's words.")))
            .expect("save");
    let answer = refused(saved);
    assert_eq!(answer["idea"]["body"], "Ann's words.");
    assert_eq!(w.words_of(&answer["kept"]["id"]), "Ben's words.");
    assert_eq!(w.now()["version"], 2);
}

#[test]
fn a_save_answers_its_own_words_even_when_another_follows_at_once() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0 + 1);
    assert!(block_on(ann.add(&w.idea, 1, "A factory", "Ann's words.")).expect("add"));
    kept(w.save(&w.ben, T0 + 2, over(2, "A factory", "Ben's words.")));
    let row = block_on(ann.at(&w.idea, 2)).expect("at");
    let answer = idea_json(&row).expect("json");
    assert_eq!(
        (&answer["version"], &answer["body"]),
        (&json!(2), &json!("Ann's words."))
    );
}

#[test]
fn a_retry_makes_nothing_twice() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0 + 9);
    let again = block_on(ann.create(Some("idk_1"), &page_of("A factory", "It makes apps.")))
        .expect("create again");
    assert_eq!(again["id"], w.idea.as_str());
    let other = block_on(ann.create(Some("idk_1"), &page_of("A factory", "Else.")))
        .expect_err("another body");
    assert_eq!((other.status, other.code), (422, "idempotency_mismatch"));
    for key in [None, Some(""), Some("a b")] {
        let missing = block_on(ann.create(key, &page_of("A", "b"))).expect_err("no key");
        assert_eq!(missing.code, "idempotency_key_required");
    }
    // The same key of someone else is another idea.
    let bens = block_on(
        writer(&w.db, &w.ben, T0).create(Some("idk_1"), &page_of("A factory", "It makes apps.")),
    )
    .expect("create");
    assert_ne!(bens["id"], w.idea.as_str());

    let mine = over(1, "A factory", "Ann's words.");
    let once = kept(w.save(&w.ann, T0 + 1, mine.clone()));
    assert_eq!(kept(w.save(&w.ann, T0 + 2, mine)), once);
    let late = over(1, "A factory", "Ben's words.");
    let first = refused(w.save(&w.ben, T0 + 3, late.clone()));
    let second = refused(w.save(&w.ben, T0 + 4, late));
    assert_eq!(first["kept"], second["kept"]);
    assert_eq!(w.versions().len(), 3);
}

#[test]
fn a_create_that_stopped_half_way_is_not_listed_and_its_retry_finishes_it() {
    let w = World::new();
    w.db.exec(
        "INSERT INTO ideas (id, org_id, created_by, created_at_ms) \
         VALUES ('idea_half', 'org_1', 'usr_ann', 1)",
    );
    let all = block_on(list(&w.db, &w.ann, None)).expect("list");
    assert_eq!(all["ideas"].as_array().map(Vec::len), Some(1));
    let ann = writer(&w.db, &w.ann, T0);
    assert!(block_on(ann.add("idea_half", 0, "Half", "")).expect("add"));
    let whole = block_on(get(&w.db, &w.ann, "idea_half")).expect("get");
    assert_eq!(whole["version"], 1);
}

#[test]
fn nobody_outside_the_org_can_open_an_idea_or_write_to_it() {
    let w = World::new();
    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let theirs =
        block_on(writer(&w.db, &eve, T0).create(Some("idk_1"), &page_of("Eve's", "Eve's words.")))
            .expect("create");
    let mine = w.now()["version_id"].as_str().expect("id").to_owned();

    let refusals = [
        block_on(get(&w.db, &eve, &w.idea)).expect_err("get"),
        block_on(versions(&w.db, &eve, &w.idea, None)).expect_err("versions"),
        block_on(version(&w.db, &eve, &w.idea, &mine)).expect_err("version"),
        // Nor through an idea of her own.
        block_on(version(
            &w.db,
            &eve,
            theirs["id"].as_str().expect("id"),
            &mine,
        ))
        .expect_err("version of another idea"),
        block_on(writer(&w.db, &eve, T0).save(&w.idea, &over(1, "x", "y"))).expect_err("save"),
    ];
    for refusal in refusals {
        assert_eq!((refusal.status, refusal.code), (404, "not_found"));
    }
    let listed = block_on(list(&w.db, &eve, None)).expect("list");
    assert_eq!(listed["ideas"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["ideas"][0]["id"], theirs["id"]);
    assert_eq!(w.versions().len(), 1);
}

#[test]
fn a_viewer_reads_and_everyone_else_writes_the_same() {
    let w = World::new();
    let val = join(&w.db, &w.ann, "usr_val", Role::Viewer);
    assert_eq!(
        block_on(get(&w.db, &val, &w.idea)).expect("get")["version"],
        1
    );
    let viewer = writer(&w.db, &val, T0);
    let made = block_on(viewer.create(Some("idk_2"), &page_of("x", "y"))).expect_err("create");
    let saved = block_on(viewer.save(&w.idea, &over(1, "x", "y"))).expect_err("save");
    assert_eq!((made.status, saved.status), (403, 403));
    // A member writes over an owner's idea, and the owner over the member's version.
    kept(w.save(&w.ben, T0 + 1, over(1, "A factory", "Ben's words.")));
    kept(w.save(&w.ann, T0 + 2, over(2, "A factory", "Ann's words.")));
}

#[test]
fn a_version_is_never_changed_or_deleted() {
    let w = World::new();
    for sql in [
        "UPDATE idea_versions SET body = ''",
        "DELETE FROM idea_versions",
        "DELETE FROM ideas",
    ] {
        block_on(w.db.execute(sql, &[])).expect_err(sql);
    }
    assert_eq!(w.now()["body"], "It makes apps.");
}

#[test]
fn a_request_that_makes_no_sense_stores_nothing() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0);
    let long = "é".repeat(BODY_MAX_BYTES / 2 + 1);
    let bad = [
        (over(0, "t", "b"), 400),
        (over(2, "t", "b"), 400),
        (map(json!({ "title": "t", "body": "b" })), 400),
        (map(json!({ "base": "1", "title": "t", "body": "b" })), 400),
        (map(json!({ "base": 1, "body": "b" })), 400),
        (map(json!({ "base": 1, "title": "t" })), 400),
        (over(1, " \n ", "b"), 400),
        (over(1, &"t".repeat(TITLE_MAX_CHARS + 1), "b"), 400),
        (over(1, "t", &long), 413),
    ];
    for (body, status) in bad {
        let error = block_on(ann.save(&w.idea, &body)).expect_err("bad save");
        assert_eq!(error.status, status, "{error}");
    }
    assert_eq!(w.versions().len(), 1);
    let most = "é".repeat(BODY_MAX_BYTES / 2);
    kept(w.save(&w.ann, T0, over(1, &"é".repeat(TITLE_MAX_CHARS), &most)));
}

#[test]
fn the_lists_go_on_past_one_answer() {
    let w = World::new();
    let ann = writer(&w.db, &w.ann, T0);
    for base in 1..=PAGE as i64 {
        assert!(block_on(ann.add(&w.idea, base, "t", "b")).expect("add"));
    }
    let first = block_on(versions(&w.db, &w.ann, &w.idea, None)).expect("versions");
    assert_eq!(first["versions"].as_array().map(Vec::len), Some(PAGE));
    let rest = block_on(versions(&w.db, &w.ann, &w.idea, first["next"].as_i64())).expect("rest");
    assert_eq!(rest["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(rest["versions"][0]["number"], 1);
    assert_eq!(rest["next"], Value::Null);

    // Ideas come newest change first, each once, without their pages.
    block_on(ann.create(Some("idk_2"), &page_of("Second", "s"))).expect("create");
    let newest = PAGE as i64 + 1;
    kept(w.save(&w.ben, T0 + 9, over(newest, "First again", "f")));
    let all = block_on(list(&w.db, &w.ann, None)).expect("list");
    let titles: Vec<_> = all["ideas"]
        .as_array()
        .expect("ideas")
        .iter()
        .map(|idea| (idea["title"].as_str(), idea.get("body")))
        .collect();
    assert_eq!(
        titles,
        [(Some("First again"), None), (Some("Second"), None)]
    );
}

#[test]
fn every_write_is_audited_without_the_words() {
    let w = World::new();
    kept(w.save(&w.ann, T0 + 1, over(1, "A factory", "Ann's words.")));
    refused(w.save(&w.ben, T0 + 2, over(1, "A factory", "Ben's words.")));
    let rows = w.db.rows(
        "SELECT action, actor_user_id, target_id, detail_json FROM audit_log \
         WHERE target_kind = 'idea' ORDER BY seq",
    );
    let seen: Vec<_> = rows
        .iter()
        .map(|row| (row["action"].as_str(), row["actor_user_id"].as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("idea.create"), Some("usr_ann")),
            (Some("idea.save"), Some("usr_ann")),
            (Some("idea.save_refused"), Some("usr_ben")),
        ]
    );
    for row in &rows {
        assert_eq!(row["target_id"], w.idea.as_str());
        let detail = row["detail_json"].as_str().expect("detail");
        assert!(!detail.contains("words"), "{detail}");
    }
}
