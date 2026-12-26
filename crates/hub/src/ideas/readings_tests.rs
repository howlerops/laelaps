use std::cell::RefCell;
use std::collections::VecDeque;

use serde_json::{Value, json};

use super::files::{self, Links, Upload};
use super::readings::{Desk, Outgoing, Post, recording, report, send_due};
use super::tests::{World, writer};
use super::*;
use crate::attachments::store::MemoryBlobs;
use crate::auth::test_db::{T0, block_on};

const MINUTE: i64 = 60 * 1000;
const KEY: &str = "an example key, 32 bytes or more";

fn desk() -> Desk {
    let some = |text: &str| Some(text.to_owned());
    Desk::new(
        some("https://reader.test/"),
        some(KEY),
        some("https://hub.test"),
    )
    .expect("a desk")
}

/// Stands in for the reader: gives the answers it was told to, then takes every job.
#[derive(Default)]
struct Reader {
    answers: RefCell<VecDeque<Result<(u16, String), String>>>,
    jobs: RefCell<Vec<Outgoing>>,
}

impl Reader {
    fn answers(&self, answer: Result<(u16, &str), &str>) {
        let answer = answer
            .map(|(status, body)| (status, body.to_owned()))
            .map_err(str::to_owned);
        self.answers.borrow_mut().push_back(answer);
    }

    fn asked(&self) -> usize {
        self.jobs.borrow().len()
    }

    fn last(&self) -> Value {
        serde_json::from_str(&self.jobs.borrow().last().expect("a job").body).expect("json")
    }
}

impl Post for Reader {
    async fn post(&self, job: Outgoing) -> Result<(u16, String), String> {
        self.jobs.borrow_mut().push(job);
        let taken = Ok((202, r#"{"state":"waiting"}"#.to_owned()));
        self.answers.borrow_mut().pop_front().unwrap_or(taken)
    }
}

/// An idea with one recording on it.
struct Talk {
    w: World,
    blobs: MemoryBlobs,
    reader: Reader,
    file: String,
}

fn links() -> Links {
    let key = files::link_key(b"an attachment key of 32 bytes or more");
    Links::new(&key, "https://hub.test".to_owned(), T0).expect("links")
}

impl Talk {
    fn new() -> Self {
        let (w, blobs) = (World::new(), MemoryBlobs::new());
        let memo = Upload {
            name: "Walk home.m4a",
            mime_type: "audio/mp4",
            bytes: b"0123456789".to_vec(),
        };
        let made = writer(&w.db, &w.ann, T0);
        let made = block_on(made.add_file(&blobs, &links(), &w.idea, Some("k1"), memo));
        let made = made.expect("add");
        assert_eq!(made["reading"], Value::Null);
        let file = made["id"].as_str().expect("id").to_owned();
        let reader = Reader::default();
        Self {
            w,
            blobs,
            reader,
            file,
        }
    }

    /// One whose reading has begun.
    fn begun() -> Self {
        let talk = Self::new();
        talk.ask(T0).expect("read");
        talk
    }

    fn ask(&self, now_ms: i64) -> Result<Value, ApiError> {
        let writer = writer(&self.w.db, &self.w.ben, now_ms);
        let at = (self.w.idea.as_str(), self.file.as_str());
        block_on(writer.read_file(Some(&desk()), &self.reader, &links(), at))
    }

    fn clock(&self, now_ms: i64) -> usize {
        block_on(send_due(&self.w.db, &desk(), &self.reader, now_ms)).expect("the clock")
    }

    fn reading(&self) -> Value {
        let w = &self.w;
        let file = block_on(files::file(&w.db, &w.ann, &links(), &w.idea, &self.file));
        file.expect("file")["reading"].clone()
    }

    /// Sends a report about the last job; answers the status the reader gets.
    fn says(&self, now_ms: i64, mut words: Value) -> u16 {
        let job = self.reader.last();
        if words.get("job").is_none() {
            words["job"] = job["id"].clone();
        }
        let to = job["report_to"].as_str().expect("an address");
        let id = to
            .strip_prefix("https://hub.test/v1/ideas/readings/")
            .and_then(|rest| rest.strip_suffix("/report"))
            .expect("on the hub");
        let words = words.to_string();
        let said = report(&self.w.db, id, words.as_bytes(), "req_1", now_ms);
        block_on(said).map_or_else(|error| error.status, |_| 200)
    }

    fn part(&self, now_ms: i64, from: i64, to: i64, words: &[(i64, i64, &str)]) -> u16 {
        let segments: Vec<Value> = words
            .iter()
            .map(|(start, end, text)| json!({ "start_ms": start, "end_ms": end, "text": text }))
            .collect();
        self.says(
            now_ms,
            json!({ "kind": "part", "total_ms": 40 * MINUTE, "start_ms": from, "end_ms": to,
                    "segments": segments }),
        )
    }

    fn done(&self, now_ms: i64, end_ms: i64) -> u16 {
        self.says(
            now_ms,
            json!({ "kind": "done", "end_ms": end_ms, "total_ms": null }),
        )
    }

    fn talks(&self) -> Vec<Value> {
        let all = block_on(talks::list(&self.w.db, &self.w.ann, &self.w.idea)).expect("talks");
        all["talks"].as_array().expect("talks").clone()
    }

    fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT COUNT(*) AS n FROM {table}");
        int(
            &block_on(self.w.db.query(&sql, &[])).expect("query")[0],
            "n",
        )
        .expect("n")
    }
}

#[test]
fn a_recording_becomes_a_talk_in_the_words_it_was_said_in() {
    let t = Talk::begun();
    let job = t.reader.last();
    assert_eq!(job["from_ms"], 0);
    assert_eq!(t.reader.jobs.borrow()[0].url, "https://reader.test/v1/jobs");
    assert_eq!(
        t.reading(),
        json!({ "state": "reading", "done_ms": 0, "total_ms": null, "why": null, "talk_id": null })
    );
    let first = [(0, 2000, " So here's the "), (2100, 4000, "thing.")];
    assert_eq!(t.part(T0 + 1, 0, 2 * MINUTE, &first), 200);
    let now = t.reading();
    assert_eq!(
        (&now["done_ms"], &now["total_ms"]),
        (&json!(2 * MINUTE), &json!(40 * MINUTE))
    );
    assert!(t.talks().is_empty(), "not before all of it is there");
    // A part without a word, and one after a long pause.
    assert_eq!(t.part(T0 + 2, 2 * MINUTE, 4 * MINUTE, &[]), 200);
    let last = [(4 * MINUTE + 10, 4 * MINUTE + 900, "It's an app.")];
    assert_eq!(t.part(T0 + 3, 4 * MINUTE, 5 * MINUTE, &last), 200);
    assert_eq!(t.done(T0 + 4, 5 * MINUTE), 200);

    let all = t.talks();
    assert_eq!((all.len(), &all[0]["title"]), (1, &json!("Walk home")));
    // By the person who asked for it.
    assert_eq!(all[0]["by"]["id"], "usr_ben");
    let id = all[0]["id"].as_str().expect("id");
    let whole = block_on(talks::talk(&t.w.db, &t.w.ann, &t.w.idea, id)).expect("talk");
    assert_eq!(whole["body"], "So here's the thing.\n\nIt's an app.");
    let now = t.reading();
    assert_eq!(
        (&now["state"], &now["talk_id"]),
        (&json!("done"), &json!(id))
    );
    // When each sentence was said, over the pause between two parts too.
    let whole = block_on(moments::talk(&t.w.db, &t.w.ann, &t.w.idea, id)).expect("talk");
    assert_eq!(
        whole["sentences"],
        json!([[0, 20, 0, 4000], [22, 34, 240_010, 240_900]])
    );
    assert_eq!(
        t.count("idea_reading_parts"),
        0,
        "no second copy of the words"
    );
    // Nothing more is asked of the reader, and a late report changes nothing.
    assert_eq!(t.clock(T0 + 60 * MINUTE), 0);
    assert_eq!(t.done(T0 + 5, 5 * MINUTE), 410);
    t.ask(T0 + 6).expect("again");
    assert_eq!((t.reader.asked(), t.talks().len()), (1, 1));
}

#[test]
fn after_a_stop_it_goes_on_from_the_last_part_that_was_kept() {
    let t = Talk::begun();
    assert_eq!(t.part(T0, 0, 2 * MINUTE, &[(0, 900, "One.")]), 200);
    assert_eq!(
        t.part(
            T0,
            2 * MINUTE,
            4 * MINUTE,
            &[(2 * MINUTE, 2 * MINUTE + 900, "Two.")]
        ),
        200
    );
    // The reader is gone without a word.
    assert_eq!(t.clock(T0 + 4 * MINUTE), 0, "not yet");
    assert_eq!(t.clock(T0 + 5 * MINUTE), 1);
    let job = t.reader.last();
    assert_eq!(job["from_ms"], 4 * MINUTE);
    assert_eq!(t.clock(T0 + 5 * MINUTE), 0, "asked once");
    // The hub's answer to the second part was lost: it comes twice, and counts once.
    assert_eq!(
        t.part(
            T0,
            2 * MINUTE,
            4 * MINUTE,
            &[(2 * MINUTE, 2 * MINUTE + 9, "Two, twice.")]
        ),
        200
    );
    // A part that would leave a hole is not taken, nor is an end that is not here.
    assert_eq!(
        t.part(
            T0,
            6 * MINUTE,
            8 * MINUTE,
            &[(6 * MINUTE, 6 * MINUTE + 9, "Four.")]
        ),
        409
    );
    assert_eq!(t.done(T0, 8 * MINUTE), 409);
    assert_eq!(
        t.part(
            T0,
            4 * MINUTE,
            6 * MINUTE,
            &[(4 * MINUTE, 4 * MINUTE + 9, "Three.")]
        ),
        200
    );
    assert_eq!(t.done(T0, 6 * MINUTE), 200);
    let id = t.talks()[0]["id"].as_str().expect("id").to_owned();
    let whole = block_on(talks::talk(&t.w.db, &t.w.ann, &t.w.idea, &id)).expect("talk");
    assert_eq!(whole["body"], "One.\n\nTwo.\n\nThree.");
}

#[test]
fn a_reader_that_does_not_answer_is_asked_again_and_then_it_says_so() {
    let t = Talk::new();
    t.reader.answers(Err("no route"));
    t.ask(T0).expect("read");
    let mut now = T0;
    for wait in [1, 2, 4, 8] {
        assert_eq!(t.clock(now + wait * MINUTE - 1), 0);
        now += wait * MINUTE;
        t.reader.answers(Ok((503, "")));
        assert_eq!(t.clock(now), 1, "after {wait} minutes");
        assert_eq!(t.reading()["state"], "reading");
    }
    assert_eq!(t.clock(now + 60 * MINUTE), 0);
    let failed = t.reading();
    assert_eq!(
        (&failed["state"], &failed["why"]),
        (&json!("failed"), &json!("no_answer"))
    );

    // A person tries again: another job, so that a word about the first one changes nothing.
    let old = t.reader.last()["id"].clone();
    t.ask(now + 61 * MINUTE).expect("again");
    assert_eq!(t.reading()["state"], "reading");
    assert_ne!(t.reader.last()["id"], old);
    let late = json!({ "kind": "failed", "job": old, "why": "unreadable", "again": false });
    assert_eq!(t.says(now, late), 410);
    assert_eq!(t.reading()["state"], "reading");
}

#[test]
fn a_reader_with_a_queue_is_left_to_it() {
    let t = Talk::begun();
    for n in 1..20 {
        t.reader.answers(Ok((200, r#"{"state":"waiting"}"#)));
        assert_eq!(t.clock(T0 + n * 5 * MINUTE), 1);
        assert_eq!(t.reading()["state"], "reading");
    }
}

#[test]
fn a_failure_says_why_and_the_parts_stay_for_another_try() {
    let t = Talk::begun();
    assert_eq!(t.part(T0, 0, 2 * MINUTE, &[(0, 900, "One.")]), 200);
    let bad = json!({ "kind": "failed", "why": "unreadable", "again": false });
    assert_eq!(t.says(T0, bad), 200);
    let failed = t.reading();
    assert_eq!(
        (&failed["state"], &failed["why"]),
        (&json!("failed"), &json!("unreadable"))
    );
    assert_eq!(t.clock(T0 + 60 * MINUTE), 0, "nobody asks but a person");
    t.ask(T0 + 1).expect("again");
    assert_eq!(t.reader.last()["from_ms"], 2 * MINUTE);

    // One that could work the next time is the clock's to try, a few times.
    for n in 1..=5 {
        let stopped = json!({ "kind": "failed", "why": "stopped", "again": true });
        assert_eq!(t.says(T0 + n * 60 * MINUTE, stopped), 200);
        assert_eq!(
            t.reading()["state"],
            if n < 5 { "reading" } else { "failed" }
        );
        t.clock(T0 + (n * 60 + 20) * MINUTE);
    }
    assert_eq!(t.reading()["why"], "reader", "not a word it made up");
}

#[test]
fn a_recording_without_words_makes_no_empty_talk() {
    let t = Talk::begun();
    assert_eq!(t.part(T0, 0, MINUTE, &[(0, 9, "  ")]), 200);
    assert_eq!(t.done(T0, MINUTE), 200);
    assert_eq!(t.reading()["why"], "no_words");
    assert!(t.talks().is_empty());
}

#[test]
fn a_reader_with_another_key_is_not_asked_over_and_over() {
    let t = Talk::new();
    t.reader.answers(Ok((401, "")));
    t.ask(T0).expect("read");
    assert_eq!(t.reading()["why"], "refused");
    assert_eq!(t.clock(T0 + 60 * MINUTE), 0);
}

#[test]
fn a_reader_that_thinks_it_is_done_is_given_another_job() {
    let t = Talk::begun();
    let first = t.reader.last()["id"].clone();
    t.reader.answers(Ok((200, r#"{"state":"done"}"#)));
    assert_eq!(t.clock(T0 + 5 * MINUTE), 1);
    assert_eq!(t.clock(T0 + 10 * MINUTE), 1);
    assert_ne!(t.reader.last()["id"], first);
}

#[test]
fn nobody_hears_a_deleted_recording_and_one_that_is_back_goes_on() {
    let t = Talk::begun();
    let link = t.reader.last()["recording"]
        .as_str()
        .expect("link")
        .to_owned();
    let (at, query) = link.split_once('?').expect("a query");
    let id = at.split('/').rev().nth(1).expect("id");
    let open = |id: &str, query: &str, now_ms: i64| {
        block_on(recording(&t.w.db, &desk(), id, query, now_ms)).map_err(|error| error.status)
    };
    assert_eq!(open(id, query, T0), Ok((t.w.idea.clone(), t.file.clone())));
    assert_eq!(open(id, query, T0 + 60 * MINUTE), Err(403), "an hour later");
    assert_eq!(open("idr_other", query, T0), Err(403));
    assert_eq!(open(id, "exp=9999999999999&sig=00", T0), Err(403));
    // The link the app uses has another key.
    let bytes = files::bytes(&t.w.db, &t.blobs, (&t.w.idea, &t.file), None, None);
    assert_eq!(block_on(bytes).expect("bytes").bytes, b"0123456789");

    let ann = writer(&t.w.db, &t.w.ann, T0);
    block_on(ann.delete_file(&t.w.idea, &t.file)).expect("delete");
    assert_eq!(open(id, query, T0), Err(410));
    assert_eq!(t.part(T0, 0, 2 * MINUTE, &[(0, 900, "One.")]), 410);
    assert_eq!(t.clock(T0 + 60 * MINUTE), 0);
    block_on(ann.restore_file(&links(), &t.w.idea, &t.file)).expect("restore");
    assert_eq!(t.clock(T0 + 60 * MINUTE), 1);

    // With the file gone for good, so are the words that were heard.
    assert_eq!(t.part(T0, 0, 2 * MINUTE, &[(0, 900, "One.")]), 200);
    block_on(ann.delete_file(&t.w.idea, &t.file)).expect("delete");
    block_on(ann.delete_file_for_good(&t.blobs, &t.w.idea, &t.file)).expect("for good");
    assert_eq!(
        (t.count("idea_readings"), t.count("idea_reading_parts")),
        (0, 0)
    );
}

#[test]
fn an_idea_that_is_gone_for_good_takes_what_was_heard_along() {
    let t = Talk::begun();
    assert_eq!(t.part(T0, 0, 2 * MINUTE, &[(0, 900, "One.")]), 200);
    let ann = writer(&t.w.db, &t.w.ann, T0);
    block_on(ann.delete(&t.w.idea)).expect("delete");
    assert_eq!(t.done(T0, 2 * MINUTE), 410);
    block_on(ann.delete_for_good(&t.w.idea)).expect("for good");
    assert_eq!(
        (t.count("idea_readings"), t.count("idea_reading_parts")),
        (0, 0)
    );
}

#[test]
fn a_talk_that_was_deleted_can_be_read_from_its_recording_again() {
    let t = Talk::begun();
    assert_eq!(t.part(T0, 0, MINUTE, &[(0, 900, "One.")]), 200);
    assert_eq!(t.done(T0, MINUTE), 200);
    let first = t.talks()[0]["id"].as_str().expect("id").to_owned();
    let ann = writer(&t.w.db, &t.w.ann, T0);
    block_on(ann.delete_talk(&t.w.idea, &first)).expect("delete");
    assert_eq!(t.reading(), Value::Null);
    t.ask(T0 + 1).expect("again");
    assert_eq!(t.reader.last()["from_ms"], 0);
    assert_eq!(t.part(T0, 0, MINUTE, &[(0, 900, "One.")]), 200);
    assert_eq!(t.done(T0, MINUTE), 200);
    assert_ne!(t.talks()[0]["id"], json!(first));
}

#[test]
fn only_a_recording_is_read_and_only_where_there_is_a_reader() {
    let t = Talk::new();
    let ben = writer(&t.w.db, &t.w.ben, T0);
    let at = (t.w.idea.as_str(), t.file.as_str());
    let off = block_on(ben.read_file(None, &t.reader, &links(), at)).expect_err("off");
    assert_eq!((off.status, off.code), (409, "no_reader"));
    let note = Upload {
        name: "notes.pdf",
        mime_type: "application/pdf",
        bytes: b"%PDF".to_vec(),
    };
    let note = block_on(ben.add_file(&t.blobs, &links(), &t.w.idea, Some("k2"), note));
    let note = note.expect("add")["id"].as_str().expect("id").to_owned();
    let at = (t.w.idea.as_str(), note.as_str());
    let no = block_on(ben.read_file(Some(&desk()), &t.reader, &links(), at)).expect_err("a pdf");
    assert_eq!(no.status, 400);
    assert_eq!(t.reader.asked(), 0);

    let some = |text: &str| Some(text.to_owned());
    for (reader, key, hub) in [
        (None, some(KEY), some("https://hub.test")),
        (some(" "), some(KEY), some("https://hub.test")),
        (
            some("https://reader.test"),
            some("short"),
            some("https://hub.test"),
        ),
        (some("https://reader.test"), None, some("https://hub.test")),
        (some("https://reader.test"), some(KEY), None),
    ] {
        assert!(Desk::new(reader, key, hub).is_none());
    }
}

#[test]
fn both_sides_sign_the_same_way() {
    let t = Talk::begun();
    let job = t.reader.jobs.borrow()[0].clone();
    assert_eq!(job.time, (T0 / 1000).to_string());
    // The example of services/talks/README.md, made by the reader's code.
    assert_eq!(
        desk().sign("talks-job-v1", 1_798_000_000, br#"{"id":"t1"}"#),
        "9b170f8c8a9b1044b85f5555d26047b00d25dfb341b53a53d68b393b0b0d132c"
    );
    let now_ms = 1_798_000_000_000;
    let signature = desk().sign("talks-report-v1", 1_798_000_000, b"{}");
    let check = |time: &str, signature: &str, body: &[u8], now_ms: i64| {
        desk().check(time, signature, body, now_ms).is_ok()
    };
    assert!(check("1798000000", &signature, b"{}", now_ms + 300_000));
    assert!(
        !check("1798000000", &signature, b"{}", now_ms + 301_000),
        "old"
    );
    assert!(
        !check("1798000000", &signature, b"{ }", now_ms),
        "other words"
    );
    assert!(
        !check("1798000001", &signature, b"{}", now_ms),
        "another time"
    );
    let as_job = desk().sign("talks-job-v1", 1_798_000_000, b"{}");
    assert!(
        !check("1798000000", &as_job, b"{}", now_ms),
        "a job is no report"
    );
    assert!(!check("", "", b"{}", now_ms));
}
