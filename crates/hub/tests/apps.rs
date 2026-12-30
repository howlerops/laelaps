//! Live test of the apps a task shows (APP-003, client-api.md §5.22) through the hub, the A2A Worker,
//! D1, R2 and the app Worker on its own address: `bash scripts/hub-test.sh apps`. Reading them out of a
//! workspace needs a container, so the view is put into the database and the bucket here; the scripts
//! that read one are tried in `apps::tests`.

mod common;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::{http, http_as, init_thread, unique};
use serde_json::{Value, json};

/// Holds the hub for one test: both write to its database with wrangler, and SQLite answers whoever
/// writes in that moment with "database is locked".
fn in_turn() -> MutexGuard<'static, ()> {
    static HUB: Mutex<()> = Mutex::new(());
    HUB.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wrangler(args: &[&str]) -> Output {
    let var = |name: &str| std::env::var(name).expect("run it with scripts/hub-test.sh");
    let out = Command::new("wrangler")
        .args(args)
        .args(["--local", "--persist-to", &var("HUB_PERSIST")])
        .current_dir(var("HUB_DIR"))
        .output()
        .expect("run wrangler");
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (told, wrong) = (said(&out.stdout), said(&out.stderr));
    assert!(out.status.success(), "{told}\n{wrong}");
    out
}

/// Puts a view of one page into the bucket and the database; answers its id.
fn put_view(thread: &str, number: u32, page: &str) -> String {
    let view = format!("apv_{:032x}", (std::process::id() << 4) + number);
    let file = std::env::temp_dir().join(format!("{view}.html"));
    std::fs::write(&file, page).expect("page");
    let key = format!("sm-blobs/apps/org_dev/{view}/0");
    let at = file.to_str().expect("utf-8");
    wrangler(&["r2", "object", "put", &key, "--file", at]);
    let _ = std::fs::remove_file(&file);
    let size = page.len();
    let sql = format!(
        "INSERT INTO app_views (id, org_id, thread_id, number, place, title, files, bytes, user_id, \
         created_at_ms) VALUES ('{view}', 'org_dev', '{thread}', {number}, '{thread}:bars', 'Bars', \
         '[{{\"path\":\"index.html\",\"type\":\"text/html; charset=utf-8\",\"size\":{size}}}]', {size}, \
         'usr_dev', 1)"
    );
    wrangler(&["d1", "execute", "DB", "--command", &sql]);
    view
}

/// What the app Worker answers: its status, its headers in lower case, and the page.
fn visit(path: &str, headers: &[&str]) -> (u16, String, String) {
    let base = std::env::var("SKETCH_TEST_URL").expect("SKETCH_TEST_URL");
    let mut curl = Command::new("curl");
    curl.args(["-sS", "--max-time", "20", "-D", "-"]);
    for header in headers {
        curl.args(["-H", header]);
    }
    let out = curl.arg(format!("{base}{path}")).output().expect("curl");
    let text = String::from_utf8(out.stdout).expect("text");
    let (head, body) = text.split_once("\r\n\r\n").expect("an answer");
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    (
        status.expect("a status"),
        head.to_ascii_lowercase(),
        body.to_owned(),
    )
}

#[test]
fn an_app_opens_for_who_pressed_and_for_no_address() {
    let _hub = in_turn();
    if std::env::var("HUB_DEV_FIXTURES").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let thread = unique("th", "apps");
    init_thread(&thread, &unique("mch", "apps"));
    let list = format!("/v1/threads/{thread}/apps");
    let apps = || -> Value {
        let reply = http("GET", &list, true, None, None);
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["apps"].clone()
    };
    assert_eq!(apps(), serde_json::json!([]));

    let page = "<!doctype html><head></head><script src=\"/app.js\"></script>";
    let view = put_view(&thread, 1, page);
    assert_eq!(apps()[0]["title"], "Bars");

    // Nobody opens it without being signed in, and its address alone opens nothing.
    let press = format!("/v1/apps/{view}/open");
    assert_eq!(http("POST", &press, false, None, None).status, 401);
    assert_eq!(
        http_as("POST", &press, Some("nobody"), None, None).status,
        401
    );
    assert_eq!(visit(&format!("/a/{view}"), &[]).0, 404);

    let opened = http("POST", &press, true, None, None);
    assert_eq!(opened.status, 201, "{}", opened.body);
    let url = opened.json()["url"].as_str().expect("url").to_owned();
    let ticket = &url[url.find("/open/").expect("a ticket")..];
    let (status, head, _) = visit(ticket, &[]);
    assert_eq!(status, 303, "{head}");
    assert!(head.contains(&format!("location: /a/{view}\r\n")), "{head}");
    let cookie = head.split("set-cookie: ").nth(1).expect("a cookie");
    assert!(
        cookie.contains("httponly; secure; samesite=lax"),
        "{cookie}"
    );
    let cookie = format!("Cookie: {}", cookie.split(';').next().expect("a value"));
    // The link in the browser's history is used up.
    assert_eq!(visit(ticket, &[]).0, 404);

    let (status, head, body) = visit(&format!("/a/{view}"), &[&cookie]);
    assert_eq!(status, 200, "{body}");
    assert!(
        head.contains("frame-ancestors 'none'") && head.contains("no-store"),
        "{head}"
    );
    let frame = body.split("src=\"/f/").nth(1).expect("a frame");
    let frame = format!("/f/{}", &frame[..33]);
    let (status, head, body) = visit(&frame, &["Sec-Fetch-Dest: iframe"]);
    assert_eq!(status, 200, "{body}");
    assert!(
        head.contains("content-type: text/html; charset=utf-8"),
        "{head}"
    );
    assert!(
        head.contains("sandbox allow-scripts") && !head.contains("allow-same-origin"),
        "{head}"
    );
    assert!(body.contains(&format!("src=\"{frame}app.js\"")), "{body}");
    // A file is never a page of its own, and what is not there is not there.
    assert_eq!(visit(&frame, &["Sec-Fetch-Dest: document"]).0, 404);
    assert_eq!(visit(&format!("{frame}app.js"), &[]).0, 404);
    // The paths between the Workers are not the hub's to hand on.
    let inside = format!("/internal/apps/file/{}", &frame[3..]);
    assert_eq!(http("GET", &inside, true, None, None).status, 404);

    // A deleted task takes it along.
    let gone = http(
        "DELETE",
        &format!("/v1/threads/{thread}"),
        true,
        Some(&unique("idk", "gone")),
        None,
    );
    assert!(gone.status < 300, "{}", gone.body);
    assert_eq!(visit(&format!("/a/{view}"), &[&cookie]).0, 404);
}

/// Cloudflare's end, for one app: its versions, which one answers, and whether it does.
#[derive(Default)]
struct Cloud {
    names: Vec<String>,
    stored: BTreeMap<String, (String, Vec<u8>)>,
    manifest: Value,
    versions: Vec<Value>,
    deployed: usize,
    open: bool,
}

fn asked(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut all = Vec::new();
    loop {
        let mut some = [0; 4096];
        let n = stream.read(&mut some).ok()?;
        if n == 0 {
            return None;
        }
        all.extend_from_slice(&some[..n]);
        let Some(end) = common::find(&all, b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&all[..end]).into_owned();
        let length = head
            .to_lowercase()
            .split_once("content-length: ")
            .and_then(|(_, rest)| rest.split_whitespace().next()?.parse::<usize>().ok())
            .unwrap_or(0);
        if all.len() >= end + 4 + length {
            let line = head.lines().next()?.rsplit_once(' ')?.0.to_owned();
            return Some((line, head, all[end + 4..end + 4 + length].to_vec()));
        }
    }
}

/// The parts of a form: name, type, bytes.
fn parts(head: &str, body: &[u8]) -> Vec<(String, String, Vec<u8>)> {
    let after = |text: &str, start: &str, end: &str| {
        let rest = text.split_once(start).expect("there").1;
        rest.split(end).next().unwrap_or_default().to_owned()
    };
    let boundary = after(head, "boundary=", "\r\n");
    let text = std::str::from_utf8(body).expect("base64 and JSON");
    let between = format!("--{boundary}");
    let all = text.split(&between).skip(1);
    all.filter(|part| !part.starts_with("--"))
        .map(|part| {
            let (head, bytes) = part.split_once("\r\n\r\n").expect("a part");
            let bytes = bytes.strip_suffix("\r\n").expect("its end").as_bytes();
            let kind = after(head, "Content-Type: ", "\r\n");
            (after(head, " name=\"", "\""), kind, bytes.to_vec())
        })
        .collect()
}

impl Cloud {
    /// The answer's status, type and bytes.
    fn answer(&mut self, line: &str, head: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
        let own = format!(
            "authorization: bearer {}\r\n",
            std::env::var("CLOUD_TEST_KEY").expect("CLOUD_TEST_KEY")
        );
        let head_lower = head.to_lowercase() + "\r\n";
        if let Some(path) = line.strip_prefix("GET /at/our-apps/bars/") {
            assert!(!head_lower.contains("authorization"), "{head}");
            let path = path.split('?').next().expect("path");
            assert_eq!(path, "");
            if !self.open {
                return (404, "text/html".to_owned(), b"nothing here yet".to_vec());
            }
            let hash = self.versions[self.deployed]["/index.html"]["hash"].as_str();
            let (kind, bytes) = &self.stored[hash.expect("hash")];
            return (200, kind.clone(), bytes.clone());
        }
        let (method, path) = line.split_once(" /api/accounts/acc1/workers/").expect(line);
        let json = || serde_json::from_slice::<Value>(body).expect("json");
        assert_eq!(
            head_lower.contains(&own),
            !path.starts_with("assets/"),
            "{line}"
        );
        let result = match (method, path) {
            ("GET", "subdomain") => json!({ "subdomain": "our-apps" }),
            ("GET", "scripts") => self
                .names
                .iter()
                .map(|name| json!({ "id": name }))
                .collect(),
            ("POST", "scripts/bars/assets-upload-session") => {
                self.manifest = json()["manifest"].clone();
                let files = self.manifest.as_object().expect("files");
                let hashes: Vec<&Value> = files.values().map(|file| &file["hash"]).collect();
                json!({ "jwt": "session", "buckets": [hashes] })
            }
            ("POST", "assets/upload?base64=true") => {
                assert!(head_lower.contains("authorization: bearer session\r\n"));
                for (name, kind, bytes) in parts(head, body) {
                    let bytes = STANDARD.decode(bytes).expect("base64");
                    self.stored.insert(name, (kind, bytes));
                }
                json!({ "jwt": "whole" })
            }
            ("PUT", "scripts/bars") | ("POST", "scripts/bars/versions") => {
                let metadata = &parts(head, body)[0];
                let metadata: Value = serde_json::from_slice(&metadata.2).expect("json");
                assert_eq!(metadata["assets"]["jwt"], "whole");
                self.versions.push(self.manifest.clone());
                let n = self.versions.len() - 1;
                if method == "PUT" {
                    self.names.push("bars".to_owned());
                    self.deployed = n;
                }
                json!({ "id": format!("v{n}") })
            }
            ("GET", "scripts/bars/deployments") => json!({ "deployments": [{ "versions": [
                { "version_id": format!("v{}", self.deployed), "percentage": 100 }] }] }),
            ("POST", "scripts/bars/deployments") => {
                let id = json()["versions"][0]["version_id"].clone();
                self.deployed = id.as_str().expect("id")[1..].parse().expect("n");
                json!({})
            }
            ("GET", "scripts/bars/subdomain") => json!({ "enabled": self.open }),
            ("POST", "scripts/bars/subdomain") => {
                assert_eq!(json()["previews_enabled"], false);
                self.open = json()["enabled"] == true;
                json!({})
            }
            _ => panic!("{line}"),
        };
        let answer = json!({ "success": true, "result": result }).to_string();
        (200, "application/json".to_owned(), answer.into_bytes())
    }
}

#[test]
fn an_app_goes_live_on_a_press_and_comes_back_on_another() {
    let _hub = in_turn();
    if std::env::var("HUB_DEV_FIXTURES").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let port = std::env::var("CLOUD_TEST_PORT").expect("CLOUD_TEST_PORT");
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("listen");
    let cloud = Arc::new(Mutex::new(Cloud::default()));
    let here = Arc::clone(&cloud);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("a call");
            let Some((line, head, body)) = asked(&mut stream) else {
                continue;
            };
            let (status, kind, bytes) = here.lock().expect("lock").answer(&line, &head, &body);
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                bytes.len()
            );
            let _ = stream.write_all(&[head.as_bytes(), &bytes].concat());
        }
    });

    let thread = unique("th", "live");
    init_thread(&thread, &unique("mch", "live"));
    let shown = || -> Value {
        let reply = http(
            "GET",
            &format!("/v1/threads/{thread}/apps"),
            true,
            None,
            None,
        );
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()
    };
    assert_eq!(
        (shown()["live"].clone(), &shown()["can_go_live"]),
        (json!({}), &json!(true))
    );
    let one = put_view(&thread, 2, "<!doctype html><p>one");
    let press = |view: &str, body: Value| {
        let path = format!("/v1/apps/{view}/live");
        http("POST", &path, true, None, Some(&body))
    };
    let yes = json!({ "public": true, "instead_of": null });
    let path = format!("/v1/apps/{one}/live");
    assert_eq!(http("POST", &path, false, None, Some(&yes)).status, 401);
    // Not without the word that everybody can open it.
    assert_eq!(press(&one, json!({ "instead_of": null })).status, 400);
    assert!(cloud.lock().expect("lock").versions.is_empty());

    let live = press(&one, yes.clone());
    assert_eq!(live.status, 200, "{}", live.body);
    let live = live.json();
    assert_eq!(
        live["url"],
        format!("http://127.0.0.1:{port}/at/our-apps/bars")
    );
    assert_eq!(
        (&live["state"], &live["new_address"], &live["version"]),
        (&json!("checking"), &json!(true), &json!(1)),
        "{live}"
    );
    // Two minutes on, the address is new no more, and its page is looked at.
    let sql = "UPDATE live_releases SET created_at_ms = created_at_ms - 120000";
    wrangler(&["d1", "execute", "DB", "--command", sql]);
    let place = format!("{thread}:bars");
    assert_eq!(shown()["live"][&place]["state"], "live");

    // A later version is known as the same app.
    let two = put_view(&thread, 3, "<!doctype html><p>two");
    assert_eq!(shown()["live"][&place]["view_id"], *one);
    assert_eq!(press(&two, yes).status, 409);
    let live = press(&two, json!({ "public": true, "instead_of": 1 }));
    assert_eq!(
        (live.status, &live.json()["undo"]["version"]),
        (200, &json!(1)),
        "{}",
        live.body
    );
    assert_eq!(cloud.lock().expect("lock").deployed, 1);

    let act = |what: &str, body: Value| {
        let path = format!(
            "/v1/live/{}/{what}",
            live.json()["id"].as_str().expect("id")
        );
        let reply = http("POST", &path, true, None, Some(&body));
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()["state"].clone()
    };
    assert_eq!(act("undo", json!({ "to": 1 })), "live");
    assert_eq!(cloud.lock().expect("lock").deployed, 0);
    assert_eq!(act("off", json!({})), "off");
    assert!(!cloud.lock().expect("lock").open);
    let all = http("GET", "/v1/live", true, None, None).json();
    assert_eq!(all["apps"][0]["state"], "off");
}
