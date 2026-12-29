//! Putting plain web files on the internet with Cloudflare: one Worker without code for each app, which
//! serves its files on `https://<name>.<account's subdomain>.workers.dev`.
//!
//! The account is one that has apps and nothing else, since a token that may make a Worker may change
//! every Worker of its account. Its token is a secret of the desk Worker, and goes to Cloudflare alone.
//!
//! What Cloudflare keeps for an app: *versions*, each a set of files, and which one is *deployed*. An
//! update uploads a version and deploys it, an undo deploys an earlier one: nothing is built again.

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
/// What these Workers are run as; they have no code, so this only has to be a day Cloudflare knows.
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
            Self::Gone => f.write_str("Cloudflare doesn't have that any more."),
            Self::Said(why) => write!(f, "Cloudflare didn't take it ({why})."),
            Self::Silent => f.write_str("Cloudflare didn't answer. Try again in a moment."),
        }
    }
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
    async fn ask(
        &self,
        method: &'static str,
        path: &str,
        bearer: &str,
        body: Body,
    ) -> Result<Value, Refusal> {
        let url = format!("{}/accounts/{}/workers{path}", self.api, self.id);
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

    async fn own(&self, method: &'static str, path: &str, body: Body) -> Result<Value, Refusal> {
        self.ask(method, path, &self.token, body).await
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
            let path = "/assets/upload?base64=true";
            let sent = self.ask("POST", path, &token, Body::Form(parts)).await?;
            whole = text(&sent).or(whole);
        }
        whole.ok_or(Refusal::Silent)
    }

    /// Uploads `files` as a new version of `name` and answers its id. For a `first` one that makes the
    /// Worker too, which answers on no address yet.
    pub async fn upload(
        &self,
        name: &str,
        files: &[Sending],
        first: bool,
    ) -> Result<String, Refusal> {
        let set = self.files(name, files).await?;
        // The same as the copy people tried: a page the app has no file for is its front page.
        let missing = if files.iter().any(|file| file.path == "404.html") {
            "404-page"
        } else {
            "single-page-application"
        };
        let metadata = json!({
            "assets": { "jwt": set, "config": { "not_found_handling": missing } },
            "compatibility_date": COMPATIBILITY_DATE,
        });
        let parts = vec![Part {
            name: "metadata".to_owned(),
            kind: "application/json".to_owned(),
            bytes: metadata.to_string().into_bytes(),
        }];
        if first {
            self.own("PUT", &format!("/scripts/{name}"), Body::Form(parts))
                .await?;
            return self.deployed(name).await?.ok_or(Refusal::Silent);
        }
        let path = format!("/scripts/{name}/versions");
        let made = self.own("POST", &path, Body::Form(parts)).await?;
        let id = made["id"].as_str().ok_or(Refusal::Silent)?;
        Ok(id.to_owned())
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
