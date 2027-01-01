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

/// Puts `bytes` among the files of a view.
fn put_file(view: &str, name: &str, bytes: &[u8]) {
    let file = std::env::temp_dir().join(format!("{view}.{}", name.replace('/', "-")));
    std::fs::write(&file, bytes).expect("a file");
    let key = format!("sm-blobs/apps/org_dev/{view}/{name}");
    let at = file.to_str().expect("utf-8");
    wrangler(&["r2", "object", "put", &key, "--file", at]);
    let _ = std::fs::remove_file(&file);
}

/// Puts a view of one page into the bucket and the database; answers its id.
fn put_view(thread: &str, number: u32, page: &str) -> String {
    let view = format!("apv_{:032x}", (std::process::id() << 4) + number);
    put_file(&view, "0", page.as_bytes());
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
    ask("GET", path, headers, None)
}

fn ask(method: &str, path: &str, headers: &[&str], body: Option<&str>) -> (u16, String, String) {
    let base = std::env::var("SKETCH_TEST_URL").expect("SKETCH_TEST_URL");
    let mut curl = Command::new("curl");
    curl.args(["-sS", "--max-time", "20", "-D", "-", "-X", method]);
    if let Some(body) = body {
        // Without it, curl asks whether it may send a long body first, and there are two heads to read.
        curl.args(["-H", "Expect:", "--data-binary", body]);
    }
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

/// Opens a view as the person who pressed; answers the address of its frame and the page around it.
fn open_frame(view: &str) -> (String, String) {
    let opened = http("POST", &format!("/v1/apps/{view}/open"), true, None, None);
    let url = opened.json()["url"].as_str().expect("url").to_owned();
    let (_, head, _) = visit(&url[url.find("/open/").expect("a ticket")..], &[]);
    let cookie = head.split("set-cookie: ").nth(1).expect("a cookie");
    let cookie = format!("Cookie: {}", cookie.split(';').next().expect("a value"));
    let (_, _, body) = visit(&format!("/a/{view}"), &[&cookie]);
    let frame = body.split("src=\"/f/").nth(1).expect("a frame");
    (format!("/f/{}", &frame[..33]), body)
}

/// A server that keeps notes, and tries what it must not be able to do.
const SERVER: &str = r#"
import { DurableObject } from "cloudflare:workers";
import { said } from "./more.js";
export class App extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    ctx.storage.sql.exec("CREATE TABLE IF NOT EXISTS notes (words TEXT)");
  }
  async fetch(request) {
    const { pathname, search, host } = new URL(request.url);
    if (request.method === "POST") {
      this.ctx.storage.sql.exec("INSERT INTO notes VALUES (?)", (await request.json()).words);
    }
    if (pathname === "/api/out") return new Response(await fetch("https://example.com/").then(() => "out", (e) => "shut: " + e));
    if (pathname === "/api/broken") throw new Error("no room left");
    const notes = this.ctx.storage.sql.exec("SELECT words FROM notes").toArray().map((row) => row.words);
    const answer = Response.json({ notes, said, pathname, search, host, env: Object.keys(this.env), told: [...request.headers.keys()] });
    answer.headers.set("Set-Cookie", "a=b");
    answer.headers.set("Content-Security-Policy", "default-src *");
    answer.headers.set("X-Total", "1");
    return answer;
  }
}
export default {};
"#;

/// Needs the app Worker's object and loader, so it is tried here alone and not in `apps::tests`.
#[test]
fn an_apps_own_server_runs_shut_off_and_keeps_what_it_is_given() {
    let _hub = in_turn();
    if std::env::var("HUB_DEV_FIXTURES").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let thread = unique("th", "server");
    init_thread(&thread, &unique("mch", "server"));
    let put = |number: u32| {
        let view = put_view(&thread, number, "<!doctype html><p>notes");
        put_file(&view, "server/0", SERVER.as_bytes());
        put_file(
            &view,
            "server/1",
            b"export const said = 'from a second module';",
        );
        let sql = format!(
            "UPDATE app_views SET server = '[\"index.js\",\"more.js\"]' WHERE id = '{view}'"
        );
        wrangler(&["d1", "execute", "DB", "--command", &sql]);
        view
    };
    let view = put(4);
    let (frame, around) = open_frame(&view);
    assert!(around.contains("Keeps things for a week"), "{around}");
    let notes = format!("{frame}api/notes?of=ann");

    // The browser asks first, since a page without an origin is another site.
    let (status, head, _) = ask("OPTIONS", &notes, &["Origin: null"], None);
    assert_eq!(status, 204, "{head}");
    assert!(head.contains("access-control-allow-methods: get"), "{head}");

    let typed = [
        "Content-Type: application/json",
        "Cookie: a=b",
        "X-Name: ann",
    ];
    let (status, head, body) = ask("POST", &notes, &typed, Some(r#"{"words":"one"}"#));
    assert_eq!(status, 200, "{body}");
    let said: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(said["notes"], json!(["one"]));
    assert_eq!(said["said"], "from a second module");
    // It sees the address it would have live, and nothing of ours.
    assert_eq!(
        (&said["pathname"], &said["search"], &said["host"]),
        (
            &json!("/api/notes"),
            &json!("?of=ann"),
            &json!("app.internal")
        )
    );
    assert_eq!(said["env"], json!([]));
    let told = said["told"].to_string();
    assert!(
        told.contains("x-name") && told.contains("content-type"),
        "{told}"
    );
    for ours in ["cookie", "x-laelaps", "x-sm", "cf-", "origin"] {
        assert!(!told.contains(ours), "{told}");
    }
    // Our headers stand, and it sets no cookie.
    assert!(
        !head.contains("set-cookie") && !head.contains("default-src *"),
        "{head}"
    );
    assert!(
        head.contains("sandbox allow-scripts") && head.contains("x-total: 1"),
        "{head}"
    );
    assert!(head.contains("content-type: application/json"), "{head}");

    // Another person's frame of the same version finds the same notes; the next version starts empty.
    let (theirs, _) = open_frame(&view);
    assert!(
        visit(&format!("{theirs}api/notes"), &[])
            .2
            .contains("[\"one\"]")
    );
    let (next, _) = open_frame(&put(5));
    assert!(
        visit(&format!("{next}api/notes"), &[])
            .2
            .contains("\"notes\":[]")
    );

    assert!(
        visit(&format!("{frame}api/out"), &[])
            .2
            .starts_with("shut: ")
    );
    let (status, _, body) = visit(&format!("{frame}api/broken"), &[]);
    assert_eq!(
        (status, &*body),
        (502, "The app's server failed: no room left")
    );
    let long = "x".repeat(1024 * 1024 + 1);
    let file = std::env::temp_dir().join(format!("{view}.long"));
    std::fs::write(&file, long).expect("write");
    let long = format!("@{}", file.display());
    assert_eq!(ask("POST", &notes, &[], Some(&long)).0, 413);
    let _ = std::fs::remove_file(&file);
    // An answer is no page of its own, the files are still there, and an address without the pass is none.
    assert_eq!(visit(&notes, &["Sec-Fetch-Dest: document"]).0, 404);
    assert!(visit(&frame, &[]).2.contains("<p>notes"));
    assert_eq!(ask("POST", &frame, &[], Some("x")).0, 404);
    let nobody = format!("/f/{}/api/notes", "0".repeat(32));
    assert_eq!(ask("POST", &nobody, &typed, Some("{}")).0, 404);

    // It is for those who sign in: the yes to an address that anybody can open puts it nowhere.
    let yes = json!({ "public": true, "instead_of": null });
    let refused = http(
        "POST",
        &format!("/v1/apps/{view}/live"),
        true,
        None,
        Some(&yes),
    );
    assert_eq!(
        (refused.status, &refused.json()["error"]),
        (400, &json!("invalid_request"))
    );
}

/// Cloudflare's end: each Worker with its versions, which one answers, and whether its address does.
#[derive(Default)]
struct Script {
    /// Each with the files it was given.
    versions: Vec<(Value, Value)>,
    deployed: usize,
    open: bool,
}

#[derive(Default)]
struct Cloud {
    scripts: BTreeMap<String, Script>,
    stored: BTreeMap<String, (String, Vec<u8>)>,
    manifest: Value,
    /// Whether a stranger has to sign in everywhere but at `bars`.
    closed: bool,
    /// The rules for one Worker each, the list of people, and how often all sign-ins were ended (APP-010).
    rules: Vec<Value>,
    people: Value,
    ended: usize,
}

const LOGIN: &str = "https://ours.cloudflareaccess.com/cdn-cgi/access/login/x?kid=\
     aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&redirect_url=%2F";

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
    // Base64, JSON and code; of a program in WebAssembly only its name matters here.
    let text = String::from_utf8_lossy(body);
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
        if let Some(at) = line.strip_prefix("GET /at/our-apps/") {
            assert!(!head_lower.contains("authorization"), "{head}");
            let (name, path) = at.split_once('/').expect("a name");
            assert_eq!(path.split('?').next(), Some(""));
            let Some(script) = self.scripts.get(name).filter(|script| script.open) else {
                return (404, "text/html".to_owned(), b"nothing here yet".to_vec());
            };
            let rule =
                |rule: &Value| rule["destinations"][0]["worker_id"] == *format!("tag-{name}");
            if self.closed && name != "bars" && !self.rules.iter().any(rule) {
                return (302, format!("text/html\r\nLocation: {LOGIN}"), Vec::new());
            }
            let (files, _) = &script.versions[script.deployed];
            let hash = files["/index.html"]["hash"].as_str();
            let (kind, bytes) = &self.stored[hash.expect("hash")];
            return (200, kind.clone(), bytes.clone());
        }
        let (method, path) = line.split_once(" /api/accounts/acc1/").expect(line);
        if let Some(path) = path.strip_prefix("access/") {
            assert!(head_lower.contains(&own), "{line}");
            let answer = json!({ "success": true, "result": self.gate(method, path, body) });
            let kind = "application/json".to_owned();
            return (200, kind, answer.to_string().into_bytes());
        }
        let path = path.strip_prefix("workers/").expect(line);
        let json = || serde_json::from_slice::<Value>(body).expect("json");
        assert_eq!(
            head_lower.contains(&own),
            !path.starts_with("assets/"),
            "{line}"
        );
        let at: Vec<&str> = path.split('/').collect();
        let result = match (method, at.as_slice()) {
            ("GET", ["subdomain"]) => json!({ "subdomain": "our-apps" }),
            ("GET", ["scripts"]) => self
                .scripts
                .keys()
                .map(|name| json!({ "id": name, "tag": format!("tag-{name}") }))
                .collect(),
            ("POST", ["scripts", _, "assets-upload-session"]) => {
                self.manifest = json()["manifest"].clone();
                let files = self.manifest.as_object().expect("files");
                let hashes: Vec<&Value> = files.values().map(|file| &file["hash"]).collect();
                json!({ "jwt": "session", "buckets": [hashes] })
            }
            ("POST", ["assets", "upload?base64=true"]) => {
                assert!(head_lower.contains("authorization: bearer session\r\n"));
                for (name, kind, bytes) in parts(head, body) {
                    let bytes = STANDARD.decode(bytes).expect("base64");
                    self.stored.insert(name, (kind, bytes));
                }
                json!({ "jwt": "whole" })
            }
            ("PUT", ["scripts", name]) | ("POST", ["scripts", name, "versions"]) => {
                let sent = parts(head, body);
                let mut metadata: Value = serde_json::from_slice(&sent[0].2).expect("json");
                let files = match metadata["assets"]["jwt"].as_str() {
                    Some(jwt) => {
                        assert_eq!(jwt, "whole");
                        self.manifest.clone()
                    }
                    None => Value::Null,
                };
                metadata["modules"] = sent[1..]
                    .iter()
                    .map(|(name, kind, _)| json!([name, kind]))
                    .collect();
                let script = self.scripts.entry((*name).to_owned()).or_default();
                script.versions.push((files, metadata));
                let n = script.versions.len() - 1;
                if method == "PUT" {
                    script.deployed = n;
                }
                json!({ "id": format!("v{n}") })
            }
            ("DELETE", ["scripts", name]) => {
                let name = name.strip_suffix("?force=true").expect("by force");
                self.scripts.remove(name).expect("a Worker");
                Value::Null
            }
            (_, ["scripts", name, what]) => {
                let script = self.scripts.get_mut(*name).expect("a Worker");
                match (method, *what) {
                    ("GET", "deployments") => json!({ "deployments": [{ "versions": [
                        { "version_id": format!("v{}", script.deployed), "percentage": 100 }] }] }),
                    ("POST", "deployments") => {
                        let id = json()["versions"][0]["version_id"].clone();
                        script.deployed = id.as_str().expect("id")[1..].parse().expect("n");
                        json!({})
                    }
                    ("GET", "subdomain") => json!({ "enabled": script.open }),
                    ("POST", "subdomain") => {
                        assert_eq!(json()["previews_enabled"], false);
                        script.open = json()["enabled"] == true;
                        json!({})
                    }
                    _ => panic!("{line}"),
                }
            }
            _ => panic!("{line}"),
        };
        let answer = json!({ "success": true, "result": result }).to_string();
        (200, "application/json".to_owned(), answer.into_bytes())
    }
}

impl Cloud {
    /// Who gets in, as Access keeps it.
    fn gate(&mut self, method: &str, path: &str, body: &[u8]) -> Value {
        let json = || serde_json::from_slice::<Value>(body).expect("json");
        match (method, path) {
            ("GET", "apps?per_page=50&page=1") => {
                let guard = json!({ "id": "all", "destinations": [{ "type": "all_workers" }],
                    "policies": [{ "id": "list", "reusable": true, "decision": "allow" }] });
                let all: Vec<Value> = [guard].into_iter().chain(self.rules.clone()).collect();
                all.into()
            }
            ("GET", "apps?per_page=50&page=2") => json!([]),
            ("GET", "policies/list") => json!({ "id": "list", "decision": "allow",
                "name": "Us", "include": self.people }),
            ("PUT", "policies/list") => {
                assert_eq!(json()["name"], "Us");
                self.people = json()["include"].clone();
                json()
            }
            ("POST", "apps/all/revoke_tokens") => {
                self.ended += 1;
                json!({})
            }
            ("POST", "apps") => {
                let mut rule = json();
                rule["id"] = format!("rule{}", self.rules.len()).into();
                self.rules.push(rule.clone());
                rule
            }
            ("DELETE", _) => {
                let id = path.strip_prefix("apps/").expect(path);
                self.rules.retain(|rule| rule["id"] != *id);
                json!({ "id": id })
            }
            _ => panic!("{method} {path}"),
        }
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
    assert!(cloud.lock().expect("lock").scripts.is_empty());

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
    assert_eq!(cloud.lock().expect("lock").scripts["bars"].deployed, 1);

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
    assert_eq!(cloud.lock().expect("lock").scripts["bars"].deployed, 0);
    assert_eq!(act("off", json!({})), "off");
    assert!(!cloud.lock().expect("lock").scripts["bars"].open);
    let all = http("GET", "/v1/live", true, None, None).json();
    assert_eq!(all["apps"][0]["state"], "off");

    // One with a server, once Cloudflare asks strangers to sign in (APP-009). The bytes of its program go
    // up as they are, and where a stranger is sent is read off the answer: both are the Worker's own work.
    cloud.lock().expect("lock").closed = true;
    let thread = unique("th", "closed");
    init_thread(&thread, &unique("mch", "closed"));
    let tally = put_view(&thread, 6, "<!doctype html><p>tally");
    put_file(&tally, "server/0", b"export class App {}");
    put_file(&tally, "server/1", b"\0asm\xff\xfe");
    let sql = format!(
        "UPDATE app_views SET title = 'Tally', server = '[\"index.js\",\"index_bg.wasm\"]' \
         WHERE id = '{tally}'"
    );
    wrangler(&["d1", "execute", "DB", "--command", &sql]);
    let yes = json!({ "signed_in": true, "instead_of": null });
    let first = press(&tally, yes.clone());
    assert_eq!(
        (first.status, &first.json()["error"]),
        (409, &json!("door_new")),
        "{}",
        first.body
    );
    let live = press(&tally, yes);
    assert_eq!(live.status, 200, "{}", live.body);
    assert_eq!(live.json()["closed"], true);
    wrangler(&[
        "d1",
        "execute",
        "DB",
        "--command",
        "UPDATE live_releases SET created_at_ms = created_at_ms - 120000",
    ]);
    let all = http("GET", "/v1/live", true, None, None).json();
    let apps = all["apps"].as_array().expect("apps");
    let now = apps.iter().find(|app| app["title"] == "Tally");
    let now = now.expect("the app");
    assert_eq!(
        (&now["state"], &now["server"]),
        (&json!("live"), &json!(true)),
        "{now}"
    );
    {
        let cloud = cloud.lock().expect("lock");
        let (_, server) = &cloud.scripts["laelaps-server-tally"].versions[0];
        assert!(!cloud.scripts["laelaps-server-tally"].open);
        assert!(
            server["modules"]
                .as_array()
                .expect("modules")
                .contains(&json!(["index_bg.wasm", "application/wasm"])),
            "{server}"
        );
    }

    // Who gets in is decided here (APP-010): a change of somebody's address goes by the hub to the desk, and
    // from there to Cloudflare. Once it has the list, whoever is on it and isn't here goes.
    let list = json!([{ "email": { "email": "ann@example.com" } }]);
    cloud.lock().expect("lock").people = list.clone();
    let members = http("GET", "/v1/members", true, None, None).json();
    for member in members["members"].as_array().expect("members") {
        let path = format!(
            "/v1/members/{}/email",
            member["user_id"].as_str().expect("id")
        );
        let body = json!({ "email": "Ann@Example.com" });
        let reply = http("PUT", &path, true, None, Some(&body));
        assert_eq!(reply.status, 200, "{}", reply.body);
    }
    assert_eq!(cloud.lock().expect("lock").ended, 0);
    cloud.lock().expect("lock").people =
        json!([list[0], { "email": { "email": "gone@example.com" } }]);
    let people = http("POST", "/v1/live/people", true, None, None).json();
    {
        let cloud = cloud.lock().expect("lock");
        assert_eq!((&cloud.people, cloud.ended > 0), (&list, true));
    }
    assert_eq!(
        people,
        json!({ "set_up": true, "managed": true, "in_step": true, "words": null })
    );
    // The desk's own door for that is the hub's alone.
    let inside = http("POST", "/internal/apps/people", true, None, None);
    assert_eq!(inside.status, 404);

    // An app of files alone goes live for the people on the list, and is opened to everybody later.
    let thread = unique("th", "door");
    init_thread(&thread, &unique("mch", "door"));
    let page = put_view(&thread, 9, "<!doctype html><p>door");
    let sql = format!("UPDATE app_views SET title = 'Door' WHERE id = '{page}'");
    wrangler(&["d1", "execute", "DB", "--command", &sql]);
    let live = press(&page, json!({ "signed_in": true, "instead_of": null }));
    assert_eq!(live.status, 200, "{}", live.body);
    assert_eq!(live.json()["closed"], true);
    let turn = |app: &Value, what: &str, body: Value| {
        let path = format!("/v1/live/{}/{what}", app["id"].as_str().expect("id"));
        let reply = http("POST", &path, true, None, Some(&body));
        assert_eq!(reply.status, 200, "{}", reply.body);
        reply.json()
    };
    let open = turn(
        &live.json(),
        "door",
        json!({ "everyone": true, "instead_of": 1 }),
    );
    assert_eq!(open["failed"], Value::Null, "{open}");
    {
        let cloud = cloud.lock().expect("lock");
        let worker = &cloud.rules[0]["destinations"][0]["worker_id"];
        assert_eq!((cloud.rules.len(), worker), (1, &json!("tag-door")));
    }
    turn(&open, "door", json!({ "everyone": false, "instead_of": 1 }));
    assert!(cloud.lock().expect("lock").rules.is_empty());

    // What the app with a server kept is deleted once it is off the internet.
    let path = format!("/v1/live/{}/wipe", now["id"].as_str().expect("id"));
    let refused = http("POST", &path, true, None, Some(&json!({ "yes": true })));
    assert_eq!(refused.json()["error"], "still_live", "{}", refused.body);
    turn(now, "off", json!({}));
    let gone = turn(now, "wipe", json!({ "yes": true }));
    assert_eq!(gone["kept"], false, "{gone}");
    let cloud = cloud.lock().expect("lock");
    assert!(!cloud.scripts.contains_key("laelaps-server-tally"));
}
