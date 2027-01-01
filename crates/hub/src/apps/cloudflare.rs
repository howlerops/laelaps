//! Putting plain web files on the internet with Cloudflare: one Worker without code for each app, which
//! serves its files on `https://<name>.<account's subdomain>.workers.dev`.
//!
//! The account is one that has apps and nothing else, since a token that may make a Worker may change
//! every Worker of its account. Its token is a secret of the desk Worker, and goes to Cloudflare alone.
//!
//! What Cloudflare keeps for an app: *versions*, each a set of files, and which one is *deployed*. An
//! update uploads a version and deploys it, an undo deploys an earlier one: nothing is built again.
//!
//! An app with a server of its own (APP-009) is two Workers. The one at its address is ours alone
//! (`worker/front.js`): it has the files, and lets nobody in whom Cloudflare Access didn't sign in. The app's
//! code runs in the other (`worker/server.js`), which has no address, so it can't touch that check; what it
//! keeps is in that Worker's one object, which no update and no undo replaces.

use std::fmt;
use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::auth::token::{hash_token, new_id};
use crate::threads::ApiError;

pub const API: &str = "https://api.cloudflare.com/client/v4";
/// Where an app of this account answers.
pub const ADDRESS: &str = "https://{name}.{subdomain}.workers.dev";
/// The day of the runtime that these Workers run as: the one of previews too (crates/app-worker).
const COMPATIBILITY_DATE: &str = "2026-10-01";

/// One part of a form.
#[derive(Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub kind: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, PartialEq)]
pub enum Body {
    None,
    Json(Value),
    Form(Vec<Part>),
}

/// One call to Cloudflare. No `Debug`: it holds the token.
#[derive(Clone, PartialEq)]
pub struct Call {
    pub method: &'static str,
    pub url: String,
    pub bearer: String,
    pub body: Body,
}

/// What a public address answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub status: u16,
    pub kind: String,
    /// Where it sends the browser on to.
    pub location: Option<String>,
    pub bytes: Vec<u8>,
}

/// The way out: `Err` is an answer that never came.
pub trait Host {
    fn call(&self, call: Call) -> impl Future<Output = Result<(u16, Value), String>>;
    /// Opens a public address as anybody would, with nothing of ours in it.
    fn page(&self, url: &str) -> impl Future<Output = Result<Page, String>>;
}

/// A form as it is sent: its type, and its bytes.
pub fn form(parts: &[Part]) -> Result<(String, Vec<u8>), ApiError> {
    let boundary = new_id("form")?;
    let mut out = Vec::new();
    for part in parts {
        let head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{0}\"{1}\r\nContent-Type: {2}\r\n\r\n",
            part.name,
            // A part with a file's name is taken as a file, with its type.
            if part.kind == "application/json" {
                String::new()
            } else {
                format!("; filename=\"{}\"", part.name)
            },
            part.kind
        );
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&part.bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), out))
}

/// Why Cloudflare did not do it, in words for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The token opens nothing any more, or not enough.
    Key,
    /// The token may not change who gets in.
    Gate,
    /// Cloudflare has no such thing.
    Gone,
    /// It said no: the number of its reason.
    Said(String),
    /// Nothing came back, so it may have done it.
    Silent,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key => f.write_str(
                "Cloudflare didn't accept this Laelaps' key for apps. Whoever looks after Laelaps has \
                 to give it a new one.",
            ),
            Self::Gate => f.write_str(
                "This Laelaps' key for apps may not change who gets in at Cloudflare. Whoever looks after \
                 Laelaps can allow that, once.",
            ),
            Self::Gone => f.write_str("Cloudflare doesn't have that any more."),
            Self::Said(why) => write!(f, "Cloudflare didn't take it ({why})."),
            Self::Silent => f.write_str("Cloudflare didn't answer. Try again in a moment."),
        }
    }
}

/// The sign-in that Cloudflare Access asks for at an address: whose it is, and the name it gives to what
/// it guards. A person it let in brings both, signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub team: String,
    pub aud: String,
}

/// Where Access has the sign-in of a team, and the part of the address that says what for.
const TEAMS: &str = ".cloudflareaccess.com";
const LOGIN: &str = "/cdn-cgi/access/login/";

impl SignIn {
    /// Reads it off what a stranger was answered: `None` when nobody asked them to sign in.
    pub fn asked(page: &Page) -> Option<Self> {
        if !(300..400).contains(&page.status) {
            return None;
        }
        let (team, rest) = page
            .location
            .as_deref()?
            .strip_prefix("https://")?
            .split_once('/')?;
        let name = team.strip_suffix(TEAMS)?;
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let (path, query) = rest.split_once('?')?;
        if name.is_empty() || !name.bytes().all(plain) || !format!("/{path}").starts_with(LOGIN) {
            return None;
        }
        let aud = query.split('&').find_map(|one| one.strip_prefix("kid="))?;
        let known = aud.len() == 64 && aud.bytes().all(|b| b.is_ascii_hexdigit());
        known.then(|| Self {
            team: team.to_owned(),
            aud: aud.to_owned(),
        })
    }

    pub fn to_json(&self) -> String {
        json!({ "team": self.team, "aud": self.aud }).to_string()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let of = |name: &str| value[name].as_str().map(str::to_owned);
        Some(Self {
            team: of("team")?,
            aud: of("aud")?,
        })
    }
}

/// What a new app's address does with a stranger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Door {
    Asks(SignIn),
    /// It lets them in.
    Open,
    /// The Worker that shows it was made just now, and its address isn't there yet.
    New,
}

/// The Worker that shows it ([`Account::door`]). No app's name starts so (`live::OURS`).
const DOOR: &str = "laelaps-door";

/// The Worker that has the code of the app called `name`.
pub fn server_of(name: &str) -> String {
    format!("laelaps-server-{name}")
}

const FRONT_JS: &str = include_str!("worker/front.js");
const SERVER_JS: &str = include_str!("worker/server.js");
const SEALED_JS: &str = include_str!("worker/sealed.js");
const DOOR_JS: &str = include_str!("worker/door.js");
/// Our modules beside the app's own, whose names start with nothing like it (`folder::read_server`).
const MAIN: &str = "laelaps.js";
const SEALED: &str = "laelaps-sealed.js";
/// The one way out that is a module: the app's code gets ours in its place.
const SOCKETS: &str = "cloudflare:sockets";

const JS: &str = "application/javascript+module";
const WASM: &str = "application/wasm";

fn module(name: &str, text: &str) -> Part {
    Part {
        name: name.to_owned(),
        kind: JS.to_owned(),
        bytes: text.as_bytes().to_vec(),
    }
}

/// The form that makes a Worker, or a version of one.
fn script(metadata: &Value, modules: Vec<Part>) -> Body {
    let mut parts = vec![Part {
        name: "metadata".to_owned(),
        kind: "application/json".to_owned(),
        bytes: metadata.to_string().into_bytes(),
    }];
    parts.extend(modules);
    Body::Form(parts)
}

/// A file on its way out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sending {
    pub path: String,
    pub kind: String,
    pub bytes: Vec<u8>,
}

/// The account that has the apps.
pub struct Account<H> {
    pub host: H,
    pub api: String,
    pub id: String,
    pub token: String,
    /// [`ADDRESS`], but in tests.
    pub address: String,
}

impl<H: Host> Account<H> {
    pub(super) async fn ask(
        &self,
        method: &'static str,
        path: &str,
        bearer: &str,
        body: Body,
    ) -> Result<Value, Refusal> {
        let url = format!("{}/accounts/{}{path}", self.api, self.id);
        let call = Call {
            method,
            url,
            bearer: bearer.to_owned(),
            body,
        };
        let (status, mut answer) = self.host.call(call).await.map_err(|_| Refusal::Silent)?;
        match status {
            200..=299 => Ok(answer["result"].take()),
            401 | 403 => Err(Refusal::Key),
            404 => Err(Refusal::Gone),
            500.. => Err(Refusal::Silent),
            _ => Err(Refusal::Said(match answer["errors"][0]["code"].as_i64() {
                Some(code) => format!("reason {code}"),
                None => format!("answer {status}"),
            })),
        }
    }

    pub(super) async fn own(
        &self,
        method: &'static str,
        path: &str,
        body: Body,
    ) -> Result<Value, Refusal> {
        let path = format!("/workers{path}");
        self.ask(method, &path, &self.token, body).await
    }

    /// The address an app called `name` has.
    pub async fn address_of(&self, name: &str) -> Result<String, Refusal> {
        let found = self.own("GET", "/subdomain", Body::None).await?;
        let subdomain = found["subdomain"].as_str().ok_or(Refusal::Gone)?;
        let address = self.address.replace("{subdomain}", subdomain);
        Ok(address.replace("{name}", name))
    }

    /// The names that are taken in the account, whoever took them.
    pub async fn names(&self) -> Result<Vec<String>, Refusal> {
        let found = self.own("GET", "/scripts", Body::None).await?;
        let all = found.as_array().ok_or(Refusal::Silent)?;
        let name = |script: &Value| script["id"].as_str().map(str::to_owned);
        Ok(all.iter().filter_map(name).collect())
    }

    /// Uploads the files, each with the type it is served as. Answers the token of the whole set.
    async fn files(&self, name: &str, files: &[Sending]) -> Result<String, Refusal> {
        // Cloudflare keeps a file by its hash, with the type it first came with: the type is in it.
        let hash = |file: &Sending| {
            let of = format!("{}\n{}", file.kind, STANDARD.encode(&file.bytes));
            hash_token(&of)[..32].to_owned()
        };
        let hashes: Vec<String> = files.iter().map(hash).collect();
        let manifest: serde_json::Map<String, Value> = files
            .iter()
            .zip(&hashes)
            .map(|(file, hash)| {
                let entry = json!({ "hash": hash, "size": file.bytes.len() });
                (format!("/{}", file.path), entry)
            })
            .collect();
        let path = format!("/scripts/{name}/assets-upload-session");
        let body = Body::Json(json!({ "manifest": manifest }));
        let session = self.own("POST", &path, body).await?;
        let text = |value: &Value| value["jwt"].as_str().map(str::to_owned);
        let token = text(&session).ok_or(Refusal::Silent)?;
        let buckets = session["buckets"].as_array().cloned().unwrap_or_default();
        // With nothing to upload, the session's own token is the one of the set.
        let mut whole = buckets
            .iter()
            .all(|b| b == &json!([]))
            .then(|| token.clone());
        for bucket in &buckets {
            let wanted = bucket.as_array().into_iter().flatten();
            let parts: Option<Vec<Part>> = wanted
                .map(|hash| {
                    let n = hashes.iter().position(|one| hash == one)?;
                    Some(Part {
                        name: hashes[n].clone(),
                        kind: files[n].kind.clone(),
                        bytes: STANDARD.encode(&files[n].bytes).into_bytes(),
                    })
                })
                .collect();
            let parts = parts.ok_or(Refusal::Silent)?;
            if parts.is_empty() {
                continue;
            }
            let path = "/workers/assets/upload?base64=true";
            let sent = self.ask("POST", path, &token, Body::Form(parts)).await?;
            whole = text(&sent).or(whole);
        }
        whole.ok_or(Refusal::Silent)
    }

    /// Uploads `files` as a new version of `name` and answers its id. For a `first` one that makes the
    /// Worker too, which answers on no address yet. With a `sign_in` they are an app's that has a server:
    /// our front stands before them, and asks for it. It calls that server when it is there (`served`).
    pub async fn upload(
        &self,
        name: &str,
        files: &[Sending],
        sign_in: Option<(&SignIn, bool)>,
        first: bool,
    ) -> Result<String, Refusal> {
        let set = self.files(name, files).await?;
        // The same as the copy people tried: a page the app has no file for is its front page.
        let missing = if files.iter().any(|file| file.path == "404.html") {
            "404-page"
        } else {
            "single-page-application"
        };
        let mut metadata = json!({
            "assets": { "jwt": set, "config": { "not_found_handling": missing } },
            "compatibility_date": COMPATIBILITY_DATE,
        });
        let mut modules = Vec::new();
        if let Some((sign_in, served)) = sign_in {
            metadata["main_module"] = MAIN.into();
            metadata["assets"]["config"]["run_worker_first"] = true.into();
            let mut bindings = vec![
                json!({ "type": "assets", "name": "ASSETS" }),
                json!({ "type": "plain_text", "name": "TEAM", "text": sign_in.team }),
                json!({ "type": "plain_text", "name": "AUD", "text": sign_in.aud }),
            ];
            if served {
                bindings.push(json!({ "type": "durable_object_namespace", "name": "APP",
                    "class_name": "App", "script_name": server_of(name) }));
            }
            metadata["bindings"] = bindings.into();
            modules.push(module(MAIN, FRONT_JS));
        }
        self.version(name, script(&metadata, modules), first).await
    }

    /// A new version of the Worker `name`, or for a `first` one the Worker. Answers the version's id.
    async fn version(&self, name: &str, form: Body, first: bool) -> Result<String, Refusal> {
        if first {
            let path = format!("/scripts/{name}");
            self.own("PUT", &path, form).await?;
            return self.deployed(name).await?.ok_or(Refusal::Silent);
        }
        let path = format!("/scripts/{name}/versions");
        let made = self.own("POST", &path, form).await?;
        let id = made["id"].as_str().ok_or(Refusal::Silent)?;
        Ok(id.to_owned())
    }

    /// Uploads the server of the app `name` as a new version, and answers its id. Nothing of it can be
    /// opened: its Worker has no address. The `first` one makes that Worker with the class `App`, which
    /// Cloudflare takes in no other way, and deploys it at once.
    pub async fn upload_server(
        &self,
        name: &str,
        modules: &[Sending],
        first: bool,
    ) -> Result<String, Refusal> {
        let mut metadata = json!({
            "main_module": MAIN,
            "compatibility_date": COMPATIBILITY_DATE,
        });
        if first {
            metadata["migrations"] = json!({ "new_tag": "v1", "new_sqlite_classes": ["App"] });
        }
        let mut parts = vec![module(MAIN, SERVER_JS), module(SEALED, SEALED_JS)];
        for file in modules {
            let wasm = file.path.ends_with(".wasm");
            parts.push(if wasm {
                Part {
                    name: file.path.clone(),
                    kind: WASM.to_owned(),
                    bytes: file.bytes.clone(),
                }
            } else {
                let text = String::from_utf8_lossy(&file.bytes);
                module(&file.path, &text.replace(SOCKETS, &format!("./{SEALED}")))
            });
        }
        let name = server_of(name);
        self.version(&name, script(&metadata, parts), first).await
    }

    /// What a new app's address does with a stranger, seen at the one of a Worker that has nothing. The
    /// first time that is made, and is there some minutes later.
    pub async fn door(&self) -> Result<Door, Refusal> {
        let url = self.address_of(DOOR).await?;
        let fresh = new_id("v").map_err(|_| Refusal::Silent)?;
        let look = format!("{}/?{fresh}", url.trim_end_matches('/'));
        let page = self.host.page(&look).await.map_err(|_| Refusal::Silent)?;
        if let Some(sign_in) = SignIn::asked(&page) {
            return Ok(Door::Asks(sign_in));
        }
        if page.status == 200 {
            return Ok(Door::Open);
        }
        if !self.names().await?.iter().any(|name| name == DOOR) {
            let metadata = json!({
                "main_module": MAIN,
                "compatibility_date": COMPATIBILITY_DATE,
            });
            let form = script(&metadata, vec![module(MAIN, DOOR_JS)]);
            self.version(DOOR, form, true).await?;
        }
        self.open(DOOR, true).await?;
        Ok(Door::New)
    }

    /// The version that answers on the app's address, when it is one alone.
    pub async fn deployed(&self, name: &str) -> Result<Option<String>, Refusal> {
        let path = format!("/scripts/{name}/deployments");
        let found = self.own("GET", &path, Body::None).await?;
        let versions = &found["deployments"][0]["versions"];
        let alone = versions.as_array().is_some_and(|all| all.len() == 1);
        let id = versions[0]["version_id"].as_str().filter(|_| alone);
        Ok(id.map(str::to_owned))
    }

    /// Makes `version` the one that answers.
    pub async fn deploy(&self, name: &str, version: &str) -> Result<(), Refusal> {
        let path = format!("/scripts/{name}/deployments");
        let body = json!({
            "strategy": "percentage",
            "versions": [{ "version_id": version, "percentage": 100 }],
        });
        self.own("POST", &path, Body::Json(body)).await.map(drop)
    }

    /// Whether the app's address answers.
    pub async fn is_open(&self, name: &str) -> Result<bool, Refusal> {
        let path = format!("/scripts/{name}/subdomain");
        let found = self.own("GET", &path, Body::None).await?;
        found["enabled"].as_bool().ok_or(Refusal::Silent)
    }

    /// Lets the app's address answer, or not. Versions never get an address of their own.
    pub async fn open(&self, name: &str, open: bool) -> Result<(), Refusal> {
        let path = format!("/scripts/{name}/subdomain");
        let body = json!({ "enabled": open, "previews_enabled": false });
        self.own("POST", &path, Body::Json(body)).await.map(drop)
    }
}
