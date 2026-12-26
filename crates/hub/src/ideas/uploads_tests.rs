use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::files::{self, FILE_MAX_BYTES, Links, Wanted};
use super::tests::{World, writer};
use super::uploads::{PART_BYTES, arriving, tend};
use super::*;
use crate::attachments::store::{BlobError, Blobs, MemoryBlobs, Stored};
use crate::auth::test_db::{T0, block_on, seed_org};

const HOUR: i64 = 60 * 60 * 1000;
const PART: usize = PART_BYTES as usize;

fn links() -> Links {
    let key = files::link_key(b"an attachment key of 32 bytes or more");
    Links::new(&key, "https://hub.test".to_owned(), T0).expect("links")
}

fn film(size: Option<i64>) -> Map<String, Value> {
    let body = json!({ "name": "Walk.mov", "mime_type": "video/quicktime", "size": size });
    body.as_object().expect("object").clone()
}

fn start(w: &World, key: &str, size: Option<i64>, now_ms: i64) -> Result<Value, ApiError> {
    let ann = writer(&w.db, &w.ann, now_ms);
    block_on(ann.start_upload(&links(), &w.idea, Some(key), &film(size)))
}

fn put(w: &World, blobs: &impl Blobs, id: &str, at: i64, bytes: &[u8], now_ms: i64) -> Value {
    let ann = writer(&w.db, &w.ann, now_ms);
    block_on(ann.add_bytes(blobs, &w.idea, id, at, bytes.to_vec())).expect("bytes")
}

fn finish(w: &World, blobs: &impl Blobs, id: &str) -> Result<Value, ApiError> {
    finish_with(w, blobs, id, json!({}))
}

fn finish_with(w: &World, blobs: &impl Blobs, id: &str, last: Value) -> Result<Value, ApiError> {
    let ann = writer(&w.db, &w.ann, T0 + 9);
    let last = last.as_object().expect("an object");
    block_on(ann.finish_upload(blobs, &links(), &w.idea, id, last))
}

fn id_of(made: &Value) -> String {
    made["id"].as_str().expect("id").to_owned()
}

/// Bytes that differ from place to place, so that a part in the wrong one shows.
fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 31 / 7 + i / 251) as u8).collect()
}

/// What a browser gets, a stretch at a time.
fn read(w: &World, blobs: &impl Blobs, file_id: &str, range: Option<&str>) -> (Wanted, Vec<u8>) {
    let at = (w.idea.as_str(), file_id);
    let found = block_on(files::bytes(&w.db, blobs, at, range, None)).expect("read");
    let mut all = found.bytes;
    for read in found.rest {
        assert!(read.length <= PART_BYTES as u64);
        all.extend(block_on(read.bytes(blobs)).expect("a stretch"));
    }
    (found.wanted, all)
}

fn count(w: &World, sql: &str) -> i64 {
    let rows = block_on(w.db.query(sql, &[])).expect("query");
    int(&rows[0], "n").expect("n")
}

const UPLOADS: &str = "SELECT COUNT(*) AS n FROM idea_uploads";
const FILES: &str = "SELECT COUNT(*) AS n FROM idea_files WHERE uploaded_at_ms IS NOT NULL";

#[test]
fn a_large_file_goes_on_where_it_stopped_and_reads_back_as_it_was() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let all = bytes(2 * PART + 1000);
    let size = all.len() as i64;
    let made = start(&w, "k1", Some(size), T0).expect("start");
    assert_eq!(
        (&made["at"], &made["part_size"]),
        (&json!(0), &json!(PART_BYTES))
    );
    assert_eq!(made["file"], Value::Null);
    let id = id_of(&made);
    assert_eq!(
        put(&w, &blobs, &id, 0, &all[..PART], T0)["at"],
        json!(PART_BYTES)
    );
    assert_eq!(finish(&w, &blobs, &id).expect_err("not all").status, 409);

    // The page was closed. The same file again, the next day, goes on from there.
    let again = start(&w, "k1", Some(size), T0 + 20 * HOUR).expect("again");
    assert_eq!((&again["id"], &again["at"]), (&json!(id), &json!(PART)));
    // Bytes that came already change nothing, and the answer says what comes next.
    assert_eq!(
        put(&w, &blobs, &id, 0, &all[..PART], T0)["at"],
        json!(PART_BYTES)
    );
    put(&w, &blobs, &id, PART_BYTES, &all[PART..2 * PART], T0);
    let end = put(&w, &blobs, &id, 2 * PART_BYTES, &all[2 * PART..], T0);
    assert_eq!(end["at"], json!(size));

    let here = |who| block_on(arriving(&w.db, who, &w.idea)).expect("arriving");
    assert_eq!(
        (&here(&w.ann)[0]["at"], &here(&w.ann)[0]["name"]),
        (&json!(size), &json!("Walk.mov"))
    );
    assert_eq!(here(&w.ben), json!([]), "his own only");
    let list = || block_on(files::list(&w.db, &w.ben, &links(), &w.idea)).expect("list");
    assert_eq!(list()["files"], json!([]), "not before it is all there");
    let file = finish(&w, &blobs, &id).expect("finish");
    assert_eq!((&file["id"], &file["size"]), (&json!(id), &json!(size)));
    assert_eq!(finish(&w, &blobs, &id).expect("a retry"), file);
    assert_eq!(list()["files"], json!([file]));
    let done = start(&w, "k1", Some(size), T0).expect("done");
    assert_eq!((&done["at"], &done["file"]), (&json!(size), &file));
    assert_eq!(count(&w, UPLOADS), 0);
    assert_eq!(here(&w.ann), json!([]));
    let audited = "SELECT COUNT(*) AS n FROM audit_log WHERE action = 'idea.file_add'";
    assert_eq!(count(&w, audited), 1);

    let (wanted, whole) = read(&w, &blobs, &id, None);
    assert_eq!(wanted, Wanted::Whole);
    assert!(whole == all, "the same bytes");
    // Across the seam of two parts, and from the last one.
    let seam = format!("bytes={}-{}", PART - 3, PART + 4);
    assert!(read(&w, &blobs, &id, Some(&seam)).1 == all[PART - 3..PART + 5]);
    let tail = read(&w, &blobs, &id, Some("bytes=-10"));
    assert_eq!(tail.0, Wanted::Part(size as u64 - 10, 10));
    assert!(tail.1 == all[all.len() - 10..]);
    let most = read(&w, &blobs, &id, Some("bytes=1-")).1;
    assert!(most == all[1..]);

    // For good, every part of it.
    let ann = writer(&w.db, &w.ann, T0);
    block_on(ann.delete_file(&w.idea, &id)).expect("delete");
    let late = start(&w, "k1", Some(size), T0).expect_err("deleted");
    assert_eq!((late.status, late.code), (409, "file_not_added"));
    block_on(ann.delete_file_for_good(&blobs, &w.idea, &id)).expect("for good");
    assert!(blobs.keys().is_empty());
}

#[test]
fn a_recording_comes_in_small_pieces_of_any_length() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let all = bytes(PART + PART / 2);
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    let (mut at, mut n) = (0, 0);
    while at < all.len() {
        let next = (at + 300_000 + n * 7_001).min(all.len());
        let said = put(&w, &blobs, &id, at as i64, &all[at..next], T0 + n as i64);
        assert_eq!(said["at"], json!(next));
        (at, n) = (next, n + 1);
    }
    assert_eq!(blobs.keys().len(), 2, "earlier states went");
    let file = finish(&w, &blobs, &id).expect("finish");
    assert_eq!(file["size"], json!(all.len()));
    assert!(read(&w, &blobs, &id, None).1 == all);
}

/// Storage that keeps what it is told to delete one by one, as if each delete failed.
struct Keeps(MemoryBlobs);

impl Blobs for Keeps {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime: &str) -> Result<(), BlobError> {
        self.0.put(key, bytes, mime).await
    }
    async fn get(&self, key: &str) -> Result<Option<Stored>, BlobError> {
        self.0.get(key).await
    }
    async fn get_part(&self, key: &str, at: u64, n: u64) -> Result<Option<Stored>, BlobError> {
        self.0.get_part(key, at, n).await
    }
    async fn delete(&self, _key: &str) -> Result<(), BlobError> {
        Err(BlobError("down".to_owned()))
    }
    async fn keys_under(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        self.0.keys_under(prefix).await
    }
    async fn delete_all(&self, keys: Vec<String>) -> Result<(), BlobError> {
        self.0.delete_all(keys).await
    }
}

#[test]
fn a_recording_gets_its_front_when_it_ends() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    let all = bytes(PART + 1000);
    put(&w, &blobs, &id, 0, &all[..PART], T0);
    put(&w, &blobs, &id, PART as i64, &all[PART..], T0);
    let head = |bytes: &[u8]| json!({ "head": STANDARD.encode(bytes) });
    for wrong in [json!({ "head": "no!" }), head(&[7; 4097])] {
        let error = finish_with(&w, &blobs, &id, wrong).expect_err("no");
        assert_eq!((error.status, error.code), (400, "invalid_request"));
    }
    let file = finish_with(&w, &blobs, &id, head(&[7; 50])).expect("finish");
    assert_eq!(file["size"], PART + 1000);
    assert_eq!(
        finish_with(&w, &blobs, &id, head(&[8; 50])).expect("late"),
        file
    );
    let whole = read(&w, &blobs, &id, None).1;
    assert!(whole[..50] == [7; 50] && whole[50..] == all[50..]);

    // Shorter than its new front, and a file that nobody recorded.
    let id = id_of(&start(&w, "k2", None, T0).expect("start"));
    put(&w, &blobs, &id, 0, b"short", T0);
    assert_eq!(
        finish_with(&w, &blobs, &id, head(&[7; 6]))
            .expect_err("no")
            .status,
        400
    );
    let id = id_of(&start(&w, "k3", Some(5), T0).expect("start"));
    put(&w, &blobs, &id, 0, b"whole", T0);
    assert_eq!(
        finish_with(&w, &blobs, &id, head(&[7; 2]))
            .expect_err("no")
            .status,
        400
    );
}

#[test]
fn nothing_of_what_was_said_stays_beside_the_file() {
    let (w, blobs) = (World::new(), Keeps(MemoryBlobs::new()));
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    put(&w, &blobs, &id, 0, b"one ", T0);
    put(&w, &blobs, &id, 4, b"two ", T0);
    put(&w, &blobs, &id, 8, b"three", T0);
    assert_eq!(blobs.0.keys().len(), 3);
    finish(&w, &blobs, &id).expect("finish");
    assert_eq!(blobs.0.keys().len(), 1);
    assert_eq!(read(&w, &blobs, &id, None).1, b"one two three");
}

/// Storage in which another request with the same first bytes is done while the first one writes.
struct Twice<'a>(MemoryBlobs, &'a World, String, std::cell::Cell<bool>);

impl Blobs for Twice<'_> {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime: &str) -> Result<(), BlobError> {
        if !self.3.replace(true) {
            let ann = writer(&self.1.db, &self.1.ann, T0);
            let sent = ann.add_bytes(&self.0, &self.1.idea, &self.2, 4, b"two three".to_vec());
            sent.await.expect("the other one");
            let sent = ann.add_bytes(&self.0, &self.1.idea, &self.2, 13, b" four".to_vec());
            sent.await.expect("and the next");
        }
        self.0.put(key, bytes, mime).await
    }
    async fn get(&self, key: &str) -> Result<Option<Stored>, BlobError> {
        self.0.get(key).await
    }
    async fn get_part(&self, key: &str, at: u64, n: u64) -> Result<Option<Stored>, BlobError> {
        self.0.get_part(key, at, n).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.0.delete(key).await
    }
    async fn keys_under(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        self.0.keys_under(prefix).await
    }
    async fn delete_all(&self, keys: Vec<String>) -> Result<(), BlobError> {
        self.0.delete_all(keys).await
    }
}

#[test]
fn a_late_request_with_the_same_bytes_spoils_nothing() {
    let (w, first) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    put(&w, &first, &id, 0, b"one ", T0);
    let blobs = Twice(first, &w, id.clone(), false.into());
    let said = put(&w, &blobs, &id, 4, b"two ", T0);
    assert_eq!(said["at"], json!(18), "it goes on from what the other sent");
    finish(&w, &blobs, &id).expect("finish");
    assert_eq!(read(&w, &blobs, &id, None).1, b"one two three four");
    assert_eq!(blobs.0.keys().len(), 1);
}

#[test]
fn the_clock_ends_what_nobody_goes_on_with() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let talk = id_of(&start(&w, "talk", None, T0).expect("start"));
    put(&w, &blobs, &talk, 0, b"what was said", T0 + HOUR);
    let empty = id_of(&start(&w, "empty", None, T0 + HOUR).expect("start"));
    let half = id_of(&start(&w, "half", Some(100), T0 + HOUR).expect("start"));
    put(&w, &blobs, &half, 0, b"half", T0 + HOUR);
    let run = |now_ms| block_on(tend(&w.db, &blobs, now_ms)).expect("tend");
    assert_eq!(run(T0 + 2 * HOUR - 1), 0);
    // The recording is the file as far as it came, and one of nothing goes.
    assert_eq!(run(T0 + 2 * HOUR), 2);
    assert_eq!(count(&w, FILES), 1);
    assert_eq!(read(&w, &blobs, &talk, None).1, b"what was said");
    let ann = writer(&w.db, &w.ann, T0);
    let more = |id: &str| block_on(ann.add_bytes(&blobs, &w.idea, id, 13, b"x".to_vec()));
    assert_eq!(more(&talk).expect_err("it ended").status, 404);
    assert_eq!(more(&empty).expect_err("it went").status, 404);

    // The rest of a picked file is waited for a day.
    assert_eq!(run(T0 + 25 * HOUR - 1), 0);
    assert_eq!(run(T0 + 25 * HOUR), 1);
    assert_eq!(count(&w, UPLOADS), 0);
    assert_eq!(blobs.keys().len(), 1);
    let anew = start(&w, "half", Some(100), T0 + 26 * HOUR).expect("anew");
    assert_eq!(anew["at"], 0);
}

#[test]
fn one_that_is_gone_on_with_at_the_last_moment_stays() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", Some(8), T0).expect("start"));
    put(&w, &blobs, &id, 0, b"half", T0);
    let late = T0 + 24 * HOUR - 1000;
    assert_eq!(start(&w, "k1", Some(8), late).expect("again")["at"], 4);
    block_on(tend(&w.db, &blobs, late + 2000)).expect("the clock");
    assert_eq!(put(&w, &blobs, &id, 4, b"more", late + 3000)["at"], 8);
    finish(&w, &blobs, &id).expect("finish");
}

#[test]
fn a_file_with_a_hole_is_no_file_and_holds_up_no_other() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let holed = id_of(&start(&w, "k1", None, T0).expect("start"));
    put(&w, &blobs, &holed, 0, b"gone", T0);
    let keys = blobs.keys();
    block_on(blobs.delete(&keys[0])).expect("lost");
    let good = id_of(&start(&w, "k2", None, T0 + 1).expect("start"));
    put(&w, &blobs, &good, 0, b"kept", T0 + 1);
    assert_eq!(
        block_on(tend(&w.db, &blobs, T0 + 2 * HOUR)).expect("the clock"),
        2
    );
    let list = block_on(files::list(&w.db, &w.ann, &links(), &w.idea)).expect("list");
    let files = list["files"].as_array().expect("files");
    assert_eq!((files.len(), &files[0]["id"]), (1, &json!(good)));
    assert_eq!(count(&w, UPLOADS), 0);
    assert_eq!(finish(&w, &blobs, &holed).expect_err("a hole").status, 404);
}

#[test]
fn a_deleted_idea_keeps_a_recording_only_while_it_can_come_back() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let one = id_of(&start(&w, "one", None, T0).expect("start"));
    put(&w, &blobs, &one, 0, b"said", T0);
    let ann = writer(&w.db, &w.ann, T0);
    block_on(ann.delete(&w.idea)).expect("delete");
    let sent = block_on(ann.add_bytes(&blobs, &w.idea, &one, 4, b"more".to_vec()));
    assert_eq!(sent.expect_err("deleted").status, 404);
    assert_eq!(block_on(tend(&w.db, &blobs, T0 + HOUR)), Ok(1));
    block_on(ann.restore(&w.idea)).expect("restore");
    assert_eq!(read(&w, &blobs, &one, None).1, b"said");

    let two = id_of(&start(&w, "two", None, T0).expect("start"));
    put(&w, &blobs, &two, 0, b"said", T0);
    block_on(ann.delete(&w.idea)).expect("delete");
    block_on(ann.delete_for_good(&w.idea)).expect("for good");
    assert_eq!(block_on(tend(&w.db, &blobs, T0 + HOUR)), Ok(1));
    block_on(files::sweep(&w.db, &blobs, T0 + HOUR)).expect("sweep");
    assert!(blobs.keys().is_empty(), "{:?}", blobs.keys());
    assert_eq!(count(&w, UPLOADS), 0);
}

#[test]
fn what_is_dropped_leaves_nothing_and_a_late_piece_neither() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", Some(2 * PART_BYTES), T0).expect("start"));
    put(&w, &blobs, &id, 0, &bytes(PART), T0);
    let ann = writer(&w.db, &w.ann, T0);
    // Somebody else's upload is not there for her.
    let ben = writer(&w.db, &w.ben, T0);
    let theirs = block_on(ben.drop_upload(&blobs, &w.idea, &id)).expect_err("not his");
    assert_eq!(theirs.status, 404);
    let theirs = block_on(ben.add_bytes(&blobs, &w.idea, &id, PART_BYTES, vec![1]));
    assert_eq!(theirs.expect_err("not his").status, 404);
    block_on(ann.drop_upload(&blobs, &w.idea, &id)).expect("drop");
    assert!(blobs.keys().is_empty());
    assert_eq!(count(&w, UPLOADS), 0);
    let late = block_on(ann.add_bytes(&blobs, &w.idea, &id, PART_BYTES, vec![1]));
    assert_eq!(late.expect_err("dropped").status, 404);
}

/// Storage in which the person drops the upload just before a piece of it lands.
struct Dropped<'a>(MemoryBlobs, &'a World, String);

impl Blobs for Dropped<'_> {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime: &str) -> Result<(), BlobError> {
        let ann = writer(&self.1.db, &self.1.ann, T0);
        let gone = ann.drop_upload(&self.0, &self.1.idea, &self.2).await;
        gone.expect("drop");
        self.0.put(key, bytes, mime).await
    }
    async fn get(&self, key: &str) -> Result<Option<Stored>, BlobError> {
        self.0.get(key).await
    }
    async fn get_part(&self, key: &str, at: u64, n: u64) -> Result<Option<Stored>, BlobError> {
        self.0.get_part(key, at, n).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.0.delete(key).await
    }
    async fn keys_under(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        self.0.keys_under(prefix).await
    }
    async fn delete_all(&self, keys: Vec<String>) -> Result<(), BlobError> {
        self.0.delete_all(keys).await
    }
}

#[test]
fn a_piece_that_lands_after_the_upload_was_dropped_goes_too() {
    let (w, first) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    let blobs = Dropped(first, &w, id.clone());
    let ann = writer(&w.db, &w.ann, T0);
    let late = block_on(ann.add_bytes(&blobs, &w.idea, &id, 0, b"private".to_vec()));
    assert_eq!(late.expect_err("dropped").status, 404);
    assert!(blobs.0.keys().is_empty(), "{:?}", blobs.0.keys());
}

#[test]
fn an_upload_has_a_size_and_room_and_pieces_that_fit() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let status = |size| start(&w, "k0", size, T0).expect_err("refused").status;
    assert_eq!(status(Some(0)), 400);
    assert_eq!(status(Some(-5)), 400);
    assert_eq!(status(Some(FILE_MAX_BYTES + 1)), 413);
    let ann = writer(&w.db, &w.ann, T0);
    let no_key = block_on(ann.start_upload(&links(), &w.idea, None, &film(Some(1))));
    assert_eq!(no_key.expect_err("no key").status, 400);

    let id = id_of(&start(&w, "k1", Some(10), T0).expect("start"));
    let other = start(&w, "k1", Some(11), T0).expect_err("another file");
    assert_eq!(other.status, 422);
    let send = |at, n: usize| block_on(ann.add_bytes(&blobs, &w.idea, &id, at, vec![1; n]));
    for n in [0, 11, PART + 1] {
        assert_eq!(send(0, n).expect_err("refused").status, 400, "{n}");
    }
    assert!(blobs.keys().is_empty());
    let nothing = finish(&w, &blobs, &id).expect_err("empty");
    assert_eq!(nothing.status, 400);

    // Ten files of 500 MB are 4.88 of the 5 GB. What is on its way counts.
    for n in 0..10 {
        start(&w, &format!("big{n}"), Some(FILE_MAX_BYTES), T0).expect("room");
    }
    let full = start(&w, "big10", Some(FILE_MAX_BYTES), T0).expect_err("full");
    assert_eq!((full.status, full.code), (409, "no_room"));
    let memo = files::Upload {
        name: "a",
        mime_type: "a/b",
        bytes: vec![1; 20],
    };
    let here = links();
    let small = ann.add_file(&blobs, &here, &w.idea, Some("s"), memo);
    block_on(small).expect("a small one fits");
}

#[test]
fn a_recording_stops_where_the_hub_is_full() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "talk", None, T0).expect("start"));
    put(&w, &blobs, &id, 0, b"said", T0);
    let fill = "INSERT INTO idea_uploads (id, idea_id, name, mime_type, size, part_size, user_id, \
         created_at_ms, heard_at_ms) \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 11)";
    w.db.exec(&format!(
        "{fill} SELECT 'u' || i, '{}', 'f', 'a/b', \
         CASE WHEN i < 11 THEN {FILE_MAX_BYTES} ELSE 5368709120 - 10 * {FILE_MAX_BYTES} - 4 END, \
         1, 'usr_ann', 1, 1 FROM n",
        w.idea
    ));
    let ann = writer(&w.db, &w.ann, T0);
    let more = block_on(ann.add_bytes(&blobs, &w.idea, &id, 4, b"more".to_vec()));
    assert_eq!(more.expect_err("full").code, "no_room");
    assert_eq!(blobs.keys().len(), 1, "what was refused is not stored");
    finish(&w, &blobs, &id).expect("what was said is kept");
    assert_eq!(read(&w, &blobs, &id, None).1, b"said");
}

#[test]
fn only_the_idea_s_own_people_add_to_it() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let id = id_of(&start(&w, "k1", None, T0).expect("start"));
    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let eve = writer(&w.db, &eve, T0);
    let begin = block_on(eve.start_upload(&links(), &w.idea, Some("k1"), &film(None)));
    assert_eq!(begin.expect_err("not hers").status, 404);
    let sent = block_on(eve.add_bytes(&blobs, &w.idea, &id, 0, vec![1]));
    assert_eq!(sent.expect_err("not hers").status, 404);
}
