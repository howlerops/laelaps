use serde_json::{Value, json};

use super::files::{self, Links, Upload, Wanted, disposition, shown, wanted};
use super::tests::{World, writer};
use super::*;
use crate::attachments::MAX_BYTES;
use crate::attachments::store::{BlobError, Blobs, MemoryBlobs, Stored};
use crate::auth::test_db::{T0, block_on, seed_org};

const DAY: i64 = 24 * 60 * 60 * 1000;

fn links(now_ms: i64) -> Links {
    let key = files::link_key(b"an attachment key of 32 bytes or more");
    Links::new(&key, "https://hub.test".to_owned(), now_ms).expect("links")
}

fn memo(bytes: &[u8]) -> Upload<'static> {
    Upload {
        name: "Walk  home.m4a",
        mime_type: "Audio/MP4; codecs=x",
        bytes: bytes.to_vec(),
    }
}

fn add(w: &World, blobs: &impl Blobs, key: &str, file: Upload<'_>) -> Result<Value, ApiError> {
    let writer = writer(&w.db, &w.ann, T0);
    block_on(writer.add_file(blobs, &links(T0), &w.idea, Some(key), file))
}

/// What a browser gets from a link, or the status it is refused with.
fn open(
    w: &World,
    blobs: &impl Blobs,
    url: &Value,
    now_ms: i64,
    range: Option<&str>,
) -> Result<files::Content, u16> {
    let url = url.as_str().expect("url");
    let (path, query) = url.split_once('?').expect("a query");
    let parts: Vec<&str> = path.split('/').collect();
    let at = (parts[5], parts[7]);
    block_on(files::content(
        &w.db,
        blobs,
        &links(now_ms),
        at,
        query,
        range,
        None,
    ))
    .map_err(|error| error.status)
}

fn listed(w: &World) -> Vec<Value> {
    let all = block_on(files::list(&w.db, &w.ben, &links(T0), &w.idea)).expect("list");
    all["files"].as_array().expect("files").clone()
}

fn count(w: &World, sql: &str) -> i64 {
    let rows = block_on(w.db.query(sql, &[])).expect("query");
    int(&rows[0], "n").expect("n")
}

#[test]
fn a_file_is_kept_under_its_idea_and_opens_by_a_link() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"0123456789")).expect("add");
    assert_eq!(made["name"], "Walk home.m4a");
    assert_eq!(made["mime_type"], "audio/mp4");
    assert_eq!(made["size"], 10);
    assert_eq!(made["by"]["id"], "usr_ann");
    // Another person of the org sees it, and the page is no other version for it.
    assert_eq!(listed(&w), std::slice::from_ref(&made));
    assert_eq!(w.now()["version"], 1);

    let key = &blobs.keys()[0];
    assert!(
        key.starts_with(&format!("orgs/org_1/ideas/{}/idf_", w.idea)),
        "{key}"
    );
    let whole = open(&w, &blobs, &made["url"], T0, None).expect("whole");
    assert_eq!((whole.size, whole.wanted), (10, Wanted::Whole));
    assert_eq!(whole.bytes, b"0123456789");
    let middle = open(&w, &blobs, &made["url"], T0, Some("bytes=4-6")).expect("part");
    assert_eq!(middle.wanted, Wanted::Part(4, 3));
    assert_eq!(middle.bytes, b"456");
    let past = open(&w, &blobs, &made["url"], T0, Some("bytes=10-")).expect("416");
    assert_eq!((past.wanted, past.bytes.len()), (Wanted::Nothing, 0));
}

#[test]
fn deleting_a_task_leaves_the_idea_its_files() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id").to_owned();
    // Even a task that names the file's own id.
    let ids = [id];
    let gone = crate::attachments::service::delete_for_thread(&w.db, &blobs, "org_1", &ids);
    assert_eq!(block_on(gone).expect("delete"), 0);
    assert_eq!(
        open(&w, &blobs, &made["url"], T0, None)
            .expect("open")
            .bytes,
        b"words"
    );
}

#[test]
fn a_link_lasts_and_is_the_same_one_meanwhile() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let half = i64::try_from(files::LINK_MS).expect("ms");
    let start = T0 / half * half;
    let id = made["id"].as_str().expect("id");
    let url = |now_ms: i64| {
        block_on(files::file(&w.db, &w.ann, &links(now_ms), &w.idea, id)).expect("file")["url"]
            .clone()
    };
    assert_eq!(url(start), url(start + half - 1));
    let late = url(start + half - 1);
    assert!(open(&w, &blobs, &late, start + 2 * half - 1, None).is_ok());
    assert_eq!(open(&w, &blobs, &late, start + 2 * half, None), Err(403));
    assert_ne!(url(start + half), late, "a fresh one in time");
}

#[test]
fn a_link_opens_its_own_file_only() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let one = add(&w, &blobs, "k1", memo(b"one")).expect("add");
    let two = add(&w, &blobs, "k2", memo(b"two")).expect("add");
    let (one, two) = (
        one["url"].as_str().expect("url"),
        two["url"].as_str().expect("url"),
    );
    let (path, _) = one.split_once('?').expect("query");
    let (_, query) = two.split_once('?').expect("query");
    let crossed = [
        format!("{path}?{query}"),
        format!("{path}?exp=9999999999999&sig={}", "0".repeat(64)),
        format!("{path}?sig=x"),
        one.replace("exp=1", "exp=2"),
    ];
    for url in crossed {
        let got = open(&w, &blobs, &json!(url), T0, None);
        assert_eq!(got, Err(403), "{url}");
    }
    // An attachment's own key makes no link here.
    let theirs = Links::new(
        "an attachment key of 32 bytes or more",
        "https://hub.test".to_owned(),
        T0,
    );
    let theirs = block_on(files::list(&w.db, &w.ann, &theirs.expect("links"), &w.idea));
    let url = &theirs.expect("list")["files"][0]["url"];
    assert_eq!(open(&w, &blobs, url, T0, None), Err(403));
    assert!(
        Links::new("", String::new(), T0).is_err(),
        "no key, no links"
    );
}

#[test]
fn a_retry_adds_nothing_twice_and_other_bytes_are_another_file() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let again = add(&w, &blobs, "k1", memo(b"words")).expect("again");
    assert_eq!(made, again);
    assert_eq!(listed(&w).len(), 1);
    let other = add(&w, &blobs, "k1", memo(b"other words")).expect_err("other");
    assert_eq!((other.status, other.code), (422, "idempotency_mismatch"));
    let audited = "SELECT COUNT(*) AS n FROM audit_log WHERE action = 'idea.file_add'";
    assert_eq!(count(&w, audited), 1);
}

/// Storage that refuses the first `put`.
struct Flaky(MemoryBlobs, std::cell::Cell<bool>);

impl Blobs for Flaky {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime: &str) -> Result<(), BlobError> {
        if !self.1.replace(true) {
            return Err(BlobError("down".to_owned()));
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
fn a_file_whose_bytes_never_came_is_not_listed_and_a_retry_finishes_it() {
    let (w, blobs) = (World::new(), Flaky(MemoryBlobs::new(), false.into()));
    let failed = add(&w, &blobs, "k1", memo(b"words")).expect_err("storage is down");
    assert_eq!(failed.status, 500);
    assert_eq!(listed(&w).len(), 0);
    let sweep = |now_ms| block_on(files::sweep(&w.db, &blobs, now_ms)).expect("sweep");
    assert_eq!(sweep(T0 + DAY - 1), 0, "it may still come");
    add(&w, &blobs, "k1", memo(b"words")).expect("the retry");
    assert_eq!(listed(&w).len(), 1);
    assert_eq!(sweep(T0 + 9 * DAY), 0, "a finished one stays");

    let never = Flaky(MemoryBlobs::new(), false.into());
    add(&w, &never, "k2", memo(b"never")).expect_err("down");
    assert_eq!(sweep(T0 + DAY + 1), 1);
    assert_eq!(listed(&w).len(), 1);
    assert_eq!(sweep(T0 + DAY + 2), 0, "once");
    // Its retry is too late: a new file it is, or a sweep under way could take its bytes.
    let late = add(&w, &blobs, "k2", memo(b"never")).expect_err("too late");
    assert_eq!((late.status, late.code), (409, "file_not_added"));
    assert_eq!(blobs.0.keys().len(), 1);
}

#[test]
fn deleting_the_idea_stops_its_links_and_then_removes_the_bytes() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    block_on(writer(&w.db, &w.ben, T0 + 1).delete(&w.idea)).expect("delete");
    assert_eq!(open(&w, &blobs, &made["url"], T0, None), Err(404));
    // While it can be brought back, the bytes stay.
    assert_eq!(block_on(files::sweep(&w.db, &blobs, T0 + 29 * DAY)), Ok(0));
    block_on(writer(&w.db, &w.ben, T0 + 1).delete_for_good(&w.idea)).expect("for good");
    let late = add(&w, &blobs, "k2", memo(b"late")).expect_err("gone");
    assert_eq!(late.status, 404);
    assert_eq!(block_on(files::sweep(&w.db, &blobs, T0 + 2)), Ok(1));
    assert!(blobs.keys().is_empty());
    let named = "SELECT COUNT(*) AS n FROM idea_files WHERE name <> '' OR bytes_gone_at_ms IS NULL";
    assert_eq!(count(&w, named), 0);
    assert_eq!(block_on(files::sweep(&w.db, &blobs, T0 + 3)), Ok(0));
}

/// Storage in which somebody deletes the idea, and the sweep passes, just before the bytes land.
struct Late<'a>(MemoryBlobs, &'a World);

impl Blobs for Late<'_> {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime: &str) -> Result<(), BlobError> {
        let w = self.1;
        let ben = writer(&w.db, &w.ben, T0 + 1);
        ben.delete(&w.idea).await.expect("delete");
        ben.delete_for_good(&w.idea).await.expect("for good");
        files::sweep(&w.db, &self.0, T0 + 2).await.expect("sweep");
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
fn bytes_that_land_after_the_idea_went_do_not_stay() {
    let w = World::new();
    let blobs = Late(MemoryBlobs::new(), &w);
    let late = add(&w, &blobs, "k1", memo(b"late")).expect_err("gone");
    assert_eq!(late.status, 404);
    assert!(blobs.0.keys().is_empty(), "{:?}", blobs.0.keys());
}

#[test]
fn a_file_has_a_name_a_size_and_room() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let named = |name| Upload {
        name,
        mime_type: "not a type",
        bytes: vec![1],
    };
    let status = |file| add(&w, &blobs, "k0", file).expect_err("refused").status;
    assert_eq!(status(named("  ")), 400);
    assert_eq!(status(named("a\u{7}b")), 400);
    let long = "x".repeat(256);
    assert_eq!(status(named(&long)), 400);
    assert_eq!(status(memo(b"")), 400);
    assert_eq!(status(memo(&vec![0; MAX_BYTES as usize + 1])), 413);
    let kept = add(&w, &blobs, "k1", named("notes")).expect("add");
    assert_eq!(kept["mime_type"], "application/octet-stream");

    // As full as it gets: the bytes of all ideas together, a deleted one's that are still there too.
    let fill = |n: i64, prefix: &str| {
        w.db.exec(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n}) \
             INSERT INTO idea_files (id, idea_id, name, mime_type, size, user_id, created_at_ms, \
             uploaded_at_ms, deleted_by, deleted_at_ms) \
             SELECT '{prefix}' || i, '{idea}', 'f', 'a/b', {MAX_BYTES}, 'usr_ann', 1, 1, 'usr_ann', 1 \
             FROM n",
            idea = w.idea
        ));
    };
    fill(255, "a");
    add(&w, &blobs, "k2", memo(b"fits")).expect("255 of 256");
    fill(1, "b");
    let full = add(&w, &blobs, "k3", memo(b"x")).expect_err("full");
    assert_eq!((full.status, full.code), (409, "no_room"));
    assert!(full.message.contains("5 GB"), "{}", full.message);
}

#[test]
fn an_idea_holds_so_many_files_and_only_its_own_org_sees_them() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    w.db.exec(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < 200) \
         INSERT INTO idea_files (id, idea_id, name, mime_type, size, user_id, created_at_ms, \
         uploaded_at_ms) SELECT 'f' || i, '{}', 'f', 'a/b', 1, 'usr_ann', 1, 1 FROM n",
        w.idea
    ));
    let full = add(&w, &blobs, "k2", memo(b"x")).expect_err("full");
    assert!(full.message.contains("200 files"), "{}", full.message);

    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let id = made["id"].as_str().expect("id");
    let list = block_on(files::list(&w.db, &eve, &links(T0), &w.idea));
    assert_eq!(list.expect_err("not hers").status, 404);
    let one = block_on(files::file(&w.db, &eve, &links(T0), &w.idea, id));
    assert_eq!(one.expect_err("not hers").status, 404);
    let theirs = writer(&w.db, &eve, T0);
    let here = links(T0);
    let put = theirs.add_file(&blobs, &here, &w.idea, Some("k"), memo(b"x"));
    assert_eq!(block_on(put).expect_err("not hers").status, 404);
}

#[test]
fn a_range_is_read_as_players_send_it() {
    use Wanted::{Nothing, Part, Whole};
    for (range, want) in [
        ("bytes=0-1", Part(0, 2)),
        ("bytes=0-", Part(0, 100)),
        ("bytes=40-", Part(40, 60)),
        ("bytes=40-4000", Part(40, 60)),
        ("bytes=99-99", Part(99, 1)),
        ("bytes=-10", Part(90, 10)),
        ("bytes=-1000", Part(0, 100)),
        ("bytes=100-", Nothing),
        ("bytes=-0", Nothing),
        ("bytes=9-3", Whole),
        ("bytes=0-1,5-6", Whole),
        ("bytes=x-", Whole),
        ("bytes=-", Whole),
        ("items=0-1", Whole),
        ("bytes=18446744073709551615-", Nothing),
    ] {
        assert_eq!(wanted(Some(range), 100), want, "{range}");
    }
    assert_eq!(wanted(None, 100), Whole);
}

#[test]
fn what_could_run_in_the_app_is_a_download() {
    for mime in [
        "image/png",
        "audio/mp4",
        "video/quicktime",
        "application/pdf",
    ] {
        assert!(shown(mime), "{mime}");
    }
    for mime in [
        "text/html",
        "image/svg+xml",
        "application/xhtml+xml",
        "text/xml",
        "application/octet-stream",
    ] {
        assert!(!shown(mime), "{mime}");
    }
    assert_eq!(
        disposition("Zoë \"a\"\r\n;.svg", "image/svg+xml"),
        "attachment; filename*=UTF-8''Zo%C3%AB%20%22a%22%0D%0A%3B.svg"
    );
}

/// Storage that is down for the one step a test is about.
struct Stuck(MemoryBlobs);

impl Blobs for Stuck {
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
fn a_deleted_file_is_brought_back_with_its_bytes() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id");
    let ben = writer(&w.db, &w.ben, T0 + 1);
    let gone = json!({ "id": id, "deleted": true });
    assert_eq!(block_on(ben.delete_file(&w.idea, id)), Ok(gone.clone()));
    // Again, later: its time does not start over.
    let later = writer(&w.db, &w.ann, T0 + 5);
    assert_eq!(block_on(later.delete_file(&w.idea, id)), Ok(gone));

    assert_eq!(open(&w, &blobs, &made["url"], T0, None), Err(404));
    let all = block_on(files::list(&w.db, &w.ann, &links(T0), &w.idea)).expect("list");
    assert_eq!(all["files"], json!([]));
    let hidden = &all["deleted"][0];
    assert_eq!(hidden["name"], "Walk home.m4a");
    assert!(hidden.get("url").is_none(), "{hidden}");
    let by = json!({ "id": "usr_ben", "name": hidden["deleted"]["by"]["name"] });
    let until = T0 + 1 + 30 * DAY;
    assert_eq!(
        hidden["deleted"],
        json!({ "by": by, "at_ms": T0 + 1, "gone_at_ms": until })
    );

    assert_eq!(block_on(files::sweep(&w.db, &blobs, until - 1)), Ok(0));
    let back = block_on(later.restore_file(&links(T0), &w.idea, id));
    assert_eq!(back, Ok(made.clone()));
    let bytes = open(&w, &blobs, &made["url"], T0, None)
        .expect("open")
        .bytes;
    assert_eq!(bytes, b"words");
    // Restoring what is there changes nothing, and it is not swept for its past.
    assert_eq!(
        block_on(later.restore_file(&links(T0), &w.idea, id)),
        Ok(made)
    );
    assert_eq!(block_on(files::sweep(&w.db, &blobs, until + DAY)), Ok(0));
    let audited = |action: &str| {
        let sql = format!("SELECT COUNT(*) AS n FROM audit_log WHERE action = '{action}'");
        count(&w, &sql)
    };
    assert_eq!(
        (audited("idea.file_delete"), audited("idea.file_restore")),
        (1, 1)
    );
}

#[test]
fn after_its_time_a_deleted_file_is_gone_for_good() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id");
    let ann = writer(&w.db, &w.ann, T0);
    block_on(ann.delete_file(&w.idea, id)).expect("delete");
    assert_eq!(block_on(files::sweep(&w.db, &blobs, T0 + 30 * DAY)), Ok(1));
    assert!(blobs.keys().is_empty());
    let back = block_on(ann.restore_file(&links(T0), &w.idea, id)).expect_err("gone");
    assert_eq!(back.status, 404);
    let late = add(&w, &blobs, "k1", memo(b"words")).expect_err("a late retry");
    assert_eq!(late.status, 409);
    let list = block_on(files::list(&w.db, &w.ann, &links(T0), &w.idea)).expect("list");
    assert_eq!(list["deleted"], json!([]));
}

#[test]
fn a_file_deleted_for_good_is_gone_at_once_and_the_sweep_finishes_what_failed() {
    let (w, blobs) = (World::new(), Stuck(MemoryBlobs::new()));
    let ann = writer(&w.db, &w.ann, T0);
    for key in ["k1", "k2"] {
        let made = add(&w, &blobs, key, memo(b"words")).expect("add");
        let id = made["id"].as_str().expect("id");
        // Not one that is there, or was brought back meanwhile.
        let there = block_on(ann.delete_file_for_good(&blobs.0, &w.idea, id));
        let there = there.expect_err("it is there");
        assert_eq!((there.status, there.code), (409, "not_deleted"));
        assert!(open(&w, &blobs, &made["url"], T0, None).is_ok());
        block_on(ann.delete_file(&w.idea, id)).expect("delete");
        let down = block_on(ann.delete_file_for_good(&blobs, &w.idea, id)).expect_err("down");
        assert_eq!(down.status, 500);
        let back = block_on(ann.restore_file(&links(T0), &w.idea, id)).expect_err("gone");
        assert_eq!(back.status, 404);
    }
    assert_eq!(
        count(&w, "SELECT COUNT(*) AS n FROM idea_files WHERE name <> ''"),
        0
    );
    assert_eq!(blobs.0.keys().len(), 2);
    assert_eq!(block_on(files::sweep(&w.db, &blobs.0, T0 + 1)), Ok(2));
    assert!(blobs.0.keys().is_empty());

    let made = add(&w, &blobs.0, "k3", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id");
    block_on(ann.delete_file(&w.idea, id)).expect("delete");
    block_on(ann.delete_file_for_good(&blobs.0, &w.idea, id)).expect("for good");
    assert!(blobs.0.keys().is_empty());
}

#[test]
fn a_file_comes_back_only_to_its_own_org_and_where_there_is_room() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id");
    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let (them, here) = (writer(&w.db, &eve, T0), links(T0));
    let theirs = [
        block_on(them.delete_file(&w.idea, id)),
        block_on(them.delete_file_for_good(&blobs, &w.idea, id)),
        block_on(them.restore_file(&here, &w.idea, id)),
    ];
    for refused in theirs {
        assert_eq!(refused.expect_err("not hers").status, 404);
    }
    let reads = Principal {
        role: Role::Viewer,
        ..w.ann.clone()
    };
    let reads = writer(&w.db, &reads, T0);
    let refused = block_on(reads.delete_file(&w.idea, id)).expect_err("a viewer");
    assert_eq!(refused.status, 403);

    let ann = writer(&w.db, &w.ann, T0);
    block_on(ann.delete_file(&w.idea, id)).expect("delete");
    w.db.exec(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200) \
         INSERT INTO idea_files (id, idea_id, name, mime_type, size, user_id, created_at_ms, \
         uploaded_at_ms) SELECT 'f' || i, '{}', 'f', 'a/b', 1, 'usr_ann', 1, 1 FROM n",
        w.idea
    ));
    let full = block_on(ann.restore_file(&here, &w.idea, id)).expect_err("full");
    assert_eq!((full.status, full.code), (409, "no_room"));
    block_on(ann.delete_file(&w.idea, "f1")).expect("delete");
    block_on(ann.restore_file(&here, &w.idea, id)).expect("room now");
}

#[test]
fn a_browser_that_has_a_file_asks_whether_it_is_still_there() {
    let (w, blobs) = (World::new(), MemoryBlobs::new());
    let made = add(&w, &blobs, "k1", memo(b"words")).expect("add");
    let id = made["id"].as_str().expect("id");
    let (_, query) = made["url"]
        .as_str()
        .expect("url")
        .split_once('?')
        .expect("query");
    let ask = |range, known: &str| {
        let (here, at) = (links(T0), (w.idea.as_str(), id));
        block_on(files::content(
            &w.db,
            &blobs,
            &here,
            at,
            query,
            range,
            Some(known),
        ))
        .map(|found| (found.wanted, found.bytes.len()))
        .map_err(|error| error.status)
    };
    let tag = format!("\"{id}\"");
    assert_eq!(ask(None, &tag), Ok((Wanted::Known, 0)));
    assert_eq!(ask(None, "\"another\""), Ok((Wanted::Whole, 5)));
    assert_eq!(ask(Some("bytes=1-2"), &tag), Ok((Wanted::Part(1, 2), 2)));
    block_on(writer(&w.db, &w.ann, T0).delete_file(&w.idea, id)).expect("delete");
    assert_eq!(ask(None, &tag), Err(404));
}
