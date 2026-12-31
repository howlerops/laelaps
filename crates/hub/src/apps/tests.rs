//! APP-003: an app read out of a real folder by the same scripts the workspace runs, and who opens it.

use serde_json::{Value, json};

use super::folder::{self, Shell};
use super::tools::{self, Grant};
use super::views;
use crate::attachments::store::MemoryBlobs;
use crate::auth::Principal;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::db::Db;
use crate::threads::ApiError;
use crate::workspace_do::credential::sandbox_machine_id;

struct World {
    db: Fake,
    blobs: MemoryBlobs,
    ann: Principal,
    grant: Grant,
}

fn run(db: &Fake, sql: &str) {
    block_on(db.execute(sql, &[])).expect("sql");
}

impl World {
    fn new() -> Self {
        let db = Fake::new();
        let mut ann = seed_org(&db, "org_1", "usr_ann");
        run(
            &db,
            "INSERT INTO workspaces (id, org_id, name, kind, owner_user_id) \
             VALUES ('ws_1', 'org_1', 'bars', 'cloud', 'usr_ann')",
        );
        let machine = sandbox_machine_id("org_1", "ws_1");
        for (thread, on) in [("th_1", machine.as_str()), ("th_mac", "mch_laptop")] {
            run(
                &db,
                &format!(
                    "INSERT INTO thread_hosts (thread_id, org_id, machine_id) \
                     VALUES ('{thread}', 'org_1', '{on}')"
                ),
            );
        }
        run(
            &db,
            &format!(
                "INSERT INTO sessions (id, token_hash, user_id, device_id, org_id, expires_at) \
                 VALUES ('ses_1', '{}', 'usr_ann', 'dev_usr_ann', 'org_1', '2099-01-01T00:00:00Z')",
                "0".repeat(64)
            ),
        );
        ann.session_id = Some("ses_1".to_owned());
        let grant = block_on(tools::grant(&db, "org_1", "th_1")).expect("grant");
        Self {
            db,
            blobs: MemoryBlobs::new(),
            ann,
            grant,
        }
    }

    fn app(&self, page: &str) -> folder::App {
        let file = |path: &str, text: &str| folder::File {
            path: path.to_owned(),
            bytes: text.as_bytes().to_vec(),
        };
        folder::App {
            place: "bars/dist".to_owned(),
            files: vec![
                file("index.html", page),
                file("app.js", "go()"),
                file("help/index.html", "help"),
            ],
            commit: Some("c0ffee".to_owned()),
            changed: false,
            server: Vec::new(),
        }
    }

    fn show(&self, page: &str) -> i64 {
        self.keep(self.app(page))
    }

    fn keep(&self, app: folder::App) -> i64 {
        let on = views::Showing {
            thread_id: "th_1",
            person: &self.grant.person,
            agent: Some("teumi"),
            place: "ann/bars:dist",
            title: "Bars",
            now_ms: T0,
        };
        block_on(views::show(&self.db, &self.blobs, &on, app)).expect("show")
    }

    fn list(&self) -> Vec<Value> {
        let all = block_on(views::list(&self.db, &self.ann, "th_1")).expect("list");
        all["apps"].as_array().expect("apps").clone()
    }

    /// Opens the newest view and answers its id and the visit.
    fn enter(&self, now: i64) -> (String, String) {
        let view = self.list()[0]["id"].as_str().expect("id").to_owned();
        let opened = views::open(&self.db, &self.ann, &view, "https://app.test/", now);
        let url = block_on(opened).expect("open")["url"]
            .as_str()
            .expect("url")
            .to_owned();
        let ticket = url.strip_prefix("https://app.test/open/").expect("address");
        let entered = block_on(views::enter(&self.db, ticket, now + 1)).expect("enter");
        let entered = entered.expect("a visit");
        assert_eq!(entered["view"], *view);
        // The address in the browser's history opens nothing again.
        assert_eq!(block_on(views::enter(&self.db, ticket, now + 2)), Ok(None));
        (view, entered["visit"].as_str().expect("visit").to_owned())
    }

    fn visit(&self, view: &str, visit: &str, now: i64) -> Option<Value> {
        block_on(views::visit(&self.db, view, visit, now)).expect("visit")
    }

    fn file(&self, frame: &str, path: &str) -> Option<(String, String)> {
        let found =
            block_on(views::file(&self.db, &self.blobs, frame, path, T0 + 5)).expect("file");
        found.map(|(bytes, kind)| (String::from_utf8(bytes).expect("utf-8"), kind))
    }
}

#[test]
fn the_same_folder_of_the_same_repo_is_the_same_app() {
    let repos = r#"[{"repo":"Ann/Bars","dir":"bars","work_branch":"x"}]"#;
    for (repos, folder, place) in [
        (Some(repos), "bars/web/dist", "ann/bars:web/dist"),
        (Some(repos), "bars", "ann/bars:"),
        (Some(repos), "other/dist", "th_1:other/dist"),
        (None, "bars/dist", "th_1:bars/dist"),
        (None, "", "th_1:"),
    ] {
        assert_eq!(views::place(repos, folder, "th_1"), place);
    }
}

#[test]
fn only_a_task_in_a_cloud_workspace_shows_an_app() {
    let w = World::new();
    assert_eq!(block_on(tools::in_cloud(&w.db, "th_1")), Ok(true));
    assert_eq!(block_on(tools::in_cloud(&w.db, "th_mac")), Ok(false));
    assert_eq!(block_on(tools::in_cloud(&w.db, "th_none")), Ok(false));
    assert_eq!(
        (&*w.grant.workspace_id, &*w.grant.person.user_id),
        ("ws_1", "usr_ann")
    );
    for (org, thread) in [("org_1", "th_mac"), ("org_2", "th_1"), ("org_1", "th_none")] {
        assert_eq!(
            block_on(tools::grant(&w.db, org, thread))
                .unwrap_err()
                .status,
            404
        );
    }
    run(
        &w.db,
        "UPDATE workspaces SET archived_at = 'now', status = 'archived'",
    );
    assert_eq!(
        block_on(tools::grant(&w.db, "org_1", "th_1"))
            .unwrap_err()
            .status,
        404
    );
}

/// Answers the scripts from a list of files, as the workspace would.
struct Canned(&'static [(&'static str, &'static str)]);

impl Shell for Canned {
    async fn run(&self, script: &str, args: &[&str]) -> Result<(i32, String), ApiError> {
        use base64::Engine as _;
        let mut out = String::new();
        if script.contains("find .") {
            assert_eq!(args[..2], ["/workspace/bars/public", "/workspace"]);
            out.push_str("bars/public\n\n");
            for (path, text) in self.0 {
                out.push_str(&format!("{}\t{path}\n", text.len()));
            }
        } else {
            for path in &args[1..] {
                let text = self.0.iter().find(|(at, _)| at == path).expect("file").1;
                out.push_str(&base64::engine::general_purpose::STANDARD.encode(text));
                out.push('\n');
            }
        }
        Ok((0, out))
    }
}

#[test]
fn the_tool_answers_what_the_agent_does_next() {
    let w = World::new();
    let call = |shell: &Canned, name: &str, args: Value| {
        let call = (name, &args, Some("teumi"));
        block_on(tools::call(&w.db, &w.blobs, shell, &w.grant, call, T0))
    };
    let shell = Canned(&[
        (
            "index.html",
            "<script src=\"https://cdn.test/x.js\"></script>",
        ),
        ("app.js", "go()"),
    ]);
    let args = json!({ "folder": "bars/public", "title": " Sorting\n bars " });
    let said = call(&shell, "app_show", args)
        .expect("shown")
        .expect("words");
    assert!(said.contains("version 1, 2 files"), "{said}");
    assert!(
        said.contains("other sites, which it can't reach there: cdn.test."),
        "{said}"
    );
    let shown = &w.list()[0];
    assert_eq!(
        (&shown["title"], &shown["files"]),
        (&json!("Sorting bars"), &json!(2))
    );
    assert_eq!(shown["by"]["agent"], "teumi");
    assert_eq!(call(&shell, "app_ship", json!({})), Ok(None));
    for args in [
        json!({}),
        json!({ "folder": 1 }),
        json!({ "folder": "a", "public": true }),
    ] {
        assert_eq!(call(&shell, "app_show", args).unwrap_err().status, 400);
    }
}

#[test]
fn a_press_opens_it_in_one_browser_and_nowhere_else() {
    let w = World::new();
    assert_eq!(w.show("one"), 1);
    let (view, visit) = w.enter(T0);
    let first = w.visit(&view, &visit, T0 + 3).expect("open");
    assert_eq!((&first["number"], &first["newest"]), (&json!(1), &json!(1)));
    let frame = first["frame"].as_str().expect("frame");
    let page = Some(("one".to_owned(), "text/html; charset=utf-8".to_owned()));
    let help = Some(("help".to_owned(), "text/html; charset=utf-8".to_owned()));
    // Its front page, its files, its folders, and the pages it draws itself.
    assert_eq!(w.file(frame, ""), page);
    assert_eq!(w.file(frame, "index.html"), page);
    assert_eq!(w.file(frame, "about/us"), page);
    assert_eq!(w.file(frame, "help/"), help);
    assert_eq!(w.file(frame, "help"), help);
    assert_eq!(
        w.file(frame, "app.js").expect("script").1,
        "text/javascript; charset=utf-8"
    );
    assert_eq!(w.file(frame, "missing.js"), None);
    assert_eq!(w.file(frame, "../1"), page);
    // No pass does the work of another, and a visit is to one view.
    assert_eq!(w.file(&visit, ""), None);
    assert_eq!(w.visit(&view, frame, T0 + 3), None);
    assert_eq!(w.show("two"), 2);
    let second = w.list()[0]["id"].as_str().expect("id").to_owned();
    assert_eq!(w.visit(&second, &visit, T0 + 3), None);
    // The first stays as it was, and says that there is a newer one.
    let again = w.visit(&view, &visit, T0 + 3).expect("open");
    assert_eq!((&again["number"], &again["newest"]), (&json!(1), &json!(2)));
    assert_eq!(w.visit(&view, &visit, T0 + views::VISIT_MS + 1), None);
}

#[test]
fn it_closes_with_the_session_and_with_the_membership() {
    let w = World::new();
    w.show("one");
    let (view, visit) = w.enter(T0);
    let frame = w.visit(&view, &visit, T0 + 3).expect("open")["frame"].clone();
    let frame = frame.as_str().expect("frame");
    // Signed out, over by itself, or on a device that was taken away.
    for (table, is, was) in [
        ("sessions", "revoked_at = 'now'", "revoked_at = NULL"),
        (
            "sessions",
            "expires_at = '2020-01-01T00:00:00.000Z'",
            "expires_at = '2099-01-01T00:00:00Z'",
        ),
        ("devices", "revoked_at = 'now'", "revoked_at = NULL"),
    ] {
        run(&w.db, &format!("UPDATE {table} SET {is}"));
        assert_eq!(
            (w.visit(&view, &visit, T0 + 4), w.file(frame, "")),
            (None, None),
            "{table}: {is}"
        );
        run(&w.db, &format!("UPDATE {table} SET {was}"));
        assert!(w.file(frame, "").is_some());
    }
    run(&w.db, "DELETE FROM members WHERE user_id = 'usr_ann'");
    assert_eq!(
        (w.visit(&view, &visit, T0 + 4), w.file(frame, "")),
        (None, None)
    );
}

#[test]
fn a_ticket_is_over_after_two_minutes_and_is_for_the_org_alone() {
    let w = World::new();
    w.show("one");
    let view = w.list()[0]["id"].as_str().expect("id").to_owned();
    let eve = seed_org(&w.db, "org_2", "usr_eve");
    let of = |who: &Principal| block_on(views::open(&w.db, who, &view, "https://app.test", T0));
    assert_eq!(of(&eve).unwrap_err().status, 404);
    assert_eq!(
        block_on(views::list(&w.db, &eve, "th_1"))
            .unwrap_err()
            .status,
        404
    );
    let url = of(&w.ann).expect("open")["url"]
        .as_str()
        .expect("url")
        .to_owned();
    let ticket = url.rsplit('/').next().expect("ticket");
    assert_eq!(
        block_on(views::enter(&w.db, ticket, T0 + 121_000)),
        Ok(None)
    );
    assert_eq!(block_on(views::enter(&w.db, "nothing", T0)), Ok(None));
}

#[test]
fn the_newest_ten_are_kept_and_a_deleted_task_takes_them_all() {
    let w = World::new();
    for n in 1..=12 {
        assert_eq!(w.show(&n.to_string()), n);
    }
    let kept: Vec<i64> = w
        .list()
        .iter()
        .filter_map(|view| view["number"].as_i64())
        .collect();
    assert_eq!(kept, (3..=12).rev().collect::<Vec<_>>());
    assert_eq!(w.blobs.keys().len(), 30);
    block_on(views::delete_for_thread(&w.db, &w.blobs, "org_1", "th_1")).expect("delete");
    assert!(w.blobs.keys().is_empty());
    assert!(w.list().is_empty());
}

#[test]
fn an_apps_server_is_handed_out_to_its_own_frame_alone() {
    let w = World::new();
    w.show("files alone");
    let frame = |w: &World| {
        let (view, visit) = w.enter(T0);
        let opened = w.visit(&view, &visit, T0 + 3).expect("open");
        let frame = opened["frame"].as_str().expect("frame").to_owned();
        (view, frame, opened["server"].clone())
    };
    let server = |frame: &str, now| block_on(views::server(&w.db, frame, now)).expect("server");
    let code = |frame: &str, name: &str| {
        block_on(views::code(&w.db, &w.blobs, (frame, name), T0 + 5)).expect("code")
    };
    let (_, plain, has) = frame(&w);
    assert_eq!((has, server(&plain, T0 + 5)), (json!(false), None));
    assert_eq!(code(&plain, "index.js"), None);
    assert_eq!(w.list()[0]["server"], false);

    let mut app = w.app("with a server");
    let module = |path: &str, bytes: &[u8]| folder::File {
        path: path.to_owned(),
        bytes: bytes.to_vec(),
    };
    app.server = vec![module("index.js", b"class App"), module("x.wasm", b"\0asm")];
    w.keep(app);
    let shown = &w.list()[0];
    assert_eq!(
        (&shown["server"], &shown["files"]),
        (&json!(true), &json!(3))
    );
    let (view, theirs, has) = frame(&w);
    let modules = json!(["index.js", "x.wasm"]);
    let expected = json!({ "view": view, "modules": modules });
    assert_eq!(
        (has, server(&theirs, T0 + 5)),
        (json!(true), Some(expected))
    );
    assert_eq!(code(&theirs, "x.wasm"), Some(b"\0asm".to_vec()));
    // Its code is no file of the app, and a file is no code.
    assert_eq!(w.file(&theirs, "server/0"), w.file(&theirs, ""));
    assert_eq!(code(&theirs, "index.html"), None);
    // It closes with the frame, and goes with the view.
    assert_eq!(server(&theirs, T0 + views::VISIT_MS + 3), None);
    assert_eq!(server(&"0".repeat(32), T0 + 5), None);
    block_on(views::delete_for_thread(&w.db, &w.blobs, "org_1", "th_1")).expect("delete");
    assert!(w.blobs.keys().is_empty());
    assert_eq!(server(&theirs, T0 + 5), None);
}

/// The scripts themselves, on folders of this computer: the workspace is a Debian, and macOS has another
/// `find` and `base64`.
#[cfg(target_os = "linux")]
mod on_disk {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;

    const PAGE: &str = "<!doctype html><script type=module src=./app.js></script>";

    /// The folder of one test, gone with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let at =
                std::env::temp_dir().join(format!("laelaps-apps-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&at);
            std::fs::create_dir_all(at.join("site")).expect("folder");
            Self(at)
        }

        fn put(&self, path: &str, bytes: impl AsRef<[u8]>) -> &Self {
            let at = self.0.join(path);
            std::fs::create_dir_all(at.parent().expect("parent")).expect("folder");
            std::fs::write(at, bytes).expect("write");
            self
        }

        fn at(&self) -> &Path {
            &self.0
        }

        fn read(&self, folder: &str) -> Result<folder::App, ApiError> {
            block_on(folder::read(&Sh, folder, self.0.to_str().expect("utf-8")))
        }
    }

    #[test]
    fn a_server_is_the_modules_that_a_build_wrote() {
        let f = Folder::new("server");
        let read = |folder: &str| {
            block_on(folder::read_server(
                &Sh,
                folder,
                f.0.to_str().expect("utf-8"),
            ))
        };
        let says = |folder: &str, words: &str| {
            let error = read(folder).unwrap_err();
            assert!(error.message.contains(words), "{folder}: {}", error.message);
        };
        // As worker-build 0.8.7 leaves it, its glue cut short.
        let glue = "import X from\"./index_bg.wasm\";class v{constructor(e,t){n=i.app_new(e,t)}}\
            __wbg_get_31af05bd4842a84f:function(e,t){},__wbg_wasm_bindgen_870bbdf4e0387a20___JsError:0;\
            export{v as App,Q as default};";
        f.put("api/build/index.js", glue)
            .put("api/build/index_bg.wasm", "\0asm")
            .put("api/build/package.json", "{}")
            .put("api/build/worker/shim.mjs", "x")
            .put("api/src/lib.rs", "x");
        let mut modules = read("api/build").expect("read");
        modules.sort_by(|a, b| a.path.cmp(&b.path));
        let names: Vec<&str> = modules.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(names, ["index.js", "index_bg.wasm"]);
        assert_eq!(modules[1].bytes, b"\0asm");

        says("api", "no index.js at its top");
        says("..", "is not a folder inside");
        f.put("api/build/index.js", "export class Application {}");
        says("api/build", "no class App");
        f.put(
            "api/build/index.js",
            format!(
                "class App {{}} const key = \"sk-ant-api03-{}\"",
                "a1B2".repeat(12)
            ),
        );
        says("api/build", "index.js has a key or a token");
        f.put("api/build/index.js", glue)
            .put("api/build/index_bg.wasm", vec![0; folder::CODE_MAX]);
        says("api/build", "Build it with --release");
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Sh;

    impl Shell for Sh {
        async fn run(&self, script: &str, args: &[&str]) -> Result<(i32, String), ApiError> {
            let out = Command::new("sh")
                .args(["-c", script, "sh"])
                .args(args)
                .output()
                .expect("sh");
            let text = String::from_utf8(out.stdout).expect("utf-8");
            Ok((out.status.code().unwrap_or(-1), text))
        }
    }

    fn paths(app: &folder::App) -> Vec<&str> {
        let mut all: Vec<&str> = app.files.iter().map(|file| file.path.as_str()).collect();
        all.sort_unstable();
        all
    }

    #[test]
    fn an_app_is_the_files_of_its_folder_byte_for_byte() {
        let f = Folder::new("whole");
        let wasm: Vec<u8> = (0..=255).cycle().take(4 * 1024 * 1024).collect();
        f.put("site/index.html", PAGE)
            .put("site/js/app one's.js", "go()")
            .put("site/empty.txt", "")
            .put("site/calc.wasm", &wasm)
            // Packed twins of a file that is there stay out; one that stands alone is a file like any.
            .put("site/calc.wasm.br", "packed")
            .put("site/js/app one's.js.gz", "packed")
            .put("site/log.gz", "packed")
            .put("site/.env", "KEY=1")
            .put("site/.git/config", "x")
            .put("site/node_modules/a/index.js", "x")
            .put("secret.txt", "outside");
        std::os::unix::fs::symlink(f.at().join("secret.txt"), f.at().join("site/link.txt"))
            .expect("link");
        let app = f.read("site").expect("read");
        // What starts with a dot, what was installed, and links stay out.
        assert_eq!(
            paths(&app),
            [
                "calc.wasm",
                "empty.txt",
                "index.html",
                "js/app one's.js",
                "log.gz"
            ]
        );
        let of = |path: &str| {
            let found = app.files.iter().find(|file| file.path == path);
            found.expect("file").bytes.clone()
        };
        assert_eq!(of("calc.wasm"), wasm);
        assert_eq!(of("js/app one's.js"), b"go()");
        assert_eq!((app.commit, app.changed), (None, false));
        assert_eq!(app.place, "site");
        // The whole path is as good.
        assert!(
            f.read(f.at().join("site/").to_str().expect("utf-8"))
                .is_ok()
        );
    }

    #[test]
    fn it_says_which_commit_it_was_built_at() {
        let f = Folder::new("commit");
        f.put("site/index.html", PAGE);
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args([
                    "-c",
                    "user.name=a",
                    "-c",
                    "user.email=a@b.c",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(args)
                .current_dir(f.at())
                .output()
                .expect("git");
            assert!(out.status.success(), "{out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-qm", "one"]);
        let head = git(&["rev-parse", "HEAD"]);
        let app = f.read("site").expect("read");
        assert_eq!((app.commit.as_deref(), app.changed), (Some(&*head), false));
        f.put("site/more.js", "1");
        let app = f.read("site").expect("read");
        assert_eq!((app.commit.as_deref(), app.changed), (Some(&*head), true));
    }

    #[test]
    fn what_is_no_built_app_is_refused_with_what_to_do() {
        let f = Folder::new("refused");
        let says = |folder: &str, words: &str| {
            let error = f.read(folder).unwrap_err();
            assert!(error.message.contains(words), "{folder}: {}", error.message);
        };
        says("site", "no index.html at its top");
        says("nowhere", "there is no folder");
        says("..", "is not a folder inside");
        says("/etc", "is not a folder inside");
        says(" ", "folder is the path");
        f.put("site/index.html", PAGE).put("site/a\nb.js", "x");
        says("site", "rename it");
        std::fs::remove_file(f.at().join("site/a\nb.js")).expect("remove");
        // Nothing that opens an account goes where people open it.
        f.put(
            "site/app.js",
            format!("const key = \"sk-ant-api03-{}\"", "a1B2".repeat(12)),
        );
        says("site", "app.js has a key or a token");
        f.put("site/app.js", "ok").put("site/tls/server.PEM", "x");
        says("site", "tls/server.PEM is a key");
        std::fs::remove_dir_all(f.at().join("site/tls")).expect("remove");
        for n in 0..folder::FILES_MAX {
            f.put(&format!("site/many/{n}.txt"), "x");
        }
        says("site", "more than 300 files");
        std::fs::remove_dir_all(f.at().join("site/many")).expect("remove");
        f.put("site/big.bin", vec![0; folder::BYTES_MAX]);
        says("site", "a preview holds 12 MB");
    }
}
