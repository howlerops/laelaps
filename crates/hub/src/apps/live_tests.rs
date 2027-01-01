//! APP-004: apps going live, against a stand-in that keeps versions, deployments and addresses the way
//! Cloudflare's API does.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::cloudflare::{ADDRESS, API, Account, Body, Call, Host, Page, SignIn, form};
use super::folder;
use super::live::{self, Yes};
use super::views;
use crate::attachments::store::MemoryBlobs;
use crate::auth::Principal;
use crate::auth::test_db::{Fake, T0, block_on, seed_org};
use crate::db::{Db, Role};
use crate::threads::ApiError;

/// The account's token here.
const KEY: &str = "cfat-the-key-of-the-apps";

type Files = BTreeMap<String, (String, Vec<u8>)>;

/// One version of a Worker: its files, its modules, and what else was said of it.
#[derive(Default, Clone)]
pub(super) struct Version {
    files: Files,
    modules: Files,
    metadata: Value,
}

/// Where Cloudflare sends a stranger who has to sign in first.
fn login(team: &str, aud: &str) -> String {
    format!(
        "https://{team}.cloudflareaccess.com/cdn-cgi/access/login/x.workers.dev?kid={aud}&redirect_url=%2F&meta=e30"
    )
}

#[derive(Default)]
pub(super) struct Script {
    pub(super) versions: Vec<Version>,
    deployed: usize,
    pub(super) open: bool,
    previews: bool,
}

#[derive(Default)]
pub(super) struct Cloud {
    pub(super) scripts: BTreeMap<String, Script>,
    /// Files by their hash, with the type they first came with.
    stored: BTreeMap<String, (String, Vec<u8>)>,
    manifests: Vec<Value>,
    pub(super) calls: Vec<String>,
    /// The next call whose line has these words answers so: `None` does it, but the answer is lost.
    pub(super) fault: Option<(&'static str, Option<u16>)>,
    /// Nothing is answered any more, though it is done.
    dark: bool,
    /// What else happens here while the call whose line has these words is on its way.
    pub(super) meanwhile: Option<(&'static str, &'static str)>,
    /// How many looks at a public page still get what was there before.
    pub(super) slow: usize,
    urls: Vec<String>,
    /// Where the account's sign-in sends a stranger, and the Workers that it lets everybody into.
    sign_in: Option<String>,
    pub(super) everyone: Vec<String>,
    /// The rules about who gets in, where the key may change them, and the one policy that is a list.
    pub(super) rules: Option<Vec<Value>>,
    /// The key may not any more, and they are as they were.
    pub(super) refused: bool,
    pub(super) list: Value,
    /// How often all sign-ins were ended.
    pub(super) ended: usize,
}

pub(super) struct Stand(RefCell<Cloud>, Rc<Fake>);

impl Cloud {
    fn answer(&mut self, method: &str, path: &str, call: &Call) -> (u16, Value) {
        let ok = |result: Value| (200, json!({ "success": true, "result": result }));
        let none = (404, json!({ "errors": [{ "code": 10007 }] }));
        let parts: Vec<&str> = path.split('/').collect();
        match (method, parts.as_slice()) {
            ("GET", ["subdomain"]) => ok(json!({ "subdomain": "our-apps" })),
            ("GET", ["scripts"]) => ok(self
                .scripts
                .keys()
                .map(|name| json!({ "id": name, "tag": format!("tag-{name}") }))
                .collect()),
            ("POST", ["scripts", _, "assets-upload-session"]) => {
                let Body::Json(body) = &call.body else {
                    panic!("a manifest")
                };
                let manifest = body["manifest"].as_object().expect("manifest");
                for (path, file) in manifest {
                    assert!(path.starts_with('/'), "{path}");
                    let hash = file["hash"].as_str().expect("hash");
                    assert!(hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
                }
                let missing: Vec<&str> = manifest
                    .values()
                    .map(|file| file["hash"].as_str().expect("hash"))
                    .filter(|hash| !self.stored.contains_key(*hash))
                    .collect();
                // Two to a bucket, so an app of some files has several.
                let buckets: Vec<Vec<&str>> = missing.chunks(2).map(<[&str]>::to_vec).collect();
                self.manifests.push(body["manifest"].clone());
                let jwt = format!("set-{}-{}", self.manifests.len() - 1, missing.len());
                ok(json!({ "jwt": jwt, "buckets": buckets }))
            }
            ("POST", ["assets", "upload?base64=true"]) => {
                let set = call.bearer.strip_prefix("set-").expect("the set's token");
                let n: usize = set.split('-').next().expect("n").parse().expect("n");
                let Body::Form(parts) = &call.body else {
                    panic!("files")
                };
                for part in parts {
                    let bytes = STANDARD.decode(&part.bytes).expect("base64");
                    self.stored
                        .insert(part.name.clone(), (part.kind.clone(), bytes));
                }
                let whole = self.manifests[n].as_object().expect("manifest");
                let whole = whole.values().all(|file| {
                    self.stored
                        .contains_key(file["hash"].as_str().expect("hash"))
                });
                ok(if whole {
                    json!({ "jwt": format!("whole-{n}") })
                } else {
                    json!({})
                })
            }
            ("PUT", ["scripts", name]) => {
                let version = self.version(call);
                assert!(
                    !self.scripts.get(*name).is_some_and(|script| {
                        script
                            .versions
                            .iter()
                            .any(|one| one.metadata["migrations"] != Value::Null)
                    }),
                    "Cloudflare takes a class once"
                );
                let script = self.scripts.entry((*name).to_owned()).or_default();
                script.versions.push(version);
                script.deployed = script.versions.len() - 1;
                ok(json!({ "id": name }))
            }
            ("POST", ["scripts", name, "versions"]) => {
                let version = self.version(call);
                assert_eq!(version.metadata.get("migrations"), None);
                let Some(script) = self.scripts.get_mut(*name) else {
                    return none;
                };
                script.versions.push(version);
                ok(json!({ "id": format!("v{}", script.versions.len() - 1) }))
            }
            ("GET", ["scripts", name, "deployments"]) => match self.scripts.get(*name) {
                Some(script) => ok(json!({ "deployments": [{ "versions": [
                    { "version_id": format!("v{}", script.deployed), "percentage": 100 }] }] })),
                None => none,
            },
            ("POST", ["scripts", name, "deployments"]) => {
                let Body::Json(body) = &call.body else {
                    panic!("a deployment")
                };
                let id = body["versions"][0]["version_id"].as_str().expect("id");
                let n: usize = id[1..].parse().expect("n");
                match self.scripts.get_mut(*name) {
                    Some(script) if n < script.versions.len() => {
                        script.deployed = n;
                        ok(json!({}))
                    }
                    _ => none,
                }
            }
            ("POST", ["scripts", name, "subdomain"]) => {
                let Body::Json(body) = &call.body else {
                    panic!("a switch")
                };
                let Some(script) = self.scripts.get_mut(*name) else {
                    return none;
                };
                script.open = body["enabled"] == true;
                script.previews = body["previews_enabled"] != false;
                ok(json!({}))
            }
            ("GET", ["scripts", name, "subdomain"]) => match self.scripts.get(*name) {
                Some(script) => ok(json!({ "enabled": script.open })),
                None => none,
            },
            ("DELETE", ["scripts", name]) => {
                let name = name.strip_suffix("?force=true").expect("by force");
                assert!(name.starts_with("laelaps-server-"), "{name}");
                match self.scripts.remove(name) {
                    Some(_) => ok(Value::Null),
                    None => none,
                }
            }
            _ => panic!("{method} {path}"),
        }
    }

    /// Who gets in: the rules, and the list.
    fn gate(&mut self, method: &str, path: &str, call: &Call) -> (u16, Value) {
        let ok = |result: Value| (200, json!({ "success": true, "result": result }));
        let Some(rules) = self.rules.as_mut().filter(|_| !self.refused) else {
            // Cloudflare shows a key what it may see, which is nothing then, and refuses the rest.
            return match (method, path.starts_with("apps?")) {
                ("GET", true) => ok(json!([])),
                _ => (403, json!({ "errors": [{ "code": 10000 }] })),
            };
        };
        let body = match &call.body {
            Body::Json(body) => body.clone(),
            _ => Value::Null,
        };
        match (method, path.split('/').collect::<Vec<_>>().as_slice()) {
            ("GET", ["apps?per_page=50&page=1"]) => ok(rules.clone().into()),
            ("GET", ["apps?per_page=50&page=2"]) => ok(json!([])),
            ("GET", ["policies", "pol_list"]) => ok(self.list.clone()),
            ("PUT", ["policies", "pol_list"]) => {
                // Cloudflare takes the place of all of it, and keeps what is its own.
                assert_eq!(body.get("id"), None);
                self.list = body;
                self.list["id"] = "pol_list".into();
                self.list["reusable"] = true.into();
                ok(self.list.clone())
            }
            ("POST", ["apps", "app_all", "revoke_tokens"]) => {
                self.ended += 1;
                ok(json!({}))
            }
            ("POST", ["apps"]) => {
                let mut rule = body;
                rule["id"] = format!("app_{}", rules.len()).into();
                rules.push(rule.clone());
                ok(rule)
            }
            ("DELETE", ["apps", id]) => {
                assert_ne!(*id, "app_all");
                rules.retain(|rule| rule["id"] != **id);
                ok(json!({ "id": id }))
            }
            _ => panic!("{method} {path}"),
        }
    }

    /// Whether a rule lets everybody into the Worker.
    fn lets_all_into(&self, name: &str) -> bool {
        let tag = format!("tag-{name}");
        let for_it = |rule: &&Value| {
            rule["destinations"][0]["worker_id"] == *tag
                && rule["policies"][0]["decision"] == "bypass"
        };
        self.rules.iter().flatten().any(|rule| for_it(&rule))
    }

    /// What an upload makes: its files, by their token, and its modules.
    fn version(&self, call: &Call) -> Version {
        let Body::Form(parts) = &call.body else {
            panic!("a form")
        };
        assert_eq!(parts[0].name, "metadata");
        let metadata: Value = serde_json::from_slice(&parts[0].bytes).expect("json");
        let modules: Files = parts[1..]
            .iter()
            .map(|part| (part.name.clone(), (part.kind.clone(), part.bytes.clone())))
            .collect();
        // A Worker has a main module among its modules, or neither.
        match metadata["main_module"].as_str() {
            Some(main) => assert!(modules.contains_key(main), "{main}"),
            None => assert!(modules.is_empty()),
        }
        // What it binds has to be there.
        for binding in metadata["bindings"].as_array().into_iter().flatten() {
            if let Some(script) = binding["script_name"].as_str() {
                let there = &self.scripts[script].versions[0].metadata;
                assert_eq!(there["migrations"]["new_sqlite_classes"], json!(["App"]));
            }
        }
        let files = match metadata["assets"]["jwt"].as_str() {
            Some(jwt) => self.files(jwt),
            None => Files::new(),
        };
        Version {
            files,
            modules,
            metadata,
        }
    }

    fn files(&self, jwt: &str) -> Files {
        let n: usize = jwt
            .strip_prefix("whole-")
            .or_else(|| jwt.strip_prefix("set-").and_then(|s| s.strip_suffix("-0")))
            .expect("the token of a whole set")
            .parse()
            .expect("n");
        let manifest = self.manifests[n].as_object().expect("manifest");
        manifest
            .iter()
            .map(|(path, file)| {
                let hash = file["hash"].as_str().expect("hash");
                (path.clone(), self.stored[hash].clone())
            })
            .collect()
    }
}

impl Host for Stand {
    async fn call(&self, call: Call) -> Result<(u16, Value), String> {
        let mut cloud = self.0.borrow_mut();
        let own = format!("{API}/accounts/acc_1/");
        let path = call.url.strip_prefix(&own).expect("our account");
        let path = path.strip_prefix("workers/").unwrap_or(path).to_owned();
        if !path.starts_with("assets/") {
            assert_eq!(call.bearer, KEY);
        }
        let line = format!("{} {path}", call.method);
        cloud.calls.push(line.clone());
        if let Some((_, sql)) = cloud.meanwhile.filter(|(words, _)| line.contains(words)) {
            cloud.meanwhile = None;
            block_on(self.1.execute(sql, &[])).expect("meanwhile");
        }
        let fault = cloud.fault.filter(|(words, _)| line.contains(words));
        if fault.is_some() {
            cloud.fault = None;
        }
        if let Some((_, Some(status))) = fault {
            return Ok((status, json!({ "errors": [{ "code": 10021 }] })));
        }
        let answer = match path.strip_prefix("access/") {
            Some(path) => cloud.gate(call.method, path, &call),
            None => cloud.answer(call.method, &path, &call),
        };
        if fault.is_some() || cloud.dark {
            return Err(format!("the line broke: {} {}", call.url, call.bearer));
        }
        Ok(answer)
    }

    async fn page(&self, url: &str) -> Result<Page, String> {
        let mut cloud = self.0.borrow_mut();
        cloud.urls.push(url.to_owned());
        let page = |status, text: &str, location| Page {
            status,
            kind: "text/html".to_owned(),
            location,
            bytes: text.as_bytes().to_vec(),
        };
        let nothing = || page(404, "There is nothing here yet", None);
        let rest = url.strip_prefix("https://").expect("https");
        let (host, path) = rest.split_once('/').expect("a path");
        let path = path.split('?').next().unwrap_or_default();
        let name = host.strip_suffix(".our-apps.workers.dev").expect("a host");
        if cloud.slow > 0 {
            cloud.slow -= 1;
            return Ok(nothing());
        }
        let Some(script) = cloud.scripts.get(name).filter(|script| script.open) else {
            return Ok(nothing());
        };
        if let Some(to) = &cloud.sign_in
            && !cloud.everyone.iter().any(|one| one == name)
            && !cloud.lets_all_into(name)
        {
            return Ok(page(302, "", Some(to.clone())));
        }
        let version = &script.versions[script.deployed];
        if version.metadata["bindings"] != Value::Null {
            return Ok(page(403, "This app is closed.", None));
        }
        if version.files.is_empty() {
            return Ok(page(200, "Nothing is here.", None));
        }
        let path = if path.is_empty() { "index.html" } else { path };
        let path = path.replace("%20", " ");
        let (kind, bytes) = &version.files[&format!("/{path}")];
        Ok(Page {
            status: 200,
            kind: kind.clone(),
            location: None,
            bytes: bytes.clone(),
        })
    }
}

pub(super) struct World {
    pub(super) db: Rc<Fake>,
    pub(super) blobs: MemoryBlobs,
    pub(super) ann: Principal,
    pub(super) account: Account<Stand>,
}

impl World {
    pub(super) fn new() -> Self {
        let db = Rc::new(Fake::new());
        let ann = seed_org(&db, "org_1", "usr_ann");
        Self {
            db: Rc::clone(&db),
            blobs: MemoryBlobs::new(),
            ann,
            account: Account {
                host: Stand(RefCell::default(), db),
                api: API.to_owned(),
                id: "acc_1".to_owned(),
                token: KEY.to_owned(),
                address: ADDRESS.to_owned(),
            },
        }
    }

    pub(super) fn cloud(&self) -> std::cell::RefMut<'_, Cloud> {
        self.account.host.0.borrow_mut()
    }

    /// A task shows an app; answers the view's id.
    pub(super) fn show(&self, place: &str, title: &str, page: &str) -> String {
        let file = |path: &str, text: &str| folder::File {
            path: path.to_owned(),
            bytes: text.as_bytes().to_vec(),
        };
        let app = folder::App {
            place: String::new(),
            files: vec![
                file("index.html", page),
                file("my app.js", "go()"),
                file("more.js", "more()"),
                file("sort.wasm", "\0asm"),
                file("help.html", "help"),
            ],
            commit: None,
            changed: false,
            server: Vec::new(),
        };
        let on = views::Showing {
            thread_id: "th_1",
            person: &self.ann,
            agent: None,
            place,
            title,
            now_ms: T0,
        };
        block_on(views::show(&*self.db, &self.blobs, &on, app)).expect("show");
        let sql = "SELECT id FROM app_views ORDER BY seq DESC LIMIT 1";
        let rows = block_on(self.db.query(sql, &[])).expect("id");
        rows[0]["id"].as_str().expect("id").to_owned()
    }

    /// A task shows an app with a server, which says `words`.
    pub(super) fn serve(&self, page: &str, words: &str) -> String {
        let view = self.show("ann/bars:dist", "Bars", page);
        let index = format!(
            "import {{ connect }} from \"cloudflare:sockets\"; import x from './index_bg.wasm'; \
             export class App {{ say = '{words}' }}"
        );
        use crate::attachments::store::Blobs as _;
        for (n, bytes) in [index.into_bytes(), b"\0asm".to_vec()]
            .into_iter()
            .enumerate()
        {
            let key = format!("apps/org_1/{view}/server/{n}");
            block_on(self.blobs.put(&key, bytes, "x")).expect("put");
        }
        let sql = format!(
            "UPDATE app_views SET server = '[\"index.js\",\"index_bg.wasm\"]' WHERE id = '{view}'"
        );
        block_on(self.db.execute(&sql, &[])).expect("server");
        view
    }

    /// The account's sign-in is on, and Laelaps has seen that before.
    pub(super) fn closed(&self) {
        self.cloud().sign_in = Some(login("ours", &"a".repeat(64)));
        let door = Script {
            versions: vec![Version::default()],
            open: true,
            ..Script::default()
        };
        self.cloud().scripts.insert("laelaps-door".to_owned(), door);
    }

    pub(super) fn ship(
        &self,
        view: &str,
        instead_of: Option<i64>,
        now: i64,
    ) -> Result<Value, ApiError> {
        self.press(view, (true, false), instead_of, now)
    }

    /// The yes to an app that keeps things, for the people who sign in.
    pub(super) fn ship_closed(
        &self,
        view: &str,
        was: Option<i64>,
        now: i64,
    ) -> Result<Value, ApiError> {
        self.press(view, (false, true), was, now)
    }

    pub(super) fn press(
        &self,
        view: &str,
        (public, signed_in): (bool, bool),
        instead_of: Option<i64>,
        now: i64,
    ) -> Result<Value, ApiError> {
        let yes = Yes {
            public,
            signed_in,
            instead_of,
            was_closed: true,
        };
        block_on(live::ship(
            &*self.db,
            &self.blobs,
            &self.account,
            &self.ann,
            (view, yes),
            now,
        ))
    }

    pub(super) fn look(&self, view: &str, now: i64) -> Value {
        let sql = format!("SELECT place FROM app_views WHERE id = '{view}'");
        let rows = block_on(self.db.query(&sql, &[])).expect("place");
        let place = rows[0]["place"].as_str().expect("place");
        block_on(live::at_place(
            &*self.db,
            &self.account,
            "org_1",
            place,
            now,
        ))
        .expect("look")
    }

    /// As if all of it was put there some minutes earlier, so that no address is new any more.
    pub(super) fn later(&self) {
        let sql = "UPDATE live_releases SET created_at_ms = created_at_ms - 200000";
        block_on(self.db.execute(sql, &[])).expect("later");
    }

    pub(super) fn undo(&self, app: &Value, to: i64, now: i64) -> Result<Value, ApiError> {
        let id = app["id"].as_str().expect("id");
        block_on(live::undo(
            &*self.db,
            &self.account,
            &self.ann,
            (id, to),
            now,
        ))
    }

    pub(super) fn off(&self, app: &Value, now: i64) -> Result<Value, ApiError> {
        let id = app["id"].as_str().expect("id");
        block_on(live::off(&*self.db, &self.account, &self.ann, id, now))
    }

    pub(super) fn front(&self, name: &str) -> Option<String> {
        let cloud = self.cloud();
        let script = cloud.scripts.get(name).filter(|script| script.open)?;
        assert!(!script.previews, "a version has an address of its own");
        let (_, bytes) = &script.versions[script.deployed].files["/index.html"];
        Some(String::from_utf8(bytes.clone()).expect("text"))
    }
}

#[test]
fn an_app_goes_live_as_people_tried_it_and_counts_once_its_page_answers() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Sorting visualizer!", "one");
    assert_eq!(w.look(&one, T0), Value::Null);
    // "Nothing here yet", for two looks.
    w.cloud().slow = 2;
    let live = w.ship(&one, None, T0).expect("ship");
    assert_eq!(
        live["url"],
        "https://sorting-visualizer.our-apps.workers.dev"
    );
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("checking"), &json!(1))
    );
    // The address is new, and one good answer says little about it: nobody asks for two minutes.
    let live = w.look(&one, T0 + 119_000);
    assert_eq!(
        (&live["state"], &live["new_address"], &live["late"]),
        (&json!("checking"), &json!(true), &json!(false))
    );
    assert!(w.cloud().urls.is_empty());
    for (after, late) in [(120_000, false), (241_000, true)] {
        let live = w.look(&one, T0 + after);
        assert_eq!(
            (&live["state"], &live["new_address"], &live["late"]),
            (&json!("checking"), &json!(false), &json!(late))
        );
    }
    let live = w.look(&one, T0 + 242_000);
    assert_eq!(
        (&live["state"], &live["undo"]),
        (&json!("live"), &Value::Null)
    );
    assert_eq!(live["view_id"], *one);
    assert_eq!(w.front("sorting-visualizer").as_deref(), Some("one"));
    let cloud = w.cloud();
    let files = &cloud.scripts["sorting-visualizer"].versions[0].files;
    assert_eq!(
        files["/sort.wasm"],
        ("application/wasm".to_owned(), b"\0asm".to_vec())
    );
    assert_eq!(files["/my app.js"].0, "text/javascript; charset=utf-8");
    // The page was opened anew each time, and with it the largest file and one of each other type.
    let last: Vec<&str> = cloud.urls[cloud.urls.len() - 3..]
        .iter()
        .map(|url| url.split('?').next().expect("path"))
        .collect();
    let at = "https://sorting-visualizer.our-apps.workers.dev";
    assert_eq!(
        last,
        [
            format!("{at}/"),
            format!("{at}/more.js"),
            format!("{at}/sort.wasm")
        ]
    );
}

#[test]
fn an_update_keeps_the_address_and_an_undo_brings_the_one_before_back() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    // Another task, the same app: only what changed is uploaded.
    let two = w.show("ann/bars:dist", "Better bars", "two");
    assert_eq!(w.look(&two, T0)["version"], 1);
    w.later();
    let live = w.ship(&two, Some(1), T0 + 1).expect("ship");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(2))
    );
    assert_eq!(live["url"], "https://bars.our-apps.workers.dev");
    assert_eq!(live["title"], "Better bars");
    assert_eq!(live["undo"]["version"], 1);
    assert_eq!(w.front("bars").as_deref(), Some("two"));
    assert_eq!(w.cloud().stored.len(), 6);
    assert_eq!(
        w.ship(&two, Some(2), T0 + 2).unwrap_err().code,
        "already_live"
    );

    // Back, and forth again.
    assert_eq!(w.undo(&live, 2, T0 + 3).unwrap_err().code, "changed");
    let live = w.undo(&live, 1, T0 + 3).expect("undo");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(1))
    );
    assert_eq!(live["view_id"], *one);
    assert_eq!(w.front("bars").as_deref(), Some("one"));
    let live = w.undo(&live, 2, T0 + 4).expect("redo");
    assert_eq!(w.front("bars").as_deref(), Some("two"));

    // Off, and on again.
    let live = w.off(&live, T0 + 5).expect("off");
    assert_eq!((&live["state"], w.front("bars")), (&json!("off"), None));
    assert_eq!(w.off(&live, T0 + 5).unwrap_err().code, "not_live");
    // The address is new again.
    let live = w.undo(&live, 2, T0 + 6).expect("on");
    assert_eq!(
        (&live["state"], &live["undo"]["version"]),
        (&json!("checking"), &json!(1))
    );
    // An update meanwhile makes it no older, and no newer.
    let live = w.undo(&live, 1, T0 + 60_000).expect("undo");
    assert_eq!(live["state"], "checking");
    assert_eq!(w.look(&two, T0 + 120_005)["new_address"], true);
    assert_eq!(w.look(&two, T0 + 120_006)["state"], "live");
    w.undo(&live, 2, T0 + 120_007).expect("redo");
    assert_eq!(w.front("bars").as_deref(), Some("two"));
    let all = block_on(live::list(&*w.db, &w.account, &w.ann, T0 + 7)).expect("list");
    assert_eq!(all["apps"].as_array().map(Vec::len), Some(1));
}

#[test]
fn nothing_goes_live_without_a_persons_yes_to_that() {
    let mut w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    let no = Yes {
        public: false,
        signed_in: false,
        instead_of: None,
        was_closed: false,
    };
    let sent = live::ship(&*w.db, &w.blobs, &w.account, &w.ann, (&one, no), T0);
    assert_eq!(block_on(sent).unwrap_err().status, 400);
    // What they saw live is what they replace.
    assert_eq!(w.ship(&one, Some(3), T0).unwrap_err().code, "changed");
    assert_eq!(w.ship("apv_none", None, T0).unwrap_err().status, 404);
    w.ann.role = Role::Viewer;
    assert_eq!(w.ship(&one, None, T0).unwrap_err().status, 403);
    w.ann.role = Role::Member;
    w.ann.org_id = "org_2".to_owned();
    assert_eq!(w.ship(&one, None, T0).unwrap_err().status, 404);
    assert!(w.cloud().scripts.is_empty() && w.cloud().calls.is_empty());
    w.ann.org_id = "org_1".to_owned();
    // A key that nobody knew as one when the app was shown.
    let sql = "SELECT id FROM app_views";
    let id = block_on(w.db.query(sql, &[])).expect("id")[0]["id"].clone();
    let key = format!("apps/org_1/{}/2", id.as_str().expect("id"));
    let secret = format!("const k = \"sk-ant-api03-{}\"", "a1B2".repeat(12));
    use crate::attachments::store::Blobs as _;
    block_on(w.blobs.put(&key, secret.into_bytes(), "text/javascript")).expect("put");
    let error = w.ship(&one, None, T0).unwrap_err();
    assert!(error.code == "private" && error.message.contains("has a key or a token"));
    assert!(w.cloud().calls.is_empty());
}

/// What the server of the app answers with now, by its code.
fn says(w: &World) -> String {
    let cloud = w.cloud();
    let script = &cloud.scripts["laelaps-server-bars"];
    assert!(!script.open, "the app's code has an address of its own");
    let (kind, bytes) = &script.versions[script.deployed].modules["index.js"];
    assert_eq!(kind, "application/javascript+module");
    let text = String::from_utf8(bytes.clone()).expect("text");
    let (_, rest) = text.split_once("say = '").expect("words");
    rest.split('\'').next().expect("words").to_owned()
}

#[test]
fn an_app_with_a_server_goes_live_for_those_who_sign_in_alone() {
    let w = World::new();
    w.closed();
    let one = w.serve("<p>one", "one");
    // The yes to an address that anybody can open is no yes to this, and the reverse.
    assert_eq!(w.ship(&one, None, T0).unwrap_err().status, 400);
    let files = w.show("ann/other:dist", "Other", "x");
    assert_eq!(w.ship_closed(&files, None, T0).unwrap_err().status, 400);
    assert!(w.cloud().calls.is_empty());

    let live = w.ship_closed(&one, None, T0).expect("ship");
    assert_eq!(live["url"], "https://bars.our-apps.workers.dev");
    assert_eq!(
        (&live["state"], &live["closed"], &live["server"]),
        (&json!("checking"), &json!(true), &json!(true))
    );
    {
        let cloud = w.cloud();
        // At the address: our own front, which has the files and knows whose sign-in counts.
        let front = &cloud.scripts["bars"].versions[0];
        assert_eq!(front.metadata["assets"]["config"]["run_worker_first"], true);
        let bindings = front.metadata["bindings"].to_string();
        for part in [
            "laelaps-server-bars",
            "ours.cloudflareaccess.com",
            &"a".repeat(64),
        ] {
            assert!(bindings.contains(part), "{bindings}");
        }
        assert_eq!(front.modules.keys().collect::<Vec<_>>(), ["laelaps.js"]);
        let code = String::from_utf8_lossy(&front.modules["laelaps.js"].1);
        assert!(code.contains("cf-access-jwt-assertion"));
        // Without one: the app's code, after the module that takes its ways out.
        let server = &cloud.scripts["laelaps-server-bars"].versions[0];
        let names: Vec<&String> = server.modules.keys().collect();
        assert_eq!(
            names,
            [
                "index.js",
                "index_bg.wasm",
                "laelaps-sealed.js",
                "laelaps.js"
            ]
        );
        assert_eq!(server.modules["index_bg.wasm"].0, "application/wasm");
        let code = String::from_utf8_lossy(&server.modules["index.js"].1);
        assert!(!code.contains("cloudflare:sockets") && code.contains("./laelaps-sealed.js"));
        assert_eq!(server.metadata.get("bindings"), None);
    }
    w.later();
    let live = w.look(&one, T0);
    assert_eq!(
        (&live["state"], &live["closed"]),
        (&json!("live"), &json!(true))
    );

    // An update is a version of both, and no new class: what people saved stays where it is.
    let two = w.serve("<p>two", "two");
    let live = w.ship_closed(&two, Some(1), T0 + 1).expect("update");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(2))
    );
    assert_eq!(
        (w.front("bars").as_deref(), &*says(&w)),
        (Some("<p>two"), "two")
    );
    // Undo puts back both, and forth again.
    let live = w.undo(&live, 1, T0 + 2).expect("undo");
    assert_eq!(
        (w.front("bars").as_deref(), &*says(&w)),
        (Some("<p>one"), "one")
    );
    assert_eq!(live["closed"], true);
    let live = w.undo(&live, 2, T0 + 3).expect("redo");
    assert_eq!(says(&w), "two");
    // Off, its address is gone and its server still there, with what it has; then it is back.
    let live = w.off(&live, T0 + 4).expect("off");
    assert_eq!((&live["state"], w.front("bars")), (&json!("off"), None));
    assert_eq!(says(&w), "two");
    w.undo(&live, 2, T0 + 5).expect("on");
    assert_eq!(w.front("bars").as_deref(), Some("<p>two"));
    let cloud = w.cloud();
    let puts: Vec<&String> = cloud
        .calls
        .iter()
        .filter(|c| c.starts_with("PUT "))
        .collect();
    assert_eq!(
        puts,
        ["PUT scripts/laelaps-server-bars", "PUT scripts/bars"]
    );
}

#[test]
fn it_goes_nowhere_while_strangers_would_get_in() {
    let w = World::new();
    let one = w.serve("<p>one", "one");
    let nothing_sent = |w: &World| {
        assert!(!w.cloud().scripts.keys().any(|name| name.contains("bars")));
        let sql = "SELECT 1 AS one FROM live_apps UNION SELECT 1 FROM live_asks";
        assert!(block_on(w.db.query(sql, &[])).expect("rows").is_empty());
    };
    // The first time, a Worker that has nothing shows what a new address does; that takes a moment.
    w.cloud().slow = 2;
    assert_eq!(w.ship_closed(&one, None, T0).unwrap_err().code, "door_new");
    assert_eq!(w.ship_closed(&one, None, T0).unwrap_err().code, "door_new");
    assert!(w.cloud().scripts["laelaps-door"].open);
    assert_eq!(w.cloud().scripts["laelaps-door"].versions.len(), 1);
    nothing_sent(&w);
    // It lets a stranger in, so the next app's would too.
    let refused = w.ship_closed(&one, None, T0 + 1).unwrap_err();
    assert_eq!((refused.status, refused.code), (409, "no_sign_in"));
    nothing_sent(&w);
    // Somewhere else is no sign-in, however it looks.
    for to in [
        "https://evil.example/cdn-cgi/access/login/x?kid=1",
        "https://ours.cloudflareaccess.com.evil.example/cdn-cgi/access/login/x?kid=1",
        "https://ours.cloudflareaccess.com/cdn-cgi/access/login/x?kid=short",
        "https://a/b.cloudflareaccess.com/cdn-cgi/access/login/x",
        "/login",
    ] {
        w.cloud().sign_in = Some(to.to_owned());
        assert!(w.ship_closed(&one, None, T0 + 2).is_err(), "{to}");
        nothing_sent(&w);
    }
    w.closed();
    w.ship_closed(&one, None, T0 + 3).expect("ship");

    // The sign-in was there for the look, and isn't at the app's own address: that is not live, and what
    // is there is our front, which lets nobody in.
    w.later();
    w.cloud().everyone.push("bars".to_owned());
    let live = w.look(&one, T0 + 300_000);
    assert_eq!(
        (&live["state"], &live["late"]),
        (&json!("checking"), &json!(true))
    );
    // Nor is it with the sign-in of somebody else.
    w.cloud().everyone.clear();
    w.cloud().sign_in = Some(login("ours", &"b".repeat(64)));
    assert_eq!(w.look(&one, T0 + 300_000)["state"], "checking");
    // It was set up anew: the same version goes up once more, for that one.
    w.ship_closed(&one, Some(1), T0 + 300_001).expect("again");
    assert_eq!(w.look(&one, T0 + 300_001)["state"], "live");
    let bindings = &w.cloud().scripts["bars"].versions[1].metadata["bindings"];
    assert!(bindings.to_string().contains(&"b".repeat(64)));
}

#[test]
fn an_app_that_kept_things_stays_shut_also_without_its_server() {
    let w = World::new();
    w.closed();
    let one = w.serve("<p>one", "one");
    w.ship_closed(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["state"], "live");
    // A version of files alone is no way to open it to everybody.
    let two = w.show("ann/bars:dist", "Bars", "two");
    assert_eq!(w.ship(&two, Some(1), T0 + 1).unwrap_err().status, 400);
    let live = w.ship_closed(&two, Some(1), T0 + 1).expect("update");
    assert_eq!(
        (&live["state"], &live["closed"], &live["server"]),
        (&json!("live"), &json!(true), &json!(true))
    );
    {
        let cloud = w.cloud();
        let front = &cloud.scripts["bars"].versions[1];
        assert!(front.modules.contains_key("laelaps.js"));
        assert!(
            front.metadata["bindings"]
                .to_string()
                .contains("laelaps-server-bars")
        );
    }
    assert_eq!(says(&w), "one");
    // Somebody deleted its server with all it kept: the next version makes it again.
    w.cloud().scripts.remove("laelaps-server-bars");
    let three = w.serve("<p>three", "three");
    let live = w.ship_closed(&three, Some(2), T0 + 2).expect("update");
    assert_eq!((&live["state"], &*says(&w)), (&json!("live"), "three"));
    // The sign-in was set up anew: an undo would put back a front that takes the old one alone.
    w.cloud().sign_in = Some(login("ours", &"b".repeat(64)));
    assert_eq!(
        w.undo(&live, 2, T0 + 3).unwrap_err().code,
        "sign_in_changed"
    );
    assert_eq!(w.front("bars").as_deref(), Some("<p>three"));
}

#[test]
fn a_rule_that_lets_everybody_in_is_seen_before_and_after() {
    let w = World::new();
    w.closed();
    w.cloud().everyone.push("bars".to_owned());
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["closed"], false);
    let two = w.serve("<p>two", "two");
    let refused = w.ship_closed(&two, Some(1), T0 + 1).unwrap_err();
    assert_eq!((refused.status, refused.code), (409, "open_to_all"));
    assert_eq!(w.front("bars").as_deref(), Some("one"));
    assert!(!w.cloud().scripts.contains_key("laelaps-server-bars"));
    // Another is shut when it goes live, and somebody opens it later.
    let other = w.show("ann/other:dist", "Other", "x");
    w.ship(&other, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&other, T0)["closed"], true);
    assert_eq!(w.look(&other, T0)["closed"], true);
    w.cloud().everyone.push("other".to_owned());
    let live = w.look(&other, T0);
    assert_eq!(
        (&live["state"], &live["closed"]),
        (&json!("live"), &json!(false))
    );
    // A server that was left behind has another app's things in it: its name is taken.
    w.cloud()
        .scripts
        .insert("laelaps-server-new".to_owned(), Script::default());
    let new = w.show("ann/new:dist", "New", "x");
    let live = w.ship(&new, None, T0).expect("ship");
    assert_eq!(live["url"], "https://new-2.our-apps.workers.dev");
}

#[test]
fn an_app_of_files_alone_says_who_can_open_it() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["closed"], false);
    // From now on a new app is for those who sign in, and this one has a rule of its own.
    w.closed();
    w.cloud().everyone.push("bars".to_owned());
    let two = w.show("ann/bars:dist", "Bars", "two");
    let live = w.ship(&two, Some(1), T0 + 1).expect("update");
    assert_eq!(
        (&live["state"], &live["closed"], &live["server"]),
        (&json!("live"), &json!(false), &json!(false))
    );
    let other = w.show("ann/other:dist", "Other", "x");
    w.ship(&other, None, T0 + 1).expect("ship");
    w.later();
    let live = w.look(&other, T0 + 1);
    assert_eq!(
        (&live["state"], &live["closed"]),
        (&json!("live"), &json!(true))
    );
}

#[test]
fn a_live_app_that_gets_a_server_shuts_and_stays_shut_with_undo() {
    let mut w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ship");
    w.later();
    w.look(&one, T0);
    w.closed();
    for sql in [
        "INSERT INTO users (id, display_name) VALUES ('usr_bo', 'Bo')",
        "INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_bo', 'member')",
    ] {
        block_on(w.db.execute(sql, &[])).expect("person");
    }
    // It starts to keep what people save, so the first time takes two.
    let two = w.serve("<p>two", "two");
    w.ship_closed(&two, Some(1), T0 + 1).expect("ask");
    // An update meanwhile answers another question, and leaves that one.
    let file = w.show("ann/bars:dist", "Bars", "three");
    let live = w.ship(&file, Some(1), T0 + 1).expect("update");
    assert_eq!(live["asked"]["view_id"], *two);
    w.undo(&live, 1, T0 + 1).expect("undo");
    let asked = w.ship_closed(&two, Some(1), T0 + 1).expect("ask");
    assert_eq!(
        (
            &asked["state"],
            &asked["version"],
            &asked["asked"]["server"]
        ),
        (&json!("live"), &json!(1), &json!(true))
    );
    assert_eq!(w.front("bars").as_deref(), Some("one"));
    w.ann.user_id = "usr_bo".to_owned();
    let live = w.ship_closed(&two, Some(1), T0 + 2).expect("yes");
    assert_eq!(
        (&live["state"], &live["closed"], &live["asked"]),
        (&json!("live"), &json!(true), &Value::Null)
    );
    // The next one takes one person again.
    let three = w.serve("<p>three", "three");
    let live = w.ship_closed(&three, Some(3), T0 + 3).expect("update");
    assert_eq!(live["version"], 4);
    let live = w.undo(&live, 3, T0 + 4).expect("undo");
    assert_eq!(says(&w), "two");
    // Files from before it had a server come back behind the sign-in too: nothing was opened meanwhile.
    let sql = "DELETE FROM live_releases WHERE number IN (2, 3, 5)";
    block_on(w.db.execute(sql, &[])).expect("as if they never were");
    assert_eq!(live["closed"], true);
    let live = w.undo(&live, 1, T0 + 5).expect("undo");
    assert_eq!(
        (&live["version"], &live["closed"]),
        (&json!(1), &json!(true))
    );
}

#[test]
fn a_server_that_did_not_get_there_changes_nothing() {
    let w = World::new();
    w.closed();
    let one = w.serve("<p>one", "one");
    // The Worker was made, and the answer got lost: the next try gives it a version and no second class.
    w.cloud().fault = Some(("PUT scripts/laelaps-server-bars", None));
    let live = w.ship_closed(&one, None, T0).expect("said");
    assert_eq!(live["state"], "none");
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("didn't answer")
    );
    assert_eq!(w.front("bars"), None);
    w.ship_closed(&one, None, T0 + 1).expect("ship");
    w.later();
    assert_eq!(w.look(&one, T0)["state"], "live");
    // Its page can't be deployed after its server was: what was there before is still said to be there.
    let two = w.serve("<p>two", "two");
    w.cloud().fault = Some(("POST scripts/bars/deployments", Some(400)));
    let live = w.ship_closed(&two, Some(1), T0 + 2).expect("said");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(1))
    );
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("reason 10021")
    );
    assert_eq!(
        (w.front("bars").as_deref(), &*says(&w)),
        (Some("<p>one"), "one")
    );
    // Nor can the server be put back: what people are told says so.
    w.cloud().meanwhile = Some((
        "POST scripts/bars/deployments",
        "UPDATE live_releases SET server_upload = 'v9' WHERE number = 2",
    ));
    w.cloud().fault = Some(("POST scripts/bars/deployments", Some(400)));
    let live = w.ship_closed(&two, Some(1), T0 + 2).expect("said");
    let why = live["failed"].as_str().expect("why");
    assert!(why.contains("its server may be the new one"), "{why}");
    // A key in the server's code stops it like one in its files.
    let three = w.serve("<p>x", &format!("sk-ant-api03-{}", "a1B2".repeat(12)));
    let refused = w.ship_closed(&three, Some(1), T0 + 3).unwrap_err();
    assert!(refused.code == "private" && refused.message.starts_with("index.js"));
}

#[test]
fn a_sign_in_is_read_as_cloudflare_writes_it() {
    let asked = |status, to: &str| {
        SignIn::asked(&Page {
            status,
            kind: String::new(),
            location: Some(to.to_owned()),
            bytes: Vec::new(),
        })
    };
    let to = login("laelaps-auth", &"0f".repeat(32));
    let found = asked(302, &to).expect("a sign-in");
    assert_eq!(found.team, "laelaps-auth.cloudflareaccess.com");
    assert_eq!(found.aud, "0f".repeat(32));
    assert_eq!(SignIn::from_json(&found.to_json()), Some(found));
    assert_eq!(asked(200, &to), None);
}

#[test]
fn the_first_time_takes_a_second_person_where_there_is_one() {
    let mut w = World::new();
    for (user, role) in [("usr_bo", "member"), ("usr_vi", "viewer")] {
        for sql in [
            format!("INSERT INTO users (id, display_name) VALUES ('{user}', 'Bo')"),
            format!(
                "INSERT INTO members (org_id, user_id, role) VALUES ('org_1', '{user}', '{role}')"
            ),
        ] {
            block_on(w.db.execute(&sql, &[])).expect("person");
        }
    }
    let one = w.show("ann/bars:dist", "Bars", "one");
    let two = w.show("ann/bars:dist", "Bars", "two");
    let asked = w.ship(&one, None, T0).expect("ask");
    assert_eq!(
        (&asked["state"], &asked["asked"]["by"]["id"]),
        (&json!("asked"), &json!("usr_ann"))
    );
    assert_eq!(w.look(&two, T0)["asked"]["view_id"], *one);
    // Asking twice is no second yes, nor is the yes of another to something else.
    assert_eq!(w.ship(&one, None, T0 + 1).expect("ask")["state"], "asked");
    w.ann.user_id = "usr_bo".to_owned();
    assert_eq!(
        w.ship(&two, None, T0 + 2).expect("ask")["asked"]["by"]["id"],
        "usr_bo"
    );
    assert!(w.cloud().calls.is_empty());
    // A no ends it.
    block_on(live::decline(&*w.db, &w.ann, &two)).expect("no");
    assert_eq!(w.look(&two, T0), Value::Null);
    assert_eq!(w.ship(&two, None, T0 + 3).expect("ask")["state"], "asked");
    w.ann.user_id = "usr_ann".to_owned();
    let live = w.ship(&two, None, T0 + 4).expect("yes");
    assert_eq!(live["state"], "checking");
    assert_eq!(w.front("bars").as_deref(), Some("two"));
    w.later();
    // From then on it is public, and each of them updates it.
    assert_eq!(
        w.ship(&one, Some(1), T0 + 5).expect("update")["state"],
        "live"
    );
    let left = block_on(w.db.query("SELECT 1 FROM live_asks", &[])).expect("asks");
    assert!(left.is_empty());
}

#[test]
fn an_address_is_never_taken_from_another_worker() {
    let w = World::new();
    w.cloud()
        .scripts
        .insert("bars".to_owned(), Script::default());
    let one = w.show("ann/bars:dist", "Bars", "one");
    let live = w.ship(&one, None, T0).expect("ship");
    assert_eq!(live["url"], "https://bars-2.our-apps.workers.dev");
    // Another app of the same title has one of its own; ours are nobody's.
    for (place, title, name) in [
        ("ann/other:dist", "Bars", "bars-3"),
        ("ann/hub:dist", "Laelaps desk", "app-laelaps-desk"),
        ("ann/ja:dist", "並べ替え", "app"),
        (
            "ann/long:dist",
            &"very long ".repeat(12),
            "very-long-very-long-very-long-very-long",
        ),
    ] {
        let view = w.show(place, title, "one");
        let live = w.ship(&view, None, T0).expect("ship");
        assert_eq!(live["url"], format!("https://{name}.our-apps.workers.dev"));
    }
    assert!(w.cloud().scripts["bars"].versions.is_empty());
}

#[test]
fn what_goes_wrong_on_the_way_leaves_what_was_live() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    let fault = |words, status| w.cloud().fault = Some((words, status));
    // Before the app has a row at all: said at once.
    fault("GET scripts", Some(403));
    let error = w.ship(&one, None, T0).unwrap_err();
    assert!(error.message.contains("key for apps"), "{}", error.message);
    // The first time, half way: no address answers, and it can be tried again under the same name.
    fault("POST assets", Some(400));
    let live = w.ship(&one, None, T0).expect("said");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("none"), &Value::Null)
    );
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("reason 10021")
    );
    assert_eq!(w.front("bars"), None);
    let live = w.ship(&one, None, T0 + 1).expect("ship");
    assert_eq!(
        (&live["state"], &live["failed"]),
        (&json!("checking"), &Value::Null)
    );
    assert_eq!(live["version"], 1);
    w.later();

    let two = w.show("ann/bars:dist", "Bars", "two");
    fault("versions", Some(500));
    let live = w.ship(&two, Some(1), T0 + 2).expect("said");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(1))
    );
    assert!(
        live["failed"]
            .as_str()
            .expect("why")
            .contains("didn't answer")
    );
    assert_eq!(w.front("bars").as_deref(), Some("one"));
    // It was done, and only the answer got lost.
    fault("POST scripts/bars/deployments", None);
    let live = w.ship(&two, Some(1), T0 + 3).expect("ship");
    assert_eq!(
        (&live["state"], &live["version"]),
        (&json!("live"), &json!(2))
    );
}

#[test]
fn one_that_was_cut_off_ends_by_what_is_there() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    let two = w.show("ann/bars:dist", "Bars", "two");
    let live = w.ship(&one, None, T0).expect("ship");
    let cut = |number: i64, upload: &str| {
        let sql = format!(
            "INSERT INTO live_releases (app_id, number, kind, version, state, upload, user_id, \
             created_at_ms) VALUES ('{}', {number}, 'ship', 2, 'sending', '{upload}', 'usr_ann', {T0})",
            live["id"].as_str().expect("id")
        );
        block_on(w.db.execute(&sql, &[])).expect("cut");
    };
    cut(2, "v7");
    // On its way: nobody starts another.
    assert_eq!(w.look(&one, T0 + 1000)["state"], "sending");
    assert_eq!(w.ship(&two, Some(1), T0 + 1000).unwrap_err().code, "busy");
    let after = w.look(&one, T0 + 301_000);
    assert_eq!(
        (&after["state"], &after["version"]),
        (&json!("live"), &json!(1))
    );
    assert!(after["failed"].as_str().expect("why").contains("cut off"));
    // One that comes back after it counts as cut off changes nothing.
    let sql = "SELECT COUNT(*) AS n FROM audit_log WHERE action = 'app.live'";
    assert_eq!(block_on(w.db.query(sql, &[])).expect("audit")[0]["n"], 2);
    // This one had arrived.
    cut(3, "v0");
    let after = w.look(&one, T0 + 301_000);
    assert_eq!(
        (&after["state"], &after["version"]),
        (&json!("live"), &json!(2))
    );
}

#[test]
fn a_form_is_written_as_forms_are() {
    let part = |name: &str, kind: &str, text: &str| super::cloudflare::Part {
        name: name.to_owned(),
        kind: kind.to_owned(),
        bytes: text.as_bytes().to_vec(),
    };
    let parts = [
        part("metadata", "application/json", "{}"),
        part("ab12", "application/wasm", "AGFzbQ=="),
    ];
    let (kind, bytes) = form(&parts).expect("form");
    let boundary = kind
        .strip_prefix("multipart/form-data; boundary=")
        .expect("boundary");
    assert_eq!(
        String::from_utf8(bytes).expect("text"),
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\
             Content-Type: application/json\r\n\r\n{{}}\r\n--{boundary}\r\n\
             Content-Disposition: form-data; name=\"ab12\"; filename=\"ab12\"\r\n\
             Content-Type: application/wasm\r\n\r\nAGFzbQ==\r\n--{boundary}--\r\n"
        )
    );
}

/// What the database says is public, and what is.
fn both(w: &World, view: &str, now: i64) -> (Value, Option<String>) {
    (w.look(view, now)["state"].clone(), w.front("bars"))
}

#[test]
fn an_answer_that_got_lost_is_found_out_and_never_guessed() {
    // The first time: it is public, and that is what is said.
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.cloud().fault = Some(("POST scripts/bars/subdomain", None));
    let live = w.ship(&one, None, T0).expect("ship");
    assert_eq!(live["state"], "checking");
    w.later();
    assert_eq!(both(&w, &one, T0), (json!("live"), Some("one".to_owned())));

    // The line is dead from the deploy on: nobody says how it went until it is known.
    let two = w.show("ann/bars:dist", "Bars", "two");
    w.cloud().fault = Some(("POST scripts/bars/deployments", None));
    let ship = |w: &World| {
        let sent = w.ship(&two, Some(1), T0 + 1);
        sent.expect("ship")["state"].clone()
    };
    w.cloud().dark = false;
    assert_eq!(ship(&w), "live");
    let live = w.look(&two, T0 + 2);
    w.cloud().dark = true;
    // Not even the undo's question is answered, so it hasn't begun to matter.
    let undone = w.undo(&live, 1, T0 + 3).expect("undo");
    assert_eq!(undone["state"], "sending");
    assert_eq!(w.look(&two, T0 + 400_000)["state"], "sending");
    w.cloud().dark = false;
    assert_eq!(
        both(&w, &two, T0 + 500_000),
        (json!("live"), Some("one".to_owned()))
    );

    // Off, with its answer lost, is off; and an update after it opens the address again.
    w.cloud().fault = Some(("POST scripts/bars/subdomain", None));
    let live = w.look(&two, T0 + 500_000);
    let off = w.off(&live, T0 + 500_001).expect("off");
    assert_eq!((&off["state"], w.front("bars")), (&json!("off"), None));
    assert_eq!(
        w.ship(&two, None, T0 + 500_002).expect("ship")["state"],
        "checking"
    );
    assert_eq!(w.front("bars").as_deref(), Some("two"));
}

#[test]
fn a_name_that_somebody_took_meanwhile_is_theirs() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    // It has its name here, and dies before Cloudflare hears of it.
    let sql = "INSERT INTO live_apps (id, org_id, place, name, title, url, created_at_ms) VALUES \
         ('app_1', 'org_1', 'ann/bars:dist', 'bars', 'Bars', 'https://bars.our-apps.workers.dev', 1)";
    block_on(w.db.execute(sql, &[])).expect("app");
    w.cloud()
        .scripts
        .insert("bars".to_owned(), Script::default());
    let live = w.ship(&one, None, T0).expect("ship");
    assert_eq!(live["url"], "https://bars-2.our-apps.workers.dev");
    assert!(w.cloud().scripts["bars"].versions.is_empty());
    w.later();
    assert_eq!(w.look(&one, T0)["state"], "live");
}

#[test]
fn an_ask_is_seen_beside_what_failed_and_ends_with_the_right_to_ask() {
    let mut w = World::new();
    for sql in [
        "INSERT INTO users (id, display_name) VALUES ('usr_bo', 'Bo')",
        "INSERT INTO members (org_id, user_id, role) VALUES ('org_1', 'usr_bo', 'member')",
    ] {
        block_on(w.db.execute(sql, &[])).expect("person");
    }
    let one = w.show("ann/bars:dist", "Bars", "one");
    w.ship(&one, None, T0).expect("ask");
    w.ann.user_id = "usr_bo".to_owned();
    w.cloud().fault = Some(("PUT scripts/bars", Some(400)));
    let failed = w.ship(&one, None, T0 + 1).expect("yes");
    assert!(
        failed["failed"]
            .as_str()
            .expect("why")
            .contains("reason 10021")
    );
    let two = w.show("ann/bars:dist", "Bars 2", "two");
    w.ship(&two, None, T0 + 2).expect("ask");
    let now = w.look(&two, T0 + 3);
    assert_eq!(now["state"], "asked");
    assert_eq!(
        (&now["asked"]["number"], &now["asked"]["title"]),
        (&json!(2), &json!("Bars 2"))
    );
    assert!(
        now["failed"]
            .as_str()
            .expect("why")
            .contains("reason 10021")
    );
    // Somebody who may only look by now asks for nothing.
    let sql = "UPDATE members SET role = 'viewer' WHERE user_id = 'usr_bo'";
    block_on(w.db.execute(sql, &[])).expect("role");
    assert_eq!(w.look(&two, T0 + 3)["state"], "none");
}

#[test]
fn one_that_comes_back_late_changes_nothing() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    let two = w.show("ann/bars:dist", "Bars", "two");
    w.ship(&one, None, T0).expect("ship");
    // While its files went up it was given up for cut off.
    let given_up = "UPDATE live_releases SET state = 'failed', words = 'cut off' WHERE number = 2";
    w.cloud().meanwhile = Some(("POST scripts/bars/versions", given_up));
    let live = w.ship(&two, Some(1), T0 + 1).expect("ship");
    assert_eq!(
        (&live["version"], &live["failed"]),
        (&json!(1), &json!("cut off"))
    );
    assert_eq!(w.front("bars").as_deref(), Some("one"));
    // Somebody else's release came between the look and the press.
    let theirs = "INSERT INTO live_releases (app_id, number, kind, version, state, upload, created_at_ms) \
         SELECT id, 3, 'ship', 2, 'live', 'v1', 1 FROM live_apps";
    let three = w.show("ann/bars:dist", "Bars", "three");
    block_on(w.db.execute("UPDATE live_apps SET made = 0", &[])).expect("made");
    w.cloud().scripts.remove("bars");
    w.cloud().meanwhile = Some(("GET scripts", theirs));
    let error = w.ship(&three, Some(1), T0 + 2).unwrap_err();
    assert_eq!(error.code, "changed");
}

/// What an agent's side of Laelaps holds: none of it is a person's session, so no press is made with it.
#[test]
fn only_a_persons_own_session_presses() {
    let w = World::new();
    let app = w.show("ann/bars:dist", "Bars", "one");
    let claims = fleet_mcp::token::TaskClaims {
        thread_id: "th_1".to_owned(),
        org_id: "org_1".to_owned(),
        agent_id: "agt_1".to_owned(),
        task_id: "th_1".to_owned(),
        run_id: "run_1".to_owned(),
        depth: 0,
        budget_usd: None,
        expires_ms: u64::MAX,
    };
    let machine = crate::machines::credential::new_credential().expect("machine");
    let hash = crate::auth::token::hash_token(&machine);
    let row = format!(
        "INSERT INTO machines (id, org_id, name, kind, credential_hash) \
         VALUES ('mch_1', 'org_1', 'cloud', 'sandbox', '{hash}')"
    );
    block_on(w.db.execute(&row, &[])).expect("machine");
    let held = [
        ("the computer's credential", machine.clone()),
        (
            "the same, called a session",
            machine.replacen("smm_", "smt_", 1),
        ),
        (
            "the task's token",
            fleet_mcp::token::mint(&[7; 32], &claims).expect("mint"),
        ),
        ("a view's id", app),
        ("the test person's word", "dev".to_owned()),
    ];
    for (what, secret) in held {
        let bearer = format!("Bearer {secret}");
        let known = block_on(crate::auth::authenticate(&*w.db, Some(&bearer), false));
        assert_eq!(known.map(|_| what).unwrap_err().status, 401, "{what}");
    }
    let none = block_on(crate::auth::authenticate(&*w.db, None, false));
    assert_eq!(none.map(|_| ()).unwrap_err().status, 401);
    // And the one tool that agents have for apps asks for no such thing.
    let tools = super::tools::definitions();
    let names: Vec<&Value> = tools
        .as_array()
        .expect("tools")
        .iter()
        .map(|t| &t["name"])
        .collect();
    assert_eq!(names, [&json!("app_show")]);
    assert!(w.cloud().calls.is_empty());
}

/// The key may remove a Worker, and Laelaps never does: the calls it knows are these.
#[test]
fn no_call_removes_an_app() {
    let w = World::new();
    let one = w.show("ann/bars:dist", "Bars", "one");
    let two = w.show("ann/bars:dist", "Bars", "two");
    w.ship(&one, None, T0).expect("ship");
    let live = w.ship(&two, Some(1), T0 + 1).expect("ship");
    let live = w.undo(&live, 1, T0 + 2).expect("undo");
    w.off(&live, T0 + 3).expect("off");
    let cloud = w.cloud();
    assert_eq!(cloud.scripts["bars"].versions.len(), 2);
    // Looking alone changes nothing, and each change is one of these.
    let changes: std::collections::BTreeSet<&str> = cloud
        .calls
        .iter()
        .map(String::as_str)
        .filter(|line| !line.starts_with("GET "))
        .collect();
    assert_eq!(
        changes.into_iter().collect::<Vec<_>>(),
        [
            "POST assets/upload?base64=true",
            "POST scripts/bars/assets-upload-session",
            "POST scripts/bars/deployments",
            "POST scripts/bars/subdomain",
            "POST scripts/bars/versions",
            "PUT scripts/bars",
        ]
    );
    for source in [
        include_str!("cloudflare.rs"),
        include_str!("cloudflare_net.rs"),
        include_str!("live.rs"),
    ] {
        assert!(!source.contains("\"DELETE\"") && !source.contains("Method::Delete"));
    }
}

/// Whatever goes wrong, on whichever call: neither people nor the database get to see the key, also
/// where the way out has it in its own error.
#[test]
fn the_key_is_in_no_answer_and_in_no_row() {
    let faults = [
        "GET scripts",
        "GET subdomain",
        "POST scripts/bars/assets",
        "POST assets",
        "PUT scripts/bars",
        "POST scripts/bars/subdomain",
        "GET scripts/bars/deployments",
        "GET scripts/bars/subdomain",
    ];
    let mut wrong = 0;
    for words in faults {
        for status in [None, Some(400), Some(401), Some(403), Some(404), Some(500)] {
            let w = World::new();
            let one = w.show("ann/bars:dist", "Bars", "one");
            w.cloud().fault = Some((words, status));
            let mut said = Vec::new();
            match w.ship(&one, None, T0) {
                Ok(live) => said.push(live.to_string()),
                Err(error) => said.push(format!("{error:?}")),
            }
            wrong += usize::from(!said[0].contains("\"state\":\"live\""));
            said.push(w.look(&one, T0 + 1).to_string());
            for table in ["live_apps", "live_releases", "live_asks", "audit_log"] {
                let sql = format!("SELECT * FROM {table}");
                said.push(format!(
                    "{:?}",
                    block_on(w.db.query(&sql, &[])).expect(table)
                ));
            }
            for text in said {
                assert!(!text.contains(KEY), "{words} {status:?}: {text}");
            }
        }
    }
    assert!(wrong > 20, "{wrong}");
}

/// The desk Worker alone knows the key, and what it sends to a cloud computer has no room for one: a
/// script of ours, the paths it reads, and no environment.
#[test]
fn the_key_reaches_no_cloud_computer() {
    let sent = folder::as_the_agent("cat \"$1\"", &["/workspace/app"]);
    assert_eq!((&sent.env, &sent.cwd), (&None, &None));
    assert_eq!(
        sent.cmd,
        [
            "sudo",
            "-n",
            "-H",
            "-u",
            "harness",
            "--",
            "sh",
            "-c",
            "cat \"$1\"",
            "sh",
            "/workspace/app"
        ]
    );
    // Whoever reads the key has to name it. Nothing does that runs in a cloud computer or starts one.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut left: Vec<_> = ["crates", "workers", "images", ".github"]
        .map(|dir| root.join(dir))
        .to_vec();
    let (mut read, mut named) = (0, Vec::new());
    while let Some(path) = left.pop() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            // What was built from the files, or belongs to somebody else.
            if !["build", "target", "node_modules", ".wrangler", ".assets"].contains(&&*name) {
                let inside = std::fs::read_dir(&path).expect("folder");
                left.extend(inside.map(|entry| entry.expect("entry").path()));
            }
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        read += 1;
        if String::from_utf8_lossy(&bytes).contains(concat!("APPS_CLOUDFLARE", "_API_TOKEN")) {
            let path = path.strip_prefix(&root).expect("in the repo");
            named.push(path.to_string_lossy().into_owned());
        }
    }
    assert!(read > 300, "{read}");
    assert_eq!(named, ["crates/hub/src/apps/cloudflare_net.rs"]);
}
